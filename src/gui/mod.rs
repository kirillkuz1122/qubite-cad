//! Окно Qubite CAD на eframe 0.38 (feature `gui`).
//!
//! Поверх offscreen-вьюпорта ([`crate::viewport`]) добавлен оконный слой:
//! главное меню (Файл/Правка/Вид/Печать/Справка), тулбар, статус-бар,
//! боковая панель (таймлайн фич, редактор параметров выбранной фичи, панель
//! «Печать» с фоновой нарезкой через OrcaSlicer CLI), стартовый экран с
//! встроенными примерами, undo/redo (снимки `Part` + выбор + камера) и
//! центральная панель с 3D-вьюпортом (орбита, зум, F — вписать).
//!
//! # Почему не каждый кадр
//! На headless-сервере рендер идёт через lavapipe/llvmpipe и один кадр
//! 640×480 стоит ~200–400 мс. Поэтому [`OffscreenRenderer::render`] вызывается
//! только когда картинка устарела (загрузка детали, движение камеры, ресайз),
//! с троттлингом [`MIN_RENDER_INTERVAL`], а не на каждый кадр egui.
//!
//! # eframe 0.38: метод trait-а называется `ui`
//! В 0.38 `eframe::App::update(&mut self, ctx, frame)` заменён на
//! `eframe::App::ui(&mut self, ui, frame)`: приложение получает корневой
//! [`egui::Ui`], а панели строятся через [`egui::Panel::left`] и
//! [`egui::CentralPanel::show`].
//!
//! # Текстура
//! Кадр из [`OffscreenRenderer`] — RGBA8; он заливается в **одну**
//! [`egui::TextureHandle`], созданную при первом кадре и обновляемую через
//! [`egui::TextureHandle::set`], а не пересоздаваемую каждый кадр.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cadrum::Solid;
use eframe::egui;

use crate::atomic;
use crate::error::CadError;
use crate::expr::{self, ParamValue};
use crate::history::{self, HistoryCommand};
use crate::io;
use crate::pack::{PackItem, Placement, pack_plate};
use crate::part::{
    Circle2, EdgeSelector, EvalReport, Feature, FeatureKind, FeatureStatus, Mode, Part, Profile,
    validate_kind,
};
use crate::slicer;
use crate::template::{self, Catalog};
use crate::viewport::{Camera, MeshData, OffscreenRenderer};

// Подмодули GUI: каждый отвечает за свою предметную область.
mod section;
pub use section::*;
mod plate;
pub use plate::*;
mod templates;
pub use templates::*;
mod sketch;
pub use sketch::*;
mod params;
use params::*;
mod storage;
pub use storage::*;
mod render;
use render::*;

/// Заголовок окна.
pub const WINDOW_TITLE: &str = "Qubite CAD — qc-gui";

/// Минимальная сторона offscreen-таргета, px.
const MIN_SIDE: u32 = 128;
/// Максимальная сторона offscreen-таргета, px: на software-рендере большие
/// кадры становятся секундными.
const MAX_SIDE: u32 = 1024;
/// Шаг квантования размера таргета: пересоздание рендерера дорогое (новый
/// wgpu `Instance` + устройство), поэтому ресайз окна не должен дёргать его на
/// каждый пиксель.
const SIZE_STEP: u32 = 64;

/// Скорость орбиты: радиан на пиксель перетаскивания.
const ORBIT_SPEED: f32 = 0.008;
/// Скорость зума: экспонента на единицу прокрутки колеса.
const ZOOM_SPEED: f32 = 0.0015;
/// Минимальный интервал между кадрами вьюпорта (software-растеризация).
const MIN_RENDER_INTERVAL: Duration = Duration::from_millis(150);

/// Допуск тесселяции по умолчанию, мм (нижняя граница для мелких деталей).
const DEFAULT_TESSELLATION: f64 = 0.02;

/// Зазор между деталями на плите (GUI) по умолчанию, мм.
pub const DEFAULT_PLATE_GAP: f64 = 3.0;
/// Стол плиты по умолчанию `(X, Y)`, мм — если в `slicer.json` нет поля `bed`.
pub const DEFAULT_PLATE_BED: (f64, f64) = (250.0, 210.0);

/// Предел глубины стека отмены (число снимков).
pub const UNDO_LIMIT: usize = 64;

/// Интервал автосохранения детали, с.
pub const AUTOSAVE_INTERVAL_SECS: f64 = 60.0;

/// Встроенные примеры деталей (`examples/parts/<name>.json`) для стартового
/// экрана.
pub const EXAMPLE_PARTS: &[&str] = &[
    "cube",
    "flange",
    "bracket",
    "plate_hole",
    "l_beam",
    "rounded_plate",
    "rounded_block",
    "flange_rounded",
];

/// Таблица крепежа для мастера отверстий: имя и диаметр сквозного отверстия
/// (clearance) под печать, мм.
pub const BOLT_TABLE: &[(&str, f64)] = &[
    ("M2", 2.2),
    ("M2.5", 2.7),
    ("M3", 3.2),
    ("M4", 4.3),
    ("M5", 5.3),
    ("M6", 6.4),
    ("M8", 8.4),
    ("M10", 10.5),
];

/// Команда палитры команд (открывается клавишей `S`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCommand {
    /// Создать новую деталь.
    NewPart,
    /// Открыть part.json.
    Open,
    /// Сохранить part.json.
    Save,
    /// Диалог экспорта STEP.
    ExportStep,
    /// Диалог экспорта STL.
    ExportStl,
    /// Диалог экспорта 3MF.
    Export3mf,
    /// Нарезка в G-code через OrcaSlicer.
    Slice,
    /// Войти в 2D-эскиз.
    Sketch,
    /// Открыть мастер отверстий под стандартный крепёж.
    HoleWizard,
    /// Скруглить все рёбра тела.
    FilletAll,
    /// Снять фаску со всех рёбер тела.
    ChamferAll,
    /// Отменить последнее действие.
    Undo,
    /// Повторить отменённое действие.
    Redo,
    /// Вписать деталь в кадр.
    Fit,
    /// Импортировать STEP-файл.
    ImportStep,
    /// Открыть встроенный пример по имени.
    OpenExample(&'static str),
    /// Окно «О программе».
    About,
}

impl PaletteCommand {
    /// Подпись команды для списка палитры.
    pub fn label(self) -> String {
        match self {
            Self::NewPart => "Новая деталь".to_string(),
            Self::Open => "Открыть…".to_string(),
            Self::Save => "Сохранить".to_string(),
            Self::ExportStep => "Экспорт STEP".to_string(),
            Self::ExportStl => "Экспорт STL".to_string(),
            Self::Export3mf => "Экспорт 3MF".to_string(),
            Self::Slice => "Нарезать (OrcaSlicer)".to_string(),
            Self::Sketch => "Эскиз".to_string(),
            Self::HoleWizard => "Отверстие (мастер…)".to_string(),
            Self::FilletAll => "Скругление всех рёбер".to_string(),
            Self::ChamferAll => "Фаска всех рёбер".to_string(),
            Self::Undo => "Отменить".to_string(),
            Self::Redo => "Повторить".to_string(),
            Self::Fit => "Вписать (F)".to_string(),
            Self::ImportStep => "Импорт STEP…".to_string(),
            Self::OpenExample(name) => format!("Открыть пример → {name}"),
            Self::About => "О программе".to_string(),
        }
    }

    /// Ключевые слова и латинские аббревиатуры для поиска в палитре.
    pub fn keywords(self) -> String {
        match self {
            Self::NewPart => "new novaya detal деталь".to_string(),
            Self::Open => "open otkryt открыть".to_string(),
            Self::Save => "save sohranit s ctrl+s сохранить".to_string(),
            Self::ExportStep => "export step eksport экспорт".to_string(),
            Self::ExportStl => "export stl eksport экспорт".to_string(),
            Self::Export3mf => "export 3mf eksport экспорт".to_string(),
            Self::Slice => "slice narezat gcode orca orcaslicer нарезать".to_string(),
            Self::Sketch => "sketch eskiz эскиз".to_string(),
            Self::HoleWizard => "hole otverstie отверстие bolt krep крепёж мастер".to_string(),
            Self::FilletAll => "fillet skruglenie skr скругление".to_string(),
            Self::ChamferAll => "chamfer faska fsk фаска".to_string(),
            Self::Undo => "undo otmena ctrl+z отменить".to_string(),
            Self::Redo => "redo povtor ctrl+y повторить".to_string(),
            Self::Fit => "fit vpisat f вписать".to_string(),
            Self::ImportStep => "import step importstep импорт".to_string(),
            Self::OpenExample(name) => format!("example primer пример {name}"),
            Self::About => "about o-programme справка".to_string(),
        }
    }
}

/// Все команды палитры в порядке показа.
pub const PALETTE_COMMANDS: &[PaletteCommand] = &[
    PaletteCommand::NewPart,
    PaletteCommand::Open,
    PaletteCommand::Save,
    PaletteCommand::ExportStep,
    PaletteCommand::ExportStl,
    PaletteCommand::Export3mf,
    PaletteCommand::Slice,
    PaletteCommand::Sketch,
    PaletteCommand::HoleWizard,
    PaletteCommand::FilletAll,
    PaletteCommand::ChamferAll,
    PaletteCommand::Undo,
    PaletteCommand::Redo,
    PaletteCommand::Fit,
    PaletteCommand::ImportStep,
    PaletteCommand::OpenExample("cube"),
    PaletteCommand::OpenExample("flange"),
    PaletteCommand::OpenExample("bracket"),
    PaletteCommand::OpenExample("plate_hole"),
    PaletteCommand::OpenExample("l_beam"),
    PaletteCommand::OpenExample("rounded_plate"),
    PaletteCommand::OpenExample("rounded_block"),
    PaletteCommand::OpenExample("flange_rounded"),
    PaletteCommand::About,
];

/// Совпадение как подпоследовательности символов (учитывает опечатки/сокращения).
fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|ch| chars.any(|item| item == ch))
}

/// Фильтрует реестр команд по запросу: регистронезависимая подстрока по
/// подписи и ключевым словам, плюс совпадение по подпоследовательности.
pub fn palette_filter(query: &str) -> Vec<PaletteCommand> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return PALETTE_COMMANDS.to_vec();
    }
    PALETTE_COMMANDS
        .iter()
        .copied()
        .filter(|command| {
            let label = command.label().to_lowercase();
            let keywords = command.keywords().to_lowercase();
            label.contains(&query)
                || keywords.contains(&query)
                || is_subsequence(&query, &label)
                || is_subsequence(&query, &keywords)
        })
        .collect()
}

/// Собирает JSON-фичу `hole` под стандартный крепёж.
///
/// `z_top` — верхняя поверхность тела: для глухого отверстия глубина
/// отсчитывается вниз от неё, для сквозного используется только `(x, y)`.
/// Неизвестный крепёж или некорректные параметры дают `Err` с понятным
/// сообщением.
pub fn bolt_hole_feature(
    bolt: &str,
    through: bool,
    depth: Option<f64>,
    xy: [f64; 2],
    z_top: f64,
) -> Result<serde_json::Value, String> {
    let key = bolt.trim();
    let diameter = BOLT_TABLE
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, diameter)| *diameter)
        .ok_or_else(|| {
            let names = BOLT_TABLE
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ");
            format!("неизвестный крепёж «{bolt}»: доступны {names}")
        })?;
    if !xy[0].is_finite() || !xy[1].is_finite() {
        return Err(format!(
            "координаты отверстия должны быть конечными числами: {:?}",
            xy
        ));
    }
    if !z_top.is_finite() {
        return Err(format!(
            "верхняя поверхность z должна быть конечным числом, получено {z_top}"
        ));
    }
    let hole_depth = if through {
        None
    } else {
        let value = depth.ok_or_else(|| "глухое отверстие: укажите глубину".to_string())?;
        if !value.is_finite() || value <= 0.0 {
            return Err(format!(
                "глубина отверстия должна быть положительной, получено {value}"
            ));
        }
        Some(value)
    };
    Ok(serde_json::json!({
        "type": "hole",
        "radius": diameter / 2.0,
        "depth": hole_depth,
        "at": [xy[0], xy[1], z_top],
        "mode": "cut",
    }))
}

/// Размер стола проверки перед печатью по умолчанию, мм (как `qc check-print`).
const CHECK_BED_MM: [f64; 3] = [250.0, 210.0, 210.0];

/// UV-прямоугольник полного изображения для [`egui::Painter::image`].
const FULL_UV: egui::Rect = egui::Rect {
    min: egui::Pos2 { x: 0.0, y: 0.0 },
    max: egui::Pos2 { x: 1.0, y: 1.0 },
};

/// Состояние последней операции (строка статуса в панели).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Деталь ещё не загружалась.
    Empty,
    /// Последняя операция (загрузка, экспорт) прошла успешно.
    Ok(String),
    /// Последняя операция завершилась ошибкой.
    Error(String),
}

/// Действие горячей клавиши GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// Ctrl+O — открыть part.json.
    Open,
    /// Ctrl+S — сохранить.
    Save,
    /// Ctrl+E — экспорт STEP.
    ExportStep,
    /// Ctrl+Z — отменить.
    Undo,
    /// Ctrl+Y / Ctrl+Shift+Z — повторить.
    Redo,
    /// F — вписать деталь в кадр.
    Fit,
    /// Delete — удалить выбранную фичу.
    Delete,
    /// F5 — перечитать файл.
    Reload,
    /// F1 — окно горячих клавиш.
    Help,
    /// Ctrl+Q — выход.
    Quit,
}

/// Разрешает горячую клавишу по имени, модификаторам и фокусу.
///
/// Пока клавиатурный фокус в текстовом поле (`wants_keyboard_input`), ни одна
/// горячая клавиша не перехватывается: иначе набор «f» в пути сбрасывал бы
/// камеру, а Ctrl+Z отменял бы документ вместо текста поля.
pub fn resolve_shortcut(
    key: &str,
    ctrl: bool,
    shift: bool,
    wants_keyboard_input: bool,
) -> Option<Shortcut> {
    if wants_keyboard_input {
        return None;
    }
    let upper = key.trim().to_ascii_uppercase();
    match (upper.as_str(), ctrl, shift) {
        ("F", false, false) => Some(Shortcut::Fit),
        ("F1", false, false) => Some(Shortcut::Help),
        ("F5", false, false) => Some(Shortcut::Reload),
        ("DELETE", false, false) => Some(Shortcut::Delete),
        ("S", true, false) => Some(Shortcut::Save),
        ("O", true, false) => Some(Shortcut::Open),
        ("E", true, false) => Some(Shortcut::ExportStep),
        ("Z", true, false) => Some(Shortcut::Undo),
        ("Y", true, false) => Some(Shortcut::Redo),
        ("Z", true, true) => Some(Shortcut::Redo),
        ("Q", true, false) => Some(Shortcut::Quit),
        _ => None,
    }
}

/// Пресет камеры из меню «Вид».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewPreset {
    /// Изометрия (ракурс по умолчанию).
    Iso,
    /// Вид спереди (камера со стороны −Y).
    Front,
    /// Вид сверху (камера над +Z).
    Top,
    /// Вид справа (камера со стороны +X).
    Right,
}

impl ViewPreset {
    fn label(self) -> &'static str {
        match self {
            Self::Iso => "Изометрия",
            Self::Front => "Спереди",
            Self::Top => "Сверху",
            Self::Right => "Справа",
        }
    }

    /// Единичное направление от цели к камере.
    fn direction(self) -> [f32; 3] {
        match self {
            Self::Iso => [0.612_372_4, 0.612_372_4, 0.5],
            Self::Front => [0.0, -1.0, 0.0],
            Self::Top => [0.0, 0.0, 1.0],
            Self::Right => [1.0, 0.0, 0.0],
        }
    }

    /// Вектор «вверх» для вида.
    fn up(self) -> [f32; 3] {
        match self {
            Self::Top => [0.0, 1.0, 0.0],
            Self::Iso | Self::Front | Self::Right => [0.0, 0.0, 1.0],
        }
    }
}

/// Статистика загруженной детали: считается один раз при загрузке, чтобы не
/// дёргать OpenCASCADE на каждый кадр UI.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ModelStats {
    /// Габаритный ящик в `f32` — в таком виде его ест [`Camera::fit`].
    bbox: ([f32; 3], [f32; 3]),
    /// Объём тела, мм³.
    volume: f64,
    /// Число граней B-rep.
    faces: usize,
    /// Допуск, с которым построена вьюпорт-сетка (он же для экспорта STL).
    tolerance: f64,
}

impl ModelStats {
    fn from_solid(solid: &Solid) -> Self {
        let [min, max] = solid.bounding_box();
        let bbox = (
            [min.x as f32, min.y as f32, min.z as f32],
            [max.x as f32, max.y as f32, max.z as f32],
        );
        Self {
            bbox,
            volume: solid.volume(),
            faces: solid.iter_face().count(),
            tolerance: tessellation_for(bbox),
        }
    }

    /// Размер габаритного ящика `(dx, dy, dz)` в мм.
    fn size_mm(&self) -> (f64, f64, f64) {
        let (min, max) = self.bbox;
        (
            (max[0] - min[0]) as f64,
            (max[1] - min[1]) as f64,
            (max[2] - min[2]) as f64,
        )
    }
}

/// Снимок состояния для undo/redo: деталь, выбранная фича, камера и подпись
/// операции (для пунктов меню «Отменить: …» / «Повторить: …»).
#[derive(Debug, Clone)]
struct Snapshot {
    part: Part,
    selected: Option<usize>,
    camera: Camera,
    label: String,
}

/// Стек снимков отмены/повтора с ограничением глубины.
#[derive(Debug)]
struct UndoStack {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    limit: usize,
}

impl UndoStack {
    fn new(limit: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            limit: limit.max(1),
        }
    }

    fn push(&mut self, snapshot: Snapshot) {
        self.undo.push(snapshot);
        if self.undo.len() > self.limit {
            let excess = self.undo.len() - self.limit;
            self.undo.drain(0..excess);
        }
        self.redo.clear();
    }

    /// Достаёт снимок для отмены, перенося текущее состояние в redo.
    fn pop_undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let target = self.undo.pop()?;
        let mut future = current;
        future.label = target.label.clone();
        self.redo.push(future);
        Some(target)
    }

    /// Достаёт снимок для повтора, возвращая текущее состояние в undo.
    fn pop_redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let target = self.redo.pop()?;
        let mut past = current;
        past.label = target.label.clone();
        self.undo.push(past);
        if self.undo.len() > self.limit {
            let excess = self.undo.len() - self.limit;
            self.undo.drain(0..excess);
        }
        Some(target)
    }

    fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|snapshot| snapshot.label.as_str())
    }

    fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|snapshot| snapshot.label.as_str())
    }

    fn undo_len(&self) -> usize {
        self.undo.len()
    }

    fn redo_len(&self) -> usize {
        self.redo.len()
    }

    fn limit(&self) -> usize {
        self.limit
    }
}

/// Приложение eframe: 3D-вьюпорт + боковая панель детали.
pub struct QcApp {
    part: Option<Part>,
    /// Текущий файл детали; `None` — деталь ещё не сохранялась в файл.
    part_path: Option<PathBuf>,
    /// Точный снимок при открытии/сохранении: отличаем чужие правки от своих.
    saved_source: Option<String>,
    /// Начало отсчёта времени автосохранения.
    clock_origin: Instant,
    /// Время последнего изменения детали, с.
    last_change_time: f64,
    /// Время последнего автосохранения, с.
    last_autosave_time: f64,
    /// Счётчик правок и номер последней автосохранённой правки.
    change_seq: u64,
    autosaved_seq: u64,
    /// Баннер «Найдено автосохранение…».
    pending_restore: Option<PendingRestore>,
    /// Последний отчёт о построении: тело хранится здесь же.
    last_report: Option<EvalReport>,
    mesh: Option<MeshData>,
    /// Включён ли разрез вьюпорта по плоскости `Z`.
    section_enabled: bool,
    /// Уровень плоскости разреза по `Z`, мм (оставляется часть ниже).
    section_z: f32,
    /// Кэш обрезанной сетки для текущих `section_z` и `mesh`.
    section_mesh: Option<MeshData>,
    camera: Camera,
    stats: Option<ModelStats>,
    /// Offscreen-рендерер; `None`, пока не было первого кадра или нет адаптера.
    renderer: Option<OffscreenRenderer>,
    texture: Option<egui::TextureHandle>,
    status: Status,
    last_frame: Option<Duration>,
    path_input: String,
    save_path: String,
    /// Черновик диалога не должен менять назначение Ctrl+S при отмене.
    save_as_draft: String,
    step_path: String,
    stl_path: String,
    /// Выбор фичи и черновик её параметров.
    editor: FeatureEditor,
    /// Статусы фич последнего построения (для таймлайна).
    statuses: Vec<FeatureStatus>,
    /// Позиция первой ошибки построения, если была.
    failed_at: Option<usize>,
    /// Индекс фичи, у которой открыт inline-редактор имени.
    rename_edit: Option<usize>,
    /// Черновик имени при inline-переименовании.
    rename_buffer: String,
    /// Индекс фичи, ожидающей подтверждения удаления.
    confirm_delete: Option<usize>,
    /// Размер, под который создан текущий `renderer`.
    view_size: (u32, u32),
    /// Нужен ли новый кадр (деталь/камера/размер изменились).
    dirty: bool,
    /// Время последнего реального рендера — для троттлинга.
    last_render_at: Option<Instant>,
    /// Панель «Печать»: пути профилей и вывода G-code.
    slice_printer: String,
    slice_process: String,
    slice_filament: String,
    slice_output: String,
    /// Канал фоновой нарезки: `Ok(строка итога)` / `Err(текст ошибки)`.
    slice_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// Строка последнего успешного результата нарезки.
    slice_result: Option<String>,
    /// Текст последней ошибки нарезки.
    slice_error: Option<String>,
    /// Найдены ли профили OrcaSlicer для панели «Печать».
    profiles_scanned: bool,
    /// Каталог профилей OrcaSlicer.
    profiles_dir: Option<PathBuf>,
    /// Профили OrcaSlicer (принтеры/процессы/филаменты).
    profiles: Vec<slicer::ProfileEntry>,
    /// Выбор в панели «Печать» (имя профиля).
    profile_printer_pick: String,
    profile_process_pick: String,
    profile_filament_pick: String,
    /// Итог/ошибка применения профилей в панели «Печать».
    profile_status: Option<String>,
    profile_error: Option<String>,
    /// Переопределение пути `slicer.json` (для тестов).
    slicer_config_override: Option<PathBuf>,
    /// Путь экспорта 3MF.
    threemf_path: String,
    /// Стек снимков для отмены/повтора.
    undo_stack: UndoStack,
    /// Открытое диалоговое/информационное окно.
    dialog: Dialog,
    /// Текст отчёта проверки перед печатью (для окна `Dialog::CheckPrint`).
    check_report: String,
    /// Активная сессия 2D-эскиза (заменяет 3D-вьюпорт в центральной области).
    sketch: Option<SketchSession>,
    /// Открыта ли палитра команд (клавиша S).
    palette_open: bool,
    /// Текст фильтра в палитре команд.
    palette_query: String,
    /// Индекс выбранной строки палитры.
    palette_selected: usize,
    /// Нужно ли в следующем кадре передать фокус в поле палитры.
    palette_focus: bool,
    /// Параметры мастера отверстий.
    hole_wizard: HoleWizard,
    /// Текст ошибки мастера отверстий (показывается в диалоге).
    hole_error: Option<String>,
    /// Путь к STEP-файлу для импорта.
    import_path: String,
    /// Состояние окна «Параметры».
    params_editor: ParametersEditor,
    /// Есть несохранённые правки текущей детали (для индикатора и защиты).
    unsaved: bool,
    /// Действие, ждущее подтверждения из-за несохранённых правок.
    pending_unsaved: Option<PendingUnsaved>,
    /// Выход подтверждён (после «Сохранить и выйти» / «Не сохранять»).
    close_approved: bool,
    /// Команда закрытия окна уже отправлена.
    close_sent: bool,
    /// Список недавних файлов.
    recent: RecentFiles,
    /// Последний установленный заголовок окна.
    last_title: String,
    /// Плита: несколько деталей на столе (`None` — плита не используется).
    plate: Option<PlateState>,
    /// Размер стола плиты `(X, Y)`, мм.
    plate_bed: (f64, f64),
    /// Зазор между деталями на плите, мм.
    plate_gap: f64,
    /// Путь к детали для добавления в плиту (поле в окне «Плита»).
    plate_path_input: String,
    /// Путь экспорта 3MF для плиты.
    plate_export_path: String,
    /// Строка статуса/ошибки окна «Плита».
    plate_message: Option<String>,
    /// Сводная сетка плиты (все детали со смещениями) для вьюпорта.
    plate_mesh: Option<MeshData>,
    /// Окно «Шаблоны»: карточки, значения полей, сообщения.
    templates: TemplatesPanelState,
    /// Каталог шаблонов; `None` — искать `examples/templates` как `qc template`.
    templates_dir: Option<PathBuf>,
    /// Корневой каталог раскрытия шаблонов из GUI (по умолчанию temp).
    template_output_dir: PathBuf,
}

impl QcApp {
    /// Создаёт приложение. Если передан `initial` — путь к part.json, деталь
    /// загружается сразу; ошибка загрузки не паникует, а попадает в статус.
    pub fn new(initial: Option<PathBuf>) -> Self {
        let mut app = Self {
            part: None,
            part_path: None,
            saved_source: None,
            clock_origin: Instant::now(),
            last_change_time: 0.0,
            last_autosave_time: 0.0,
            change_seq: 0,
            autosaved_seq: 0,
            pending_restore: None,
            last_report: None,
            mesh: None,
            section_enabled: false,
            section_z: 0.0,
            section_mesh: None,
            camera: Camera::new(),
            stats: None,
            renderer: None,
            texture: None,
            status: Status::Empty,
            last_frame: None,
            path_input: initial
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "examples/parts/cube.json".to_string()),
            save_path: initial
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "part.json".to_string()),
            save_as_draft: String::new(),
            step_path: "part.step".to_string(),
            stl_path: "part.stl".to_string(),
            editor: FeatureEditor::new(),
            statuses: Vec::new(),
            failed_at: None,
            rename_edit: None,
            rename_buffer: String::new(),
            confirm_delete: None,
            view_size: (0, 0),
            dirty: false,
            last_render_at: None,
            slice_printer: String::new(),
            slice_process: String::new(),
            slice_filament: String::new(),
            slice_output: "part.gcode".to_string(),
            slice_rx: None,
            slice_result: None,
            slice_error: None,
            profiles_scanned: false,
            profiles_dir: None,
            profiles: Vec::new(),
            profile_printer_pick: String::new(),
            profile_process_pick: String::new(),
            profile_filament_pick: String::new(),
            profile_status: None,
            profile_error: None,
            slicer_config_override: None,
            threemf_path: "part.3mf".to_string(),
            undo_stack: UndoStack::new(UNDO_LIMIT),
            dialog: Dialog::None,
            check_report: String::new(),
            sketch: None,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            palette_focus: false,
            hole_wizard: HoleWizard::default(),
            hole_error: None,
            import_path: "part.step".to_string(),
            params_editor: ParametersEditor::default(),
            unsaved: false,
            pending_unsaved: None,
            close_approved: false,
            close_sent: false,
            recent: RecentFiles::open_default(),
            last_title: String::new(),
            plate: None,
            plate_bed: plate_default_bed(),
            plate_gap: DEFAULT_PLATE_GAP,
            plate_path_input: "examples/parts/cube.json".to_string(),
            plate_export_path: "plate.3mf".to_string(),
            plate_message: None,
            plate_mesh: None,
            templates: TemplatesPanelState::default(),
            templates_dir: None,
            template_output_dir: std::env::temp_dir().join("qubite-cad-templates"),
        };
        if let Some(path) = initial {
            let _ = app.load_part(&path);
        } else {
            app.check_untitled_autosave();
        }
        app
    }

    /// Загружает профили OrcaSlicer из каталога (панель «Печать» и тесты).
    pub fn load_profiles_from_dir(&mut self, dir: &Path) -> Result<usize, String> {
        let entries = slicer::list_profiles(dir).map_err(|err| err.to_string())?;
        self.profiles_dir = Some(dir.to_path_buf());
        self.profiles = entries;
        self.profiles_scanned = true;
        self.profile_error = None;
        Ok(self.profiles.len())
    }

    /// Переопределяет путь `slicer.json` (для тестов).
    pub fn set_slicer_config_path(&mut self, path: PathBuf) {
        self.slicer_config_override = Some(path);
    }

    /// Итог последнего применения профилей из панели «Печать».
    pub fn profile_status(&self) -> Option<&str> {
        self.profile_status.as_deref()
    }

    /// Подгружает профили при первом открытии панели «Печать».
    fn ensure_profiles_loaded(&mut self) {
        if self.profiles_scanned {
            return;
        }
        self.profiles_scanned = true;
        match slicer::find_profiles_dir() {
            Some(dir) => {
                if let Err(err) = self.load_profiles_from_dir(&dir) {
                    self.profile_error = Some(format!("профили OrcaSlicer: {err}"));
                }
            }
            None => {
                self.profile_error = Some(
                    "OrcaSlicer не найден — профили не найдены. Установите OrcaSlicer или укажите пути вручную.".to_string(),
                );
            }
        }
    }

    /// Повторный поиск профилей по кнопке «Обновить».
    fn refresh_profiles(&mut self) {
        self.profiles_scanned = false;
        self.profiles.clear();
        self.profiles_dir = None;
        self.profile_status = None;
        self.profile_error = None;
        self.ensure_profiles_loaded();
    }

    /// Применяет выбранные профили тем же путём, что `qc profile set`.
    pub fn apply_profiles(
        &mut self,
        printer: Option<&str>,
        process: Option<&str>,
        filament: Option<&str>,
    ) -> Result<String, String> {
        let Some(dir) = self.profiles_dir.clone() else {
            let message = "OrcaSlicer не найден: профили не найдены".to_string();
            self.profile_error = Some(message.clone());
            return Err(message);
        };
        let clean = |value: Option<&str>| {
            value
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let selection = slicer::ProfileSelection {
            printer: clean(printer),
            process: clean(process),
            filament: clean(filament),
        };
        let outcome = match &self.slicer_config_override {
            Some(path) => slicer::apply_profile_selection_to(path, &dir, &selection),
            None => slicer::apply_profile_selection(&dir, &selection),
        };
        match outcome {
            Ok(update) => {
                if let Some(entry) = &update.printer {
                    self.slice_printer = entry.path.display().to_string();
                    self.profile_printer_pick = entry.name.clone();
                }
                if let Some(entry) = &update.process {
                    self.slice_process = entry.path.display().to_string();
                    self.profile_process_pick = entry.name.clone();
                }
                if let Some(entry) = &update.filament {
                    self.slice_filament = entry.path.display().to_string();
                    self.profile_filament_pick = entry.name.clone();
                }
                let mut message = format!("Профили записаны в {}", update.config_path.display());
                if let Some(bed) = &update.bed {
                    message.push_str(&format!(", стол {bed}"));
                }
                for warning in &update.warnings {
                    message.push_str("; ");
                    message.push_str(warning);
                }
                self.profile_status = Some(message.clone());
                self.profile_error = None;
                Ok(message)
            }
            Err(err) => {
                let message = err.to_string();
                self.profile_error = Some(message.clone());
                self.profile_status = None;
                Err(message)
            }
        }
    }

    /// Время приложения в секундах от [`Self::clock_origin`].
    fn now_secs(&self) -> f64 {
        self.clock_origin.elapsed().as_secs_f64()
    }

    /// Отмечает изменение детали (для автосохранения и dirty-статуса).
    fn mark_changed(&mut self) {
        self.unsaved = true;
        self.change_seq = self.change_seq.saturating_add(1);
        self.last_change_time = self.now_secs();
    }

    /// Сбрасывает базу автосохранения после загрузки/создания детали.
    fn reset_edit_baseline(&mut self) {
        self.unsaved = false;
        self.change_seq = 0;
        self.autosaved_seq = 0;
        let now = self.now_secs();
        self.last_change_time = now;
        self.last_autosave_time = now;
    }

    /// Загружает деталь из файла: читает JSON, строит тело и сетку, вписывает
    /// камеру. При ошибке статус становится [`Status::Error`], а уже
    /// показанная деталь остаётся на экране.
    pub fn load_part(&mut self, path: &Path) -> Result<(), CadError> {
        let (part, source) = match Part::from_file_with_source(path) {
            Ok(snapshot) => snapshot,
            Err(err) => {
                self.status = Status::Error(err.to_string());
                return Err(err);
            }
        };
        self.load_part_with(part)?;
        self.set_paths_for(path);
        self.part_path = Some(path.to_path_buf());
        self.saved_source = Some(source);
        self.check_restore_for(path);
        self.remember_recent(path);
        Ok(())
    }

    /// Загружает деталь из JSON-строки.
    ///
    /// # Errors
    /// - [`CadError::Json`] / [`CadError::InvalidParameter`] — JSON или метаданные;
    /// - [`CadError::BooleanFailed`] — булева операция не дала тело;
    /// - [`CadError::Viewport`] — тесселяция не дала сетку.
    pub fn load_part_str(&mut self, json: &str) -> Result<(), CadError> {
        let part = match Part::from_json(json) {
            Ok(part) => part,
            Err(err) => {
                self.status = Status::Error(err.to_string());
                return Err(err);
            }
        };
        self.load_part_with(part)?;
        self.part_path = None;
        self.saved_source = None;
        self.path_input.clear();
        self.save_path = "part.json".to_string();
        Ok(())
    }

    /// Принимает уже разобранную деталь (из файла с `base_dir` или из строки).
    fn load_part_with(&mut self, part: Part) -> Result<(), CadError> {
        let report = part.evaluate_report();
        self.open_evaluated(part, report)
    }

    fn open_evaluated(&mut self, part: Part, report: EvalReport) -> Result<(), CadError> {
        // apply_report обновляет UI только после успешной тесселяции.
        // До этого сохраняем старую деталь и её редактор целиком.
        let previous = self.part.replace(part);
        if let Err(err) = self.apply_report(report) {
            self.part = previous;
            return self.fail(err);
        }
        self.sketch = None;
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
        }
        // Открытие новой детали начинает историю отмены заново.
        self.undo_stack.clear();
        self.pending_restore = None;
        self.reset_edit_baseline();
        self.status = Status::Ok(self.report_summary("Загружено"));
        Ok(())
    }

    /// Применяет отчёт о построении: обновляет тело, сетку, статистику и
    /// статусы фич (для таймлайна). Тело может отсутствовать (ошибка на первой
    /// фиче или `rollback = 0`) — это не ошибка.
    fn apply_report(&mut self, report: EvalReport) -> Result<(), CadError> {
        let meshed = match report.solid.as_ref() {
            Some(solid) => {
                let stats = ModelStats::from_solid(solid);
                let mesh = MeshData::from_solid(solid, stats.tolerance)?;
                Some((stats, mesh))
            }
            None => None,
        };
        self.statuses = report.statuses.clone();
        self.failed_at = report.failed_at;
        self.last_report = Some(report);
        match meshed {
            Some((stats, mesh)) => {
                self.mesh = Some(mesh);
                self.stats = Some(stats);
            }
            None => {
                self.mesh = None;
                self.stats = None;
            }
        }
        if self.section_enabled
            && let Some(stats) = self.stats
        {
            let (min_z, max_z) = section_z_bounds(stats.bbox);
            if min_z.is_finite() && max_z.is_finite() && min_z <= max_z {
                self.section_z = self.section_z.clamp(min_z, max_z);
            }
        }
        self.rebuild_section_mesh();
        self.sync_editor_selection();
        self.dirty = true;
        Ok(())
    }

    /// Применяет отчёт, у которого геометрия не менялась (rename/no-op):
    /// обновляет статусы/имена без тесселяции сети.
    fn apply_report_metadata(&mut self, report: EvalReport) {
        self.statuses = report.statuses.clone();
        self.failed_at = report.failed_at;
        self.last_report = Some(report);
        self.sync_editor_selection();
        self.dirty = true;
    }

    /// Короткая сводка для строки статуса.
    fn report_summary(&self, verb: &str) -> String {
        let name = self.part.as_ref().map(|p| p.name.as_str()).unwrap_or("");
        let features = self.part.as_ref().map_or(0, |p| p.features.len());
        let faces = self.stats.map_or(0, |s| s.faces);
        let triangles = self.mesh.as_ref().map_or(0, |m| m.triangle_count());
        let mut text = format!(
            "{verb}: {name} — {features} фич(и), {faces} граней, {triangles} треугольников"
        );
        if let Some(failed) = self.failed_at {
            text.push_str(&format!("; ошибка в фиче {}", failed + 1));
        }
        text
    }

    /// Подтягивает черновик редактора к текущей детали: сохраняет выбранный
    /// индекс, если он ещё существует, иначе выбирает первую фичу.
    fn sync_editor_selection(&mut self) {
        let count = self.part.as_ref().map_or(0, |part| part.features.len());
        let selected = self
            .editor
            .selected
            .filter(|&index| index < count)
            .or(if count > 0 { Some(0) } else { None });
        let feature = selected
            .and_then(|index| self.part.as_ref().and_then(|part| part.features.get(index)))
            .cloned();
        let source = feature
            .as_ref()
            .and_then(|feature| {
                self.part
                    .as_ref()
                    .and_then(|part| part.feature_expression_source(feature.id))
            })
            .cloned();
        self.editor
            .select(selected, feature.as_ref(), source.as_ref());
    }

    /// Пересобирает деталь: тело строится до первой ошибки/маркера, статусы
    /// фич обновляются. Геометрическая ошибка не откатывает модель — она
    /// попадает в статус и в таймлайн, а на экране остаётся тело-префикс.
    ///
    /// Перед успешной мутацией в стек отмены кладётся снимок прежнего
    /// состояния (`Part` + выбранная фича + камера) с подписью `label`.
    fn commit_part(&mut self, part: Part, label: &str) -> Result<(), CadError> {
        let snapshot = self.snapshot(label);
        let report = part.evaluate_report();
        self.part = Some(part);
        self.apply_report(report)?;
        if let Some(snapshot) = snapshot {
            self.undo_stack.push(snapshot);
        }
        self.refresh_commit_status();
        self.mark_changed();
        // Камера не сбрасывается: правка параметров не должна менять ракурс.
        Ok(())
    }

    /// Снимок текущего состояния для undo/redo; `None`, если деталь не
    /// загружена.
    fn snapshot(&self, label: impl Into<String>) -> Option<Snapshot> {
        self.part.as_ref().map(|part| Snapshot {
            part: part.clone(),
            selected: self.editor.selected,
            camera: self.camera,
            label: label.into(),
        })
    }

    /// Статус после применения команды: ошибка построения или сводка.
    fn refresh_commit_status(&mut self) {
        if let Some(failed) = self.failed_at {
            if let Some(FeatureStatus::Error { message }) = self.statuses.get(failed).cloned() {
                self.status = Status::Error(message);
            } else {
                self.status = Status::Ok(self.report_summary("Применено"));
            }
        } else {
            self.status = Status::Ok(self.report_summary("Применено"));
        }
    }

    /// Записывает статус-ошибку и возвращает её же — для ранних выходов.
    fn fail(&mut self, err: CadError) -> Result<(), CadError> {
        self.status = Status::Error(err.to_string());
        Err(err)
    }

    /// Экспортирует текущее тело в STEP.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена, иначе — ошибки
    /// [`crate::io::export_step`].
    pub fn export_step(&self, path: &Path) -> Result<(), CadError> {
        io::export_step(self.solid_for_output(path)?, path)
    }

    /// Экспортирует текущее тело в бинарный STL с тем же допуском, что и
    /// вьюпорт-сетка.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена, иначе — ошибки
    /// [`crate::io::export_stl`].
    pub fn export_stl(&self, path: &Path) -> Result<(), CadError> {
        let solid = self.solid_for_output(path)?;
        let tolerance = self
            .stats
            .map(|stats| stats.tolerance)
            .unwrap_or(DEFAULT_TESSELLATION);
        io::export_stl(solid, path, tolerance)
    }

    fn solid_for_output(&self, path: &Path) -> Result<&Solid, CadError> {
        let solid = self.require_solid()?;
        if let Some(part) = &self.part {
            part.check_output_path(self.part_path.as_deref(), path)?;
        }
        Ok(solid)
    }

    fn require_solid(&self) -> Result<&Solid, CadError> {
        if let Some(index) = self.failed_at {
            return Err(CadError::InvalidParameter(format!(
                "ошибка в фиче {}: видна только часть модели. Исправьте или подавите фичу либо перенесите маркер отката",
                index + 1
            )));
        }
        self.solid().ok_or_else(|| {
            CadError::InvalidParameter("нет загруженной детали — загрузите part.json".to_string())
        })
    }

    /// Меняет режим применения фичи (`add`/`cut`/`intersect`) и пересобирает
    /// деталь. Недопустимый режим (например, `cut` у первой фичи) даёт ошибку,
    /// не меняя текущее тело.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена или индекс
    /// фичи вне диапазона; далее — ошибки [`Part::evaluate`].
    pub fn set_feature_mode(&mut self, index: usize, mode: Mode) -> Result<(), CadError> {
        let mut part = match self.part.clone() {
            Some(part) => part,
            None => {
                return self.fail(CadError::InvalidParameter(
                    "нет загруженной детали — загрузите part.json".to_string(),
                ));
            }
        };
        let Some(feature) = part.features.get_mut(index) else {
            return self.fail(CadError::InvalidParameter(format!(
                "фича {index}: в детали {} фич(и)",
                part.features.len()
            )));
        };
        feature.set_mode(mode);
        if let Err(err) = validate_kind(&feature.kind) {
            return self.fail(err);
        }
        let report = part.evaluate_report();
        if report.failed_at == Some(index) {
            let message = match report.statuses.get(index) {
                Some(FeatureStatus::Error { message }) => message.clone(),
                _ => format!(
                    "режим {} недопустим для фичи {}",
                    mode_label(mode),
                    index + 1
                ),
            };
            self.status = Status::Error(message.clone());
            return Err(CadError::InvalidParameter(message));
        }
        self.commit_part(part, "изменить режим")
    }

    /// Выбирает фичу для редактора. `None` снимает выбор.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если индекс выходит за список фич.
    pub fn select_feature(&mut self, index: Option<usize>) -> Result<(), CadError> {
        if let Some(index) = index {
            let Some(feature) = self
                .part
                .as_ref()
                .and_then(|part| part.features.get(index))
                .cloned()
            else {
                return self.fail(CadError::InvalidParameter(format!(
                    "фича {index}: в детали {} фич(и)",
                    self.part.as_ref().map_or(0, |part| part.features.len())
                )));
            };
            let source = self
                .part
                .as_ref()
                .and_then(|part| part.feature_expression_source(feature.id))
                .cloned();
            self.editor
                .select(Some(index), Some(&feature), source.as_ref());
        } else {
            self.editor.select(None, None, None);
        }
        Ok(())
    }

    /// Применяет поля редактора к выбранной фиче и пересобирает деталь.
    /// Ошибки разбора и построения попадают в статус; при ошибке ничего не
    /// меняется.
    pub fn apply_feature_edit(&mut self) -> Result<(), CadError> {
        let Some(index) = self.editor.selected else {
            return self.fail(CadError::InvalidParameter(
                "не выбрана фича для редактирования".to_string(),
            ));
        };
        let mut part = match self.part.clone() {
            Some(part) => part,
            None => {
                return self.fail(CadError::InvalidParameter(
                    "нет загруженной детали — загрузите part.json".to_string(),
                ));
            }
        };
        let Some(base) = part.features.get(index).cloned() else {
            return self.fail(CadError::InvalidParameter(format!(
                "фича {index}: в детали {} фич(и)",
                part.features.len()
            )));
        };
        let env = match part.resolved_parameters() {
            Ok(env) => env,
            Err(err) => return self.fail(err),
        };
        let (edited, source) = match self.editor.parse(&base, &env) {
            Ok(parsed) => parsed,
            Err(err) => return self.fail(err),
        };
        if let Err(err) = validate_kind(&edited.kind) {
            return self.fail(err);
        }
        let id = edited.id;
        part.features[index] = edited;
        match source {
            Some(source) => part.set_feature_expression_source(id, source),
            None => part.clear_feature_expression_source(id),
        }
        self.commit_part(part, "изменить параметры фичи")
    }

    /// Возвращает поля редактора к значениям модели (несохранённые правки
    /// отбрасываются).
    pub fn reset_feature_edit(&mut self) {
        let selected = self.editor.selected;
        let feature = selected
            .and_then(|index| self.part.as_ref().and_then(|part| part.features.get(index)))
            .cloned();
        let source = feature
            .as_ref()
            .and_then(|feature| {
                self.part
                    .as_ref()
                    .and_then(|part| part.feature_expression_source(feature.id))
            })
            .cloned();
        self.editor
            .select(selected, feature.as_ref(), source.as_ref());
    }

    /// Вставляет фичу в активную часть истории: на позицию маркера `rollback`
    /// (как [`HistoryCommand::Add`]), сдвигая маркер за новую фичу. Если
    /// фича не построилась, возвращает текст ошибки, не трогая `self.part`.
    fn insert_active_feature(
        part: &mut Part,
        kind: FeatureKind,
        name: Option<&str>,
    ) -> Result<usize, String> {
        let at = part.rollback.unwrap_or(part.features.len());
        let change = history::apply(part, HistoryCommand::Add { kind, at })
            .map_err(|err| err.to_string())?;
        let index = change
            .focus_id
            .and_then(|id| part.position_of(id))
            .unwrap_or(at);
        if let Some(name) = name {
            part.features[index].name = Some(name.to_string());
        }
        let report = part.evaluate_report();
        if report.failed_at == Some(index) {
            let message = match report.statuses.get(index) {
                Some(FeatureStatus::Error { message }) => message.clone(),
                _ => format!("фича {} не построилась", index + 1),
            };
            return Err(message);
        }
        Ok(index)
    }

    /// Добавляет в историю отверстие под стандартный крепёж (JSON-фича из
    /// [`bolt_hole_feature`]) и пересчитывает тело. Верхняя поверхность `z`
    /// берётся из габарита текущего тела (`max.z`), если тело уже построено.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] — нет детали, неизвестный крепёж или
    /// отверстие не построилось.
    pub fn add_bolt_hole(
        &mut self,
        bolt: &str,
        through: bool,
        depth: Option<f64>,
        xy: [f64; 2],
    ) -> Result<(), CadError> {
        let Some(mut part) = self.part.clone() else {
            return self.fail(CadError::InvalidParameter(
                "нет загруженной детали — отверстие добавляется к телу".to_string(),
            ));
        };
        let z_top = self
            .solid()
            .map(|solid| {
                let [_min, max] = solid.bounding_box();
                max.z
            })
            .unwrap_or(0.0);
        let value = match bolt_hole_feature(bolt, through, depth, xy, z_top) {
            Ok(value) => value,
            Err(message) => return self.fail(CadError::InvalidParameter(message)),
        };
        let kind = match serde_json::from_value::<Feature>(value) {
            Ok(feature) => feature.kind,
            Err(err) => return self.fail(CadError::Json(err)),
        };
        let name = format!("Отверстие {}", bolt.trim());
        let index = match Self::insert_active_feature(&mut part, kind, Some(&name)) {
            Ok(index) => index,
            Err(message) => {
                self.status = Status::Error(message.clone());
                return Err(CadError::InvalidParameter(message));
            }
        };
        self.commit_part(part, "отверстие под крепёж")?;
        let _ = self.select_feature(Some(index));
        if let Some((name, diameter)) = BOLT_TABLE
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(bolt.trim()))
            && let Some(volume) = self.volume()
        {
            self.status = Status::Ok(format!(
                "Отверстие {name} Ø{diameter:.1} мм: объём {volume:.2} мм³"
            ));
        }
        Ok(())
    }

    /// Добавляет фичу-операцию над всем телом (`fillet_all` / `chamfer_all`)
    /// и пересчитывает деталь со снимком undo.
    fn append_body_feature(
        &mut self,
        kind: FeatureKind,
        name: &str,
        label: &str,
    ) -> Result<(), CadError> {
        let Some(mut part) = self.part.clone() else {
            return self.fail(CadError::InvalidParameter(
                "нет загруженной детали — операция применяется к телу".to_string(),
            ));
        };
        if let Err(err) = validate_kind(&kind) {
            return self.fail(err);
        }
        let index = match Self::insert_active_feature(&mut part, kind, Some(name)) {
            Ok(index) => index,
            Err(message) => {
                self.status = Status::Error(message.clone());
                return Err(CadError::InvalidParameter(message));
            }
        };
        self.commit_part(part, label)?;
        let _ = self.select_feature(Some(index));
        Ok(())
    }

    /// Импортирует STEP-файл как готовую деталь без истории (`step`-фича).
    fn import_step_file(&mut self, path: &Path) -> Result<(), CadError> {
        let meta = std::fs::metadata(path).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                CadError::StepImport(format!("файл STEP не найден: {}", path.display()))
            } else {
                CadError::Io {
                    path: path.to_path_buf(),
                    source,
                }
            }
        })?;
        if !meta.is_file() {
            return self.fail(CadError::StepImport(format!(
                "{}: ожидается файл STEP, а не каталог",
                path.display()
            )));
        }
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .unwrap_or("imported")
            .to_string();
        let kind = FeatureKind::Step {
            path: path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    CadError::StepImport("имя файла STEP должно быть в UTF-8".to_string())
                })?
                .to_string(),
            at: [0.0; 3],
            scale: None,
            mode: Mode::Add,
        };
        let mut part = crate::template::build_part(&name, vec![kind]);
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        part.base_dir =
            Some(std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()));
        let json_path = parent.join(format!("{name}.part.json"));
        let step_path = parent
            .join(format!("{name}.export.step"))
            .display()
            .to_string();
        let stl_path = parent.join(format!("{name}.stl")).display().to_string();
        let threemf_path = parent.join(format!("{name}.3mf")).display().to_string();
        let gcode_path = parent.join(format!("{name}.gcode")).display().to_string();
        let report = part.evaluate_report();
        if report.solid.is_none() {
            let message = match report.statuses.first() {
                Some(FeatureStatus::Error { message }) => message.clone(),
                _ => format!("не удалось построить тело из {}", path.display()),
            };
            return self.fail(CadError::StepImport(message));
        }
        self.open_evaluated(part, report)?;
        self.part_path = None;
        self.saved_source = None;
        self.path_input = json_path.display().to_string();
        self.save_path = json_path.display().to_string();
        self.step_path = step_path;
        self.stl_path = stl_path;
        self.threemf_path = threemf_path;
        self.slice_output = gcode_path;
        self.mark_changed();
        self.status = Status::Ok(self.report_summary("Импортировано"));
        Ok(())
    }

    /// Применяет действие таймлайна (выбор, подавить/включить, удалить,
    /// переименовать, откат) к модели и пересобирает отчёт.
    fn apply_timeline_action(&mut self, action: TimelineAction) {
        let Some(part) = self.part.clone() else {
            return;
        };
        let len = part.features.len();
        match action {
            TimelineAction::Select(index) => {
                let _ = self.select_feature(Some(index));
            }
            TimelineAction::ToggleEnabled(index) => {
                if let Some(feature) = part.features.get(index) {
                    let enabled = !feature.enabled;
                    let _ = self.apply_history(HistoryCommand::SetEnabled {
                        position: index,
                        enabled,
                    });
                }
            }
            TimelineAction::RequestDelete(index) => {
                self.confirm_delete = Some(index);
            }
            TimelineAction::Delete(index) => {
                self.confirm_delete = None;
                let _ = self.apply_history(HistoryCommand::Delete { position: index });
            }
            TimelineAction::RollbackTo(built) => {
                let _ = self.apply_history(HistoryCommand::SetRollback { built });
            }
            TimelineAction::RollbackEnd => {
                let _ = self.apply_history(HistoryCommand::SetRollback { built: len });
            }
            TimelineAction::Rename(index, name) => {
                let name = if name.trim().is_empty() {
                    None
                } else {
                    Some(name)
                };
                let _ = self.apply_history(HistoryCommand::Rename {
                    position: index,
                    name,
                });
            }
        }
    }

    /// Применяет команду истории к текущей детали и пересобирает отчёт.
    /// Перед успешной мутацией кладёт снимок в стек отмены.
    fn apply_history(&mut self, command: HistoryCommand) -> Result<(), CadError> {
        let Some(mut part) = self.part.clone() else {
            return self.fail(CadError::InvalidParameter(
                "нет загруженной детали — загрузите part.json".to_string(),
            ));
        };
        let snapshot = self.snapshot(history_label(&command));
        match history::apply_with_previous(&mut part, command, &mut self.last_report) {
            Ok(change) => {
                self.part = Some(part);
                if change.geometry_changed {
                    match self.apply_report(change.report) {
                        Ok(()) => self.refresh_commit_status(),
                        Err(err) => {
                            self.status = Status::Error(err.to_string());
                            return Err(err);
                        }
                    }
                } else {
                    self.apply_report_metadata(change.report);
                    self.refresh_commit_status();
                }
                if let Some(snapshot) = snapshot {
                    self.undo_stack.push(snapshot);
                }
                self.mark_changed();
                Ok(())
            }
            Err(err) => {
                self.status = Status::Error(err.to_string());
                Err(err)
            }
        }
    }

    /// Удаляет выбранную в таймлайне фичу (нельзя последнюю; undo вернёт).
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если фича не выбрана или удаление
    /// запрещено (последняя фича).
    pub fn delete_selected_feature(&mut self) -> Result<(), CadError> {
        let Some(index) = self.editor.selected else {
            return self.fail(CadError::InvalidParameter(
                "не выбрана фича для удаления".to_string(),
            ));
        };
        self.confirm_delete = None;
        self.apply_history(HistoryCommand::Delete { position: index })
    }

    /// Сохраняет текущую деталь в JSON (через [`Part::to_json`]).
    /// Родительские директории создаются автоматически. Запись атомарная,
    /// под общей с CLI/MCP блокировкой. Чужой файл и внешние правки
    /// не перезаписываются: для «Сохранить как» нужно новое имя.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена;
    /// [`CadError::Json`] — значения не сериализуются;
    /// [`CadError::Io`] — ошибка записи файла.
    pub fn save_part(&mut self, path: &Path) -> Result<(), CadError> {
        let mut candidate = self.part.clone().ok_or_else(|| {
            CadError::InvalidParameter("нет загруженной детали — сохранять нечего".to_string())
        })?;
        candidate.check_output_path(None, path)?;
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|source| CadError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        }
        let _lock = atomic::PartLock::acquire(path)?;
        let current = self
            .part_path
            .as_deref()
            .is_some_and(|old| atomic::same_path(old, path));
        if current {
            if self.pending_restore.is_some() {
                return Err(CadError::InvalidParameter(
                    "найдено более новое автосохранение. Выберите «Сохранить как» с новым именем либо сначала решите, что делать с резервной копией".to_string(),
                ));
            }
            let unchanged = match fs::read(path) {
                Ok(bytes) => {
                    self.saved_source.as_deref().map(str::as_bytes) == Some(bytes.as_slice())
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                Err(source) => {
                    return Err(CadError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            };
            if !unchanged {
                return Err(CadError::InvalidParameter(format!(
                    "файл {} изменён или удалён вне редактора. Выберите «Сохранить как» с новым именем либо перечитайте файл",
                    path.display()
                )));
            }
        } else if path.try_exists().map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })? {
            return Err(CadError::InvalidParameter(format!(
                "{} уже существует. Выберите другое имя в «Сохранить как»",
                path.display()
            )));
        }
        candidate.rebase_step_paths(path.parent().unwrap_or(Path::new(".")));
        let json = candidate.to_json()?;
        let write = if current {
            atomic::write_bytes(path, json.as_bytes())
        } else {
            atomic::write_new_bytes(path, json.as_bytes())
        };
        write.map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        // Удаляем только после успешной записи. Не трогаем чужой кэш
        // несохранённой детали, если в этом окне не было автосохранений.
        if current {
            let _ = remove_autosave(&autosave_path_for(path));
        } else if self.autosaved_seq > 0 {
            let old = self.part_path.as_deref().unwrap_or(Path::new(""));
            let backup = autosave_path_for(old);
            if !atomic::same_path(&backup, path) {
                let _ = remove_autosave(&backup);
            }
        }
        self.pending_restore = None;
        self.part = Some(candidate);
        self.part_path = Some(path.to_path_buf());
        self.saved_source = Some(json);
        if !current {
            self.set_paths_for(path);
            self.sync_editor_selection();
        } else {
            self.path_input = path.display().to_string();
            self.save_path = path.display().to_string();
        }
        self.unsaved = false;
        self.autosaved_seq = self.change_seq;
        self.last_autosave_time = self.now_secs();
        self.remember_recent(path);
        Ok(())
    }

    /// Перечитывает деталь из файла в поле пути с подтверждением
    /// несохранённых правок. При ошибке остаётся прежняя деталь.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если путь пуст; иначе — ошибки
    /// [`QcApp::load_part`].
    pub fn reload(&mut self) -> Result<(), CadError> {
        let text = self.path_input.trim().to_string();
        if text.is_empty() {
            return self.fail(CadError::InvalidParameter(
                "путь к part.json пуст".to_string(),
            ));
        }
        self.request_open(Path::new(&text))
    }

    /// Вписывает деталь в кадр (то же, что клавиша F).
    pub fn reset_camera(&mut self) {
        if let Some(bbox) = self.active_camera_bbox() {
            self.camera.fit(bbox);
            self.dirty = true;
            self.status = Status::Ok("Камера вписана в деталь".to_string());
        }
    }

    /// Ставит камеру в один из стандартных видов (изометрия/спереди/сверху/
    /// справа) и вписывает деталь в кадр.
    pub fn set_view(&mut self, view: ViewPreset) {
        let target = self.camera.target;
        let offset = [
            self.camera.eye[0] - target[0],
            self.camera.eye[1] - target[1],
            self.camera.eye[2] - target[2],
        ];
        let mut distance =
            (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2]).sqrt();
        if !distance.is_finite() || distance <= 1e-3 {
            distance = 10.0;
        }
        let direction = view.direction();
        self.camera.up = view.up();
        self.camera.eye = [
            target[0] + direction[0] * distance,
            target[1] + direction[1] * distance,
            target[2] + direction[2] * distance,
        ];
        if let Some(bbox) = self.active_camera_bbox() {
            self.camera.fit(bbox);
        }
        self.dirty = true;
        self.status = Status::Ok(format!("Вид: {}", view.label()));
    }

    /// Создаёт новую деталь (заготовка-куб 20×20×20) и открывает её.
    ///
    /// # Errors
    /// Ошибки построения/тесселяции новой детали.
    pub fn new_part(&mut self) -> Result<(), CadError> {
        let part = crate::template::build_part(
            "Деталь",
            vec![FeatureKind::Box {
                size: [20.0, 20.0, 20.0],
                at: [0.0, 0.0, 0.0],
                mode: Mode::Add,
            }],
        );
        self.load_part_with(part)?;
        self.part_path = None;
        self.saved_source = None;
        self.path_input = "part.json".to_string();
        self.save_path = "part.json".to_string();
        self.step_path = "part.step".to_string();
        self.stl_path = "part.stl".to_string();
        self.threemf_path = "part.3mf".to_string();
        self.slice_output = "part.gcode".to_string();
        self.editor.selected = None;
        self.sync_editor_selection();
        self.mark_changed();
        self.status = Status::Ok(self.report_summary("Новая деталь"));
        Ok(())
    }

    /// Открывает встроенный пример из `examples/parts/<name>.json`
    /// (в текущем каталоге или рядом с бинарём). При несохранённых правках
    /// запрос откладывается до подтверждения (см. [`QcApp::request_open_example`]).
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если имя не из [`EXAMPLE_PARTS`] или
    /// файл примера не найден; иначе — ошибки загрузки файла.
    pub fn open_example(&mut self, name: &str) -> Result<(), CadError> {
        self.request_open_example(name)
    }

    /// Обрабатывает файлы, перетащенные в окно: первый `.json` открывается
    /// как деталь, иначе статус получает понятную ошибку.
    pub fn handle_dropped_paths(&mut self, paths: &[PathBuf]) {
        let mut json_path = None;
        for path in paths {
            let is_json = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
            if is_json {
                json_path = Some(path.clone());
                break;
            }
        }
        match json_path {
            Some(path) => {
                let _ = self.request_open(&path);
            }
            None => {
                let shown = paths
                    .first()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "(без пути)".to_string());
                self.status = Status::Error(format!(
                    "нельзя открыть «{shown}»: перетащите файл .json с деталью"
                ));
            }
        }
    }

    // ---- undo/redo ----

    /// Можно ли отменить последнее действие.
    pub fn can_undo(&self) -> bool {
        self.undo_stack.can_undo()
    }

    /// Можно ли повторить отменённое действие.
    pub fn can_redo(&self) -> bool {
        self.undo_stack.can_redo()
    }

    /// Глубина стека отмены (число доступных шагов).
    pub fn undo_count(&self) -> usize {
        self.undo_stack.undo_len()
    }

    /// Глубина стека повтора (число доступных шагов).
    pub fn redo_count(&self) -> usize {
        self.undo_stack.redo_len()
    }

    /// Отменяет последнее изменение (деталь, выбранная фича и камера).
    /// Возвращает `false`, если отменять нечего.
    pub fn undo(&mut self) -> bool {
        let Some(current) = self.snapshot("") else {
            return false;
        };
        let Some(target) = self.undo_stack.pop_undo(current) else {
            return false;
        };
        let label = target.label.clone();
        self.restore_snapshot(target, "Отменено", &label);
        true
    }

    /// Повторяет последнее отменённое изменение. Возвращает `false`, если
    /// повторять нечего.
    pub fn redo(&mut self) -> bool {
        let Some(current) = self.snapshot("") else {
            return false;
        };
        let Some(target) = self.undo_stack.pop_redo(current) else {
            return false;
        };
        let label = target.label.clone();
        self.restore_snapshot(target, "Повторено", &label);
        true
    }

    /// Восстанавливает снимок, пересобирая тело и сетку.
    fn restore_snapshot(&mut self, snapshot: Snapshot, verb: &str, label: &str) {
        let report = snapshot.part.evaluate_report();
        self.part = Some(snapshot.part);
        self.editor.selected = snapshot.selected;
        self.camera = snapshot.camera;
        if let Err(err) = self.apply_report(report) {
            self.status = Status::Error(err.to_string());
            return;
        }
        self.dirty = true;
        self.mark_changed();
        if self.failed_at.is_some() {
            self.refresh_commit_status();
        } else {
            self.status = Status::Ok(format!("{verb}: {label}"));
        }
    }

    /// Проверка перед печатью (аналог `qc check-print`): манифолд, объём и
    /// габарит относительно стола 250×210×210 мм. Результат показывается в
    /// окне и дублируется строкой статуса.
    fn run_check_print(&mut self) {
        let Some(name) = self.part.as_ref().map(|part| part.name.clone()) else {
            self.status = Status::Error("нет загруженной детали для проверки".to_string());
            return;
        };
        let tolerance = self
            .stats
            .map_or(DEFAULT_TESSELLATION, |stats| stats.tolerance);
        let outcome: Result<(String, String), (String, String)> = match self.require_solid() {
            Ok(solid) => match io::tessellate_mesh(solid, tolerance) {
                Ok(mesh) => {
                    let report = crate::check::check_mesh(
                        &mesh.positions,
                        &mesh.indices,
                        Some(solid.volume()),
                    );
                    let mut errors = report.problems();
                    let (min, max) = if mesh.positions.is_empty() {
                        ([0.0; 3], [0.0; 3])
                    } else {
                        crate::check::mesh_bounds(&mesh.positions)
                    };
                    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
                    if size[0] > CHECK_BED_MM[0] + 1e-6
                        || size[1] > CHECK_BED_MM[1] + 1e-6
                        || size[2] > CHECK_BED_MM[2] + 1e-6
                    {
                        errors.push(format!(
                            "не помещается в стол {}×{}×{} мм: габарит {:.1}×{:.1}×{:.1} мм",
                            CHECK_BED_MM[0],
                            CHECK_BED_MM[1],
                            CHECK_BED_MM[2],
                            size[0],
                            size[1],
                            size[2]
                        ));
                    }
                    let mut text = format!(
                        "{name}\nСетка: {} треугольников, {} вершин\nОбъём: {:.3} мм³ (расхождение с B-rep {:.2} %)\nМанифолд: {}\nГабарит: {:.1}×{:.1}×{:.1} мм",
                        report.triangles,
                        report.vertices,
                        report.mesh_volume_mm3,
                        report.volume_error_percent.unwrap_or(0.0),
                        if report.ok { "да" } else { "нет" },
                        size[0],
                        size[1],
                        size[2]
                    );
                    if errors.is_empty() {
                        text.push_str("\n\nВердикт: OK — можно печатать.");
                        Ok((
                            format!(
                                "Проверка перед печатью: OK — {} треугольников",
                                report.triangles
                            ),
                            text,
                        ))
                    } else {
                        text.push_str("\n\nВердикт: FAIL\n");
                        for error in &errors {
                            text.push_str(&format!("• {error}\n"));
                        }
                        Err((
                            format!("Проверка перед печатью: FAIL — {}", errors[0]),
                            text,
                        ))
                    }
                }
                Err(err) => {
                    let line = format!("Проверка перед печатью: ошибка тесселяции — {err}");
                    Err((line.clone(), format!("{name}\n{line}")))
                }
            },
            Err(err) => {
                let line = format!("Проверка перед печатью: {err}");
                Err((line.clone(), format!("{name}\n{line}")))
            }
        };
        match outcome {
            Ok((summary, text)) => {
                self.status = Status::Ok(summary);
                self.check_report = text;
            }
            Err((summary, text)) => {
                self.status = Status::Error(summary);
                self.check_report = text;
            }
        }
        self.dialog = Dialog::CheckPrint;
    }

    /// Разрешает нажатые горячие клавиши кадра в одно действие.
    fn shortcut_action(&self, ctx: &egui::Context) -> PanelAction {
        let Some(shortcut) = self.poll_shortcut(ctx) else {
            return PanelAction::None;
        };
        if self.part.is_none()
            && !matches!(shortcut, Shortcut::Open | Shortcut::Help | Shortcut::Quit)
        {
            return PanelAction::None;
        }
        match shortcut {
            Shortcut::Open => PanelAction::OpenDialog,
            Shortcut::Save => PanelAction::Save,
            Shortcut::ExportStep => PanelAction::ExportStep,
            Shortcut::Undo => PanelAction::Undo,
            Shortcut::Redo => PanelAction::Redo,
            Shortcut::Fit => PanelAction::ResetCamera,
            Shortcut::Delete => PanelAction::DeleteSelected,
            Shortcut::Reload => PanelAction::Reload,
            Shortcut::Help => PanelAction::HotkeysDialog,
            Shortcut::Quit => PanelAction::Quit,
        }
    }

    /// Читает состояние клавиатуры кадра и возвращает горячую клавишу, если
    /// фокус не в текстовом поле.
    fn poll_shortcut(&self, ctx: &egui::Context) -> Option<Shortcut> {
        let wants_keyboard_input = ctx.egui_wants_keyboard_input();
        let modifiers = ctx.input(|input| input.modifiers);
        if modifiers.alt {
            return None;
        }
        let ctrl = modifiers.ctrl || modifiers.command;
        let shift = modifiers.shift;
        let keys = [
            (egui::Key::F, "F"),
            (egui::Key::F1, "F1"),
            (egui::Key::F5, "F5"),
            (egui::Key::Delete, "Delete"),
            (egui::Key::S, "S"),
            (egui::Key::O, "O"),
            (egui::Key::E, "E"),
            (egui::Key::Z, "Z"),
            (egui::Key::Y, "Y"),
            (egui::Key::Q, "Q"),
        ];
        for (key, name) in keys {
            if ctx.input(|input| input.key_pressed(key))
                && let Some(shortcut) = resolve_shortcut(name, ctrl, shift, wants_keyboard_input)
            {
                return Some(shortcut);
            }
        }
        None
    }

    /// Открывает палитру команд по одиночному нажатию `S` (без модификаторов),
    /// если фокус не в текстовом поле и не открыт модальный диалог.
    fn poll_palette_open(&mut self, ctx: &egui::Context) {
        if self.palette_open || self.sketch.is_some() || self.dialog != Dialog::None {
            return;
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let modifiers = ctx.input(|input| input.modifiers);
        if modifiers.ctrl || modifiers.command || modifiers.alt || modifiers.shift {
            return;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::S)) {
            self.palette_open = true;
            self.palette_query.clear();
            self.palette_selected = 0;
            self.palette_focus = true;
        }
    }

    /// Модальное окно палитры команд: поле фильтра с автофокусом, список
    /// команд, ↑/↓ — выбор, Enter — выполнить, Esc — закрыть.
    fn palette_ui(&mut self, ctx: &egui::Context) -> PanelAction {
        if !self.palette_open {
            return PanelAction::None;
        }
        let mut action = PanelAction::None;
        let mut close = false;
        let mut chosen: Option<PaletteCommand> = None;

        egui::Window::new("Палитра команд")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(460.0);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.palette_query)
                        .desired_width(440.0)
                        .hint_text("Команда… (например: skr, отвер, экспорт)"),
                );
                if self.palette_focus {
                    response.request_focus();
                    self.palette_focus = false;
                }
                if response.changed() {
                    self.palette_selected = 0;
                }
                let results = palette_filter(&self.palette_query);
                if results.is_empty() {
                    self.palette_selected = 0;
                } else if self.palette_selected >= results.len() {
                    self.palette_selected = results.len() - 1;
                }
                let up = ui.input(|input| input.key_pressed(egui::Key::ArrowUp));
                let down = ui.input(|input| input.key_pressed(egui::Key::ArrowDown));
                let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
                if !results.is_empty() {
                    if up {
                        self.palette_selected = if self.palette_selected == 0 {
                            results.len() - 1
                        } else {
                            self.palette_selected - 1
                        };
                    }
                    if down {
                        self.palette_selected = (self.palette_selected + 1) % results.len();
                    }
                }
                if escape {
                    close = true;
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("qc-palette-list")
                    .max_height(320.0)
                    .show(ui, |ui| {
                        if results.is_empty() {
                            ui.weak("Ничего не найдено");
                        }
                        for (index, command) in results.iter().enumerate() {
                            let selected = index == self.palette_selected;
                            let response = ui
                                .selectable_label(selected, command.label())
                                .on_hover_text(command.keywords());
                            if response.clicked() {
                                chosen = Some(*command);
                            }
                        }
                    });
                if enter && !results.is_empty() {
                    chosen = Some(results[self.palette_selected]);
                }
            });

        if let Some(command) = chosen {
            close = true;
            action = Self::palette_panel_action(command);
        }
        if close {
            self.palette_open = false;
            self.palette_focus = false;
            self.palette_query.clear();
            self.palette_selected = 0;
        }
        action
    }

    /// Переводит команду палитры в существующее действие GUI.
    fn palette_panel_action(command: PaletteCommand) -> PanelAction {
        match command {
            PaletteCommand::NewPart => PanelAction::NewPart,
            PaletteCommand::Open => PanelAction::OpenDialog,
            PaletteCommand::Save => PanelAction::Save,
            PaletteCommand::ExportStep => PanelAction::ExportStepDialog,
            PaletteCommand::ExportStl => PanelAction::ExportStlDialog,
            PaletteCommand::Export3mf => PanelAction::Export3mfDialog,
            PaletteCommand::Slice => PanelAction::Slice,
            PaletteCommand::Sketch => PanelAction::StartSketch,
            PaletteCommand::HoleWizard => PanelAction::HoleWizardDialog,
            PaletteCommand::FilletAll => PanelAction::AddFilletAll,
            PaletteCommand::ChamferAll => PanelAction::AddChamferAll,
            PaletteCommand::Undo => PanelAction::Undo,
            PaletteCommand::Redo => PanelAction::Redo,
            PaletteCommand::Fit => PanelAction::ResetCamera,
            PaletteCommand::ImportStep => PanelAction::ImportStepDialog,
            PaletteCommand::OpenExample(name) => PanelAction::OpenExample(name),
            PaletteCommand::About => PanelAction::AboutDialog,
        }
    }

    /// Открывает нативное окно eframe (wgpu-бэкенд).
    ///
    /// На headless-сервере без X11/Wayland окно не откроется — это ожидаемо:
    /// сборка и тесты проверяются без запуска окна.
    pub fn run(initial: Option<PathBuf>) -> eframe::Result<()> {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title(WINDOW_TITLE)
                .with_inner_size([1280.0, 800.0])
                .with_min_inner_size([640.0, 400.0]),
            renderer: eframe::Renderer::Wgpu,
            ..Default::default()
        };
        eframe::run_native(
            WINDOW_TITLE,
            options,
            Box::new(move |_cc| Ok(Box::new(QcApp::new(initial)) as Box<dyn eframe::App>)),
        )
    }

    // ---- доступы для тестов и внешнего кода ----

    /// Загруженная деталь, если есть.
    pub fn part(&self) -> Option<&Part> {
        self.part.as_ref()
    }

    /// Загруженное тело, если есть.
    pub fn solid(&self) -> Option<&Solid> {
        self.last_report
            .as_ref()
            .and_then(|report| report.solid.as_ref())
    }

    /// Построенная вьюпорт-сетка, если есть.
    pub fn mesh(&self) -> Option<&MeshData> {
        self.mesh.as_ref()
    }

    /// Статус последней операции.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Длительность последнего отрисованного кадра.
    pub fn last_frame(&self) -> Option<Duration> {
        self.last_frame
    }

    /// Объём текущего тела, мм³ (если деталь загружена и построена).
    pub fn volume(&self) -> Option<f64> {
        self.stats.map(|stats| stats.volume)
    }

    /// Размер габаритного ящика `(dx, dy, dz)`, мм.
    pub fn bbox_mm(&self) -> Option<(f64, f64, f64)> {
        self.stats.map(|stats| stats.size_mm())
    }

    /// Число граней B-rep текущего тела.
    pub fn face_count(&self) -> Option<usize> {
        self.stats.map(|stats| stats.faces)
    }

    /// Индекс фичи, выбранной в редакторе.
    pub fn selected_feature(&self) -> Option<usize> {
        self.editor.selected
    }

    /// Текущая камера вьюпорта.
    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    /// Показан ли стартовый экран (деталь ещё не открыта и эскиз не активен).
    pub fn is_start_screen(&self) -> bool {
        self.part.is_none() && self.sketch.is_none()
    }

    /// Описание wgpu-адаптера вьюпорта (если рендерер уже создан).
    pub fn adapter_info(&self) -> Option<&str> {
        self.renderer
            .as_ref()
            .map(|renderer| renderer.adapter_info())
    }

    /// Показан ли баннер о найденном автосохранении.
    pub fn has_restore_banner(&self) -> bool {
        self.pending_restore.is_some()
    }

    /// Полный UI-проход без нативного окна (headless): два кадра egui на
    /// контексте 1024×768. Используется тестами; паниковать не должен даже
    /// без wgpu-адаптера.
    pub fn ui_pass(&mut self) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1024.0, 768.0),
            )),
            ..Default::default()
        };
        // Два прохода: первый строит виджеты и запускает рендер, второй
        // рисует уже готовую текстуру.
        for _ in 0..2 {
            let mut output = ctx.run_ui(input.clone(), |ui| self.draw(ui));
            // В тесте нет GPU-интеграции, которая забирает текстуры: без
            // clear() epaint паникует при drop с «unapplied deltas».
            output.textures_delta.clear();
        }
    }

    // ---- UI ----

    /// Строит всё окно: меню, тулбар, статус-бар, панель слева, вьюпорт или
    /// стартовый экран по центру и диалоговые окна.
    fn draw(&mut self, ui: &mut egui::Ui) {
        let mut action = PanelAction::None;
        self.sync_window_title(ui.ctx());
        self.handle_close_request(ui.ctx());
        self.poll_slice();
        self.poll_autosave();

        // Пока не принято решение о несохранённых правках, показываем только
        // диалог: остальные действия не выполняются.
        if self.pending_unsaved.is_some() {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.weak("Ожидает подтверждения несохранённых изменений…");
                });
            });
            if let Some(decision) = self.unsaved_dialog_ui(ui.ctx()) {
                let _ = self.confirm_unsaved(decision);
            }
            if self.pending_unsaved.is_none() {
                ui.ctx().request_repaint();
            } else if self.change_seq != self.autosaved_seq {
                ui.ctx().request_repaint_after(Duration::from_secs(1));
            }
            self.flush_close(ui.ctx());
            return;
        }
        self.poll_palette_open(ui.ctx());
        if self.part.is_some() && self.change_seq != self.autosaved_seq {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }

        // Drag&drop: перетащенные файлы открываются как деталь.
        let dropped: Vec<PathBuf> = ui.ctx().input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .filter(|path| !path.as_os_str().is_empty())
                .collect()
        });
        if self.sketch.is_none() && !dropped.is_empty() {
            self.handle_dropped_paths(&dropped);
        }

        egui::Panel::top("qc-top-menu").show(ui, |ui| {
            let top_action = self.main_menu(ui);
            if top_action != PanelAction::None {
                action = top_action;
            }
        });

        if let (Some(modified), Some(target)) = (
            self.pending_restore.as_ref().map(|banner| banner.modified),
            self.pending_restore
                .as_ref()
                .map(|banner| banner.target_path.clone()),
        ) {
            let where_text = target
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "несохранённая деталь".to_string());
            let text = format!(
                "⚠ Найдено автосохранение от {} ({where_text})",
                format_autosave_time(modified)
            );
            let mut banner_action = PanelAction::None;
            egui::Panel::top("qc-autosave-banner").show(ui, |ui| {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(122, 82, 18))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                egui::Color32::from_rgb(255, 236, 179),
                                egui::RichText::new(text).strong(),
                            );
                            if ui.add_enabled(!self.has_unsaved_changes(), egui::Button::new("Восстановить"))
                                .on_disabled_hover_text("Есть новые правки. Сохраните копию и заново откройте исходный файл.")
                                .clicked() {
                                banner_action = PanelAction::RestoreAutosave;
                            }
                            if ui.button("Удалить").clicked() {
                                banner_action = PanelAction::DiscardAutosave;
                            }
                        });
                    });
            });
            if banner_action != PanelAction::None {
                action = banner_action;
            }
        }

        egui::Panel::top("qc-toolbar").show(ui, |ui| {
            let toolbar_action = self.toolbar(ui);
            if toolbar_action != PanelAction::None {
                action = toolbar_action;
            }
        });

        egui::Panel::bottom("qc-status-bar").show(ui, |ui| self.status_bar(ui));

        if self.sketch.is_some() {
            egui::Panel::left("qc-side-panel")
                .resizable(true)
                .default_size(330.0)
                .show(ui, |ui| {
                    let side_action = self.sketch_side_panel(ui);
                    if side_action != PanelAction::None {
                        action = side_action;
                    }
                });
        } else if self.part.is_some() {
            egui::Panel::left("qc-side-panel")
                .resizable(true)
                .default_size(330.0)
                .show(ui, |ui| {
                    let side_action = self.side_panel(ui);
                    if side_action != PanelAction::None {
                        action = side_action;
                    }
                });
        }
        egui::CentralPanel::default().show(ui, |ui| {
            let central_action = if self.sketch.is_some() {
                self.sketch_canvas(ui)
            } else {
                self.viewport_panel(ui)
            };
            if central_action != PanelAction::None {
                action = central_action;
            }
        });

        let dialog_action = self.dialog_ui(ui.ctx());
        if dialog_action != PanelAction::None {
            action = dialog_action;
        }
        let palette_action = self.palette_ui(ui.ctx());
        if palette_action != PanelAction::None {
            action = palette_action;
        }
        let shortcut_action = if self.sketch.is_none() && !self.palette_open {
            self.shortcut_action(ui.ctx())
        } else {
            PanelAction::None
        };
        if shortcut_action != PanelAction::None {
            action = shortcut_action;
        }

        // Действия выполняются после отрисовки, чтобы не держать заём на self
        // внутри виджетов. Статус нового действия виден со следующего кадра.
        self.run_action(action, ui.ctx());
        if self.pending_unsaved.is_some() {
            ui.ctx().request_repaint();
        }
        self.flush_close(ui.ctx());
        if self.slice_rx.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Главное меню: Файл/Правка/Вид/Печать/Справка и FPS справа.
    fn main_menu(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        let has_part = self.part.is_some();
        let can_export = self.failed_at.is_none() && self.solid().is_some();
        let can_slice = has_part
            && can_export
            && self.slice_rx.is_none()
            && !self.slice_output.trim().is_empty();
        let can_view = self.stats.is_some() || self.plate_mesh.is_some();
        let can_delete = self.editor.selected.is_some();

        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Файл", |ui| {
                ui.set_min_width(260.0);
                if ui.button("Открыть…  Ctrl+O").clicked() {
                    action = PanelAction::OpenDialog;
                    ui.close();
                }
                if ui.button("Новая деталь").clicked() {
                    action = PanelAction::NewPart;
                    ui.close();
                }
                if ui.button("Шаблоны… (печать)").clicked() {
                    action = PanelAction::TemplatesDialog;
                    ui.close();
                }
                ui.menu_button("Недавние", |ui| {
                    ui.set_min_width(320.0);
                    let recent = self.recent.existing();
                    if recent.is_empty() {
                        ui.weak("Нет недавних файлов");
                    }
                    for (index, path) in recent.iter().enumerate() {
                        let label = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(|name| name.to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        if ui
                            .button(label)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            action = PanelAction::OpenRecent(index);
                            ui.close();
                        }
                    }
                });
                if ui
                    .add_enabled(has_part, egui::Button::new("Сохранить  Ctrl+S"))
                    .clicked()
                {
                    action = PanelAction::Save;
                    ui.close();
                }
                if ui
                    .add_enabled(has_part, egui::Button::new("Сохранить как…"))
                    .clicked()
                {
                    action = PanelAction::SaveAsDialog;
                    ui.close();
                }
                if ui
                    .add_enabled(has_part, egui::Button::new("Перечитать с диска  F5"))
                    .clicked()
                {
                    action = PanelAction::Reload;
                    ui.close();
                }
                if ui.button("Импорт STEP…").clicked() {
                    action = PanelAction::ImportStepDialog;
                    ui.close();
                }
                ui.separator();
                if ui.button("Новый эскиз…  (2D → выдавливание)").clicked()
                {
                    action = PanelAction::StartSketch;
                    ui.close();
                }
                if ui
                    .add_enabled(
                        has_part && self.sketch.is_none(),
                        egui::Button::new("Отверстие…  (мастер крепежа)"),
                    )
                    .clicked()
                {
                    action = PanelAction::HoleWizardDialog;
                    ui.close();
                }
                ui.separator();
                ui.menu_button("Экспорт", |ui| {
                    if ui
                        .add_enabled(can_export, egui::Button::new("STEP…  Ctrl+E"))
                        .clicked()
                    {
                        action = PanelAction::ExportStepDialog;
                        ui.close();
                    }
                    if ui
                        .add_enabled(can_export, egui::Button::new("STL…"))
                        .clicked()
                    {
                        action = PanelAction::ExportStlDialog;
                        ui.close();
                    }
                    if ui
                        .add_enabled(can_export, egui::Button::new("3MF…"))
                        .clicked()
                    {
                        action = PanelAction::Export3mfDialog;
                        ui.close();
                    }
                });
                ui.separator();
                if ui
                    .add_enabled(can_slice, egui::Button::new("Нарезать в G-code…"))
                    .clicked()
                {
                    action = PanelAction::Slice;
                    ui.close();
                }
                ui.separator();
                if ui.button("Выход  Ctrl+Q").clicked() {
                    action = PanelAction::Quit;
                    ui.close();
                }
            });

            ui.menu_button("Правка", |ui| {
                ui.set_min_width(260.0);
                let undo_text = match self.undo_stack.undo_label() {
                    Some(label) => format!("Отменить: {label}  Ctrl+Z"),
                    None => "Отменить  Ctrl+Z".to_string(),
                };
                if ui
                    .add_enabled(self.undo_stack.can_undo(), egui::Button::new(undo_text))
                    .clicked()
                {
                    action = PanelAction::Undo;
                    ui.close();
                }
                let redo_text = match self.undo_stack.redo_label() {
                    Some(label) => format!("Повторить: {label}  Ctrl+Y"),
                    None => "Повторить  Ctrl+Y".to_string(),
                };
                if ui
                    .add_enabled(self.undo_stack.can_redo(), egui::Button::new(redo_text))
                    .clicked()
                {
                    action = PanelAction::Redo;
                    ui.close();
                }
                ui.separator();
                if ui
                    .add_enabled(
                        can_delete,
                        egui::Button::new("Удалить выбранную фичу  Delete"),
                    )
                    .clicked()
                {
                    action = PanelAction::DeleteSelected;
                    ui.close();
                }
                ui.separator();
                if ui
                    .add_enabled(has_part, egui::Button::new("Параметры…"))
                    .clicked()
                {
                    action = PanelAction::ParamsDialog;
                    ui.close();
                }
            });

            ui.menu_button("Вид", |ui| {
                for view in [
                    ViewPreset::Iso,
                    ViewPreset::Front,
                    ViewPreset::Top,
                    ViewPreset::Right,
                ] {
                    if ui
                        .add_enabled(can_view, egui::Button::new(view.label()))
                        .clicked()
                    {
                        action = PanelAction::SetView(view);
                        ui.close();
                    }
                }
                ui.separator();
                if ui
                    .add_enabled(can_view, egui::Button::new("Вписать  F"))
                    .clicked()
                {
                    action = PanelAction::ResetCamera;
                    ui.close();
                }
                ui.separator();
                self.section_controls(ui);
            });

            ui.menu_button("Печать", |ui| {
                if ui
                    .add_enabled(can_slice, egui::Button::new("Нарезать… (OrcaSlicer)"))
                    .clicked()
                {
                    action = PanelAction::Slice;
                    ui.close();
                }
                if ui
                    .add_enabled(
                        can_export,
                        egui::Button::new("Проверка перед печатью (check-print)"),
                    )
                    .clicked()
                {
                    action = PanelAction::CheckPrint;
                    ui.close();
                }
                ui.separator();
                if ui.button("Плита… (несколько деталей на столе)").clicked()
                {
                    action = PanelAction::PlateDialog;
                    ui.close();
                }
            });

            ui.menu_button("Справка", |ui| {
                if ui.button("Горячие клавиши  F1").clicked() {
                    action = PanelAction::HotkeysDialog;
                    ui.close();
                }
                if ui.button("О программе").clicked() {
                    action = PanelAction::AboutDialog;
                    ui.close();
                }
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let dt = ui.ctx().input(|input| input.stable_dt);
                if dt.is_finite() && dt > 0.0 {
                    ui.weak(format!(
                        "FPS: {:.0} · кадр UI: {:.1} мс",
                        1.0 / dt,
                        dt * 1000.0
                    ));
                }
            });
        });

        action
    }

    /// Тулбар под меню: Открыть/Сохранить/Экспорт/Нарезать, Undo/Redo и
    /// «Вписать»; недоступные действия задизейблены.
    fn toolbar(&self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        let has_part = self.part.is_some();
        let can_export = self.failed_at.is_none() && self.solid().is_some();
        let can_slice = has_part
            && can_export
            && self.slice_rx.is_none()
            && !self.slice_output.trim().is_empty();
        let can_view = self.stats.is_some() || self.plate_mesh.is_some();

        ui.horizontal(|ui| {
            if ui
                .button("Открыть")
                .on_hover_text("Открыть part.json (Ctrl+O)")
                .clicked()
            {
                action = PanelAction::OpenDialog;
            }
            if ui
                .add_enabled(has_part, egui::Button::new("Сохранить"))
                .on_hover_text("Сохранить part.json (Ctrl+S)")
                .clicked()
            {
                action = PanelAction::Save;
            }
            ui.menu_button("Экспорт", |ui| {
                if ui
                    .add_enabled(can_export, egui::Button::new("STEP…"))
                    .clicked()
                {
                    action = PanelAction::ExportStepDialog;
                    ui.close();
                }
                if ui
                    .add_enabled(can_export, egui::Button::new("STL…"))
                    .clicked()
                {
                    action = PanelAction::ExportStlDialog;
                    ui.close();
                }
                if ui
                    .add_enabled(can_export, egui::Button::new("3MF…"))
                    .clicked()
                {
                    action = PanelAction::Export3mfDialog;
                    ui.close();
                }
            });
            if ui
                .add_enabled(can_slice, egui::Button::new("Нарезать"))
                .on_hover_text("Нарезать в G-code (OrcaSlicer)")
                .clicked()
            {
                action = PanelAction::Slice;
            }
            ui.separator();
            if ui
                .add_enabled(self.sketch.is_none(), egui::Button::new("✎ Эскиз"))
                .on_hover_text("2D-эскиз: контур → выдавливание")
                .clicked()
            {
                action = PanelAction::StartSketch;
            }
            if ui
                .add_enabled(
                    has_part && self.sketch.is_none(),
                    egui::Button::new("Отверстие…"),
                )
                .on_hover_text("Мастер отверстий под стандартный крепёж (M2–M10)")
                .clicked()
            {
                action = PanelAction::HoleWizardDialog;
            }
            if ui
                .button("Плита…")
                .on_hover_text("Несколько деталей на столе: автораскладка и экспорт 3MF")
                .clicked()
            {
                action = PanelAction::PlateDialog;
            }
            ui.separator();
            let undo_hover = self
                .undo_stack
                .undo_label()
                .map(|label| format!("Отменить: {label} (Ctrl+Z)"))
                .unwrap_or_else(|| "Отменить (Ctrl+Z)".to_string());
            if ui
                .add_enabled(self.undo_stack.can_undo(), egui::Button::new("↶ Отменить"))
                .on_hover_text(undo_hover)
                .clicked()
            {
                action = PanelAction::Undo;
            }
            let redo_hover = self
                .undo_stack
                .redo_label()
                .map(|label| format!("Повторить: {label} (Ctrl+Y)"))
                .unwrap_or_else(|| "Повторить (Ctrl+Y)".to_string());
            if ui
                .add_enabled(self.undo_stack.can_redo(), egui::Button::new("↷ Повторить"))
                .on_hover_text(redo_hover)
                .clicked()
            {
                action = PanelAction::Redo;
            }
            ui.separator();
            if ui
                .add_enabled(can_view, egui::Button::new("Вписать"))
                .on_hover_text("Вписать деталь в кадр (F)")
                .clicked()
            {
                action = PanelAction::ResetCamera;
            }
        });

        action
    }

    /// Статус-бар внизу: имя детали, число фич, объём/габарит, выбранная
    /// фича, статус последнего действия и счётчик undo/redo.
    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            match &self.part {
                Some(part) => {
                    ui.label(
                        egui::RichText::new(format!("{} · фич {}", part.name, part.features.len()))
                            .strong(),
                    );
                    if self.has_unsaved_changes() {
                        ui.colored_label(egui::Color32::from_rgb(255, 190, 70), "* (не сохранено)");
                    }
                }
                None => {
                    ui.weak("Деталь не загружена");
                }
            }
            ui.separator();
            if let Some(stats) = self.stats {
                let (dx, dy, dz) = stats.size_mm();
                ui.label(format!("Объём {:.2} мм³", stats.volume));
                ui.separator();
                ui.label(format!("Габарит {:.1}×{:.1}×{:.1} мм", dx, dy, dz));
                ui.separator();
                ui.label(format!("Граней {}", stats.faces));
            } else {
                ui.weak("Объём —");
                ui.separator();
                ui.weak("Габарит —");
            }
            ui.separator();
            let selected = self
                .editor
                .selected
                .and_then(|index| {
                    self.part
                        .as_ref()
                        .and_then(|part| part.features.get(index))
                        .map(|feature| format!("{} {}", index + 1, feature.display_name()))
                })
                .unwrap_or_else(|| "—".to_string());
            ui.label(format!("Выбрано: {selected}"));
        });
        ui.horizontal(|ui| {
            match &self.status {
                Status::Empty => {
                    ui.weak("Готово к загрузке.");
                }
                Status::Ok(message) => {
                    ui.colored_label(egui::Color32::from_rgb(90, 200, 120), message);
                }
                Status::Error(message) => {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 110, 100),
                        format!("Ошибка: {message}"),
                    );
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(format!(
                    "Отмены: {}/{} · повторы: {}",
                    self.undo_stack.undo_len(),
                    self.undo_stack.limit(),
                    self.undo_stack.redo_len()
                ));
                if let Some(frame) = self.last_frame {
                    ui.separator();
                    ui.weak(format!("кадр {} мс", frame.as_millis()));
                }
                if let Some(info) = self.adapter_info() {
                    ui.separator();
                    ui.weak(info);
                }
            });
        });
    }

    /// Центральный стартовый экран, пока деталь не открыта: заголовок,
    /// «Новая деталь», «Открыть…», «Шаблоны…» и список встроенных примеров.
    fn start_screen(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        ui.vertical_centered(|ui| {
            ui.add_space(28.0);
            ui.heading(egui::RichText::new("Qubite CAD").size(38.0));
            ui.label("Параметрический CAD для Linux — откройте деталь или начните новую");
            ui.add_space(18.0);
            if ui
                .add_sized([240.0, 34.0], egui::Button::new("Новая деталь"))
                .clicked()
            {
                action = PanelAction::NewPart;
            }
            ui.add_space(8.0);
            if ui
                .add_sized(
                    [240.0, 34.0],
                    egui::Button::new("✎ Эскиз (2D → выдавливание)"),
                )
                .clicked()
            {
                action = PanelAction::StartSketch;
            }
            ui.add_space(8.0);
            if ui
                .add_sized([240.0, 34.0], egui::Button::new("Открыть…"))
                .clicked()
            {
                action = PanelAction::OpenDialog;
            }
            ui.add_space(8.0);
            if ui
                .add_sized(
                    [240.0, 34.0],
                    egui::Button::new("Плита… (несколько деталей)"),
                )
                .clicked()
            {
                action = PanelAction::PlateDialog;
            }
            ui.add_space(8.0);
            if ui
                .add_sized(
                    [240.0, 34.0],
                    egui::Button::new("Шаблоны… (печать)"),
                )
                .on_hover_text("Каталог печатных шаблонов: задайте параметры и создайте деталь или отправьте части на плиту")
                .clicked()
            {
                action = PanelAction::TemplatesDialog;
            }
            ui.add_space(16.0);
            ui.separator();
            ui.label(egui::RichText::new("Встроенные примеры").strong());
            ui.add_space(6.0);
            egui::Grid::new("qc-start-examples")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    for (position, name) in EXAMPLE_PARTS.iter().enumerate() {
                        if ui
                            .add_sized([180.0, 28.0], egui::Button::new(*name))
                            .clicked()
                        {
                            action = PanelAction::OpenExample(name);
                        }
                        if position % 2 == 1 {
                            ui.end_row();
                        }
                    }
                    if !EXAMPLE_PARTS.len().is_multiple_of(2) {
                        ui.end_row();
                    }
                });
            let recent = self.recent.existing();
            if !recent.is_empty() {
                ui.add_space(16.0);
                ui.separator();
                ui.label(egui::RichText::new("Недавние файлы").strong());
                ui.add_space(6.0);
                for (index, path) in recent.iter().enumerate() {
                    let label = path.display().to_string();
                    if ui
                        .add_sized([360.0, 28.0], egui::Button::new(label))
                        .clicked()
                    {
                        action = PanelAction::OpenRecent(index);
                    }
                }
            }
        });
        action
    }

    /// Диалоговые и информационные окна (`Открыть`, `Сохранить как`,
    /// экспорт, горячие клавиши, «О программе», проверка перед печатью).
    fn dialog_ui(&mut self, ctx: &egui::Context) -> PanelAction {
        let dialog = self.dialog;
        if dialog == Dialog::None {
            return PanelAction::None;
        }
        let mut action = PanelAction::None;
        let mut close = false;
        let window = |title: &str| {
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        };

        match dialog {
            Dialog::None => {}
            Dialog::Open => {
                window("Открыть part.json").show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.label("Путь к файлу детали:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.path_input)
                            .desired_width(400.0)
                            .hint_text("examples/parts/cube.json"),
                    );
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Открыть").clicked() || enter {
                            action = PanelAction::Load;
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::SaveAs => {
                window("Сохранить как").show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.label("Путь для сохранения part.json:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_as_draft)
                            .desired_width(400.0)
                            .hint_text("part.json"),
                    );
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Сохранить").clicked() || enter {
                            action = PanelAction::SaveAs;
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::ExportStep => {
                window("Экспорт STEP").show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.label("Путь для файла STEP:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.step_path)
                            .desired_width(400.0)
                            .hint_text("part.step"),
                    );
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Экспортировать").clicked() || enter {
                            action = PanelAction::ExportStep;
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::ExportStl => {
                window("Экспорт STL").show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.label("Путь для файла STL:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.stl_path)
                            .desired_width(400.0)
                            .hint_text("part.stl"),
                    );
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Экспортировать").clicked() || enter {
                            action = PanelAction::ExportStl;
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::Export3mf => {
                window("Экспорт 3MF").show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.label("Путь для файла 3MF:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.threemf_path)
                            .desired_width(400.0)
                            .hint_text("part.3mf"),
                    );
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Экспортировать").clicked() || enter {
                            action = PanelAction::Export3mf;
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::Hotkeys => {
                window("Горячие клавиши").show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    for line in [
                        "F — вписать деталь в кадр",
                        "S — палитра команд",
                        "Ctrl+O — открыть part.json",
                        "Ctrl+S — сохранить",
                        "Ctrl+Z — отменить",
                        "Ctrl+Y / Ctrl+Shift+Z — повторить",
                        "Ctrl+E — экспорт STEP",
                        "Delete — удалить выбранную фичу",
                        "F5 — перечитать файл с диска",
                        "F1 — горячие клавиши",
                        "Ctrl+Q — выход",
                        "Esc — закрыть окно",
                    ] {
                        ui.monospace(line);
                    }
                    ui.add_space(8.0);
                    if ui.button("Закрыть").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::About => {
                window("О программе").show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    ui.heading("Qubite CAD");
                    ui.label(format!("Версия {}", env!("CARGO_PKG_VERSION")));
                    ui.label("Параметрический CAD для Linux");
                    ui.label("Лицензия: MIT");
                    ui.separator();
                    ui.label("Ядро: cadrum / OpenCASCADE 8.0.2");
                    ui.label("GUI: eframe / egui, wgpu");
                    ui.label("CLI: clap");
                    ui.add_space(8.0);
                    if ui.button("Закрыть").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::CheckPrint => {
                window("Проверка перед печатью").show(ctx, |ui| {
                    ui.set_min_width(440.0);
                    egui::ScrollArea::vertical()
                        .id_salt("qc-check-report")
                        .max_height(280.0)
                        .show(ui, |ui| {
                            ui.monospace(&self.check_report);
                        });
                    ui.add_space(8.0);
                    if ui.button("Закрыть").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::HoleWizard => {
                window("Отверстие под крепёж").show(ctx, |ui| {
                    ui.set_min_width(400.0);
                    let selected = self.hole_wizard.bolt.min(BOLT_TABLE.len() - 1);
                    self.hole_wizard.bolt = selected;
                    let (bolt_name, bolt_diameter) = BOLT_TABLE[selected];
                    ui.horizontal(|ui| {
                        ui.label("Крепёж:");
                        egui::ComboBox::from_id_salt("qc-hole-bolt")
                            .selected_text(format!("{bolt_name} — Ø{bolt_diameter:.1} мм"))
                            .show_ui(ui, |ui| {
                                for (index, (name, diameter)) in BOLT_TABLE.iter().enumerate() {
                                    ui.selectable_value(
                                        &mut self.hole_wizard.bolt,
                                        index,
                                        format!("{name} — Ø{diameter:.1} мм"),
                                    );
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Тип:");
                        ui.radio_value(&mut self.hole_wizard.through, true, "Сквозное");
                        ui.radio_value(&mut self.hole_wizard.through, false, "Глухое");
                    });
                    if !self.hole_wizard.through {
                        ui.horizontal(|ui| {
                            ui.label("Глубина, мм:");
                            ui.add(
                                egui::DragValue::new(&mut self.hole_wizard.depth)
                                    .speed(0.5)
                                    .range(0.0..=10000.0),
                            );
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label("X центра, мм:");
                        ui.add(egui::DragValue::new(&mut self.hole_wizard.x).speed(0.5));
                        ui.label("Y центра, мм:");
                        ui.add(egui::DragValue::new(&mut self.hole_wizard.y).speed(0.5));
                    });
                    if let Some(error) = &self.hole_error {
                        ui.colored_label(egui::Color32::from_rgb(230, 110, 100), error);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Создать").clicked() {
                            action = PanelAction::CreateHole;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::ImportStep => {
                window("Импорт STEP").show(ctx, |ui| {
                    ui.set_min_width(440.0);
                    ui.label("Путь к файлу STEP (.stp / .step):");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.import_path)
                            .desired_width(420.0)
                            .hint_text("part.step"),
                    );
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Импортировать").clicked() || enter {
                            action = PanelAction::ImportStep;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::Params => {
                let mut pending: Option<ParamsPending> = None;
                window("Параметры").show(ctx, |ui| {
                    ui.set_min_width(540.0);
                    if self.params_editor.rows.is_empty() {
                        ui.weak("Параметров нет — добавьте ниже.");
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("qc-params-list")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                egui::Grid::new("qc-params-grid")
                                    .num_columns(4)
                                    .spacing([8.0, 4.0])
                                    .show(ui, |ui| {
                                        ui.strong("Имя");
                                        ui.strong("Выражение / число");
                                        ui.strong("Значение");
                                        ui.label("");
                                        ui.end_row();
                                        for row in &mut self.params_editor.rows {
                                            ui.monospace(&row.name);
                                            let response = ui.add(
                                                egui::TextEdit::singleline(&mut row.expression)
                                                    .id_salt(("qc-param", &row.name))
                                                    .desired_width(180.0)
                                                    .hint_text("число или выражение"),
                                            );
                                            let enter = response.lost_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                            if let Some(value) = row.resolved {
                                                ui.label(format_value(value));
                                            } else if let Some(error) = &row.error {
                                                ui.colored_label(
                                                    egui::Color32::from_rgb(230, 110, 100),
                                                    error,
                                                );
                                            } else {
                                                ui.weak("—");
                                            }
                                            ui.horizontal(|ui| {
                                                if ui.small_button("Применить").clicked() || enter
                                                {
                                                    pending = Some(ParamsPending::Set(
                                                        row.name.clone(),
                                                        row.expression.trim().to_string(),
                                                    ));
                                                }
                                                if ui.small_button("Удалить").clicked() {
                                                    pending = Some(ParamsPending::Remove(
                                                        row.name.clone(),
                                                    ));
                                                }
                                            });
                                            ui.end_row();
                                        }
                                    });
                            });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Новый параметр:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.params_editor.new_name)
                                .desired_width(110.0)
                                .hint_text("имя"),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.params_editor.new_value)
                                .desired_width(160.0)
                                .hint_text("число или выражение"),
                        );
                        if ui.button("Добавить").clicked() {
                            pending = Some(ParamsPending::Add(
                                self.params_editor.new_name.trim().to_string(),
                                self.params_editor.new_value.trim().to_string(),
                            ));
                        }
                    });
                    ui.weak("Выражения: + - * / ^, sqrt, min, max, pi; имена — A-Za-z_0-9");
                    if let Some(error) = &self.params_editor.error {
                        ui.colored_label(
                            egui::Color32::from_rgb(230, 110, 100),
                            format!("Ошибка: {error}"),
                        );
                    }
                    ui.add_space(8.0);
                    if ui.button("Закрыть").clicked() {
                        close = true;
                    }
                });
                if let Some(pending) = pending {
                    let outcome = match &pending {
                        ParamsPending::Set(name, value) | ParamsPending::Add(name, value) => {
                            self.set_parameter(name, value)
                        }
                        ParamsPending::Remove(name) => self.remove_parameter(name),
                    };
                    match outcome {
                        Ok(()) => {
                            if matches!(pending, ParamsPending::Add(..)) {
                                self.params_editor.new_name.clear();
                                self.params_editor.new_value.clear();
                            }
                            self.reload_parameters_editor();
                        }
                        Err(err) => self.params_editor.error = Some(err.to_string()),
                    }
                }
            }
            Dialog::Templates => {
                if !self.templates.loaded && self.templates.cards.is_empty() {
                    let _ = self.templates_list();
                }
                let cards = self.templates.cards.clone();
                let mut values = self.templates.values.clone();
                let mut variant_pick = self.templates.variant_pick.clone();
                let mut create_request: Option<TemplateRequest> = None;
                let mut plate_request: Option<TemplateRequest> = None;
                let mut reload_requested = false;
                egui::Window::new("Шаблоны печати")
                    .collapsible(false)
                    .resizable(true)
                    .default_width(680.0)
                    .default_height(560.0)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.set_min_width(660.0);
                        ui.label(
                            "Готовые параметрические шаблоны: проверьте параметры, нажмите «Создать» (откроется первая часть) или «На плиту» (все части на стол).",
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Обновить список").clicked() {
                                reload_requested = true;
                            }
                            if let Some(message) = &self.templates.message {
                                ui.colored_label(egui::Color32::from_rgb(90, 200, 120), message);
                            }
                        });
                        if let Some(err) = &self.templates.error {
                            ui.colored_label(egui::Color32::from_rgb(230, 110, 100), err);
                        }
                        ui.separator();
                        if cards.is_empty() {
                            ui.weak("Шаблоны не найдены. Проверьте каталог examples/templates.");
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("qc-templates-cards")
                            .max_height(450.0)
                            .show(ui, |ui| {
                                for card in &cards {
                                    let card_values = values.entry(card.name.clone()).or_default();
                                    for param in &card.params {
                                        card_values
                                            .entry(param.name.clone())
                                            .or_insert(param.default);
                                    }
                                    let picks = variant_pick.entry(card.name.clone()).or_default();
                                    for variant in &card.variants {
                                        picks
                                            .entry(variant.name.clone())
                                            .or_insert_with(|| variant.default.clone());
                                    }
                                    ui.group(|ui| {
                                        ui.horizontal(|ui| {
                                            // Превью-заглушка: контур корпуса/крышки; полноценный рендер не делаем.
                                            let (preview_rect, _) = ui.allocate_exact_size(
                                                egui::vec2(72.0, 52.0),
                                                egui::Sense::hover(),
                                            );
                                            {
                                                let painter = ui.painter();
                                                painter.rect_filled(
                                                    preview_rect,
                                                    4.0,
                                                    egui::Color32::from_rgb(22, 28, 38),
                                                );
                                                let body = preview_rect.shrink(8.0);
                                                painter.rect_stroke(
                                                    body,
                                                    2.0,
                                                    egui::Stroke::new(
                                                        1.2,
                                                        egui::Color32::from_rgb(120, 170, 230),
                                                    ),
                                                    egui::StrokeKind::Inside,
                                                );
                                                if card.parts.len() > 1 {
                                                    let lid = egui::Rect::from_min_size(
                                                        body.left_top(),
                                                        egui::vec2(body.width(), 7.0),
                                                    );
                                                    painter.rect_stroke(
                                                        lid,
                                                        2.0,
                                                        egui::Stroke::new(
                                                            1.0,
                                                            egui::Color32::from_rgb(230, 180, 100),
                                                        ),
                                                        egui::StrokeKind::Inside,
                                                    );
                                                }
                                            }
                                            ui.vertical(|ui| {
                                                ui.heading(&card.title);
                                                ui.label(format!(
                                                    "{} · {} · частей: {}",
                                                    card.name,
                                                    card.kind,
                                                    card.parts.len()
                                                ));
                                                ui.weak(&card.description);
                                            });
                                        });
                                        ui.separator();
                                        egui::CollapsingHeader::new(format!(
                                            "Параметры ({})",
                                            card.params.len()
                                        ))
                                        .id_salt(format!("qc-template-params-{}", card.name))
                                        .default_open(true)
                                        .show(ui, |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt(format!(
                                                    "qc-template-params-scroll-{}",
                                                    card.name
                                                ))
                                                .max_height(200.0)
                                                .show(ui, |ui| {
                                                    egui::Grid::new(format!(
                                                        "qc-template-grid-{}",
                                                        card.name
                                                    ))
                                                    .num_columns(2)
                                                    .spacing([8.0, 4.0])
                                                    .show(ui, |ui| {
                                                        for param in &card.params {
                                                            let value = card_values
                                                                .entry(param.name.clone())
                                                                .or_insert(param.default);
                                                            let label = if param.label.is_empty() {
                                                                param.name.clone()
                                                            } else {
                                                                format!(
                                                                    "{} ({})",
                                                                    param.label, param.name
                                                                )
                                                            };
                                                            ui.label(label);
                                                            let speed = if param.integer {
                                                                1.0
                                                            } else {
                                                                param.step.max(0.05)
                                                            };
                                                            let mut drag =
                                                                egui::DragValue::new(value)
                                                                    .speed(speed);
                                                            if param.integer {
                                                                drag = drag.fixed_decimals(0);
                                                            }
                                                            if let (Some(min), Some(max)) =
                                                                (param.min, param.max)
                                                            {
                                                                drag = drag.range(min..=max);
                                                            }
                                                            ui.add(drag);
                                                            ui.end_row();
                                                        }
                                                    });
                                                });
                                        });
                                        for variant in &card.variants {
                                            let current = picks
                                                .get(&variant.name)
                                                .cloned()
                                                .unwrap_or_else(|| variant.default.clone());
                                            ui.horizontal(|ui| {
                                                ui.label(format!("Вариант «{}»:", variant.name));
                                                egui::ComboBox::from_id_salt(format!(
                                                    "qc-template-variant-{}-{}",
                                                    card.name, variant.name
                                                ))
                                                .selected_text(current.clone())
                                                .show_ui(ui, |ui| {
                                                    for option in &variant.options {
                                                        let selected = picks
                                                            .get(&variant.name)
                                                            .map(String::as_str)
                                                            == Some(option.as_str());
                                                        if ui
                                                            .selectable_label(selected, option)
                                                            .clicked()
                                                        {
                                                            picks.insert(
                                                                variant.name.clone(),
                                                                option.clone(),
                                                            );
                                                        }
                                                    }
                                                });
                                            });
                                        }
                                        ui.horizontal(|ui| {
                                            if ui
                                                .button("Создать")
                                                .on_hover_text(
                                                    "Раскрыть шаблон и открыть первую часть",
                                                )
                                                .clicked()
                                            {
                                                create_request = Some((
                                                    card.name.clone(),
                                                    card_values.clone(),
                                                    picks.clone(),
                                                ));
                                            }
                                            if ui
                                                .button("На плиту")
                                                .on_hover_text(
                                                    "Добавить все части шаблона на плиту и разложить",
                                                )
                                                .clicked()
                                            {
                                                plate_request = Some((
                                                    card.name.clone(),
                                                    card_values.clone(),
                                                    picks.clone(),
                                                ));
                                            }
                                        });
                                    });
                                    ui.add_space(8.0);
                                }
                            });
                        ui.separator();
                        if ui.button("Закрыть").clicked() {
                            close = true;
                        }
                    });
                if !reload_requested {
                    self.templates.values = values;
                    self.templates.variant_pick = variant_pick;
                }
                if reload_requested {
                    let _ = self.templates_list();
                }
                if let Some((id, params, variants)) = create_request {
                    match self.template_create_with(&id, &params, &variants) {
                        Ok(paths) => {
                            self.templates.message =
                                Some(format!("Шаблон «{id}» создан: {} частей", paths.len()));
                            self.templates.error = None;
                            self.dialog = Dialog::None;
                        }
                        Err(err) => {
                            self.templates.error = Some(err);
                            self.templates.message = None;
                        }
                    }
                }
                if let Some((id, params, variants)) = plate_request {
                    match self.template_plate_add_with(&id, &params, &variants) {
                        Ok(paths) => {
                            self.templates.message = Some(format!(
                                "На плиту добавлено {} частей шаблона «{id}»",
                                paths.len()
                            ));
                            self.templates.error = None;
                            self.dialog = Dialog::Plate;
                        }
                        Err(err) => {
                            self.templates.error = Some(err);
                            self.templates.message = None;
                        }
                    }
                }
            }
            Dialog::Plate => {
                let mut add_requested = false;
                let mut layout_requested = false;
                let mut clear_requested = false;
                let mut export_requested = false;
                let mut remove_index: Option<usize> = None;
                let mut example_pick: Option<&'static str> = None;
                egui::Window::new("Плита (несколько деталей на столе)")
                    .collapsible(false)
                    .resizable(true)
                    .default_width(560.0)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.set_min_width(540.0);
                        let previous_settings = (self.plate_bed, self.plate_gap);
                        ui.horizontal(|ui| {
                            ui.label("Стол, мм:");
                            ui.label("X");
                            ui.add(
                                egui::DragValue::new(&mut self.plate_bed.0)
                                    .speed(1.0)
                                    .range(1.0..=2000.0),
                            );
                            ui.label("Y");
                            ui.add(
                                egui::DragValue::new(&mut self.plate_bed.1)
                                    .speed(1.0)
                                    .range(1.0..=2000.0),
                            );
                            ui.separator();
                            ui.label("Зазор:");
                            ui.add(
                                egui::DragValue::new(&mut self.plate_gap)
                                    .speed(0.5)
                                    .range(0.0..=100.0)
                                    .suffix(" мм"),
                            );
                        });
                        if previous_settings != (self.plate_bed, self.plate_gap) {
                            self.plate_settings_changed();
                        }
                        ui.separator();

                        let rows: Vec<(String, [f64; 3], Option<Placement>)> = self
                            .plate_items()
                            .iter()
                            .map(|item| (item.name.clone(), item.size, item.placement))
                            .collect();
                        if rows.is_empty() {
                            ui.weak("Деталей нет. Добавьте part.json ниже.");
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("qc-plate-list")
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    for (index, (name, size, placement)) in rows.iter().enumerate()
                                    {
                                        ui.horizontal(|ui| {
                                            ui.strong(name);
                                            ui.label(format!(
                                                "{:.1}×{:.1}×{:.1} мм",
                                                size[0], size[1], size[2]
                                            ));
                                            match placement {
                                                Some(p) => {
                                                    let rot = if p.rotated { " · 90°" } else { "" };
                                                    ui.weak(format!(
                                                        "x={:.1} y={:.1}{rot}",
                                                        p.x, p.y
                                                    ));
                                                }
                                                None => {
                                                    ui.weak("не разложена");
                                                }
                                            }
                                            if ui.small_button("Убрать").clicked() {
                                                remove_index = Some(index);
                                            }
                                        });
                                    }
                                });
                        }
                        ui.separator();
                        ui.label("Добавить деталь (part.json):");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.plate_path_input)
                                    .desired_width(330.0)
                                    .hint_text("examples/parts/cube.json"),
                            );
                            if ui.button("Добавить файл…").clicked() {
                                add_requested = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Из примеров:");
                            egui::ComboBox::from_id_salt("qc-plate-example")
                                .selected_text("выбрать…")
                                .show_ui(ui, |ui| {
                                    for name in EXAMPLE_PARTS {
                                        if ui.selectable_label(false, *name).clicked() {
                                            example_pick = Some(name);
                                        }
                                    }
                                });
                            ui.weak("или впишите путь выше");
                        });
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !rows.is_empty(),
                                    egui::Button::new("Разложить автоматически"),
                                )
                                .clicked()
                            {
                                layout_requested = true;
                            }
                            if ui
                                .add_enabled(!rows.is_empty(), egui::Button::new("Очистить"))
                                .clicked()
                            {
                                clear_requested = true;
                            }
                        });
                        ui.separator();
                        ui.label("Экспорт 3MF:");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.plate_export_path)
                                    .desired_width(330.0)
                                    .hint_text("plate.3mf"),
                            );
                            if ui
                                .add_enabled(!rows.is_empty(), egui::Button::new("Экспорт 3MF"))
                                .clicked()
                            {
                                export_requested = true;
                            }
                        });
                        ui.weak(
                            "Нарезка плиты пока не поддерживается: экспортируйте 3MF и откройте его в OrcaSlicer.",
                        );
                        if let Some(message) = &self.plate_message {
                            ui.separator();
                            if message.starts_with("Ошибка") {
                                ui.colored_label(
                                    egui::Color32::from_rgb(230, 110, 100),
                                    message,
                                );
                            } else {
                                ui.colored_label(
                                    egui::Color32::from_rgb(90, 200, 120),
                                    message,
                                );
                            }
                        }
                        ui.add_space(8.0);
                        if ui.button("Закрыть").clicked() {
                            close = true;
                        }
                    });
                if let Some(name) = example_pick {
                    self.plate_path_input = example_path(name)
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| format!("examples/parts/{name}.json"));
                }
                if let Some(index) = remove_index
                    && let Err(err) = self.plate_remove(index)
                {
                    self.plate_message = Some(format!("Ошибка: {err}"));
                }
                if add_requested {
                    let raw = self.plate_path_input.trim().to_string();
                    if raw.is_empty() {
                        self.plate_message = Some("Ошибка: путь к детали пуст".to_string());
                    } else if let Err(err) = self.plate_add(Path::new(&raw)) {
                        self.plate_message = Some(format!("Ошибка: {err}"));
                    }
                }
                if layout_requested {
                    let _ = self.plate_auto_layout();
                }
                if clear_requested {
                    self.plate_clear();
                }
                if export_requested {
                    let raw = self.plate_export_path.trim().to_string();
                    if raw.is_empty() {
                        self.plate_message = Some("Ошибка: путь 3MF пуст".to_string());
                    } else {
                        let _ = self.plate_export_3mf(Path::new(&raw));
                    }
                }
            }
        }

        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if close {
            self.dialog = Dialog::None;
        }
        action
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;

        ui.heading("Qubite CAD");
        ui.separator();

        let print_action = self.print_panel(ui);
        if print_action != PanelAction::None {
            action = print_action;
        }
        ui.separator();

        // ---- таймлайн истории: строки со статусами, маркер, правки ----
        let part_snapshot = self.part.clone();
        match part_snapshot {
            Some(part) => {
                let statuses = self.statuses.clone();
                let built = part.built_count();
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {} фич · построено {}",
                        part.name,
                        part.features.len(),
                        built
                    ))
                    .strong(),
                );
                let mut pending: Option<TimelineAction> = None;
                let timeline_height = (ui.ctx().content_rect().height() * 0.45).clamp(160.0, 360.0);
                egui::ScrollArea::vertical()
                    .id_salt("qc-timeline")
                    .max_height(timeline_height)
                    .show(ui, |ui| {
                        for (index, feature) in part.features.iter().enumerate() {
                            let selected = self.editor.selected == Some(index);
                            let status = statuses.get(index);
                            if self.rename_edit == Some(index) {
                                ui.horizontal(|ui| {
                                    ui.monospace(format!("{:>2}", index + 1));
                                    let response = ui.add(
                                        egui::TextEdit::singleline(&mut self.rename_buffer)
                                            .id_salt(("qc-rename", index))
                                            .desired_width(140.0)
                                            .hint_text("имя фичи"),
                                    );
                                    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if escape {
                                        self.rename_edit = None;
                                    } else if enter || response.lost_focus() {
                                        pending = Some(TimelineAction::Rename(
                                            index,
                                            self.rename_buffer.clone(),
                                        ));
                                        self.rename_edit = None;
                                    }
                                });
                            } else {
                                let icon = feature_icon(&feature.kind);
                                let name = feature.display_name();
                                let mode = feature.kind.mode().map(mode_label).unwrap_or("—");
                                let chip = status_chip(status);
                                let text =
                                    format!("{icon} {:>2}  {name}  [{mode}] {chip}", index + 1);
                                let mut rich = egui::RichText::new(text).monospace();
                                if !feature.enabled
                                    || matches!(
                                        status,
                                        Some(FeatureStatus::AfterRollback)
                                            | Some(FeatureStatus::Blocked)
                                            | Some(FeatureStatus::Error { .. })
                                    )
                                {
                                    rich = rich.weak();
                                }
                                ui.horizontal(|ui| {
                                    let response = ui
                                        .selectable_label(selected, rich)
                                        .on_hover_text(feature_params(feature));
                                    if response.clicked() {
                                        pending = Some(TimelineAction::Select(index));
                                    }
                                    if response.double_clicked() {
                                        self.rename_edit = Some(index);
                                        self.rename_buffer =
                                            feature.name.clone().unwrap_or_default();
                                    }
                                    let toggle = if feature.enabled { "⊘" } else { "◉" };
                                    if ui
                                        .small_button(toggle)
                                        .on_hover_text(if feature.enabled {
                                            "Подавить фичу"
                                        } else {
                                            "Включить фичу"
                                        })
                                        .clicked()
                                    {
                                        pending = Some(TimelineAction::ToggleEnabled(index));
                                    }
                                    if ui
                                        .small_button("✎")
                                        .on_hover_text("Переименовать")
                                        .clicked()
                                    {
                                        self.rename_edit = Some(index);
                                        self.rename_buffer =
                                            feature.name.clone().unwrap_or_default();
                                    }
                                    if ui.small_button("✕").on_hover_text("Удалить").clicked()
                                    {
                                        pending = Some(TimelineAction::RequestDelete(index));
                                    }
                                });
                                if selected {
                                    let marker_text = if part.rollback == Some(index + 1) {
                                        "── конец истории: снять маркер ──"
                                    } else {
                                        "↰ откатить до этой фичи"
                                    };
                                    if ui.small_button(marker_text).clicked() {
                                        pending = if part.rollback == Some(index + 1) {
                                            Some(TimelineAction::RollbackEnd)
                                        } else {
                                            Some(TimelineAction::RollbackTo(index + 1))
                                        };
                                    }
                                }
                            }

                            if part.rollback == Some(index + 1) {
                                ui.colored_label(
                                    egui::Color32::from_rgb(200, 170, 90),
                                    format!(
                                        "──────── конец истории ({}/{}) ────────",
                                        index + 1,
                                        part.features.len()
                                    ),
                                );
                            }
                        }

                        if part.rollback.is_some()
                            && ui
                                .button("── Конец истории: снять маркер (построить всё) ──")
                                .clicked()
                        {
                            pending = Some(TimelineAction::RollbackEnd);
                        }

                        // Полоса ошибок под таймлайном.
                        if let Some(failed) = self.failed_at
                            && let Some(FeatureStatus::Error { message }) =
                                statuses.get(failed).cloned()
                        {
                            let label = egui::Label::new(
                                egui::RichText::new(format!("⚠ {message}"))
                                    .color(egui::Color32::from_rgb(230, 110, 100)),
                            )
                            .sense(egui::Sense::click());
                            if ui
                                .add(label)
                                .on_hover_text("Выбрать сломанную фичу")
                                .clicked()
                            {
                                pending = Some(TimelineAction::Select(failed));
                            }
                        }

                        // Подтверждение удаления.
                        if let Some(index) = self.confirm_delete
                            && let Some(feature) = part.features.get(index)
                        {
                            ui.horizontal(|ui| {
                                ui.label(format!("Удалить «{}»?", feature.display_name()));
                                if ui.button("Да").clicked() {
                                    pending = Some(TimelineAction::Delete(index));
                                }
                                if ui.button("Нет").clicked() {
                                    self.confirm_delete = None;
                                }
                            });
                        }
                    });
                if let Some(pending) = pending {
                    self.apply_timeline_action(pending);
                }
            }
            None => {
                ui.weak("Деталь не загружена — откройте part.json в меню «Файл».");
            }
        }

        // ---- редактор параметров выбранной фичи ----
        ui.separator();
        ui.label(egui::RichText::new("Параметры фичи").strong());
        let selected = self.editor.selected;
        let selected_feature = selected
            .and_then(|index| self.part.as_ref().and_then(|part| part.features.get(index)))
            .cloned();
        match selected_feature {
            Some(feature) => {
                let editor_action =
                    feature_editor_ui(ui, &mut self.editor, selected.unwrap_or(0), &feature);
                if editor_action != PanelAction::None {
                    action = editor_action;
                }
            }
            None => {
                ui.weak("Выберите фичу в списке.");
            }
        }

        // Статистика детали и строка статуса вынесены в нижний статус-бар.

        action
    }

    /// Выполняет действие, накопленное панелями, меню, тулбаром и диалогами.
    fn run_action(&mut self, action: PanelAction, ctx: &egui::Context) {
        match action {
            PanelAction::None => {}
            PanelAction::Load => {
                let path = PathBuf::from(self.path_input.trim());
                let _ = self.request_open(&path);
            }
            PanelAction::Save | PanelAction::SaveAs => {
                let path = if action == PanelAction::SaveAs {
                    PathBuf::from(self.save_as_draft.trim())
                } else {
                    self.part_path
                        .clone()
                        .unwrap_or_else(|| PathBuf::from(self.save_path.trim()))
                };
                if path.as_os_str().is_empty() {
                    self.status = Status::Error("путь сохранения part.json пуст".to_string());
                } else {
                    match self.save_part(&path) {
                        Ok(()) => {
                            let size = file_size(&path);
                            self.status = Status::Ok(format!(
                                "part.json сохранён: {} — {size} байт",
                                path.display()
                            ));
                        }
                        Err(err) => self.status = Status::Error(err.to_string()),
                    }
                }
            }
            PanelAction::Reload => {
                let _ = self.reload();
            }
            PanelAction::ResetCamera => self.reset_camera(),
            PanelAction::Apply => {
                let _ = self.apply_feature_edit();
            }
            PanelAction::ResetDraft => self.reset_feature_edit(),
            PanelAction::ExportStep => {
                let path = PathBuf::from(self.step_path.trim());
                if path.as_os_str().is_empty() {
                    self.status = Status::Error("путь STEP пуст".to_string());
                } else {
                    match self.export_step(&path) {
                        Ok(()) => {
                            let size = file_size(&path);
                            self.status = Status::Ok(format!(
                                "STEP записан: {} — {size} байт",
                                path.display()
                            ));
                        }
                        Err(err) => self.status = Status::Error(err.to_string()),
                    }
                }
            }
            PanelAction::ExportStl => {
                let path = PathBuf::from(self.stl_path.trim());
                if path.as_os_str().is_empty() {
                    self.status = Status::Error("путь STL пуст".to_string());
                } else {
                    match self.export_stl(&path) {
                        Ok(()) => {
                            let size = file_size(&path);
                            self.status = Status::Ok(format!(
                                "STL записан: {} — {size} байт",
                                path.display()
                            ));
                        }
                        Err(err) => self.status = Status::Error(err.to_string()),
                    }
                }
            }
            PanelAction::Export3mf => {
                let path = PathBuf::from(self.threemf_path.trim());
                if path.as_os_str().is_empty() {
                    self.status = Status::Error("путь 3MF пуст".to_string());
                } else {
                    let name = self
                        .part
                        .as_ref()
                        .map(|part| part.name.clone())
                        .unwrap_or_else(|| "part".to_string());
                    let tolerance = self
                        .stats
                        .map_or(DEFAULT_TESSELLATION, |stats| stats.tolerance);
                    let outcome: Result<crate::threemf::ThreeMfStats, CadError> =
                        match self.solid_for_output(&path) {
                            Ok(solid) => crate::threemf::export_3mf(solid, &name, &path, tolerance),
                            Err(err) => Err(err),
                        };
                    match outcome {
                        Ok(stats) => {
                            self.status = Status::Ok(format!(
                                "3MF записан: {} — {} байт, {} треугольников",
                                path.display(),
                                stats.bytes,
                                stats.triangles
                            ));
                        }
                        Err(err) => self.status = Status::Error(err.to_string()),
                    }
                }
            }
            PanelAction::Slice => self.start_slice(),
            PanelAction::Undo => {
                let _ = self.undo();
            }
            PanelAction::Redo => {
                let _ = self.redo();
            }
            PanelAction::DeleteSelected => {
                let _ = self.delete_selected_feature();
            }
            PanelAction::NewPart => {
                let _ = self.request_new_part();
            }
            PanelAction::OpenDialog => self.dialog = Dialog::Open,
            PanelAction::SaveAsDialog => {
                self.save_as_draft.clone_from(&self.save_path);
                self.dialog = Dialog::SaveAs;
            }
            PanelAction::ExportStepDialog => self.dialog = Dialog::ExportStep,
            PanelAction::ExportStlDialog => self.dialog = Dialog::ExportStl,
            PanelAction::Export3mfDialog => self.dialog = Dialog::Export3mf,
            PanelAction::HotkeysDialog => self.dialog = Dialog::Hotkeys,
            PanelAction::AboutDialog => self.dialog = Dialog::About,
            PanelAction::CheckPrint => self.run_check_print(),
            PanelAction::SetView(view) => self.set_view(view),
            PanelAction::OpenExample(name) => {
                let _ = self.open_example(name);
            }
            PanelAction::OpenRecent(index) => {
                let path = self.recent.existing().get(index).cloned();
                if let Some(path) = path {
                    let _ = self.request_open(&path);
                }
            }
            PanelAction::HoleWizardDialog => {
                self.hole_error = None;
                self.dialog = Dialog::HoleWizard;
            }
            PanelAction::CreateHole => {
                let wizard = self.hole_wizard.clone();
                let bolt = BOLT_TABLE
                    .get(wizard.bolt)
                    .map(|(name, _)| *name)
                    .unwrap_or("M3");
                let depth = if wizard.through {
                    None
                } else {
                    Some(wizard.depth)
                };
                match self.add_bolt_hole(bolt, wizard.through, depth, [wizard.x, wizard.y]) {
                    Ok(()) => {
                        self.dialog = Dialog::None;
                        self.hole_error = None;
                    }
                    Err(err) => {
                        self.hole_error = Some(err.to_string());
                    }
                }
            }
            PanelAction::ImportStepDialog => self.dialog = Dialog::ImportStep,
            PanelAction::ParamsDialog => self.open_parameters_dialog(),
            PanelAction::PlateDialog => {
                self.dialog = Dialog::Plate;
                if let Some(path) = self.part_path.clone() {
                    self.plate_path_input = path.display().to_string();
                }
            }
            PanelAction::TemplatesDialog => self.open_templates_dialog(),
            PanelAction::ImportStep => {
                let path = PathBuf::from(self.import_path.trim());
                if path.as_os_str().is_empty() {
                    self.status = Status::Error("путь к STEP пуст".to_string());
                } else {
                    match self.request_import_step(&path) {
                        Ok(()) => self.dialog = Dialog::None,
                        Err(err) => self.status = Status::Error(err.to_string()),
                    }
                }
            }
            PanelAction::AddFilletAll => {
                let _ = self.append_body_feature(
                    FeatureKind::FilletAll { radius: 1.0 },
                    "Скругление всех рёбер",
                    "скругление всех рёбер",
                );
            }
            PanelAction::AddChamferAll => {
                let _ = self.append_body_feature(
                    FeatureKind::ChamferAll { distance: 1.0 },
                    "Фаска всех рёбер",
                    "фаска всех рёбер",
                );
            }
            PanelAction::StartSketch => self.start_sketch(),
            PanelAction::SketchDone => {
                let _ = self.finish_sketch();
            }
            PanelAction::SketchCancel => self.cancel_sketch(),
            PanelAction::RestoreAutosave => self.restore_pending_autosave(),
            PanelAction::DiscardAutosave => self.discard_pending_autosave(),
            PanelAction::Quit => {
                if self.has_unsaved_changes() {
                    self.request_close();
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    self.close_sent = true;
                }
            }
        }
    }

    /// Панель «Печать»: профили, путь G-code, кнопка нарезки и строка итога.
    fn print_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        fn combo(ui: &mut egui::Ui, id: &str, names: &[String], selected: &mut String) {
            let text = if selected.trim().is_empty() {
                "— не выбрано —".to_string()
            } else {
                selected.clone()
            };
            egui::ComboBox::from_id_salt(id)
                .selected_text(text)
                .width(230.0)
                .show_ui(ui, |ui| {
                    for name in names {
                        ui.selectable_value(selected, name.clone(), name);
                    }
                });
        }

        let mut action = PanelAction::None;
        ui.label(egui::RichText::new("Печать (OrcaSlicer)").strong());
        self.ensure_profiles_loaded();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Профили OrcaSlicer").strong());
            if ui
                .small_button("Обновить")
                .on_hover_text("Найти профили OrcaSlicer заново")
                .clicked()
            {
                self.refresh_profiles();
            }
        });
        if let Some(dir) = &self.profiles_dir {
            ui.weak(format!("Каталог: {}", dir.display()));
        }
        let printer_names: Vec<String> = self
            .profiles
            .iter()
            .filter(|entry| entry.kind == slicer::ProfileKind::Printer)
            .map(|entry| entry.name.clone())
            .collect();
        let process_names: Vec<String> = self
            .profiles
            .iter()
            .filter(|entry| entry.kind == slicer::ProfileKind::Process)
            .map(|entry| entry.name.clone())
            .collect();
        let filament_names: Vec<String> = self
            .profiles
            .iter()
            .filter(|entry| entry.kind == slicer::ProfileKind::Filament)
            .map(|entry| entry.name.clone())
            .collect();
        if self.profiles.is_empty() {
            if self.profile_error.is_none() && self.profiles_dir.is_some() {
                ui.weak("профили не найдены в каталоге");
            }
        } else {
            ui.horizontal(|ui| {
                ui.label("Принтер:");
                combo(
                    ui,
                    "qc-profile-printer",
                    &printer_names,
                    &mut self.profile_printer_pick,
                );
            });
            ui.horizontal(|ui| {
                ui.label("Процесс:");
                combo(
                    ui,
                    "qc-profile-process",
                    &process_names,
                    &mut self.profile_process_pick,
                );
            });
            ui.horizontal(|ui| {
                ui.label("Филамент:");
                combo(
                    ui,
                    "qc-profile-filament",
                    &filament_names,
                    &mut self.profile_filament_pick,
                );
            });
            if ui
                .button("Применить профили в slicer.json")
                .on_hover_text("Записать выбранные профили и стол в slicer.json")
                .clicked()
            {
                let printer = self.profile_printer_pick.clone();
                let process = self.profile_process_pick.clone();
                let filament = self.profile_filament_pick.clone();
                match self.apply_profiles(
                    Some(printer.as_str()),
                    Some(process.as_str()),
                    Some(filament.as_str()),
                ) {
                    Ok(message) => self.status = Status::Ok(message),
                    Err(message) => {
                        self.status = Status::Error(format!("профили: {message}"));
                    }
                }
            }
        }
        if let Some(status) = &self.profile_status {
            ui.colored_label(egui::Color32::from_rgb(90, 200, 120), status);
        }
        if let Some(error) = &self.profile_error {
            ui.colored_label(
                egui::Color32::from_rgb(230, 110, 100),
                format!("Профили: {error}"),
            );
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Принтер:");
            ui.add(
                egui::TextEdit::singleline(&mut self.slice_printer)
                    .hint_text("machine.json")
                    .desired_width(200.0),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Процесс:");
            ui.add(
                egui::TextEdit::singleline(&mut self.slice_process)
                    .hint_text("process.json")
                    .desired_width(200.0),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Филамент:");
            ui.add(
                egui::TextEdit::singleline(&mut self.slice_filament)
                    .hint_text("filament.json")
                    .desired_width(200.0),
            );
        });
        ui.horizontal(|ui| {
            ui.label("G-code:");
            ui.add(
                egui::TextEdit::singleline(&mut self.slice_output)
                    .hint_text("part.gcode")
                    .desired_width(215.0),
            );
        });

        let busy = self.slice_rx.is_some();
        let can_slice = self.part.is_some()
            && self.failed_at.is_none()
            && self.solid().is_some()
            && !busy
            && !self.slice_output.trim().is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(can_slice, egui::Button::new("Нарезать (OrcaSlicer)"))
                .clicked()
            {
                action = PanelAction::Slice;
            }
            if busy {
                ui.spinner();
                ui.weak("нарезаем…");
            }
        });
        if let Some(error) = &self.slice_error {
            ui.colored_label(
                egui::Color32::from_rgb(230, 110, 100),
                format!("Ошибка нарезки: {error}"),
            );
        }
        if let Some(result) = &self.slice_result {
            ui.colored_label(egui::Color32::from_rgb(90, 200, 120), result);
        }
        action
    }

    /// Забирает результат фоновой нарезки из канала, если он уже готов.
    fn poll_slice(&mut self) {
        let mut received: Option<Result<String, String>> = None;
        if let Some(rx) = &self.slice_rx {
            match rx.try_recv() {
                Ok(outcome) => received = Some(outcome),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    received = Some(Err(
                        "фоновый поток нарезки завершился без результата".to_string()
                    ));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(outcome) = received {
            self.slice_rx = None;
            match outcome {
                Ok(line) => {
                    self.slice_error = None;
                    self.slice_result = Some(line.clone());
                    self.status = Status::Ok(line);
                }
                Err(error) => {
                    self.slice_result = None;
                    self.slice_error = Some(error.clone());
                    self.status = Status::Error(format!("нарезка: {error}"));
                }
            }
        }
    }

    /// Запускает нарезку в фоновом потоке; результат приходит в канал.
    fn start_slice(&mut self) {
        if self.slice_rx.is_some() {
            return;
        }
        let Some(part) = self.part.clone() else {
            self.slice_error = Some("деталь не загружена".to_string());
            return;
        };

        let output_text = self.slice_output.trim().to_string();
        if output_text.is_empty() {
            self.slice_error = Some("укажите путь для G-code".to_string());
            return;
        }
        let output = PathBuf::from(&output_text);
        let opt_path = |raw: &str| {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        };
        let request = slicer::SliceRequest {
            printer: opt_path(&self.slice_printer),
            process: opt_path(&self.slice_process),
            filament: opt_path(&self.slice_filament),
            ..Default::default()
        };
        // Preflight до запуска OrcaSlicer: сетка, стол и профили.
        let preflight_result = match self.solid_for_output(&output) {
            Ok(solid) => crate::preflight::preflight(&part, solid, &request),
            Err(err) => {
                self.slice_error = Some(err.to_string());
                return;
            }
        };
        let preflight = match preflight_result {
            Ok(report) => report,
            Err(err) => {
                let message = err.to_string();
                self.slice_result = None;
                self.slice_error = Some(format!("preflight: {message}"));
                self.status = Status::Error(format!("preflight: {message}"));
                return;
            }
        };
        if !preflight.is_ok() {
            let message = preflight.errors().join("; ");
            self.slice_result = None;
            self.slice_error = Some(format!("preflight не пройден: {message}"));
            self.status = Status::Error(format!("preflight: {message}"));
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.slice_rx = Some(rx);
        self.slice_result = None;
        self.slice_error = None;
        std::thread::spawn(move || {
            let outcome = slicer::slice_part(&part, &output, &request)
                .map_err(|err| err.to_string())
                .map(|result| {
                    let info = crate::gcode::gcode_info_file(&result.gcode_path).ok();
                    format_slice_outcome(&result, info.as_ref())
                });
            let _ = tx.send(outcome);
        });
    }
}

impl eframe::App for QcApp {
    /// Точка входа кадра eframe 0.38 (до 0.38 называлась `update`).
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

/// Короткая строка итога нарезки для панели «Печать».
fn format_slice_outcome(
    result: &slicer::SliceResult,
    info: Option<&crate::gcode::GcodeInfo>,
) -> String {
    let mut text = format!(
        "Готово: {} — {} строк, {} байт",
        result.gcode_path.display(),
        result.lines,
        result.bytes
    );
    if let Some(info) = info {
        text.push_str(&format!(
            "; слоёв {}, пластик {:.2} г",
            info.layers, info.filament_g
        ));
    }
    if let Some(version) = &result.slicer_version {
        text.push_str(&format!("; OrcaSlicer {version}"));
    }
    text
}

/// Открывает окно Qubite CAD — сокращение для [`QcApp::run`].
///
/// # Errors
/// [`eframe::Error`], если не удалось создать окно/графический контекст
/// (например, на headless-сервере без X11/Wayland).
pub fn run(initial: Option<PathBuf>) -> eframe::Result<()> {
    QcApp::run(initial)
}

/// Ищет файл встроенного примера `examples/parts/<name>.json`: сначала в
/// текущем каталоге, затем рядом с бинарём и в родительском каталоге
/// (раскладка `bin/qc-gui` + `examples/`).
fn example_path(name: &str) -> Option<PathBuf> {
    let file = format!("{name}.json");
    let mut candidates = vec![PathBuf::from("examples/parts").join(&file)];
    if let Ok(executable) = std::env::current_exe()
        && let Some(dir) = executable.parent()
    {
        candidates.push(dir.join("examples/parts").join(&file));
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("examples/parts").join(&file));
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// Размер файла в байтах (0, если метаданные недоступны).
fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantized_sizes_stay_in_range() {
        for value in [0.0, 1.0, 127.0, 128.0, 500.0, 5000.0, f32::INFINITY] {
            let size = quantize(value);
            assert!(
                (MIN_SIDE..=MAX_SIDE).contains(&size),
                "quantize({value}) = {size}"
            );
            assert_eq!(size % SIZE_STEP, 0, "quantize({value}) = {size}");
        }
    }

    #[test]
    fn target_size_keeps_aspect_and_is_quantized() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let (width, height) = target_size(rect, 1.0);
        assert_eq!(width % SIZE_STEP, 0);
        assert_eq!(height % SIZE_STEP, 0);
        assert!(
            (width as f32 - 800.0).abs() <= SIZE_STEP as f32,
            "width {width}"
        );
        assert!(
            (height as f32 - 600.0).abs() <= SIZE_STEP as f32,
            "height {height}"
        );
        let aspect = width as f32 / height as f32;
        assert!((aspect - 4.0 / 3.0).abs() < 0.06, "aspect {aspect}");
    }

    #[test]
    fn feature_params_include_mode() {
        let feature = Feature::with_kind(
            FeatureKind::Box {
                size: [10.0, 20.0, 30.0],
                at: [0.0; 3],
                mode: Mode::Cut,
            },
            1,
        );
        let text = feature_params(&feature);
        assert!(text.contains("10.00×20.00×30.00"), "{text}");
        assert!(text.contains("[cut]"), "{text}");
    }

    /// Таймлайн не паникует на детали из 4 фич с ошибкой посередине
    /// (fillet с огромным радиусом), показывает тело-префикс и полосу ошибок.
    #[test]
    fn ui_pass_timeline_with_error_does_not_panic() {
        let mut app = QcApp::new(None);
        app.load_part_str(
            r#"{
                "schema_version": 2,
                "name": "bracket",
                "units": "mm",
                "next_feature_id": 4,
                "features": [
                    { "id": 1, "name": "plate", "type": "box", "size": [40.0, 20.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
                    { "id": 2, "name": "wall", "type": "box", "size": [10.0, 20.0, 20.0], "at": [0.0, 0.0, 5.0], "mode": "add" },
                    { "id": 3, "name": "bad_fillet", "type": "fillet_all", "radius": 100.0 },
                    { "id": 4, "name": "hole", "type": "cylinder", "radius": 3.0, "height": 40.0, "at": [0.0, 0.0, -15.0], "mode": "cut" }
                ]
            }"#,
        )
        .expect("деталь должна загружаться даже с ошибкой посередине");
        assert!(app.solid().is_some(), "тело-префикс должно построиться");
        assert!(!app.statuses.is_empty(), "статусы фич должны быть");
        app.select_feature(Some(2)).expect("выбор сломанной фичи");
        app.ui_pass();
    }

    /// Полный UI-проход без окна: `Context::run_ui` даёт корневой `Ui`, поэтому
    /// проверяется и вёрстка панелей (шрифты, egui-виджеты), и путь
    /// «mesh → OffscreenRenderer → RGBA → TextureHandle». На машине без
    /// wgpu-адаптера тест ограничивается проверкой, что проход не паникует.
    #[test]
    fn ui_pass_renders_texture_headlessly() {
        let mut app = QcApp::new(None);
        app.load_part_str(
            r#"{
                "schema_version": 1,
                "name": "куб",
                "units": "mm",
                "features": [
                    { "type": "box", "size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" }
                ]
            }"#,
        )
        .expect("куб должен загружаться");

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1024.0, 768.0),
            )),
            ..Default::default()
        };
        // Два прохода: первый строит виджеты и запускает рендер, второй
        // рисует уже готовую текстуру.
        for _ in 0..2 {
            let mut output = ctx.run_ui(input.clone(), |ui| app.draw(ui));
            // В тесте нет GPU-интеграции, которая забирает текстуры: без
            // clear() epaint паникует при drop с «unapplied deltas».
            output.textures_delta.clear();
        }

        if app.renderer.is_some() {
            assert!(app.texture.is_some(), "кадр не попал в текстуру");
            assert!(app.last_frame.is_some(), "нет замера длительности кадра");
            println!(
                "кадр: {:?}, адаптер: {:?}",
                app.last_frame,
                app.adapter_info()
            );
        } else {
            println!("skip: нет wgpu-адаптера — проверен только UI-проход");
        }
    }
}

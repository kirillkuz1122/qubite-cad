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

// ==================== Разрез по плоскости Z ====================

/// Середина габарита по `Z` — уровень разреза по умолчанию.
///
/// Перепутанные `min`/`max` допустимы; неконечный ящик даёт `0.0`.
pub fn default_section_z(bbox: ([f32; 3], [f32; 3])) -> f32 {
    let (min, max) = bbox;
    let (lo, hi) = if min[2] <= max[2] {
        (min[2], max[2])
    } else {
        (max[2], min[2])
    };
    let mid = lo + (hi - lo) * 0.5;
    if mid.is_finite() { mid } else { 0.0 }
}

/// Нижняя и верхняя границы габарита по `Z` (в порядке возрастания).
fn section_z_bounds(bbox: ([f32; 3], [f32; 3])) -> (f32, f32) {
    let (min, max) = bbox;
    if min[2] <= max[2] {
        (min[2], max[2])
    } else {
        (max[2], min[2])
    }
}

/// Диапазон ползунка разреза; для плоского габарита — с запасом ±1 мм,
/// чтобы `egui::Slider` не делил на ноль.
fn section_slider_range(min_z: f32, max_z: f32) -> std::ops::RangeInclusive<f32> {
    if (max_z - min_z).abs() > 1e-6 {
        min_z..=max_z
    } else {
        (min_z - 1.0)..=(max_z + 1.0)
    }
}

/// Вершина треугольника в процессе обрезки: позиция и (опционально)
/// нормаль, которая интерполируется на пересечениях рёбер.
#[derive(Debug, Clone, Copy)]
struct ClipVertex {
    pos: [f32; 3],
    normal: Option<[f32; 3]>,
}

fn same_clip_position(a: [f32; 3], b: [f32; 3]) -> bool {
    (a[0] - b[0]).abs() <= 1e-6 && (a[1] - b[1]).abs() <= 1e-6 && (a[2] - b[2]).abs() <= 1e-6
}

fn push_clip_vertex(polygon: &mut Vec<ClipVertex>, vertex: ClipVertex) {
    if polygon
        .last()
        .is_some_and(|last| same_clip_position(last.pos, vertex.pos))
    {
        return;
    }
    polygon.push(vertex);
}

fn lerp_normal(a: [f32; 3], b: [f32; 3], t: f32) -> Option<[f32; 3]> {
    let mut normal = [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ];
    let len2 = normal.iter().map(|c| c * c).sum::<f32>();
    if len2 > 1e-20 && len2.is_finite() {
        let inv = len2.sqrt().recip();
        for component in &mut normal {
            *component *= inv;
        }
        Some(normal)
    } else {
        None
    }
}

fn triangle_face_normal(triangle: &[ClipVertex; 3]) -> [f32; 3] {
    let [a, b, c] = triangle.map(|vertex| vertex.pos);
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let normal = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    let len2 = normal.iter().map(|c| c * c).sum::<f32>();
    if len2 > 1e-20 && len2.is_finite() {
        let inv = len2.sqrt().recip();
        [normal[0] * inv, normal[1] * inv, normal[2] * inv]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Обрезает треугольник полупространством `z <= clip_z` по алгоритму
/// Сазерленда–Ходжмана: многоугольник из 3–4 вершин разбивается веером на
/// 1–2 треугольника. Обход вершин сохраняется, поэтому нормали не
/// переворачиваются.
fn clip_triangle_by_z(triangle: [ClipVertex; 3], clip_z: f32, out: &mut Vec<[ClipVertex; 3]>) {
    if triangle
        .iter()
        .any(|vertex| !vertex.pos.iter().all(|component| component.is_finite()))
    {
        return;
    }
    let mut polygon: Vec<ClipVertex> = Vec::with_capacity(4);
    for index in 0..3 {
        let current = triangle[index];
        let next = triangle[(index + 1) % 3];
        let current_inside = current.pos[2] <= clip_z;
        let next_inside = next.pos[2] <= clip_z;
        if current_inside {
            push_clip_vertex(&mut polygon, current);
        }
        if current_inside != next_inside {
            let dz = next.pos[2] - current.pos[2];
            let t = if dz.abs() > f32::EPSILON {
                ((clip_z - current.pos[2]) / dz).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pos = [
                current.pos[0] + (next.pos[0] - current.pos[0]) * t,
                current.pos[1] + (next.pos[1] - current.pos[1]) * t,
                clip_z,
            ];
            let normal = match (current.normal, next.normal) {
                (Some(a), Some(b)) => lerp_normal(a, b, t),
                _ => None,
            };
            push_clip_vertex(&mut polygon, ClipVertex { pos, normal });
        }
    }
    if polygon.len() > 1 && same_clip_position(polygon[0].pos, polygon[polygon.len() - 1].pos) {
        polygon.pop();
    }
    if polygon.len() < 3 {
        return;
    }
    for index in 1..polygon.len() - 1 {
        out.push([polygon[0], polygon[index], polygon[index + 1]]);
    }
}

/// Обрезает набор треугольников полупространством `z <= z` (оставляет всё,
/// что ниже плоскости разреза). Пересекающие плоскость треугольники честно
/// режутся по рёбрам с интерполяцией вершин и дают 1–2 треугольника.
/// Неконечная плоскость возвращает вход без изменений.
pub fn clip_triangles_by_z(triangles: &[[[f32; 3]; 3]], z: f32) -> Vec<[[f32; 3]; 3]> {
    if !z.is_finite() {
        return triangles.to_vec();
    }
    let mut clipped: Vec<[ClipVertex; 3]> = Vec::new();
    for triangle in triangles {
        clip_triangle_by_z(
            triangle.map(|pos| ClipVertex { pos, normal: None }),
            z,
            &mut clipped,
        );
    }
    clipped
        .into_iter()
        .map(|triangle| triangle.map(|vertex| vertex.pos))
        .collect()
}

/// Обрезает индексную сетку вьюпорта полупространством `z <= z`.
///
/// Нормали исходных вершин сохраняются и интерполируются на рёбрах среза;
/// если нормалей нет или интерполяция выродилась — берётся нормаль грани.
/// Результат неиндексный (по 3 вершины на треугольник) — так его сразу ест
/// [`OffscreenRenderer::render`].
pub fn clip_mesh_by_z(mesh: &MeshData, z: f32) -> MeshData {
    if !z.is_finite() {
        return mesh.clone();
    }
    let has_normals = mesh.normals.len() == mesh.positions.len();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut scratch: Vec<[ClipVertex; 3]> = Vec::new();
    for triangle_indices in mesh.indices.as_chunks::<3>().0 {
        let mut triangle = [ClipVertex {
            pos: [0.0; 3],
            normal: None,
        }; 3];
        let mut valid = true;
        for (slot, &vertex_index) in triangle_indices.iter().enumerate() {
            let Some(&pos) = mesh.positions.get(vertex_index as usize) else {
                valid = false;
                break;
            };
            let normal = has_normals.then(|| mesh.normals[vertex_index as usize]);
            triangle[slot] = ClipVertex { pos, normal };
        }
        if !valid {
            continue;
        }
        scratch.clear();
        clip_triangle_by_z(triangle, z, &mut scratch);
        for clipped in &scratch {
            let face_normal = triangle_face_normal(clipped);
            for vertex in clipped {
                positions.push(vertex.pos);
                normals.push(vertex.normal.unwrap_or(face_normal));
            }
        }
    }
    let indices = (0..positions.len() as u32).collect();
    MeshData {
        positions,
        normals,
        indices,
    }
}

/// Каталог автосохранений несохранённых деталей:
/// `$XDG_CACHE_HOME/qubite-cad/autosave` или `~/.cache/qubite-cad/autosave`.
pub fn autosave_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("qubite-cad").join("autosave")
}

/// Путь файла автосохранения для детали из `part_path`.
///
/// Для сохранённого файла — сосед `<stem>.autosave.json` (рядом с `part.json`).
/// Для пустого пути (деталь ещё не сохранялась в файл) — фиксированный слот
/// `untitled.autosave.json` в [`autosave_cache_dir`].
pub fn autosave_path_for(part_path: &Path) -> PathBuf {
    if part_path.as_os_str().is_empty() {
        return autosave_cache_dir().join("untitled.autosave.json");
    }
    let stem = part_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("part");
    let dir = part_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    dir.join(format!("{stem}.autosave.json"))
}

/// Нужно ли предлагать восстановление из автосохранения.
///
/// `true`, если `autosave_path` существует и либо новее файла детали
/// `part_path` (сравнение mtime), либо самого файла детали ещё нет. Пустой
/// `part_path` означает несохранённую деталь из кэша. Автосохранение с mtime
/// из будущего (часы сбиты больше чем на минуту) игнорируется.
pub fn should_restore(part_path: &Path, autosave_path: &Path, now: SystemTime) -> bool {
    let Ok(autosave_meta) = fs::metadata(autosave_path) else {
        return false;
    };
    if !autosave_meta.is_file() {
        return false;
    }
    let Ok(autosave_mtime) = autosave_meta.modified() else {
        return false;
    };
    if autosave_mtime > now + Duration::from_secs(60) {
        return false;
    }
    if part_path.as_os_str().is_empty() {
        return true;
    }
    match fs::metadata(part_path) {
        Ok(part_meta) if part_meta.is_file() => match part_meta.modified() {
            Ok(part_mtime) => autosave_mtime > part_mtime,
            Err(_) => true,
        },
        Ok(_) => false,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// Пора ли писать автосохранение.
///
/// Первый аргумент — время последнего изменения (или текущее время проверки),
/// второй — время прошлого автосохранения. Нужны изменения после прошлого
/// автосохранения (`last_change_time > last_autosave_time`) и прошедший
/// интервал не меньше `interval` секунд (значения в секундах от одного начала
/// отсчёта).
pub fn needs_autosave(last_change_time: f64, last_autosave_time: f64, interval: f64) -> bool {
    if !last_change_time.is_finite()
        || !last_autosave_time.is_finite()
        || !interval.is_finite()
        || interval <= 0.0
    {
        return false;
    }
    last_change_time > last_autosave_time && last_change_time - last_autosave_time >= interval
}

/// Атомарно пишет деталь в файл автосохранения (JSON, `tmp + fsync + rename`).
///
/// # Errors
/// [`CadError::Json`] — деталь не сериализуется; [`CadError::Io`] — ошибка
/// создания каталога или записи файла.
pub fn write_autosave(part: &Part, path: &Path) -> Result<(), CadError> {
    let json = part.to_json()?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }
    atomic::write_bytes(path, json.as_bytes()).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Читает деталь из файла автосохранения.
///
/// # Errors
/// Ошибки чтения/разбора JSON, как у [`Part::from_file`].
pub fn load_autosave(path: &Path) -> Result<Part, CadError> {
    Part::from_file(path)
}

/// Удаляет файл автосохранения; возвращает `true`, если файл действительно
/// был удалён.
pub fn remove_autosave(autosave_path: &Path) -> bool {
    match fs::remove_file(autosave_path) {
        Ok(()) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => false,
    }
}

/// Максимум файлов в списке недавних.
pub const RECENT_FILES_LIMIT: usize = 10;

/// Путь к списку недавних файлов: `~/.config/qubite-cad/recent.json`
/// (с учётом `QUBITE_CAD_CONFIG_DIR`/`QC_CONFIG_DIR`/`XDG_CONFIG_HOME`).
pub fn recent_files_path() -> PathBuf {
    slicer::config_dir().join("recent.json")
}

/// Список недавно открытых/сохранённых файлов (до [`RECENT_FILES_LIMIT`],
/// новые сверху, без дублей). Хранится в JSON `{"version":1,"files":[...]}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFiles {
    path: PathBuf,
    files: Vec<PathBuf>,
}

impl RecentFiles {
    /// Загружает список из `path`; отсутствующий или битый файл — пустой
    /// список. Дубли и лишние записи сверх лимита отбрасываются.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let files = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .map(|value| {
                let array = value.as_array().cloned().or_else(|| {
                    value
                        .get("files")
                        .and_then(serde_json::Value::as_array)
                        .cloned()
                });
                array
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| {
                        item.as_str()
                            .filter(|text| !text.is_empty())
                            .map(PathBuf::from)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut unique = Vec::new();
        for file in files {
            if !unique.contains(&file) {
                unique.push(file);
            }
            if unique.len() == RECENT_FILES_LIMIT {
                break;
            }
        }
        Self {
            path,
            files: unique,
        }
    }

    /// Загружает список из пути по умолчанию [`recent_files_path`].
    pub fn open_default() -> Self {
        Self::load(recent_files_path())
    }

    /// Путь файла списка.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Все сохранённые записи (включая отсутствующие на диске файлы).
    pub fn entries(&self) -> &[PathBuf] {
        &self.files
    }

    /// Только существующие на диске файлы — для показа в меню и на стартовом
    /// экране.
    pub fn existing(&self) -> Vec<PathBuf> {
        self.files
            .iter()
            .filter(|path| path.is_file())
            .cloned()
            .collect()
    }

    /// Добавляет путь в начало списка (дубль переносится наверх, лишние
    /// записи сверх лимита отбрасываются). Возвращает `true`, если путь
    /// непустой.
    pub fn add(&mut self, path: &Path) -> bool {
        if path.as_os_str().is_empty() {
            return false;
        }
        let normalized = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.files.retain(|entry| entry != &normalized);
        self.files.insert(0, normalized);
        self.files.truncate(RECENT_FILES_LIMIT);
        true
    }

    /// Атомарно пишет список в JSON.
    ///
    /// # Errors
    /// [`CadError::Io`] — ошибка каталога/записи; [`CadError::Json`] —
    /// сериализация.
    pub fn save(&self) -> Result<(), CadError> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| CadError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let files: Vec<String> = self
            .files
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        let text = serde_json::to_string_pretty(&serde_json::json!({
            "version": 1,
            "files": files,
        }))
        .map_err(CadError::Json)?;
        atomic::write_bytes(&self.path, text.as_bytes()).map_err(|source| CadError::Io {
            path: self.path.clone(),
            source,
        })
    }
}

/// Добавляет путь в список недавних по умолчанию и сохраняет его.
///
/// # Errors
/// Ошибки записи `recent.json` (см. [`RecentFiles::save`]).
pub fn recent_files_add(path: &Path) -> Result<(), CadError> {
    let mut recent = RecentFiles::open_default();
    recent.add(path);
    recent.save()
}

/// Существующие файлы из списка недавних по умолчанию (новые сверху).
pub fn recent_files_get() -> Vec<PathBuf> {
    RecentFiles::open_default().existing()
}

/// Человекочитаемое время автосохранения (UTC): `YYYY-MM-DD HH:MM UTC`.
fn format_autosave_time(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

/// Гражданская дата по числу дней от 1970-01-01 (алгоритм Говарда Хиннанта).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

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

/// Инструмент рисования в 2D-эскизе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SketchTool {
    /// Выделение и удаление сущностей.
    Select,
    /// Отрезок по двум точкам.
    Line,
    /// Прямоугольник по двум противоположным углам.
    Rect,
    /// Окружность: центр и точка на радиусе.
    Circle,
    /// Дуга по трём точкам: начало, промежуточная, конец.
    Arc,
}

impl SketchTool {
    /// Подпись для панели инструментов.
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "Выделить",
            Self::Line => "Линия",
            Self::Rect => "Прямоугольник",
            Self::Circle => "Окружность",
            Self::Arc => "Дуга",
        }
    }

    /// Горячая клавиша инструмента (пустая у выделения).
    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Select => "",
            Self::Line => "L",
            Self::Rect => "R",
            Self::Circle => "C",
            Self::Arc => "A",
        }
    }
}

/// Геометрическая сущность 2D-эскиза (координаты в мм).
#[derive(Debug, Clone, PartialEq)]
pub enum SketchEntity {
    /// Отрезок между двумя точками.
    Line {
        /// Начало, мм.
        p0: [f64; 2],
        /// Конец, мм.
        p1: [f64; 2],
    },
    /// Окружность.
    Circle {
        /// Центр, мм.
        center: [f64; 2],
        /// Радиус, мм.
        radius: f64,
    },
    /// Дуга по трём точкам (хранится аналитически, для контура
    /// приближается ломаной из [`ARC_SEGMENTS`] сегментов).
    Arc {
        /// Начало дуги, мм.
        start: [f64; 2],
        /// Точка на дуге, мм.
        through: [f64; 2],
        /// Конец дуги, мм.
        end: [f64; 2],
    },
}

impl SketchEntity {
    /// Человекочитаемое описание для списка в панели скетча.
    pub fn describe(&self) -> String {
        match self {
            Self::Line { p0, p1 } => {
                let length = point_distance(*p0, *p1);
                format!(
                    "Линия ({:.1}; {:.1})→({:.1}; {:.1})  {:.2} мм",
                    p0[0], p0[1], p1[0], p1[1], length
                )
            }
            Self::Circle { center, radius } => format!(
                "Окружность ({:.1}; {:.1}) r={:.2} мм",
                center[0], center[1], radius
            ),
            Self::Arc {
                start,
                through,
                end,
            } => format!(
                "Дуга ({:.1}; {:.1}) — ({:.1}; {:.1}) — ({:.1}; {:.1})",
                start[0], start[1], through[0], through[1], end[0], end[1]
            ),
        }
    }
}

/// Вид привязки, сработавшей под курсором.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapKind {
    /// Существующая точка или конец линии/дуги.
    Point,
    /// Центр окружности.
    Center,
    /// Горизонталь относительно последней точки.
    Horizontal,
    /// Вертикаль относительно последней точки.
    Vertical,
    /// Узел сетки 1 мм.
    Grid,
}

impl SnapKind {
    /// Короткая подпись для строки статуса и маркера.
    pub fn label(self) -> &'static str {
        match self {
            Self::Point => "точка",
            Self::Center => "центр",
            Self::Horizontal => "горизонталь",
            Self::Vertical => "вертикаль",
            Self::Grid => "сетка",
        }
    }
}

/// Результат привязки курсора эскиза.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapResult {
    /// Привязанная позиция в мм.
    pub pos: [f64; 2],
    /// Сработавший вид привязки.
    pub kind: SnapKind,
}

/// Итог сборки профиля для выдавливания.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileResult {
    /// Профиль, готовый для `FeatureKind::Extrude`.
    pub profile: Profile,
}

/// Число сегментов, которыми дуга приближается ломаной.
pub const ARC_SEGMENTS: usize = 12;

/// Допуск сшивки концов линий в общий узел контура, мм.
const SKETCH_JOIN_TOL: f64 = 1.0e-6;

/// Допуск привязки в экранных пикселях.
const SNAP_TOLERANCE_PX: f64 = 10.0;

/// Редактор 2D-эскиза: сущности, инструмент, незавершённые клики и
/// внутренняя история отмены. Вся логика чистая (без egui) — тестируется
/// через `tests/gui.rs`.
#[derive(Debug, Clone)]
pub struct SketchEditor {
    /// Нарисованные сущности.
    pub entities: Vec<SketchEntity>,
    /// Текущий инструмент.
    pub tool: SketchTool,
    /// Индекс выбранной сущности (для подсветки/удаления).
    pub selected: Option<usize>,
    /// Точки начатого, но не завершённого элемента.
    pub pending: Vec<[f64; 2]>,
    /// Высота выдавливания, мм.
    pub height: f64,
    /// Режим выдавливания (add/cut).
    pub mode: Mode,
    /// Последняя точка — опора для привязки к горизонтали/вертикали.
    last_point: Option<[f64; 2]>,
    /// Стек снимков сущностей для внутреннего undo (Ctrl+Z).
    history: Vec<Vec<SketchEntity>>,
}

impl Default for SketchEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl SketchEditor {
    /// Новый пустой эскиз: инструмент «Линия», высота 5 мм, режим `add`.
    pub fn new() -> Self {
        Self {
            entities: Vec::new(),
            tool: SketchTool::Line,
            selected: None,
            pending: Vec::new(),
            height: 5.0,
            mode: Mode::Add,
            last_point: None,
            history: Vec::new(),
        }
    }

    fn push_history(&mut self) {
        self.history.push(self.entities.clone());
        if self.history.len() > UNDO_LIMIT {
            let excess = self.history.len() - UNDO_LIMIT;
            self.history.drain(0..excess);
        }
    }

    /// Переключает инструмент; незавершённый элемент сбрасывается.
    pub fn set_tool(&mut self, tool: SketchTool) {
        if self.tool != tool {
            self.pending.clear();
        }
        self.tool = tool;
        if tool != SketchTool::Select {
            self.selected = None;
        }
    }

    /// Добавляет отрезок (одна операция отмены).
    pub fn add_line(&mut self, p0: [f64; 2], p1: [f64; 2]) -> Result<(), String> {
        if point_distance(p0, p1) <= 1e-9 {
            return Err("Линия нулевой длины".to_string());
        }
        self.push_history();
        self.entities.push(SketchEntity::Line { p0, p1 });
        self.last_point = Some(p1);
        Ok(())
    }

    /// Добавляет прямоугольник по двум противоположным углам: 4 линии.
    pub fn add_rect(&mut self, p0: [f64; 2], p1: [f64; 2]) -> Result<(), String> {
        if (p1[0] - p0[0]).abs() <= 1e-9 || (p1[1] - p0[1]).abs() <= 1e-9 {
            return Err("Прямоугольник вырожден: нужны ненулевые ширина и высота".to_string());
        }
        self.push_history();
        let a = p0;
        let b = [p1[0], p0[1]];
        let c = p1;
        let d = [p0[0], p1[1]];
        for (start, end) in [(a, b), (b, c), (c, d), (d, a)] {
            self.entities
                .push(SketchEntity::Line { p0: start, p1: end });
        }
        self.last_point = Some(p1);
        Ok(())
    }

    /// Добавляет окружность с заданным центром и радиусом.
    pub fn add_circle(&mut self, center: [f64; 2], radius: f64) -> Result<(), String> {
        if !radius.is_finite() || radius <= 1e-9 {
            return Err("Радиус окружности должен быть положительным".to_string());
        }
        self.push_history();
        self.entities.push(SketchEntity::Circle { center, radius });
        self.last_point = Some(center);
        Ok(())
    }

    /// Добавляет дугу по трём точкам (проверяет, что точки не на одной прямой).
    pub fn add_arc(
        &mut self,
        start: [f64; 2],
        through: [f64; 2],
        end: [f64; 2],
    ) -> Result<(), String> {
        arc_polyline(start, through, end, ARC_SEGMENTS)?;
        self.push_history();
        self.entities.push(SketchEntity::Arc {
            start,
            through,
            end,
        });
        self.last_point = Some(end);
        Ok(())
    }

    /// Обрабатывает клик ЛКМ в координатах модели (мм, уже с привязкой).
    ///
    /// - `Line` — два клика (p0, p1);
    /// - `Rect` — два противоположных угла (4 линии);
    /// - `Circle` — центр и точка на радиусе;
    /// - `Arc` — три точки на дуге;
    /// - `Select` — сбрасывает незавершённый элемент (выбор делает [`Self::pick`]).
    pub fn click_at(&mut self, point: [f64; 2]) -> Result<(), String> {
        if !point[0].is_finite() || !point[1].is_finite() {
            return Err("Координаты должны быть конечными числами".to_string());
        }
        match self.tool {
            SketchTool::Select => {
                self.pending.clear();
                Ok(())
            }
            SketchTool::Line => {
                if self.pending.is_empty() {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let p0 = self.pending[0];
                    self.add_line(p0, point)?;
                    self.pending.clear();
                    self.last_point = Some(point);
                    Ok(())
                }
            }
            SketchTool::Rect => {
                if self.pending.is_empty() {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let p0 = self.pending[0];
                    self.add_rect(p0, point)?;
                    self.pending.clear();
                    self.last_point = Some(point);
                    Ok(())
                }
            }
            SketchTool::Circle => {
                if self.pending.is_empty() {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let center = self.pending[0];
                    let radius = point_distance(center, point);
                    if radius <= 1e-9 {
                        return Err(
                            "Радиус окружности нулевой — выберите точку дальше от центра"
                                .to_string(),
                        );
                    }
                    self.add_circle(center, radius)?;
                    self.pending.clear();
                    Ok(())
                }
            }
            SketchTool::Arc => {
                if self.pending.len() < 2 {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let start = self.pending[0];
                    let through = self.pending[1];
                    self.add_arc(start, through, point)?;
                    self.pending.clear();
                    self.last_point = Some(point);
                    Ok(())
                }
            }
        }
    }

    /// Esc: отменить незавершённый элемент; иначе выйти из инструмента; а в
    /// режиме выделения — снять выделение.
    pub fn escape(&mut self) {
        if !self.pending.is_empty() {
            self.pending.clear();
        } else if self.tool != SketchTool::Select {
            self.tool = SketchTool::Select;
        } else {
            self.selected = None;
        }
    }

    /// Внутренний undo: сначала отменяет последний незавершённый клик, затем
    /// возвращает снимок сущностей. Возвращает `false`, если отменять нечего.
    pub fn undo(&mut self) -> bool {
        if !self.pending.is_empty() {
            self.pending.pop();
            return true;
        }
        if let Some(previous) = self.history.pop() {
            self.entities = previous;
            self.selected = None;
            return true;
        }
        false
    }

    /// Удаляет выбранную сущность. Возвращает `true`, если что-то удалено.
    pub fn delete_selected(&mut self) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        self.delete_entity(index)
    }

    /// Удаляет сущность по индексу (с записью в историю отмены).
    pub fn delete_entity(&mut self, index: usize) -> bool {
        if index >= self.entities.len() {
            self.selected = None;
            return false;
        }
        self.push_history();
        self.entities.remove(index);
        self.selected = None;
        true
    }

    /// Выбирает ближайшую сущность в пределах допуска привязки (10 px).
    pub fn pick(&mut self, point: [f64; 2], px_per_mm: f64) -> Option<usize> {
        let scale = valid_scale(px_per_mm);
        let tolerance = SNAP_TOLERANCE_PX / scale;
        let mut best: Option<(usize, f64)> = None;
        for (index, entity) in self.entities.iter().enumerate() {
            let distance = match entity {
                SketchEntity::Line { p0, p1 } => distance_to_segment(point, *p0, *p1),
                SketchEntity::Circle { center, radius } => {
                    (point_distance(point, *center) - radius).abs()
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => arc_polyline(*start, *through, *end, ARC_SEGMENTS)
                    .map(|points| {
                        points
                            .windows(2)
                            .map(|pair| distance_to_segment(point, pair[0], pair[1]))
                            .fold(f64::INFINITY, f64::min)
                    })
                    .unwrap_or(f64::INFINITY),
            };
            if distance <= tolerance && best.is_none_or(|(_, best_d)| distance < best_d) {
                best = Some((index, distance));
            }
        }
        self.selected = best.map(|(index, _)| index);
        self.selected
    }

    /// Привязка курсора (мм) с учётом экранного масштаба `px_per_mm`.
    ///
    /// Порядок приоритета: существующие точки/концы (сильнее всего), центры
    /// окружностей, горизонталь/вертикаль относительно последней точки, сетка
    /// 1 мм. Допуск — [`SNAP_TOLERANCE_PX`] экранных пикселей.
    pub fn snap(&self, cursor: [f64; 2], px_per_mm: f64) -> SnapResult {
        let scale = valid_scale(px_per_mm);
        let tolerance = SNAP_TOLERANCE_PX / scale;

        let mut best_point: Option<([f64; 2], f64)> = None;
        let mut consider_point = |candidate: [f64; 2]| {
            let distance = point_distance(cursor, candidate);
            if distance <= tolerance && best_point.is_none_or(|(_, best_d)| distance < best_d) {
                best_point = Some((candidate, distance));
            }
        };
        for entity in &self.entities {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    consider_point(*p0);
                    consider_point(*p1);
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    consider_point(*start);
                    consider_point(*through);
                    consider_point(*end);
                }
                SketchEntity::Circle { .. } => {}
            }
        }
        if let Some((pos, _)) = best_point {
            return SnapResult {
                pos,
                kind: SnapKind::Point,
            };
        }

        let mut best_center: Option<([f64; 2], f64)> = None;
        for entity in &self.entities {
            if let SketchEntity::Circle { center, .. } = entity {
                let distance = point_distance(cursor, *center);
                if distance <= tolerance && best_center.is_none_or(|(_, best_d)| distance < best_d)
                {
                    best_center = Some((*center, distance));
                }
            }
        }
        if let Some((pos, _)) = best_center {
            return SnapResult {
                pos,
                kind: SnapKind::Center,
            };
        }

        let grid = [round_to_grid(cursor[0]), round_to_grid(cursor[1])];
        let anchor = self.pending.last().copied().or(self.last_point);
        if let Some(anchor) = anchor {
            let dx = (cursor[0] - anchor[0]).abs();
            let dy = (cursor[1] - anchor[1]).abs();
            if dx <= tolerance && dy <= tolerance {
                return SnapResult {
                    pos: anchor,
                    kind: SnapKind::Point,
                };
            }
            if dy <= tolerance {
                return SnapResult {
                    pos: [grid[0], anchor[1]],
                    kind: SnapKind::Horizontal,
                };
            }
            if dx <= tolerance {
                return SnapResult {
                    pos: [anchor[0], grid[1]],
                    kind: SnapKind::Vertical,
                };
            }
        }

        SnapResult {
            pos: grid,
            kind: SnapKind::Grid,
        }
    }

    /// Счётчики сущностей: `(линий, окружностей, дуг)`.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut lines = 0;
        let mut circles = 0;
        let mut arcs = 0;
        for entity in &self.entities {
            match entity {
                SketchEntity::Line { .. } => lines += 1,
                SketchEntity::Circle { .. } => circles += 1,
                SketchEntity::Arc { .. } => arcs += 1,
            }
        }
        (lines, circles, arcs)
    }

    /// Число уникальных характерных точек (концы линий/дуг, центры окружностей).
    pub fn point_count(&self) -> usize {
        let mut points: Vec<[f64; 2]> = Vec::new();
        let mut add = |p: [f64; 2]| {
            if !points
                .iter()
                .any(|q| point_distance(*q, p) <= SKETCH_JOIN_TOL)
            {
                points.push(p);
            }
        };
        for entity in &self.entities {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    add(*p0);
                    add(*p1);
                }
                SketchEntity::Circle { center, .. } => add(*center),
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    add(*start);
                    add(*through);
                    add(*end);
                }
            }
        }
        points.len()
    }

    /// Собирает профиль для выдавливания из сущностей эскиза.
    ///
    /// - только одна окружность → [`Profile::Circle`];
    /// - линии/дуги образуют один замкнутый контур (степень 2 в каждом узле):
    ///   без окружностей внутри → [`Profile::Polygon`], с окружностями внутри →
    ///   [`Profile::Plate`] с отверстиями;
    /// - незамкнутый контур, ветвление, несколько частей или окружность вне
    ///   контура → понятная ошибка.
    pub fn build_profile(&self) -> Result<ProfileResult, String> {
        let mut segments: Vec<([f64; 2], [f64; 2])> = Vec::new();
        let mut circles: Vec<([f64; 2], f64)> = Vec::new();
        for (index, entity) in self.entities.iter().enumerate() {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    if point_distance(*p0, *p1) <= 1e-9 {
                        return Err(format!("Линия #{} вырождена (нулевая длина)", index + 1));
                    }
                    segments.push((*p0, *p1));
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    let points = arc_polyline(*start, *through, *end, ARC_SEGMENTS)?;
                    for pair in points.windows(2) {
                        segments.push((pair[0], pair[1]));
                    }
                }
                SketchEntity::Circle { center, radius } => {
                    if !radius.is_finite() || *radius <= 1e-9 {
                        return Err(format!(
                            "Окружность #{}: радиус должен быть положительным",
                            index + 1
                        ));
                    }
                    circles.push((*center, *radius));
                }
            }
        }

        if segments.is_empty() {
            if circles.is_empty() {
                return Err("Эскиз пуст: нарисуйте замкнутый контур или окружность".to_string());
            }
            if circles.len() == 1 {
                return Ok(ProfileResult {
                    profile: Profile::Circle {
                        radius: circles[0].1,
                    },
                });
            }
            return Err(format!(
                "В эскизе {} окружности без внешнего контура: нарисуйте вокруг них замкнутый контур",
                circles.len()
            ));
        }

        let mut vertices: Vec<[f64; 2]> = Vec::new();
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for (start, end) in &segments {
            let a = vertex_index(&mut vertices, *start);
            let b = vertex_index(&mut vertices, *end);
            if a == b {
                return Err("Контур вырожден: линия замкнута сама на себя".to_string());
            }
            edges.push((a, b));
        }

        let mut degree = vec![0usize; vertices.len()];
        for &(a, b) in &edges {
            degree[a] += 1;
            degree[b] += 1;
        }
        for (index, &deg) in degree.iter().enumerate() {
            if deg != 2 {
                let [x, y] = vertices[index];
                if deg == 1 {
                    return Err(format!(
                        "Контур не замкнут: конец в точке ({x:.3}; {y:.3}) не соединён с другой линией"
                    ));
                }
                return Err(format!(
                    "Контур не замкнут: в точке ({x:.3}; {y:.3}) сходится {deg} линий (нужно ровно 2)"
                ));
            }
        }

        let mut incident: Vec<Vec<usize>> = vec![Vec::new(); vertices.len()];
        for (edge, &(a, b)) in edges.iter().enumerate() {
            incident[a].push(edge);
            incident[b].push(edge);
        }
        let mut used = vec![false; edges.len()];
        let mut cycle: Vec<usize> = Vec::new();
        let mut current = 0usize;
        let mut previous_edge: Option<usize> = None;
        loop {
            cycle.push(current);
            let next_edge = incident[current]
                .iter()
                .copied()
                .find(|&edge| Some(edge) != previous_edge && !used[edge]);
            let Some(edge) = next_edge else {
                break;
            };
            used[edge] = true;
            let (a, b) = edges[edge];
            let next = if a == current { b } else { a };
            previous_edge = Some(edge);
            current = next;
            if current == 0 {
                break;
            }
            if cycle.len() > edges.len() {
                return Err("Контур не замкнут: обход не сходится".to_string());
            }
        }
        if used.iter().any(|&used_edge| !used_edge) {
            return Err(
                "Контур распадается на несколько частей — нужен один замкнутый внешний контур"
                    .to_string(),
            );
        }
        if cycle.len() < 3 {
            return Err("Для замкнутого контура нужно не меньше 3 точек".to_string());
        }
        let mut outer: Vec<[f64; 2]> = cycle.iter().map(|&index| vertices[index]).collect();
        let signed_area = polygon_signed_area(&outer);
        if signed_area.abs() <= 1e-9 {
            return Err("Контур вырожден (нулевая площадь)".to_string());
        }
        if signed_area < 0.0 {
            outer.reverse();
        }

        let mut holes: Vec<Circle2> = Vec::new();
        for (center, radius) in circles {
            if !point_in_polygon(&outer, center) {
                return Err(format!(
                    "Окружность с центром ({:.3}; {:.3}) лежит вне внешнего контура — отверстия допускаются только внутри",
                    center[0], center[1]
                ));
            }
            let clearance = outer
                .iter()
                .enumerate()
                .map(|(index, start)| {
                    let end = outer[(index + 1) % outer.len()];
                    distance_to_segment(center, *start, end)
                })
                .fold(f64::INFINITY, f64::min);
            if clearance + 1e-9 < radius {
                return Err(format!(
                    "Окружность r={radius:.3} с центром ({:.3}; {:.3}) выходит за внешний контур (зазор {clearance:.3})",
                    center[0], center[1]
                ));
            }
            holes.push(Circle2 { radius, center });
        }

        let profile = if holes.is_empty() {
            Profile::Polygon { points: outer }
        } else {
            Profile::Plate { outer, holes }
        };
        Ok(ProfileResult { profile })
    }
}

fn valid_scale(px_per_mm: f64) -> f64 {
    if px_per_mm.is_finite() && px_per_mm > 0.0 {
        px_per_mm
    } else {
        1.0
    }
}

fn round_to_grid(value: f64) -> f64 {
    let rounded = value.round();
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn point_distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn vertex_index(vertices: &mut Vec<[f64; 2]>, point: [f64; 2]) -> usize {
    if let Some(index) = vertices
        .iter()
        .position(|vertex| point_distance(*vertex, point) <= SKETCH_JOIN_TOL)
    {
        index
    } else {
        vertices.push(point);
        vertices.len() - 1
    }
}

fn polygon_signed_area(points: &[[f64; 2]]) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let mut doubled = 0.0;
    for (index, start) in points.iter().enumerate() {
        let end = points[(index + 1) % points.len()];
        doubled += start[0] * end[1] - end[0] * start[1];
    }
    doubled / 2.0
}

fn point_in_polygon(points: &[[f64; 2]], point: [f64; 2]) -> bool {
    if points.is_empty() {
        return false;
    }
    let [px, py] = point;
    let mut inside = false;
    let mut previous = points.len() - 1;
    for current in 0..points.len() {
        let [xi, yi] = points[current];
        let [xj, yj] = points[previous];
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

fn distance_to_segment(point: [f64; 2], start: [f64; 2], end: [f64; 2]) -> f64 {
    let (dx, dy) = (end[0] - start[0], end[1] - start[1]);
    let length_squared = dx * dx + dy * dy;
    let t = if length_squared <= f64::EPSILON {
        0.0
    } else {
        (((point[0] - start[0]) * dx + (point[1] - start[1]) * dy) / length_squared).clamp(0.0, 1.0)
    };
    let (cx, cy) = (start[0] + t * dx, start[1] + t * dy);
    (point[0] - cx).hypot(point[1] - cy)
}

/// Приближает дугу по трём точкам ломаной из `segments` сегментов.
fn arc_polyline(
    start: [f64; 2],
    through: [f64; 2],
    end: [f64; 2],
    segments: usize,
) -> Result<Vec<[f64; 2]>, String> {
    let segments = segments.max(2);
    if point_distance(start, end) <= 1e-9 {
        return Err("Начало и конец дуги совпадают".to_string());
    }
    let (ax, ay) = (start[0], start[1]);
    let (bx, by) = (through[0], through[1]);
    let (cx, cy) = (end[0], end[1]);
    let cross = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
    if cross.abs() <= 1e-9 {
        return Err("Три точки дуги лежат на одной прямой".to_string());
    }
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d.abs() <= 1e-12 {
        return Err("Три точки дуги лежат на одной прямой".to_string());
    }
    let a2 = ax * ax + ay * ay;
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    let ta = (ay - uy).atan2(ax - ux);
    let tb = (by - uy).atan2(bx - ux);
    let tc = (cy - uy).atan2(cx - ux);
    let two_pi = std::f64::consts::TAU;
    let ccw_through = (tb - ta).rem_euclid(two_pi);
    let ccw_end = (tc - ta).rem_euclid(two_pi);
    let sweep = if ccw_through <= ccw_end {
        ccw_end
    } else {
        ccw_end - two_pi
    };
    let radius = (ax - ux).hypot(ay - uy);
    let mut points = Vec::with_capacity(segments + 1);
    for step in 0..=segments {
        if step == 0 {
            points.push(start);
        } else if step == segments {
            points.push(end);
        } else {
            let t = step as f64 / segments as f64;
            let angle = ta + sweep * t;
            points.push([ux + radius * angle.cos(), uy + radius * angle.sin()]);
        }
    }
    Ok(points)
}

/// Состояние холста эскиза: редактор и параметры вида (пан/зум).
struct SketchSession {
    editor: SketchEditor,
    /// Смещение начала координат от центра холста в пикселях.
    pan: egui::Vec2,
    /// Масштаб: пикселей на миллиметр.
    px_per_mm: f32,
    /// Был ли уже выполнен первичный «вписать».
    fitted: bool,
    /// Последняя ошибка ввода/подсказка инструмента.
    message: Option<String>,
}

impl SketchSession {
    const MIN_SCALE: f32 = 0.2;
    const MAX_SCALE: f32 = 120.0;

    fn new() -> Self {
        Self {
            editor: SketchEditor::new(),
            pan: egui::Vec2::ZERO,
            px_per_mm: 4.0,
            fitted: false,
            message: None,
        }
    }

    fn to_screen(&self, rect: egui::Rect, point: [f64; 2]) -> egui::Pos2 {
        let center = rect.center();
        egui::pos2(
            center.x + self.pan.x + point[0] as f32 * self.px_per_mm,
            center.y + self.pan.y - point[1] as f32 * self.px_per_mm,
        )
    }

    fn to_world(&self, rect: egui::Rect, pos: egui::Pos2) -> [f64; 2] {
        let center = rect.center();
        let x = (pos.x - center.x - self.pan.x) / self.px_per_mm;
        let y = -(pos.y - center.y - self.pan.y) / self.px_per_mm;
        [x as f64, y as f64]
    }

    fn fit(&mut self, rect: egui::Rect) {
        let mut bounds: Option<(f64, f64, f64, f64)> = None;
        let mut include = |point: [f64; 2]| match bounds.as_mut() {
            Some((min_x, min_y, max_x, max_y)) => {
                *min_x = min_x.min(point[0]);
                *min_y = min_y.min(point[1]);
                *max_x = max_x.max(point[0]);
                *max_y = max_y.max(point[1]);
            }
            None => bounds = Some((point[0], point[1], point[0], point[1])),
        };
        for entity in &self.editor.entities {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    include(*p0);
                    include(*p1);
                }
                SketchEntity::Circle { center, radius } => {
                    include([center[0] - radius, center[1] - radius]);
                    include([center[0] + radius, center[1] + radius]);
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    include(*start);
                    include(*through);
                    include(*end);
                    if let Ok(points) = arc_polyline(*start, *through, *end, ARC_SEGMENTS) {
                        for point in points {
                            include(point);
                        }
                    }
                }
            }
        }
        if let Some((min_x, min_y, max_x, max_y)) = bounds {
            let width = (max_x - min_x).max(1e-3);
            let height = (max_y - min_y).max(1e-3);
            let available_width = (rect.width() - 80.0).max(32.0) as f64;
            let available_height = (rect.height() - 80.0).max(32.0) as f64;
            let scale = (available_width / width)
                .min(available_height / height)
                .clamp(Self::MIN_SCALE as f64, Self::MAX_SCALE as f64);
            self.px_per_mm = scale as f32;
            let center_x = (min_x + max_x) / 2.0;
            let center_y = (min_y + max_y) / 2.0;
            self.pan = egui::vec2(
                -(center_x as f32) * self.px_per_mm,
                (center_y as f32) * self.px_per_mm,
            );
        } else {
            self.px_per_mm = 4.0;
            self.pan = egui::Vec2::ZERO;
        }
        self.fitted = true;
    }

    fn zoom_at(&mut self, rect: egui::Rect, cursor: egui::Pos2, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let world = self.to_world(rect, cursor);
        let new_scale = (self.px_per_mm * factor).clamp(Self::MIN_SCALE, Self::MAX_SCALE);
        self.px_per_mm = new_scale;
        let center = rect.center();
        self.pan = egui::vec2(
            cursor.x - center.x - world[0] as f32 * new_scale,
            cursor.y - center.y + world[1] as f32 * new_scale,
        );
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

/// Окно-диалог или информационное окно поверх основного интерфейса.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    None,
    Open,
    SaveAs,
    ExportStep,
    ExportStl,
    Export3mf,
    Hotkeys,
    About,
    CheckPrint,
    HoleWizard,
    ImportStep,
    Params,
    /// Окно «Плита»: несколько деталей на столе, автораскладка, экспорт 3MF.
    Plate,
    /// Окно «Шаблоны печати»: карточки шаблонов с параметрами.
    Templates,
}

/// Отложенное действие окна «Параметры».
enum ParamsPending {
    /// Изменить существующий параметр.
    Set(String, String),
    /// Добавить новый параметр.
    Add(String, String),
    /// Удалить параметр.
    Remove(String),
}

/// Действие кнопки панели/меню/тулбара/диалога. Выполняется после построения
/// виджетов, чтобы не держать заём на `self` во время их отрисовки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelAction {
    None,
    Load,
    Save,
    Reload,
    ResetCamera,
    Apply,
    ResetDraft,
    ExportStep,
    ExportStl,
    Export3mf,
    Slice,
    Undo,
    Redo,
    DeleteSelected,
    NewPart,
    OpenDialog,
    SaveAsDialog,
    ExportStepDialog,
    ExportStlDialog,
    Export3mfDialog,
    HotkeysDialog,
    AboutDialog,
    CheckPrint,
    SetView(ViewPreset),
    OpenExample(&'static str),
    /// Открыть конкретный файл из списка недавних.
    OpenRecent(usize),
    /// Открыть мастер отверстий под стандартный крепёж.
    HoleWizardDialog,
    /// Создать отверстие по параметрам мастера.
    CreateHole,
    /// Открыть окно «Параметры».
    ParamsDialog,
    /// Открыть окно «Плита» (несколько деталей на столе).
    PlateDialog,
    /// Открыть окно «Шаблоны печати» (карточки шаблонов с параметрами).
    TemplatesDialog,
    /// Открыть диалог импорта STEP.
    ImportStepDialog,
    /// Импортировать STEP из указанного пути.
    ImportStep,
    /// Добавить фичу скругления всех рёбер.
    AddFilletAll,
    /// Добавить фичу фаски всех рёбер.
    AddChamferAll,
    /// Войти в режим 2D-эскиза.
    StartSketch,
    /// Собрать профиль эскиза и создать фичу Extrude.
    SketchDone,
    /// Выйти из эскиза без создания фичи.
    SketchCancel,
    /// Восстановить деталь из найденного автосохранения.
    RestoreAutosave,
    /// Удалить найденное автосохранение.
    DiscardAutosave,
    Quit,
}

/// Действие таймлайна, накопленное во время отрисовки.
#[derive(Debug, Clone, PartialEq)]
enum TimelineAction {
    /// Выбрать фичу.
    Select(usize),
    /// Подавить/включить фичу.
    ToggleEnabled(usize),
    /// Спросить подтверждение удаления.
    RequestDelete(usize),
    /// Удалить фичу (после подтверждения).
    Delete(usize),
    /// Построить первые `built` фич (маркер «откатить до этой»).
    RollbackTo(usize),
    /// Снять маркер (построить всю историю).
    RollbackEnd,
    /// Переименовать фичу.
    Rename(usize, String),
}

/// Путь к числовому полю в JSON-описании фичи.
#[derive(Debug, Clone, Copy)]
enum JsonPath {
    /// Скалярное поле верхнего уровня (например, `radius`).
    Scalar(&'static str),
    /// Элемент массива верхнего уровня (например, `size[1]`).
    Item(&'static str, usize),
}

impl JsonPath {
    fn slot_mut(self, value: &mut serde_json::Value) -> Option<&mut serde_json::Value> {
        let obj = value.as_object_mut()?;
        match self {
            Self::Scalar(key) => Some(
                obj.entry(key.to_string())
                    .or_insert(serde_json::Value::Null),
            ),
            Self::Item(key, index) => {
                let items = obj
                    .entry(key.to_string())
                    .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                items.as_array_mut()?.get_mut(index)
            }
        }
    }

    fn set_number(self, value: &mut serde_json::Value, number: f64) -> bool {
        let Some(number) = serde_json::Number::from_f64(number) else {
            return false;
        };
        match self.slot_mut(value) {
            Some(slot) => {
                *slot = serde_json::Value::Number(number);
                true
            }
            None => false,
        }
    }

    fn set_string(self, value: &mut serde_json::Value, text: &str) -> bool {
        match self.slot_mut(value) {
            Some(slot) => {
                *slot = serde_json::Value::String(text.to_string());
                true
            }
            None => false,
        }
    }
}

/// Разбор полей черновика фичи: числа и выражения; исходные строки выражений
/// запоминаются вместе с JSON-путями для `expression_sources`.
struct FieldParser<'a> {
    env: &'a BTreeMap<String, f64>,
    expressions: Vec<(JsonPath, String)>,
}

impl FieldParser<'_> {
    fn float(&mut self, field: &str, path: JsonPath, raw: &str) -> Result<f64, CadError> {
        self.float_opt(field, Some(path), raw)
    }

    fn float_opt(
        &mut self,
        field: &str,
        path: Option<JsonPath>,
        raw: &str,
    ) -> Result<f64, CadError> {
        let text = raw.trim();
        if text.parse::<f64>().is_ok() {
            return parse_number(field, raw);
        }
        let value = expr::evaluate(text, self.env)
            .map_err(|err| CadError::InvalidParameter(format!("{field}: {err}")))?;
        if !value.is_finite() {
            return Err(CadError::InvalidParameter(format!(
                "{field}: выражение «{text}» не является конечным числом"
            )));
        }
        if let Some(path) = path {
            self.expressions.push((path, text.to_string()));
        }
        Ok(value)
    }

    fn uint(&self, field: &str, raw: &str) -> Result<u32, CadError> {
        parse_uint(field, raw)
    }
}

/// Исходное выражение поля фичи из `source` (если оно там есть), иначе число.
fn source_text(
    source: Option<&serde_json::Value>,
    key: &str,
    index: Option<usize>,
    number: f64,
) -> String {
    let value = source.and_then(|value| value.get(key));
    let value = match index {
        Some(index) => value.and_then(|value| value.get(index)),
        None => value,
    };
    value
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format_value(number))
}

/// Черновик редактора выбранной фичи.
///
/// Поля хранятся строками, чтобы egui не терял незавершённый ввод между
/// кадрами; разбор и пересборка происходят по кнопке «Применить». Черновик
/// синхронизируется с моделью при выборе другой фичи, загрузке, Reload,
/// успешном применении и сбросе полей.
#[derive(Debug, Clone)]
struct FeatureEditor {
    /// Индекс выбранной фичи в [`Part::features`].
    selected: Option<usize>,
    /// Черновик `size` для `Box`.
    size: [String; 3],
    /// Черновик `at` для любой фичи.
    at: [String; 3],
    /// Черновик `radius` для `Cylinder`/`Sphere`/`Cone`, а также `Hole`,
    /// `FilletEdges` и `ChamferEdges` (для фаски — расстояние).
    radius: String,
    /// Черновик `height` для `Cylinder`/`Cone`/`Extrude`/`SketchExtrude`
    /// и `angle_deg` для `Revolve`.
    height: String,
    /// Черновик `depth` для `Hole` (пусто — насквозь).
    depth: String,
    /// Черновик `symmetric` для `Extrude`.
    symmetric: bool,
    /// Черновик `on_plane` для `Extrude` (`xy`/`xz`/`yz`).
    on_plane: String,
    /// Черновик `thickness` для `Shell`.
    thickness: String,
    /// Черновик `open_top` для `Shell`.
    open_top: bool,
    /// Черновик `edges` (JSON-селектор) для `FilletEdges`/`ChamferEdges`.
    edges: String,
    /// Черновик `of` (индекс фичи-источника) для `LinearPattern`/`Mirror`.
    of: String,
    /// Черновик `count` для `LinearPattern`.
    count: String,
    /// Черновики шага `dx`/`dy`/`dz` для `LinearPattern`.
    step: [String; 3],
    /// Черновик `plane` для `Mirror`.
    mirror_plane: String,
    /// Черновик `offset` для `Mirror`.
    offset: String,
    /// Черновик режима `add`/`cut`/`intersect`.
    mode: Mode,
}

impl FeatureEditor {
    fn new() -> Self {
        Self {
            selected: None,
            size: std::array::from_fn(|_| "0".to_string()),
            at: std::array::from_fn(|_| "0".to_string()),
            radius: "0".to_string(),
            height: "0".to_string(),
            depth: String::new(),
            symmetric: false,
            on_plane: "xy".to_string(),
            thickness: "0".to_string(),
            open_top: true,
            edges: String::new(),
            of: "0".to_string(),
            count: "2".to_string(),
            step: std::array::from_fn(|_| "0".to_string()),
            mirror_plane: "yz".to_string(),
            offset: "0".to_string(),
            mode: Mode::Add,
        }
    }

    /// Заполняет черновик значениями фичи (неизменяемые поля остаются как есть,
    /// если фича `None`). `source` — исходный JSON фичи с выражениями: строки
    /// показываются в полях вместо разрешённых чисел.
    fn sync(&mut self, feature: Option<&Feature>, source: Option<&serde_json::Value>) {
        let Some(feature) = feature else {
            return;
        };
        match feature.kind.clone() {
            FeatureKind::Box { size, at, mode } => {
                self.size = std::array::from_fn(|i| source_text(source, "size", Some(i), size[i]));
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Cylinder {
                radius,
                height,
                at,
                mode,
                ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.height = source_text(source, "height", None, height);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Sphere {
                radius, at, mode, ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Cone {
                radius,
                height,
                at,
                mode,
                ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.height = source_text(source, "height", None, height);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::SketchExtrude {
                height, at, mode, ..
            } => {
                self.height = source_text(source, "height", None, height);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Revolve {
                angle_deg,
                at,
                mode,
                ..
            } => {
                // Угол живёт в поле `height`: отдельного поля в черновике нет,
                // а в редакторе это единственный числовой параметр фичи.
                self.height = source_text(source, "angle_deg", None, angle_deg);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::FilletAll { radius } => {
                self.radius = source_text(source, "radius", None, radius);
            }
            FeatureKind::ChamferAll { distance } => {
                self.radius = source_text(source, "distance", None, distance);
            }
            FeatureKind::Hole {
                radius,
                depth,
                at,
                mode,
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.depth = depth
                    .map(|depth| source_text(source, "depth", None, depth))
                    .unwrap_or_default();
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Extrude {
                height,
                symmetric,
                on_plane,
                at,
                mode,
                ..
            } => {
                self.height = source_text(source, "height", None, height);
                self.symmetric = symmetric;
                self.on_plane = on_plane.unwrap_or_else(|| "xy".to_string());
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Shell {
                thickness,
                open_top,
            } => {
                self.thickness = source_text(source, "thickness", None, thickness);
                self.open_top = open_top;
            }
            FeatureKind::FilletEdges { radius, edges } => {
                self.radius = source_text(source, "radius", None, radius);
                self.edges = serde_json::to_string(&edges).unwrap_or_default();
            }
            FeatureKind::ChamferEdges { distance, edges } => {
                self.radius = source_text(source, "distance", None, distance);
                self.edges = serde_json::to_string(&edges).unwrap_or_default();
            }
            FeatureKind::LinearPattern {
                of,
                dx,
                dy,
                dz,
                count,
            } => {
                self.of = of.to_string();
                self.count = count.to_string();
                self.step = [
                    source_text(source, "dx", None, dx),
                    source_text(source, "dy", None, dy),
                    source_text(source, "dz", None, dz),
                ];
            }
            FeatureKind::Mirror { of, plane, offset } => {
                self.of = of.to_string();
                self.mirror_plane = plane;
                self.offset = source_text(source, "offset", None, offset);
            }
            FeatureKind::Step { at, mode, .. } => {
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Loft { mode, .. } => {
                self.mode = mode;
            }
            FeatureKind::Sweep { mode, .. } => {
                self.mode = mode;
            }
            FeatureKind::Coil {
                radius, at, mode, ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Scale { .. }
            | FeatureKind::Split { .. }
            | FeatureKind::Offset { .. }
            | FeatureKind::Thread { .. }
            | FeatureKind::Text { .. }
            | FeatureKind::Rib { .. } => {}
        }
    }

    /// Меняет выбранную фичу и подтягивает её параметры в черновик.
    fn select(
        &mut self,
        index: Option<usize>,
        feature: Option<&Feature>,
        source: Option<&serde_json::Value>,
    ) {
        self.selected = index;
        if feature.is_some() {
            self.sync(feature, source);
        }
    }

    /// Собирает новую фичу того же типа из полей черновика; `base` даёт
    /// неизменяемые поля (`segments`, `id`, `name`, `enabled`) и определяет
    /// вариант `FeatureKind`. В числовых полях допускаются числа и выражения:
    /// они вычисляются по `env`, а исходные строки возвращаются вторым
    /// элементом как JSON для `expression_sources`.
    fn parse(
        &self,
        base: &Feature,
        env: &BTreeMap<String, f64>,
    ) -> Result<(Feature, Option<serde_json::Value>), CadError> {
        let mut parser = FieldParser {
            env,
            expressions: Vec::new(),
        };
        let at_paths = [
            feature_field_path(&base.kind, "at_x").ok(),
            feature_field_path(&base.kind, "at_y").ok(),
            feature_field_path(&base.kind, "at_z").ok(),
        ];
        let at = [
            parser.float_opt("at.x", at_paths[0], &self.at[0])?,
            parser.float_opt("at.y", at_paths[1], &self.at[1])?,
            parser.float_opt("at.z", at_paths[2], &self.at[2])?,
        ];
        let mode = self.mode;
        let kind = match base.kind.clone() {
            FeatureKind::Box { .. } => FeatureKind::Box {
                size: [
                    parser.float("size.x", JsonPath::Item("size", 0), &self.size[0])?,
                    parser.float("size.y", JsonPath::Item("size", 1), &self.size[1])?,
                    parser.float("size.z", JsonPath::Item("size", 2), &self.size[2])?,
                ],
                at,
                mode,
            },
            FeatureKind::Cylinder { segments, .. } => FeatureKind::Cylinder {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Sphere { segments, .. } => FeatureKind::Sphere {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Cone { segments, .. } => FeatureKind::Cone {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Extrude { profile, .. } => FeatureKind::Extrude {
                profile,
                height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                symmetric: self.symmetric,
                on_plane: parse_optional_plane(&self.on_plane),
                at,
                mode,
            },
            FeatureKind::SketchExtrude { sketch, .. } => FeatureKind::SketchExtrude {
                sketch,
                height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                at,
                mode,
            },
            FeatureKind::Revolve { profile, .. } => FeatureKind::Revolve {
                profile,
                angle_deg: parser.float(
                    "angle_deg",
                    JsonPath::Scalar("angle_deg"),
                    &self.height,
                )?,
                at,
                mode,
            },
            FeatureKind::FilletAll { .. } => FeatureKind::FilletAll {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
            },
            FeatureKind::ChamferAll { .. } => FeatureKind::ChamferAll {
                distance: parser.float("distance", JsonPath::Scalar("distance"), &self.radius)?,
            },
            FeatureKind::Hole { .. } => FeatureKind::Hole {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                depth: if self.depth.trim().is_empty() {
                    None
                } else {
                    Some(parser.float("depth", JsonPath::Scalar("depth"), &self.depth)?)
                },
                at,
                mode,
            },
            FeatureKind::Shell { .. } => FeatureKind::Shell {
                thickness: parser.float(
                    "thickness",
                    JsonPath::Scalar("thickness"),
                    &self.thickness,
                )?,
                open_top: self.open_top,
            },
            FeatureKind::FilletEdges { .. } => FeatureKind::FilletEdges {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                edges: parse_edges(&self.edges)?,
            },
            FeatureKind::ChamferEdges { .. } => FeatureKind::ChamferEdges {
                distance: parser.float("distance", JsonPath::Scalar("distance"), &self.radius)?,
                edges: parse_edges(&self.edges)?,
            },
            FeatureKind::LinearPattern { .. } => FeatureKind::LinearPattern {
                of: parser.uint("of", &self.of)? as usize,
                dx: parser.float("dx", JsonPath::Scalar("dx"), &self.step[0])?,
                dy: parser.float("dy", JsonPath::Scalar("dy"), &self.step[1])?,
                dz: parser.float("dz", JsonPath::Scalar("dz"), &self.step[2])?,
                count: parser.uint("count", &self.count)?,
            },
            FeatureKind::Mirror { .. } => FeatureKind::Mirror {
                of: parser.uint("of", &self.of)? as usize,
                plane: self.mirror_plane.trim().to_string(),
                offset: parser.float("offset", JsonPath::Scalar("offset"), &self.offset)?,
            },
            FeatureKind::Step { path, scale, .. } => FeatureKind::Step {
                path,
                at,
                scale,
                mode,
            },
            FeatureKind::Loft {
                sections, ruled, ..
            } => FeatureKind::Loft {
                sections,
                ruled,
                mode,
            },
            FeatureKind::Sweep {
                profile,
                path,
                frame,
                ..
            } => FeatureKind::Sweep {
                profile,
                path,
                frame,
                mode,
            },
            FeatureKind::Coil {
                wire_radius,
                pitch,
                turns,
                axis,
                handedness,
                ..
            } => FeatureKind::Coil {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                wire_radius,
                pitch,
                turns,
                at,
                axis,
                handedness,
                mode,
            },
            FeatureKind::Scale { factor, center } => FeatureKind::Scale { factor, center },
            FeatureKind::Split {
                point,
                normal,
                keep,
            } => FeatureKind::Split {
                point,
                normal,
                keep,
            },
            FeatureKind::Offset { distance } => FeatureKind::Offset { distance },
            FeatureKind::Thread { .. } | FeatureKind::Text { .. } | FeatureKind::Rib { .. } => {
                base.kind.clone()
            }
        };
        let feature = Feature {
            id: base.id,
            name: base.name.clone(),
            enabled: base.enabled,
            folder: base.folder,
            kind,
        };
        let source = if parser.expressions.is_empty() {
            None
        } else {
            let mut value = serde_json::to_value(&feature)
                .map_err(|err| CadError::InvalidParameter(format!("сериализация фичи: {err}")))?;
            for (path, text) in &parser.expressions {
                if !path.set_string(&mut value, text) {
                    return Err(CadError::InvalidParameter(format!(
                        "поле фичи для выражения «{text}» не найдено"
                    )));
                }
            }
            Some(value)
        };
        Ok((feature, source))
    }
}

/// Черновик окна «Параметры»: строки таблицы и поля нового параметра.
#[derive(Debug, Clone, Default)]
struct ParameterRow {
    /// Имя параметра.
    name: String,
    /// Текст выражения или числа (редактируется в поле).
    expression: String,
    /// Вычисленное значение, если выражение разрешилось.
    resolved: Option<f64>,
    /// Текст ошибки выражения, если есть.
    error: Option<String>,
}

/// Состояние окна «Параметры» в [`QcApp`].
#[derive(Debug, Clone, Default)]
struct ParametersEditor {
    /// Текущие параметры детали.
    rows: Vec<ParameterRow>,
    /// Имя нового параметра.
    new_name: String,
    /// Значение нового параметра (число или выражение).
    new_value: String,
    /// Текст последней ошибки окна.
    error: Option<String>,
}

/// Состояние мастера отверстий.
#[derive(Debug, Clone)]
struct HoleWizard {
    /// Индекс выбранного крепежа в [`BOLT_TABLE`].
    bolt: usize,
    /// Сквозное (true) или глухое отверстие.
    through: bool,
    /// Глубина глухого отверстия, мм.
    depth: f64,
    /// Координата X центра, мм.
    x: f64,
    /// Координата Y центра, мм.
    y: f64,
}

impl Default for HoleWizard {
    fn default() -> Self {
        Self {
            bolt: 2, // M3
            through: true,
            depth: 10.0,
            x: 0.0,
            y: 0.0,
        }
    }
}

/// Решение пользователя в диалоге несохранённых изменений.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedDecision {
    /// Сохранить текущую деталь и выполнить отложенное действие.
    Save,
    /// Не сохранять и выполнить отложенное действие.
    Discard,
    /// Отменить действие, оставить всё как есть.
    Cancel,
}

/// Отложенное действие, которое ждёт решения о несохранённых правках.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingAction {
    Open(PathBuf),
    OpenExample(String),
    NewPart,
    Close,
}

impl PendingAction {
    fn verb(&self) -> &'static str {
        match self {
            Self::Open(_) | Self::OpenExample(_) => "открыть",
            Self::NewPart => "создать",
            Self::Close => "выйти",
        }
    }
}

/// Запрос действия при наличии несохранённых правок.
#[derive(Debug, Clone)]
struct PendingUnsaved {
    action: PendingAction,
    label: String,
}

/// Предложение восстановления из автосохранения (баннер сверху окна).
#[derive(Debug, Clone)]
struct PendingRestore {
    /// Найденный файл автосохранения.
    autosave_path: PathBuf,
    /// Основной файл детали; `None` — деталь ещё не сохранялась.
    target_path: Option<PathBuf>,
    /// Время записи автосохранения для показа в баннере.
    modified: SystemTime,
}

/// Одна деталь на плите (GUI): тело, сетка и позиция на столе.
pub struct PlateItem {
    /// Путь к исходному `part.json`.
    pub path: PathBuf,
    /// Уникальное имя на плите (дубликаты получают суффикс `_2`, `_3`, …).
    pub name: String,
    /// Построенное тело детали.
    pub solid: Solid,
    /// Сетка для вьюпорта (тесселяция детали).
    pub mesh: MeshData,
    /// Габариты готовой детали `[X, Y, Z]`, мм.
    pub size: [f64; 3],
    /// Объём тела, мм³.
    pub volume: f64,
    /// Позиция на столе после автораскладки (`None` — ещё не разложена).
    pub placement: Option<Placement>,
}

impl PlateItem {
    /// Габарит детали с учётом поворота: `(ширина по X, глубина по Y)`, мм.
    pub fn placed_size(&self) -> (f64, f64) {
        match self.placement {
            Some(p) if p.rotated => (self.size[1], self.size[0]),
            _ => (self.size[0], self.size[1]),
        }
    }
}

/// Состояние плиты: детали на столе.
struct PlateState {
    items: Vec<PlateItem>,
}

/// Поле числового параметра шаблона на карточке окна «Шаблоны».
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateParamField {
    /// Имя параметра в `template.json` (`length`, `wall`, …).
    pub name: String,
    /// Подпись для человека из `param_specs` (может быть пустой).
    pub label: String,
    /// Значение по умолчанию из `template.json`.
    pub default: f64,
    /// Минимальное допустимое значение (`None` — без границы).
    pub min: Option<f64>,
    /// Максимальное допустимое значение (`None` — без границы).
    pub max: Option<f64>,
    /// Шаг для поля ввода.
    pub step: f64,
    /// Требуется целое значение.
    pub integer: bool,
}

/// Переключатель шаблона (`variant`) на карточке окна «Шаблоны».
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateVariantField {
    /// Имя переключателя (`variant`).
    pub name: String,
    /// Допустимые значения (`magnet`, `plain`, `screw`).
    pub options: Vec<String>,
    /// Значение по умолчанию.
    pub default: String,
}

/// Карточка шаблона печати для окна «Шаблоны».
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateCard {
    /// Машинное имя шаблона (`enclosure`, `gridfinity-box`).
    pub name: String,
    /// Название для человека (`title`).
    pub title: String,
    /// Тип генератора (`enclosure`, `gridfinity`).
    pub kind: String,
    /// Краткое описание: `title` и описания частей (`parts[].note`).
    pub description: String,
    /// Выходные файлы частей (`body.json`, `lid.json`, …).
    pub parts: Vec<String>,
    /// Числовые параметры с дефолтами и диапазонами.
    pub params: Vec<TemplateParamField>,
    /// Строковые переключатели.
    pub variants: Vec<TemplateVariantField>,
}

impl TemplateCard {
    /// Собирает карточку из разобранного `template.json`.
    fn from_def(def: &template::TemplateDef) -> Self {
        let parts_text = def
            .parts
            .iter()
            .map(|part| {
                if part.note.is_empty() {
                    part.file.clone()
                } else {
                    format!("{} — {}", part.file, part.note)
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        let description = if parts_text.is_empty() {
            def.title.clone()
        } else {
            format!("{}: {}", def.title, parts_text)
        };
        let params = def
            .parameters
            .iter()
            .map(|(name, default)| {
                let spec = def.param_specs.get(name);
                TemplateParamField {
                    name: name.clone(),
                    label: spec.map(|spec| spec.label.clone()).unwrap_or_default(),
                    default: *default,
                    min: spec.map(|spec| spec.min),
                    max: spec.map(|spec| spec.max),
                    step: spec
                        .map(|spec| if spec.step > 0.0 { spec.step } else { 1.0 })
                        .unwrap_or(1.0),
                    integer: spec.map(|spec| spec.integer).unwrap_or(false),
                }
            })
            .collect();
        let variants = def
            .variants
            .iter()
            .map(|(name, spec)| TemplateVariantField {
                name: name.clone(),
                options: spec.options.clone(),
                default: spec.default.clone(),
            })
            .collect();
        Self {
            name: def.name.clone(),
            title: def.title.clone(),
            kind: def.kind.as_str().to_string(),
            description,
            parts: def.parts.iter().map(|part| part.file.clone()).collect(),
            params,
            variants,
        }
    }
}

/// Запрос из карточки шаблона: имя, параметры и переключатели.
type TemplateRequest = (String, BTreeMap<String, f64>, BTreeMap<String, String>);

/// Состояние окна «Шаблоны»: карточки и введённые значения полей.
#[derive(Debug, Default)]
struct TemplatesPanelState {
    cards: Vec<TemplateCard>,
    /// Значения числовых полей по имени шаблона и имени параметра.
    values: BTreeMap<String, BTreeMap<String, f64>>,
    /// Выбранные переключатели по имени шаблона и имени переключателя.
    variant_pick: BTreeMap<String, BTreeMap<String, String>>,
    loaded: bool,
    error: Option<String>,
    message: Option<String>,
}

/// Приложение eframe: 3D-вьюпорт + боковая панель детали.
pub struct QcApp {
    part: Option<Part>,
    /// Текущий файл детали; `None` — деталь ещё не сохранялась в файл.
    part_path: Option<PathBuf>,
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

    /// Заголовок окна: имя файла и пометка несохранённых правок.
    pub fn window_title(&self) -> String {
        if self.part.is_none() {
            return WINDOW_TITLE.to_string();
        }
        let name = self
            .part_path
            .as_deref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Без имени");
        if self.has_unsaved_changes() {
            format!("Qubite CAD — {name} * (не сохранено)")
        } else {
            format!("Qubite CAD — {name}")
        }
    }

    /// Есть ли несохранённые правки текущей детали.
    pub fn has_unsaved_changes(&self) -> bool {
        self.part.is_some() && self.unsaved
    }

    /// Описание отложенного действия, ждущего подтверждения из-за
    /// несохранённых правок (`None`, если диалог не показан).
    pub fn pending_unsaved(&self) -> Option<&str> {
        self.pending_unsaved
            .as_ref()
            .map(|pending| pending.label.as_str())
    }

    /// Запрос открыть файл: при несохранённых правках действие откладывается
    /// до [`QcApp::confirm_unsaved`], иначе файл открывается сразу.
    ///
    /// # Errors
    /// Ошибки [`QcApp::load_part`], если открытие выполняется сразу.
    pub fn request_open(&mut self, path: &Path) -> Result<(), CadError> {
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(
                PendingAction::Open(path.to_path_buf()),
                format!("открытие файла «{}»", path.display()),
            );
            return Ok(());
        }
        self.load_part(path)
    }

    /// Запрос открыть встроенный пример с той же защитой несохранённого.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] для неизвестного/отсутствующего
    /// примера; иначе — ошибки загрузки файла.
    pub fn request_open_example(&mut self, name: &str) -> Result<(), CadError> {
        if !EXAMPLE_PARTS.contains(&name) {
            return self.fail(CadError::InvalidParameter(format!(
                "неизвестный встроенный пример «{name}»"
            )));
        }
        let Some(path) = example_path(name) else {
            return self.fail(CadError::InvalidParameter(format!(
                "пример «{name}» не найден: нет examples/parts/{name}.json"
            )));
        };
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(
                PendingAction::OpenExample(name.to_string()),
                format!("открытие примера «{name}»"),
            );
            return Ok(());
        }
        self.load_part(&path)
    }

    /// Запрос создать новую деталь: при несохранённых правках ждёт решения.
    ///
    /// # Errors
    /// Ошибки [`QcApp::new_part`], если создание выполняется сразу.
    pub fn request_new_part(&mut self) -> Result<(), CadError> {
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(PendingAction::NewPart, "создание новой детали".to_string());
            return Ok(());
        }
        self.new_part()
    }

    /// Запрос закрыть окно: при несохранённых правках ставит диалог
    /// подтверждения, иначе разрешает выход.
    pub fn request_close(&mut self) {
        if self.close_approved {
            return;
        }
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(PendingAction::Close, "закрытие окна".to_string());
        } else {
            self.close_approved = true;
        }
    }

    /// Выход подтверждён (можно слать `ViewportCommand::Close`).
    pub fn close_approved(&self) -> bool {
        self.close_approved
    }

    fn set_pending_unsaved(&mut self, action: PendingAction, label: String) {
        self.pending_unsaved = Some(PendingUnsaved { action, label });
    }

    /// Принимает решение в диалоге несохранённых изменений и выполняет
    /// отложенное действие (открытие/пример/новая деталь/закрытие).
    ///
    /// При `Save` деталь сохраняется в текущий путь (или `save_path` для
    /// несохранённой); ошибка сохранения оставляет диалог открытым.
    ///
    /// # Errors
    /// Ошибка сохранения текущей детали или отложенного действия.
    pub fn confirm_unsaved(&mut self, decision: UnsavedDecision) -> Result<(), CadError> {
        let Some(pending) = self.pending_unsaved.take() else {
            return Ok(());
        };
        match decision {
            UnsavedDecision::Cancel => Ok(()),
            UnsavedDecision::Discard => self.execute_pending(pending.action),
            UnsavedDecision::Save => {
                let target = self.part_path.clone().or_else(|| {
                    let text = self.save_path.trim();
                    (!text.is_empty()).then(|| PathBuf::from(text))
                });
                let Some(target) = target else {
                    self.pending_unsaved = Some(pending);
                    return self.fail(CadError::InvalidParameter(
                        "путь сохранения part.json пуст".to_string(),
                    ));
                };
                match self.save_part(&target) {
                    Ok(()) => {
                        self.path_input = target.display().to_string();
                        self.save_path = target.display().to_string();
                        self.execute_pending(pending.action)
                    }
                    Err(err) => {
                        self.pending_unsaved = Some(pending);
                        self.status = Status::Error(err.to_string());
                        Err(err)
                    }
                }
            }
        }
    }

    fn execute_pending(&mut self, action: PendingAction) -> Result<(), CadError> {
        match action {
            PendingAction::Open(path) => self.load_part(&path),
            PendingAction::OpenExample(name) => {
                let Some(path) = example_path(&name) else {
                    return self.fail(CadError::InvalidParameter(format!(
                        "пример «{name}» не найден: нет examples/parts/{name}.json"
                    )));
                };
                self.load_part(&path)
            }
            PendingAction::NewPart => self.new_part(),
            PendingAction::Close => {
                self.close_approved = true;
                Ok(())
            }
        }
    }

    /// Существующие файлы из списка недавних (новые сверху).
    pub fn recent_files(&self) -> Vec<PathBuf> {
        self.recent.existing()
    }

    /// Все записи списка недавних (включая отсутствующие файлы).
    pub fn recent_files_all(&self) -> &[PathBuf] {
        self.recent.entries()
    }

    /// Подменяет путь хранения списка недавних (для тестов/изоляции).
    pub fn set_recent_path(&mut self, path: PathBuf) {
        self.recent = RecentFiles::load(path);
    }

    /// Запоминает путь в списке недавних и сохраняет его (ошибки не ломают
    /// открытие/сохранение детали).
    fn remember_recent(&mut self, path: &Path) {
        if self.recent.add(path) {
            let _ = self.recent.save();
        }
    }

    /// Заполняет пути экспорта/сохранения по пути `part.json`.
    fn set_paths_for(&mut self, path: &Path) {
        self.path_input = path.display().to_string();
        self.save_path = path.display().to_string();
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("part");
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        self.step_path = dir.join(format!("{stem}.step")).display().to_string();
        self.stl_path = dir.join(format!("{stem}.stl")).display().to_string();
        self.threemf_path = dir.join(format!("{stem}.3mf")).display().to_string();
        self.slice_output = dir.join(format!("{stem}.gcode")).display().to_string();
    }

    /// Проверяет автосохранение рядом с открытым файлом и ставит баннер.
    fn check_restore_for(&mut self, part_path: &Path) {
        let autosave_path = autosave_path_for(part_path);
        if !should_restore(part_path, &autosave_path, SystemTime::now()) {
            return;
        }
        if let Ok(meta) = fs::metadata(&autosave_path)
            && let Ok(modified) = meta.modified()
        {
            self.pending_restore = Some(PendingRestore {
                autosave_path,
                target_path: Some(part_path.to_path_buf()),
                modified,
            });
        }
    }

    /// Проверяет автосохранение несохранённой детали в кэше (при старте).
    fn check_untitled_autosave(&mut self) {
        let autosave_path = autosave_path_for(Path::new(""));
        if !should_restore(Path::new(""), &autosave_path, SystemTime::now()) {
            return;
        }
        if let Ok(meta) = fs::metadata(&autosave_path)
            && let Ok(modified) = meta.modified()
        {
            self.pending_restore = Some(PendingRestore {
                autosave_path,
                target_path: None,
                modified,
            });
        }
    }

    /// Загружает деталь из файла: читает JSON, строит тело и сетку, вписывает
    /// камеру. При ошибке статус становится [`Status::Error`], а уже
    /// показанная деталь остаётся на экране.
    pub fn load_part(&mut self, path: &Path) -> Result<(), CadError> {
        let part = match Part::from_file(path) {
            Ok(part) => part,
            Err(err) => {
                self.status = Status::Error(err.to_string());
                return Err(err);
            }
        };
        self.load_part_with(part)?;
        self.set_paths_for(path);
        self.part_path = Some(path.to_path_buf());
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
        Ok(())
    }

    /// Принимает уже разобранную деталь (из файла с `base_dir` или из строки).
    fn load_part_with(&mut self, part: Part) -> Result<(), CadError> {
        let report = part.evaluate_report();
        self.part = Some(part);
        self.sketch = None;
        if let Err(err) = self.apply_report(report) {
            self.status = Status::Error(err.to_string());
            return Err(err);
        }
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
        io::export_step(self.require_solid()?, path)
    }

    /// Экспортирует текущее тело в бинарный STL с тем же допуском, что и
    /// вьюпорт-сетка.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена, иначе — ошибки
    /// [`crate::io::export_stl`].
    pub fn export_stl(&self, path: &Path) -> Result<(), CadError> {
        let solid = self.require_solid()?;
        let tolerance = self
            .stats
            .map(|stats| stats.tolerance)
            .unwrap_or(DEFAULT_TESSELLATION);
        io::export_stl(solid, path, tolerance)
    }

    fn require_solid(&self) -> Result<&Solid, CadError> {
        self.solid().ok_or_else(|| {
            CadError::InvalidParameter("нет загруженной детали — загрузите part.json".to_string())
        })
    }

    // ---- редактирование детали ----

    /// Меняет числовой параметр фичи `index` и сразу пересобирает деталь.
    ///
    /// Ключи (регистр и `.`/`_` не важны):
    /// - `Box`: `size_x`/`size_y`/`size_z` (алиасы `x`/`y`/`z`), `at_x`/`at_y`/`at_z`;
    /// - `Cylinder`/`Cone`: `radius` (`r`), `height` (`h`), `at_x`/`at_y`/`at_z`;
    /// - `Sphere`: `radius` (`r`), `at_x`/`at_y`/`at_z`.
    ///
    /// При ошибке разбора/построения статус — [`Status::Error`], а `part`,
    /// тело, сетка и камера остаются прежними.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена, индекс или
    /// ключ неверны либо значение не проходит проверку ядра.
    pub fn set_feature_param(
        &mut self,
        index: usize,
        key: &str,
        value: f64,
    ) -> Result<(), CadError> {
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
        if let Err(err) = feature.set_param(key, value) {
            return self.fail(err);
        }
        if let Err(err) = validate_kind(&feature.kind) {
            return self.fail(err);
        }
        let id = feature.id;
        part.clear_feature_expression_source(id);
        let label = format!("изменить {key}");
        self.commit_part(part, &label)
    }

    /// Устанавливает числовое поле фичи `index` из строки: число или выражение
    /// (например, `width/2`). Выражение проверяется и сразу вычисляется, а его
    /// исходная строка сохраняется в `expression_sources` (`to_json` пишет её
    /// обратно в поле). Числовая строка заменяет выражение числом. При ошибке
    /// (неизвестный параметр, синтаксис, недопустимое значение ядра) статус —
    /// [`Status::Error`], а деталь не меняется.
    ///
    /// Ключи те же, что у [`QcApp::set_feature_param`].
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если нет детали, индекс/ключ неверны
    /// или выражение не разрешается.
    pub fn set_feature_expression(
        &mut self,
        index: usize,
        key: &str,
        raw: &str,
    ) -> Result<(), CadError> {
        let mut part = match self.part.clone() {
            Some(part) => part,
            None => {
                return self.fail(CadError::InvalidParameter(
                    "нет загруженной детали — загрузите part.json".to_string(),
                ));
            }
        };
        let Some(feature) = part.features.get(index).cloned() else {
            return self.fail(CadError::InvalidParameter(format!(
                "фича {index}: в детали {} фич(и)",
                part.features.len()
            )));
        };
        let path = match feature_field_path(&feature.kind, key) {
            Ok(path) => path,
            Err(err) => return self.fail(err),
        };
        let text = raw.trim();
        if text.is_empty() {
            return self.fail(CadError::InvalidParameter(format!(
                "поле «{key}»: пустое значение"
            )));
        }
        let mut value = part.feature_value_preserving_expressions(&feature);
        if text.parse::<f64>().is_ok() {
            let number = match parse_number(key, text) {
                Ok(number) => number,
                Err(err) => return self.fail(err),
            };
            if !path.set_number(&mut value, number) {
                return self.fail(CadError::InvalidParameter(format!(
                    "фича {index}: поле «{key}» не найдено"
                )));
            }
        } else if !path.set_string(&mut value, text) {
            return self.fail(CadError::InvalidParameter(format!(
                "фича {index}: поле «{key}» не найдено"
            )));
        }
        let base = format!("features[{index}]");
        let resolved = match crate::part::resolve_feature_value(&value, &part.parameters, &base) {
            Ok(resolved) => resolved,
            Err(err) => return self.fail(err),
        };
        let resolved_feature: Feature = match serde_json::from_value(resolved.clone()) {
            Ok(feature) => feature,
            Err(err) => {
                return self.fail(CadError::InvalidParameter(format!("{base}: {err}")));
            }
        };
        if let Err(err) = validate_kind(&resolved_feature.kind) {
            return self.fail(err);
        }
        let id = feature.id;
        part.features[index] = resolved_feature;
        if value == resolved {
            part.clear_feature_expression_source(id);
        } else {
            part.set_feature_expression_source(id, value);
        }
        self.commit_part(part, &format!("изменить {key}"))
    }

    /// Добавляет или изменяет именованный параметр `name`: число или выражение.
    /// После изменения пересчитываются выражения фич и тело детали.
    /// При ошибке имени/выражения деталь не меняется, текст ошибки — в статусе
    /// и в возвращаемом `Err`.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] — нет детали, недопустимое имя, пустое/
    /// битое выражение, цикл параметров или неизвестный параметр.
    pub fn set_parameter(&mut self, name: &str, raw_value: &str) -> Result<(), CadError> {
        let name = name.trim();
        if let Err(err) = expr::validate_name(name) {
            return self.fail(CadError::InvalidParameter(err.to_string()));
        }
        let value = match parse_parameter_value(raw_value) {
            Ok(value) => value,
            Err(err) => return self.fail(err),
        };
        let Some(mut part) = self.part.clone() else {
            return self.fail(CadError::InvalidParameter(
                "нет загруженной детали — загрузите part.json".to_string(),
            ));
        };
        let mut params = part.parameters.clone();
        params.insert(name.to_string(), value);
        if let Err(err) = part.set_parameters(params) {
            return self.fail(err);
        }
        self.commit_part(part, &format!("параметр {name}"))
    }

    /// Удаляет параметр `name`, если он не используется в выражениях других
    /// параметров и фич (иначе пересчёт возвращает ошибку и параметр остаётся).
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] — нет детали или параметра, либо после
    /// удаления выражения перестают разрешаться.
    pub fn remove_parameter(&mut self, name: &str) -> Result<(), CadError> {
        let name = name.trim();
        let Some(mut part) = self.part.clone() else {
            return self.fail(CadError::InvalidParameter(
                "нет загруженной детали — загрузите part.json".to_string(),
            ));
        };
        if !part.parameters.contains_key(name) {
            return self.fail(CadError::InvalidParameter(format!(
                "параметр «{name}» не найден"
            )));
        }
        let mut params = part.parameters.clone();
        params.remove(name);
        if let Err(err) = part.set_parameters(params) {
            return self.fail(err);
        }
        self.commit_part(part, &format!("удалить параметр {name}"))
    }

    /// Открывает окно «Параметры» и перечитывает таблицу параметров детали.
    pub fn open_parameters_dialog(&mut self) {
        self.reload_parameters_editor();
        self.dialog = Dialog::Params;
    }

    /// Перечитывает таблицу параметров детали в окно «Параметры».
    fn reload_parameters_editor(&mut self) {
        let mut rows = Vec::new();
        if let Some(part) = &self.part {
            let detailed = expr::resolve_parameters_detailed(&part.parameters);
            for (name, value) in &part.parameters {
                rows.push(ParameterRow {
                    name: name.clone(),
                    expression: match value {
                        ParamValue::Number(number) => format_value(*number),
                        ParamValue::Text(text) => text.clone(),
                    },
                    resolved: detailed.values.get(name).copied(),
                    error: detailed
                        .errors
                        .get(name)
                        .map(ToString::to_string)
                        .or_else(|| detailed.fatal.as_ref().map(ToString::to_string)),
                });
            }
        }
        self.params_editor.rows = rows;
        self.params_editor.error = None;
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
            path: path.display().to_string(),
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
        let step_path = path.display().to_string();
        let stl_path = parent.join(format!("{name}.stl")).display().to_string();
        let threemf_path = parent.join(format!("{name}.3mf")).display().to_string();
        let gcode_path = parent.join(format!("{name}.gcode")).display().to_string();
        self.load_part_with(part)?;
        self.part_path = None;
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
    /// Родительские директории создаются автоматически. Запись атомарная:
    /// уникальный temp рядом с целью, `fsync` и `rename`.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена;
    /// [`CadError::Json`] — значения не сериализуются;
    /// [`CadError::Io`] — ошибка записи файла.
    pub fn save_part(&mut self, path: &Path) -> Result<(), CadError> {
        let json = {
            let part = self.part.as_ref().ok_or_else(|| {
                CadError::InvalidParameter("нет загруженной детали — сохранять нечего".to_string())
            })?;
            part.to_json()?
        };
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|source| CadError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        }
        atomic::write_bytes(path, json.as_bytes()).map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        // Успешное сохранение делает автосохранение ненужным.
        let _ = remove_autosave(&autosave_path_for(path));
        self.part_path = Some(path.to_path_buf());
        self.unsaved = false;
        self.autosaved_seq = self.change_seq;
        self.last_autosave_time = self.now_secs();
        self.remember_recent(path);
        Ok(())
    }

    /// Перечитывает деталь из файла в поле пути. При ошибке старое тело
    /// остаётся на экране, статус — [`Status::Error`].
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
        self.load_part(Path::new(&text))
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
        self.part_path = None;
        self.pending_restore = None;
        self.path_input = "part.json".to_string();
        self.save_path = "part.json".to_string();
        self.step_path = "part.step".to_string();
        self.stl_path = "part.stl".to_string();
        self.threemf_path = "part.3mf".to_string();
        self.slice_output = "part.gcode".to_string();
        let report = part.evaluate_report();
        self.part = Some(part);
        self.sketch = None;
        self.editor.selected = None;
        if let Err(err) = self.apply_report(report) {
            self.status = Status::Error(err.to_string());
            return Err(err);
        }
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
        }
        self.undo_stack.clear();
        self.reset_edit_baseline();
        self.mark_changed();
        self.status = Status::Ok(self.report_summary("Новая деталь"));
        Ok(())
    }

    // ---- интерактивный 2D-эскиз ----

    /// Активен ли режим 2D-эскиза.
    pub fn is_sketch_mode(&self) -> bool {
        self.sketch.is_some()
    }

    /// Текущий редактор эскиза (только для чтения), если режим активен.
    pub fn sketch(&self) -> Option<&SketchEditor> {
        self.sketch.as_ref().map(|session| &session.editor)
    }

    /// Изменяемый редактор эскиза — для тестов и внешнего кода.
    pub fn sketch_editor_mut(&mut self) -> Option<&mut SketchEditor> {
        self.sketch.as_mut().map(|session| &mut session.editor)
    }

    /// Входит в режим 2D-эскиза. Если детали нет, эскиз начинается с пустого
    /// холста, а деталь будет создана при «Готово» из первого выдавливания.
    pub fn start_sketch(&mut self) {
        if self.sketch.is_some() {
            return;
        }
        self.dialog = Dialog::None;
        self.sketch = Some(SketchSession::new());
        self.status = Status::Ok("Эскиз: рисуйте контур на сетке".to_string());
    }

    /// Выходит из режима эскиза без создания фичи.
    pub fn cancel_sketch(&mut self) {
        if self.sketch.take().is_none() {
            return;
        }
        if self.part.is_none() {
            self.status = Status::Empty;
        } else {
            self.status = Status::Ok("Эскиз отменён".to_string());
        }
    }

    /// «Готово»: собирает профиль из замкнутого контура и окружностей внутри,
    /// создаёт фичу [`FeatureKind::Extrude`] (polygon/plate/circle) и выходит в
    /// 3D. При ошибке эскиза режим остаётся открытым, причина — в статусе.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если контур не замкнут/пуст, высота
    /// не положительна или построение фичи не удалось.
    pub fn finish_sketch(&mut self) -> Result<(), CadError> {
        let Some(session) = self.sketch.as_ref() else {
            return self.fail(CadError::InvalidParameter(
                "режим эскиза не активен".to_string(),
            ));
        };
        let profile_result = match session.editor.build_profile() {
            Ok(result) => result,
            Err(message) => {
                let text = format!("Эскиз: {message}");
                self.status = Status::Error(text.clone());
                return Err(CadError::InvalidParameter(text));
            }
        };
        let height = session.editor.height;
        if !height.is_finite() || height <= 0.0 {
            let text = format!("Эскиз: высота должна быть положительной, получено {height}");
            self.status = Status::Error(text.clone());
            return Err(CadError::InvalidParameter(text));
        }
        let mode = session.editor.mode;
        let kind = FeatureKind::Extrude {
            profile: profile_result.profile,
            height,
            symmetric: false,
            on_plane: None,
            at: [0.0, 0.0, 0.0],
            mode,
        };
        if let Err(err) = validate_kind(&kind) {
            self.status = Status::Error(format!("Эскиз: {err}"));
            return Err(err);
        }

        if let Some(part) = self.part.clone() {
            let mut candidate = part;
            let index = match Self::insert_active_feature(&mut candidate, kind, Some("Эскиз"))
            {
                Ok(index) => index,
                Err(message) => {
                    self.status = Status::Error(format!("Эскиз: {message}"));
                    return Err(CadError::InvalidParameter(message));
                }
            };
            self.commit_part(candidate, "эскиз: выдавливание")?;
            self.sketch = None;
            let _ = self.select_feature(Some(index));
            if self.failed_at.is_none()
                && let Some(volume) = self.volume()
            {
                self.status = Status::Ok(format!(
                    "Эскиз → выдавливание {height:.2} мм: объём {volume:.2} мм³"
                ));
            }
            return Ok(());
        }

        // Детали ещё нет — создаём её с первой фичей-выдавливанием.
        let mut part = crate::template::build_part("Деталь", vec![kind]);
        part.features[0].name = Some("Эскиз".to_string());
        let report = part.evaluate_report();
        if report.failed_at.is_some() {
            let message = match report.statuses.first() {
                Some(FeatureStatus::Error { message }) => message.clone(),
                _ => "выдавливание не построилось".to_string(),
            };
            self.status = Status::Error(format!("Эскиз: {message}"));
            return Err(CadError::InvalidParameter(message));
        }
        self.part = Some(part);
        self.sketch = None;
        self.undo_stack.clear();
        self.apply_report(report)?;
        self.mark_changed();
        let _ = self.select_feature(Some(0));
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
        }
        let volume_text = self
            .volume()
            .map(|volume| format!(", объём {volume:.2} мм³"))
            .unwrap_or_default();
        self.status = Status::Ok(format!("Эскиз → выдавливание {height:.2} мм{volume_text}"));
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

    // ---- плита: несколько деталей на столе ----

    /// Число деталей на плите.
    pub fn plate_len(&self) -> usize {
        self.plate.as_ref().map_or(0, |plate| plate.items.len())
    }

    /// Детали плиты (пустой срез, если плита не используется).
    pub fn plate_items(&self) -> &[PlateItem] {
        self.plate
            .as_ref()
            .map_or(&[], |plate| plate.items.as_slice())
    }

    /// Размер стола плиты `(X, Y)`, мм.
    pub fn plate_bed(&self) -> (f64, f64) {
        self.plate_bed
    }

    /// Задаёт размер стола плиты `(X, Y)`, мм.
    pub fn plate_set_bed(&mut self, bed: (f64, f64)) {
        if bed.0.is_finite() && bed.1.is_finite() && bed.0 > 0.0 && bed.1 > 0.0 {
            self.plate_bed = bed;
        }
    }

    /// Зазор между деталями на плите, мм.
    pub fn plate_gap(&self) -> f64 {
        self.plate_gap
    }

    /// Задаёт зазор между деталями на плите, мм.
    pub fn plate_set_gap(&mut self, gap: f64) {
        if gap.is_finite() && gap >= 0.0 {
            self.plate_gap = gap;
        }
    }

    /// Строка статуса/ошибки окна «Плита» после последнего действия.
    pub fn plate_message(&self) -> Option<&str> {
        self.plate_message.as_deref()
    }

    /// Сводная сетка плиты для вьюпорта (если есть детали).
    pub fn plate_mesh(&self) -> Option<&MeshData> {
        self.plate_mesh.as_ref()
    }

    /// Габарит плиты в координатах стола: `(min, max)` по X/Y/Z, мм.
    pub fn plate_bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        let plate = self.plate.as_ref()?;
        if plate.items.is_empty() {
            return None;
        }
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for item in &plate.items {
            let placement = item.placement.unwrap_or(Placement::new(0.0, 0.0, false));
            let (width, depth) = item.placed_size();
            min[0] = min[0].min(placement.x);
            min[1] = min[1].min(placement.y);
            min[2] = min[2].min(0.0);
            max[0] = max[0].max(placement.x + width);
            max[1] = max[1].max(placement.y + depth);
            max[2] = max[2].max(item.size[2]);
        }
        Some((min, max))
    }

    /// Добавляет деталь из `part.json` на плиту.
    ///
    /// # Errors
    /// Ошибка чтения/построения детали или тесселяции (текст для окна «Плита»).
    pub fn plate_add(&mut self, path: &Path) -> Result<(), String> {
        let part = Part::from_file(path).map_err(|err| err.to_string())?;
        let solid = part.evaluate().map_err(|err| err.to_string())?;
        let [min, max] = solid.bounding_box();
        let size = [max.x - min.x, max.y - min.y, max.z - min.z];
        let stats = ModelStats::from_solid(&solid);
        let mesh = MeshData::from_solid(&solid, stats.tolerance).map_err(|err| err.to_string())?;
        let volume = solid.volume();
        let base_name = if part.name.trim().is_empty() {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("part")
                .to_string()
        } else {
            part.name.clone()
        };
        let plate = self.plate.get_or_insert(PlateState { items: Vec::new() });
        let mut name = base_name.clone();
        let mut suffix = 2;
        while plate.items.iter().any(|item| item.name == name) {
            name = format!("{base_name}_{suffix}");
            suffix += 1;
        }
        plate.items.push(PlateItem {
            path: path.to_path_buf(),
            name: name.clone(),
            solid,
            mesh,
            size,
            volume,
            placement: None,
        });
        self.plate_message = Some(format!(
            "Добавлено: {name} ({:.1}×{:.1}×{:.1} мм)",
            size[0], size[1], size[2]
        ));
        match self.layout_plate() {
            Ok(()) => self.refresh_plate_mesh(),
            Err(err) => {
                self.plate_message = Some(format!("Ошибка: {err}"));
                self.refresh_plate_mesh();
            }
        }
        Ok(())
    }

    /// Убирает деталь с плиты по индексу (0-based).
    ///
    /// # Errors
    /// Плита пуста или индекса нет.
    pub fn plate_remove(&mut self, index: usize) -> Result<(), String> {
        let Some(plate) = self.plate.as_mut() else {
            return Err("плита пуста".to_string());
        };
        if index >= plate.items.len() {
            return Err(format!("нет детали с номером {}", index + 1));
        }
        let removed = plate.items.remove(index);
        if plate.items.is_empty() {
            self.plate = None;
            self.plate_mesh = None;
            self.plate_message = Some(format!("Убрано: {}; плита пуста", removed.name));
            self.dirty = true;
            if let Some(stats) = self.stats {
                self.camera.fit(stats.bbox);
            }
            return Ok(());
        }
        self.plate_message = Some(format!(
            "Убрано: {}; осталось {}",
            removed.name,
            self.plate_len()
        ));
        match self.layout_plate() {
            Ok(()) => self.refresh_plate_mesh(),
            Err(err) => {
                self.plate_message = Some(format!("Ошибка: {err}"));
                self.refresh_plate_mesh();
            }
        }
        Ok(())
    }

    /// Очищает плиту (вьюпорт возвращается к текущей детали).
    pub fn plate_clear(&mut self) {
        self.plate = None;
        self.plate_mesh = None;
        self.plate_message = Some("Плита очищена".to_string());
        self.dirty = true;
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
        }
    }

    /// Раскладывает детали плиты полками ([`pack_plate`]) на столе `plate_bed`
    /// с зазором `plate_gap`.
    fn layout_plate(&mut self) -> Result<(), String> {
        let Some(plate) = self.plate.as_ref() else {
            return Ok(());
        };
        let items: Vec<PackItem> = plate
            .items
            .iter()
            .map(|item| PackItem::new(item.name.clone(), item.size[0], item.size[1], item.size[2]))
            .collect();
        let placements = pack_plate(&items, self.plate_bed, self.plate_gap)?;
        if let Some(plate) = self.plate.as_mut() {
            for (item, placement) in plate.items.iter_mut().zip(placements) {
                item.placement = Some(placement);
            }
        }
        Ok(())
    }

    /// Габарит для вписывания камеры: плита (если активна) или текущая деталь.
    fn active_camera_bbox(&self) -> Option<([f32; 3], [f32; 3])> {
        if self.plate_mesh.is_some()
            && let Some((min, max)) = self.plate_bounds()
        {
            return Some((
                [min[0] as f32, min[1] as f32, min[2] as f32],
                [max[0] as f32, max[1] as f32, max[2] as f32],
            ));
        }
        self.stats.map(|stats| stats.bbox)
    }

    /// Пересобирает сводную сетку плиты и вписывает камеру в её габарит.
    fn refresh_plate_mesh(&mut self) {
        self.plate_mesh = self
            .plate
            .as_ref()
            .and_then(|plate| combined_plate_mesh(&plate.items));
        if let Some((min, max)) = self.plate_bounds() {
            self.camera.fit((
                [min[0] as f32, min[1] as f32, min[2] as f32],
                [max[0] as f32, max[1] as f32, max[2] as f32],
            ));
        }
        self.dirty = true;
    }

    /// Автоматически раскладывает детали плиты на столе.
    ///
    /// # Errors
    /// [`pack_plate`] вернул ошибку (деталь больше стола или набор не влезает).
    pub fn plate_auto_layout(&mut self) -> Result<(), String> {
        let result = self.layout_plate();
        self.refresh_plate_mesh();
        match &result {
            Ok(()) => {
                self.plate_message = Some(format!(
                    "Разложено: {} дет. на столе {:.0}×{:.0} мм, зазор {:.1} мм",
                    self.plate_len(),
                    self.plate_bed.0,
                    self.plate_bed.1,
                    self.plate_gap
                ));
            }
            Err(err) => self.plate_message = Some(format!("Ошибка: {err}")),
        }
        result
    }

    /// Экспортирует плиту в 3MF по текущей раскладке (с проверкой стола).
    ///
    /// # Errors
    /// Плита пуста, раскладка не влезает в стол или ошибка записи 3MF.
    pub fn plate_export_3mf(&mut self, path: &Path) -> Result<crate::threemf::PlateStats, String> {
        if self.plate_len() == 0 {
            let message = "плита пуста — добавьте хотя бы одну деталь".to_string();
            self.plate_message = Some(format!("Ошибка: {message}"));
            return Err(message);
        }
        let needs_layout = self
            .plate
            .as_ref()
            .is_some_and(|plate| plate.items.iter().any(|item| item.placement.is_none()));
        if needs_layout {
            if let Err(err) = self.layout_plate() {
                self.plate_message = Some(format!("Ошибка: {err}"));
                return Err(err);
            }
            self.refresh_plate_mesh();
        }
        let outcome = {
            let Some(plate) = self.plate.as_ref() else {
                let message = "плита пуста — добавьте хотя бы одну деталь".to_string();
                self.plate_message = Some(format!("Ошибка: {message}"));
                return Err(message);
            };
            let items: Vec<(&str, &Solid)> = plate
                .items
                .iter()
                .map(|item| (item.name.as_str(), &item.solid))
                .collect();
            let offsets: Vec<Placement> = plate
                .items
                .iter()
                .map(|item| item.placement.unwrap_or(Placement::new(0.0, 0.0, false)))
                .collect();
            let max_height = plate
                .items
                .iter()
                .map(|item| item.size[2])
                .fold(0.0_f64, f64::max)
                .max(1.0);
            let bed = [self.plate_bed.0, self.plate_bed.1, max_height];
            crate::threemf::export_3mf_meshes_placed(
                &items,
                &offsets,
                path,
                DEFAULT_TESSELLATION,
                true,
                Some(bed),
            )
        };
        match outcome {
            Ok(stats) if stats.written => {
                self.plate_message = Some(format!(
                    "3MF плиты записан: {} — {} байт, {} объектов",
                    path.display(),
                    stats.bytes,
                    stats.objects
                ));
                Ok(stats)
            }
            Ok(_) => {
                let message = format!(
                    "плита не помещается в стол {:.0}×{:.0} мм",
                    self.plate_bed.0, self.plate_bed.1
                );
                self.plate_message = Some(format!("Ошибка: {message}"));
                Err(message)
            }
            Err(err) => {
                let message = err.to_string();
                self.plate_message = Some(format!("Ошибка: {message}"));
                Err(message)
            }
        }
    }

    // ---- Шаблоны печати: карточки, создание, отправка на плиту ----

    /// Каталог шаблонов: переопределённый или `examples/templates` как `qc template`.
    fn resolve_templates_root(&self) -> Result<PathBuf, String> {
        match &self.templates_dir {
            Some(dir) => Ok(dir.clone()),
            None => template::resolve_catalog_dir(None).map_err(|err| err.to_string()),
        }
    }

    /// Переопределяет каталог шаблонов (для тестов).
    pub fn set_templates_directory(&mut self, dir: PathBuf) {
        self.templates_dir = Some(dir);
        self.templates.loaded = false;
        self.templates.cards.clear();
    }

    /// Переопределяет корневой каталог раскрытия шаблонов (по умолчанию temp).
    pub fn set_template_output_dir(&mut self, dir: PathBuf) {
        self.template_output_dir = dir;
    }

    /// Показывает окно «Шаблоны» (для тестов: загружает каталог и открывает окно).
    pub fn open_templates_dialog(&mut self) {
        let _ = self.templates_list();
        self.templates.message = None;
        self.dialog = Dialog::Templates;
    }

    /// Список карточек шаблонов из каталога (окно «Шаблоны» и тесты).
    ///
    /// Значения полей ввода инициализируются дефолтами из `template.json`.
    pub fn templates_list(&mut self) -> Result<Vec<TemplateCard>, String> {
        let root = self.resolve_templates_root()?;
        let catalog = Catalog::load(&root).map_err(|err| err.to_string())?;
        let cards: Vec<TemplateCard> = catalog
            .entries()
            .iter()
            .map(|entry| TemplateCard::from_def(&entry.def))
            .collect();
        if cards.is_empty() && !catalog.warnings.is_empty() {
            self.templates.error = Some(format!(
                "каталог шаблонов пуст: {}",
                catalog.warnings.join("; ")
            ));
        }
        let mut values: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        let mut variant_pick: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for card in &cards {
            let entry = values.entry(card.name.clone()).or_default();
            for param in &card.params {
                entry.entry(param.name.clone()).or_insert(param.default);
            }
            let picks = variant_pick.entry(card.name.clone()).or_default();
            for variant in &card.variants {
                picks
                    .entry(variant.name.clone())
                    .or_insert_with(|| variant.default.clone());
            }
        }
        self.templates.cards = cards.clone();
        self.templates.values = values;
        self.templates.variant_pick = variant_pick;
        self.templates.loaded = true;
        self.templates.error = None;
        Ok(cards)
    }

    /// Раскрывает шаблон в отдельный каталог под `template_output_dir`.
    ///
    /// # Errors
    /// Каталог шаблонов не найден, шаблона с именем `id` нет, параметр вне
    /// диапазона или часть не строится — `Err` без изменения детали и плиты.
    fn expand_template_to_temp(
        &self,
        id: &str,
        params: &BTreeMap<String, f64>,
        variants: &BTreeMap<String, String>,
    ) -> Result<Vec<PathBuf>, String> {
        let root = self.resolve_templates_root()?;
        let catalog = Catalog::load(&root).map_err(|err| err.to_string())?;
        let entry = catalog.get(id).ok_or_else(|| {
            let known = catalog
                .entries()
                .iter()
                .map(|entry| entry.def.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "шаблон «{id}» не найден; известные: {}",
                if known.is_empty() {
                    "—".to_string()
                } else {
                    known
                }
            )
        })?;
        let out = self.fresh_template_dir(&entry.def.name);
        let expanded = template::expand_to_dir(&entry.def, params, variants, &out)
            .map_err(|err| err.to_string())?;
        Ok(expanded
            .parts
            .iter()
            .map(|part| part.path.clone())
            .collect())
    }

    /// Уникальный подкаталог раскрытия: `<имя>-<pid>-<счётчик>-<наносек>`.
    fn fresh_template_dir(&self, name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = self
            .template_output_dir
            .join(format!("{name}-{}-{counter}-{nanos}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// Раскрывает шаблон в temp-каталог и открывает первую часть (body) как
    /// текущую деталь. Возвращает пути всех созданных частей.
    ///
    /// # Errors
    /// Неизвестный шаблон, параметр вне диапазона или нестроящаяся часть —
    /// `Err`; состояние детали и плиты не меняется.
    pub fn template_create(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
    ) -> Result<Vec<PathBuf>, String> {
        self.template_create_with(id, params, &BTreeMap::new())
    }

    /// [template_create] с явными переключателями (`variant`).
    pub fn template_create_with(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
        variants: &BTreeMap<String, String>,
    ) -> Result<Vec<PathBuf>, String> {
        let paths = self.expand_template_to_temp(id, params, variants)?;
        if let Some(first) = paths.first() {
            self.load_part(first).map_err(|err| err.to_string())?;
        }
        Ok(paths)
    }

    /// Раскрывает шаблон и кладёт все его части на плиту
    /// (`plate_add` + автораскладка). Текущая деталь не меняется.
    ///
    /// # Errors
    /// Неизвестный шаблон или параметр вне диапазона — `Err` без изменения
    /// детали и плиты.
    pub fn template_plate_add(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
    ) -> Result<Vec<PathBuf>, String> {
        self.template_plate_add_with(id, params, &BTreeMap::new())
    }

    /// [template_plate_add] с явными переключателями (`variant`).
    pub fn template_plate_add_with(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
        variants: &BTreeMap<String, String>,
    ) -> Result<Vec<PathBuf>, String> {
        let paths = self.expand_template_to_temp(id, params, variants)?;
        for path in &paths {
            self.plate_add(path)?;
        }
        self.plate_auto_layout()?;
        Ok(paths)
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

    /// Включён ли разрез вьюпорта по плоскости `Z`.
    pub fn section_enabled(&self) -> bool {
        self.section_enabled
    }

    /// Уровень плоскости разреза по `Z`, мм.
    pub fn section_z(&self) -> f32 {
        self.section_z
    }

    /// Сетка, которая реально уходит в отрисовку: плита, полная или обрезанная
    /// разрезом по `Z`.
    pub fn displayed_mesh(&self) -> Option<&MeshData> {
        if let Some(plate_mesh) = self.plate_mesh.as_ref() {
            Some(plate_mesh)
        } else if self.section_enabled {
            self.section_mesh.as_ref()
        } else {
            self.mesh.as_ref()
        }
    }

    /// Включает или выключает разрез вьюпорта. При включении уровень `z`
    /// ставится в середину габарита детали.
    pub fn set_section_enabled(&mut self, enabled: bool) {
        if self.section_enabled == enabled {
            return;
        }
        self.section_enabled = enabled;
        if enabled && let Some(stats) = self.stats {
            self.section_z = default_section_z(stats.bbox);
        }
        self.rebuild_section_mesh();
        self.dirty = true;
    }

    /// Задаёт уровень разреза `z`, мм; значение зажимается в габарит детали.
    pub fn set_section_z(&mut self, z: f32) {
        if !z.is_finite() {
            return;
        }
        let z = if let Some(stats) = self.stats {
            let (min_z, max_z) = section_z_bounds(stats.bbox);
            if min_z.is_finite() && max_z.is_finite() && min_z <= max_z {
                z.clamp(min_z, max_z)
            } else {
                z
            }
        } else {
            z
        };
        if (self.section_z - z).abs() <= f32::EPSILON {
            return;
        }
        self.section_z = z;
        if self.section_enabled {
            self.rebuild_section_mesh();
            self.dirty = true;
        }
    }

    /// Пересчитывает кэш обрезанной сетки под текущие `section_z` и `mesh`.
    fn rebuild_section_mesh(&mut self) {
        if !self.section_enabled {
            self.section_mesh = None;
            return;
        }
        self.section_mesh = self
            .mesh
            .as_ref()
            .map(|mesh| clip_mesh_by_z(mesh, self.section_z));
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

    /// Синхронизирует заголовок нативного окна с [`QcApp::window_title`].
    fn sync_window_title(&mut self, ctx: &egui::Context) {
        let title = self.window_title();
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    /// Перехватывает запрос закрытия окна при несохранённых правках.
    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if self.close_approved {
            return;
        }
        let requested = ctx.input(|input| input.viewport().close_requested());
        if !requested {
            return;
        }
        if self.pending_unsaved.is_some() || self.has_unsaved_changes() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.pending_unsaved.is_none() {
                self.request_close();
            }
        }
    }

    /// Отправляет `Close`, когда выход подтверждён, ровно один раз.
    fn flush_close(&mut self, ctx: &egui::Context) {
        if self.close_approved && !self.close_sent {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            self.close_sent = true;
        }
    }

    /// Модальное окно подтверждения несохранённых изменений.
    fn unsaved_dialog_ui(&mut self, ctx: &egui::Context) -> Option<UnsavedDecision> {
        let pending = self.pending_unsaved.as_ref()?;
        let label = pending.label.clone();
        let verb = pending.action.verb();
        let part_name = self
            .part
            .as_ref()
            .map(|part| part.name.clone())
            .unwrap_or_else(|| "Деталь".to_string());
        let mut decision = None;
        egui::Window::new("Несохранённые изменения")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(440.0);
                ui.label(format!("Деталь «{part_name}» изменена."));
                ui.label(format!("Сохранить изменения перед действием «{label}»?"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(format!("Сохранить и {verb}")).clicked() {
                        decision = Some(UnsavedDecision::Save);
                    }
                    if ui.button("Не сохранять").clicked() {
                        decision = Some(UnsavedDecision::Discard);
                    }
                    if ui.button("Отмена").clicked() {
                        decision = Some(UnsavedDecision::Cancel);
                    }
                });
            });
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            decision = Some(UnsavedDecision::Cancel);
        }
        decision
    }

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
            if self.pending_unsaved.is_some() {
                ui.ctx().request_repaint();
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
                            if ui.button("Восстановить").clicked() {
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
        let can_export = self.solid().is_some();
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

    /// Элементы управления разрезом: чекбокс «Разрез», ползунок уровня `z`,
    /// подпись «z = X.X мм» и кнопка «Середина». Используются и в меню «Вид»,
    /// и в полосе над вьюпортом.
    fn section_controls(&mut self, ui: &mut egui::Ui) {
        let can_section = self.stats.is_some();
        let mut enabled = self.section_enabled;
        if ui
            .add_enabled(can_section, egui::Checkbox::new(&mut enabled, "Разрез"))
            .on_hover_text("Показать часть детали ниже плоскости z = const")
            .changed()
        {
            self.set_section_enabled(enabled);
        }
        if !self.section_enabled {
            return;
        }
        if let Some(stats) = self.stats {
            let (min_z, max_z) = section_z_bounds(stats.bbox);
            if min_z.is_finite() && max_z.is_finite() && min_z <= max_z {
                let mut z = self.section_z.clamp(min_z, max_z);
                if ui
                    .add(
                        egui::Slider::new(&mut z, section_slider_range(min_z, max_z))
                            .fixed_decimals(1)
                            .show_value(false),
                    )
                    .on_hover_text("Уровень плоскости разреза по Z")
                    .changed()
                {
                    self.set_section_z(z);
                }
                ui.label(format!("z = {:.1} мм", self.section_z));
                if ui
                    .button("Середина")
                    .on_hover_text("Вернуть плоскость разреза в середину габарита")
                    .clicked()
                {
                    self.set_section_z(default_section_z(stats.bbox));
                }
                return;
            }
        }
        ui.label(format!("z = {:.1} мм", self.section_z));
    }

    /// Тулбар под меню: Открыть/Сохранить/Экспорт/Нарезать, Undo/Redo и
    /// «Вписать»; недоступные действия задизейблены.
    fn toolbar(&self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        let has_part = self.part.is_some();
        let can_export = self.solid().is_some();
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
                        egui::TextEdit::singleline(&mut self.save_path)
                            .desired_width(400.0)
                            .hint_text("part.json"),
                    );
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Сохранить").clicked() || enter {
                            action = PanelAction::Save;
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
            PanelAction::Save => {
                let path = PathBuf::from(self.save_path.trim());
                if path.as_os_str().is_empty() {
                    self.status = Status::Error("путь сохранения part.json пуст".to_string());
                } else {
                    let previous_path = self.part_path.clone();
                    match self.save_part(&path) {
                        Ok(()) => {
                            let size = file_size(&path);
                            // Автосохранение прежнего места (кэш несохранённой
                            // детали или старый путь при «Сохранить как»)
                            // больше не нужно.
                            if previous_path.as_deref() != Some(path.as_path()) {
                                match previous_path.as_deref() {
                                    Some(previous) => {
                                        let _ = remove_autosave(&autosave_path_for(previous));
                                    }
                                    None => {
                                        let _ = remove_autosave(&autosave_path_for(Path::new("")));
                                    }
                                }
                            }
                            self.part_path = Some(path.clone());
                            self.autosaved_seq = self.change_seq;
                            self.last_autosave_time = self.now_secs();
                            if self.pending_restore.as_ref().is_some_and(|banner| {
                                banner.target_path.as_deref() == Some(path.as_path())
                            }) {
                                self.pending_restore = None;
                            }
                            // «Сохранить как» делает сохранённый файл текущим:
                            // Reload после этого перечитывает именно его.
                            self.path_input = path.display().to_string();
                            self.save_path = path.display().to_string();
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
                        match self.require_solid() {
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
            PanelAction::SaveAsDialog => self.dialog = Dialog::SaveAs,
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
                    match self.import_step_file(&path) {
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

    /// Проверяет, не пора ли записать автосохранение текущей детали.
    fn poll_autosave(&mut self) {
        if self.part.is_none() || self.change_seq == self.autosaved_seq {
            return;
        }
        let now = self.now_secs();
        let check_time = now.max(self.last_change_time);
        if !needs_autosave(check_time, self.last_autosave_time, AUTOSAVE_INTERVAL_SECS) {
            return;
        }
        let path = match &self.part_path {
            Some(part_path) => autosave_path_for(part_path),
            None => autosave_path_for(Path::new("")),
        };
        let result = match self.part.as_ref() {
            Some(part) => write_autosave(part, &path),
            None => return,
        };
        self.last_autosave_time = now;
        match result {
            Ok(()) => {
                self.autosaved_seq = self.change_seq;
            }
            Err(err) => {
                self.status = Status::Error(format!("автосохранение не удалось: {err}"));
            }
        }
    }

    /// Восстанавливает деталь из найденного автосохранения: путь остаётся
    /// основным файлом, деталь помечается изменённой.
    fn restore_pending_autosave(&mut self) {
        let Some(banner) = self.pending_restore.take() else {
            return;
        };
        let part = match load_autosave(&banner.autosave_path) {
            Ok(part) => part,
            Err(err) => {
                self.status =
                    Status::Error(format!("не удалось восстановить автосохранение: {err}"));
                self.pending_restore = Some(banner);
                return;
            }
        };
        if let Err(err) = self.load_part_with(part) {
            self.status = Status::Error(err.to_string());
            return;
        }
        if let Some(target) = &banner.target_path {
            self.set_paths_for(target);
            self.part_path = Some(target.clone());
        } else {
            self.part_path = None;
        }
        self.mark_changed();
        let note = banner
            .target_path
            .as_ref()
            .map(|path| format!("; Ctrl+S сохранит в {}", path.display()))
            .unwrap_or_default();
        self.status = Status::Ok(format!(
            "Восстановлено из автосохранения от {}{note}",
            format_autosave_time(banner.modified)
        ));
    }

    /// Удаляет найденное автосохранение и закрывает баннер.
    fn discard_pending_autosave(&mut self) {
        let Some(banner) = self.pending_restore.take() else {
            return;
        };
        let removed = remove_autosave(&banner.autosave_path);
        self.status = Status::Ok(if removed {
            "Автосохранение удалено".to_string()
        } else {
            "Автосохранение уже отсутствует".to_string()
        });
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
        if self.solid().is_none() {
            self.slice_error = Some("нет построенного тела для нарезки".to_string());
            return;
        }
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
        let preflight_result = match self.solid() {
            Some(solid) => crate::preflight::preflight(&part, solid, &request),
            None => {
                self.slice_error = Some("нет построенного тела для нарезки".to_string());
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

    /// Левая панель в режиме эскиза: инструменты, список сущностей с
    /// удалением, счётчики, параметры выдавливания и «Готово»/«Отмена».
    fn sketch_side_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        let Some(session) = self.sketch.as_mut() else {
            return action;
        };

        ui.heading("Эскиз");
        ui.separator();
        ui.label(egui::RichText::new("Инструменты").strong());
        ui.horizontal_wrapped(|ui| {
            for tool in [
                SketchTool::Select,
                SketchTool::Line,
                SketchTool::Rect,
                SketchTool::Circle,
                SketchTool::Arc,
            ] {
                let label = if tool.shortcut().is_empty() {
                    tool.label().to_string()
                } else {
                    format!("{} ({})", tool.label(), tool.shortcut())
                };
                if ui
                    .selectable_label(session.editor.tool == tool, label)
                    .clicked()
                {
                    session.editor.set_tool(tool);
                    session.message = None;
                }
            }
        });

        ui.add_space(4.0);
        let (lines, circles, arcs) = session.editor.counts();
        ui.label(format!(
            "Линий: {lines} · окружностей: {circles} · дуг: {arcs} · точек: {}",
            session.editor.point_count()
        ));
        ui.separator();

        ui.label(
            egui::RichText::new(format!("Сущности ({})", session.editor.entities.len())).strong(),
        );
        let descriptions: Vec<String> = session
            .editor
            .entities
            .iter()
            .map(SketchEntity::describe)
            .collect();
        let mut pending_delete: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("qc-sketch-entities")
            .max_height(180.0)
            .show(ui, |ui| {
                if descriptions.is_empty() {
                    ui.weak("Пока пусто — нарисуйте контур на сетке.");
                }
                for (index, text) in descriptions.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let selected = session.editor.selected == Some(index);
                        if ui
                            .selectable_label(selected, format!("{:>2}  {text}", index + 1))
                            .clicked()
                        {
                            session.editor.selected = Some(index);
                            session.editor.tool = SketchTool::Select;
                            session.editor.pending.clear();
                        }
                        if ui
                            .small_button("✕")
                            .on_hover_text("Удалить сущность")
                            .clicked()
                        {
                            pending_delete = Some(index);
                        }
                    });
                }
            });
        if let Some(index) = pending_delete {
            session.editor.delete_entity(index);
        }
        ui.separator();

        ui.label(egui::RichText::new("Выдавливание").strong());
        ui.horizontal(|ui| {
            ui.label("Высота, мм:");
            ui.add(egui::DragValue::new(&mut session.editor.height).speed(0.1));
        });
        ui.horizontal(|ui| {
            ui.label("Режим:");
            egui::ComboBox::from_id_salt("qc-sketch-mode")
                .selected_text(mode_label(session.editor.mode))
                .show_ui(ui, |ui| {
                    for mode in [Mode::Add, Mode::Cut] {
                        ui.selectable_value(&mut session.editor.mode, mode, mode_label(mode));
                    }
                });
        });
        ui.label("Плоскость: XY (начало координат в 0, 0, 0)");
        if let Some(message) = &session.message {
            ui.colored_label(
                egui::Color32::from_rgb(230, 110, 100),
                format!("Ошибка: {message}"),
            );
        }
        ui.separator();

        ui.horizontal(|ui| {
            if ui
                .add_sized([120.0, 30.0], egui::Button::new("Готово (Enter)"))
                .clicked()
            {
                action = PanelAction::SketchDone;
            }
            if ui
                .add_sized([100.0, 30.0], egui::Button::new("Отмена"))
                .clicked()
            {
                action = PanelAction::SketchCancel;
            }
        });
        ui.weak("ЛКМ — точка · ПКМ/СКМ — пан · колесо — зум · F — вписать");
        ui.weak("L — линия · R — прямоугольник · C — окружность · A — дуга");
        ui.weak("Esc — отменить элемент/выйти из инструмента · Delete — удалить");
        action
    }

    /// Центральная 2D-область эскиза: сетка, оси, сущности, привязки и
    /// обработка мыши/клавиатуры.
    fn sketch_canvas(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let Some(mut session) = self.sketch.take() else {
            return PanelAction::None;
        };
        let keys_active = self.dialog == Dialog::None;
        let mut action = PanelAction::None;
        let available = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            self.sketch = Some(session);
            return PanelAction::None;
        }
        if !session.fitted {
            session.fit(rect);
        }

        // Клавиатура: инструменты, Esc/Delete/Ctrl+Z, F — вписать, Enter — готово.
        if keys_active && !ui.ctx().egui_wants_keyboard_input() {
            let (pressed, ctrl) = ui.ctx().input(|input| {
                let keys: Vec<egui::Key> = [
                    egui::Key::L,
                    egui::Key::R,
                    egui::Key::C,
                    egui::Key::A,
                    egui::Key::Z,
                    egui::Key::F,
                    egui::Key::Escape,
                    egui::Key::Delete,
                    egui::Key::Enter,
                ]
                .into_iter()
                .filter(|&key| input.key_pressed(key))
                .collect();
                let ctrl = input.modifiers.ctrl || input.modifiers.command;
                (keys, ctrl)
            });
            for key in pressed {
                match key {
                    egui::Key::L => session.editor.set_tool(SketchTool::Line),
                    egui::Key::R => session.editor.set_tool(SketchTool::Rect),
                    egui::Key::C => session.editor.set_tool(SketchTool::Circle),
                    egui::Key::A => session.editor.set_tool(SketchTool::Arc),
                    egui::Key::Z if ctrl => {
                        session.editor.undo();
                    }
                    egui::Key::Z => {}
                    egui::Key::F => session.fit(rect),
                    egui::Key::Escape => {
                        session.editor.escape();
                        session.message = None;
                    }
                    egui::Key::Delete => {
                        session.editor.delete_selected();
                    }
                    egui::Key::Enter => action = PanelAction::SketchDone,
                    _ => {}
                }
            }
        }

        // Пан: средняя или правая кнопка.
        if response.dragged_by(egui::PointerButton::Middle)
            || response.dragged_by(egui::PointerButton::Secondary)
        {
            session.pan += response.drag_delta();
        }

        // Зум колесом вокруг курсора.
        if response.hovered() {
            let scroll = ui.input(|state| state.smooth_scroll_delta.y);
            if scroll != 0.0 {
                let cursor = ui
                    .input(|state| state.pointer.hover_pos())
                    .unwrap_or(rect.center());
                session.zoom_at(rect, cursor, (scroll * 0.0015).exp());
            }
        }

        // Клик ЛКМ: выбор сущности или постановка точки с привязкой.
        if response.clicked_by(egui::PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let world = session.to_world(rect, pos);
            match session.editor.tool {
                SketchTool::Select => {
                    session.editor.pick(world, session.px_per_mm as f64);
                    session.message = None;
                }
                _ => {
                    let snapped = session.editor.snap(world, session.px_per_mm as f64);
                    match session.editor.click_at(snapped.pos) {
                        Ok(()) => session.message = None,
                        Err(message) => session.message = Some(message),
                    }
                }
            }
        }

        let hover_pos = response.hover_pos();
        let cursor_world = hover_pos.map(|pos| session.to_world(rect, pos));
        let hover_snap =
            cursor_world.map(|world| session.editor.snap(world, session.px_per_mm as f64));

        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(
            rect,
            egui::CornerRadius::ZERO,
            egui::Color32::from_rgb(14, 18, 26),
        );
        draw_sketch_grid(&painter, rect, &session);
        draw_sketch_entities(&painter, rect, &session, hover_snap, cursor_world);
        draw_sketch_overlay(&painter, rect, &session, cursor_world, hover_snap);

        self.sketch = Some(session);
        action
    }

    fn viewport_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        if self.part.is_none() && self.plate_mesh.is_none() {
            return self.start_screen(ui);
        }

        if self.plate_mesh.is_some() {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "Плита: {} дет. на столе {:.0}×{:.0} мм",
                    self.plate_len(),
                    self.plate_bed.0,
                    self.plate_bed.1
                ));
            });
        } else {
            ui.horizontal(|ui| self.section_controls(ui));
        }
        ui.separator();

        let available = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return PanelAction::None;
        }

        // Орбита: ЛКМ-перетаскивание. `drag_delta` — смещение за последний
        // кадр, поэтому приращение сразу уходит в Camera::orbit.
        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.drag_delta();
            if delta.x != 0.0 || delta.y != 0.0 {
                self.camera
                    .orbit(-delta.x * ORBIT_SPEED, delta.y * ORBIT_SPEED);
                self.dirty = true;
            }
        }

        // Зум: колесо, только когда курсор над вьюпортом.
        if response.hovered() {
            let scroll = ui.input(|state| state.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom((-scroll * ZOOM_SPEED).exp());
                self.dirty = true;
            }
        }

        self.render_if_needed(ui.ctx(), rect);

        match &self.texture {
            Some(texture) => {
                ui.painter()
                    .image(texture.id(), rect, FULL_UV, egui::Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    egui::Color32::from_rgb(16, 20, 28),
                );
                let message = if self.mesh.is_some() || self.plate_mesh.is_some() {
                    "Рендер вьюпорта недоступен: нет wgpu-адаптера (Vulkan/GL)"
                } else {
                    "Загрузите деталь, чтобы увидеть 3D-вьюпорт"
                };
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    message,
                    egui::FontId::proportional(15.0),
                    egui::Color32::from_gray(150),
                );
            }
        }
        let hint = if self.plate_mesh.is_some() {
            "Плита: ЛКМ — орбита · колесо — зум · F — вписать"
        } else {
            "ЛКМ — орбита · колесо — зум · F — вписать деталь"
        };
        ui.painter().text(
            rect.left_bottom() + egui::vec2(10.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            hint,
            egui::FontId::proportional(12.0),
            egui::Color32::from_gray(150),
        );
        PanelAction::None
    }

    /// Считает кадр, если он помечен грязным, и заливает его в единственную
    /// текстуру. Троттлит рендер по времени, чтобы software-растеризация не
    /// блокировала UI на каждом кадре egui.
    fn render_if_needed(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if !self.dirty || (self.mesh.is_none() && self.plate_mesh.is_none()) {
            self.dirty = false;
            return;
        }
        if let Some(last) = self.last_render_at {
            let elapsed = last.elapsed();
            if elapsed < MIN_RENDER_INTERVAL {
                ctx.request_repaint_after(MIN_RENDER_INTERVAL - elapsed);
                return;
            }
        }

        let size = target_size(rect, ctx.pixels_per_point());
        if self.renderer.is_none() || self.view_size != size {
            match OffscreenRenderer::new(size.0, size.1) {
                Ok(renderer) => {
                    self.renderer = Some(renderer);
                    self.view_size = size;
                }
                Err(err) => {
                    self.status = Status::Error(format!("вьюпорт не смог создать рендерер: {err}"));
                    self.dirty = false;
                    return;
                }
            }
        }

        let mesh = if let Some(plate_mesh) = self.plate_mesh.as_ref() {
            Some(plate_mesh)
        } else if self.section_enabled {
            self.section_mesh
                .as_ref()
                .filter(|mesh| !mesh.is_empty())
                .or(self.mesh.as_ref())
        } else {
            self.mesh.as_ref()
        };
        let Some(mesh) = mesh else {
            self.dirty = false;
            return;
        };
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };

        let started = Instant::now();
        match renderer.render(mesh, &self.camera) {
            Ok(pixels) => {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [size.0 as usize, size.1 as usize],
                    &pixels,
                );
                match self.texture.as_mut() {
                    Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                    None => {
                        self.texture = Some(ctx.load_texture(
                            "qc-viewport",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
                self.last_frame = Some(started.elapsed());
                self.last_render_at = Some(Instant::now());
                self.dirty = false;
            }
            Err(err) => {
                self.status = Status::Error(format!("рендер кадра: {err}"));
                self.dirty = false;
            }
        }
    }
}

/// Сетка 1 мм (крупная 10 мм) и оси X/Y на холсте эскиза.
fn draw_sketch_grid(painter: &egui::Painter, rect: egui::Rect, session: &SketchSession) {
    let scale = session.px_per_mm.max(0.0001);
    let top_left = session.to_world(rect, rect.left_top());
    let bottom_right = session.to_world(rect, rect.right_bottom());
    let x_min = top_left[0].min(bottom_right[0]);
    let x_max = top_left[0].max(bottom_right[0]);
    let y_min = top_left[1].min(bottom_right[1]);
    let y_max = top_left[1].max(bottom_right[1]);

    let mut minor = 1.0_f64;
    while (minor as f32) * scale < 3.0 && minor < 10000.0 {
        minor *= 10.0;
    }
    let minor_color = egui::Color32::from_rgb(28, 36, 50);
    let major_color = egui::Color32::from_rgb(46, 58, 78);

    let x_start = (x_min / minor).floor() as i64;
    let x_end = (x_max / minor).ceil() as i64;
    if x_end - x_start <= 4000 {
        for index in x_start..=x_end {
            let x = index as f64 * minor;
            let is_major = index.rem_euclid(10) == 0;
            let stroke = egui::Stroke::new(
                if is_major { 1.0 } else { 0.5 },
                if is_major { major_color } else { minor_color },
            );
            painter.line_segment(
                [
                    session.to_screen(rect, [x, y_min]),
                    session.to_screen(rect, [x, y_max]),
                ],
                stroke,
            );
        }
    }
    let y_start = (y_min / minor).floor() as i64;
    let y_end = (y_max / minor).ceil() as i64;
    if y_end - y_start <= 4000 {
        for index in y_start..=y_end {
            let y = index as f64 * minor;
            let is_major = index.rem_euclid(10) == 0;
            let stroke = egui::Stroke::new(
                if is_major { 1.0 } else { 0.5 },
                if is_major { major_color } else { minor_color },
            );
            painter.line_segment(
                [
                    session.to_screen(rect, [x_min, y]),
                    session.to_screen(rect, [x_max, y]),
                ],
                stroke,
            );
        }
    }

    if x_min <= 0.0 && x_max >= 0.0 {
        painter.line_segment(
            [
                session.to_screen(rect, [0.0, y_min]),
                session.to_screen(rect, [0.0, y_max]),
            ],
            egui::Stroke::new(1.5, egui::Color32::from_rgb(160, 80, 80)),
        );
    }
    if y_min <= 0.0 && y_max >= 0.0 {
        painter.line_segment(
            [
                session.to_screen(rect, [x_min, 0.0]),
                session.to_screen(rect, [x_max, 0.0]),
            ],
            egui::Stroke::new(1.5, egui::Color32::from_rgb(80, 150, 95)),
        );
    }
}

/// Рисует сущности эскиза, характерные точки, превью текущего инструмента и
/// маркер привязки.
fn draw_sketch_entities(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    hover_snap: Option<SnapResult>,
    cursor_world: Option<[f64; 2]>,
) {
    let normal = egui::Color32::from_rgb(205, 216, 232);
    let selected_color = egui::Color32::from_rgb(255, 190, 70);
    let preview_color = egui::Color32::from_rgba_unmultiplied(120, 180, 255, 170);
    let point_color = egui::Color32::from_rgb(235, 240, 250);

    for (index, entity) in session.editor.entities.iter().enumerate() {
        let selected = session.editor.selected == Some(index);
        let color = if selected { selected_color } else { normal };
        let stroke = egui::Stroke::new(if selected { 3.0 } else { 2.0 }, color);
        match entity {
            SketchEntity::Line { p0, p1 } => {
                painter.line_segment(
                    [session.to_screen(rect, *p0), session.to_screen(rect, *p1)],
                    stroke,
                );
            }
            SketchEntity::Circle { center, radius } => {
                let center_px = session.to_screen(rect, *center);
                let radius_px = *radius as f32 * session.px_per_mm;
                if radius_px.is_finite() && radius_px > 0.1 {
                    painter.circle_stroke(center_px, radius_px, stroke);
                }
            }
            SketchEntity::Arc {
                start,
                through,
                end,
            } => {
                if let Ok(points) = arc_polyline(*start, *through, *end, ARC_SEGMENTS) {
                    for pair in points.windows(2) {
                        painter.line_segment(
                            [
                                session.to_screen(rect, pair[0]),
                                session.to_screen(rect, pair[1]),
                            ],
                            stroke,
                        );
                    }
                }
            }
        }
    }

    // Характерные точки: концы линий/дуг и центры окружностей.
    for entity in &session.editor.entities {
        let points: Vec<[f64; 2]> = match entity {
            SketchEntity::Line { p0, p1 } => vec![*p0, *p1],
            SketchEntity::Circle { center, .. } => vec![*center],
            SketchEntity::Arc {
                start,
                through,
                end,
            } => vec![*start, *through, *end],
        };
        for point in points {
            painter.circle_filled(session.to_screen(rect, point), 3.0, point_color);
        }
    }

    // Превью текущего элемента от незавершённых кликов до курсора.
    let snap_pos = hover_snap.map(|snap| snap.pos).or(cursor_world);
    if let Some(cursor) = snap_pos {
        let preview = egui::Stroke::new(1.5, preview_color);
        match session.editor.tool {
            SketchTool::Line => {
                if let Some(&p0) = session.editor.pending.first() {
                    painter.line_segment(
                        [session.to_screen(rect, p0), session.to_screen(rect, cursor)],
                        preview,
                    );
                }
            }
            SketchTool::Rect => {
                if let Some(&p0) = session.editor.pending.first() {
                    let corners = [p0, [cursor[0], p0[1]], cursor, [p0[0], cursor[1]]];
                    for corner in 0..4 {
                        painter.line_segment(
                            [
                                session.to_screen(rect, corners[corner]),
                                session.to_screen(rect, corners[(corner + 1) % 4]),
                            ],
                            preview,
                        );
                    }
                }
            }
            SketchTool::Circle => {
                if let Some(&center) = session.editor.pending.first() {
                    let radius = point_distance(center, cursor) as f32 * session.px_per_mm;
                    let center_px = session.to_screen(rect, center);
                    if radius.is_finite() && radius > 0.1 {
                        painter.circle_stroke(center_px, radius, preview);
                    }
                    painter.line_segment([center_px, session.to_screen(rect, cursor)], preview);
                }
            }
            SketchTool::Arc => match session.editor.pending.as_slice() {
                [start] => {
                    painter.line_segment(
                        [
                            session.to_screen(rect, *start),
                            session.to_screen(rect, cursor),
                        ],
                        preview,
                    );
                }
                [start, through] => {
                    if let Ok(points) = arc_polyline(*start, *through, cursor, ARC_SEGMENTS) {
                        for pair in points.windows(2) {
                            painter.line_segment(
                                [
                                    session.to_screen(rect, pair[0]),
                                    session.to_screen(rect, pair[1]),
                                ],
                                preview,
                            );
                        }
                    } else {
                        painter.line_segment(
                            [
                                session.to_screen(rect, *start),
                                session.to_screen(rect, *through),
                            ],
                            preview,
                        );
                        painter.line_segment(
                            [
                                session.to_screen(rect, *through),
                                session.to_screen(rect, cursor),
                            ],
                            preview,
                        );
                    }
                }
                _ => {}
            },
            SketchTool::Select => {}
        }
    }

    // Маркер привязки.
    if let Some(snap) = hover_snap {
        let pos = session.to_screen(rect, snap.pos);
        match snap.kind {
            SnapKind::Point => {
                let color = egui::Color32::from_rgb(90, 220, 240);
                painter.circle_stroke(pos, 6.0, egui::Stroke::new(1.5, color));
                painter.line_segment(
                    [pos + egui::vec2(-9.0, 0.0), pos + egui::vec2(9.0, 0.0)],
                    egui::Stroke::new(1.0, color),
                );
                painter.line_segment(
                    [pos + egui::vec2(0.0, -9.0), pos + egui::vec2(0.0, 9.0)],
                    egui::Stroke::new(1.0, color),
                );
            }
            SnapKind::Center => {
                let color = egui::Color32::from_rgb(220, 120, 240);
                for corner in 0..4 {
                    let angle = std::f32::consts::FRAC_PI_2 * corner as f32;
                    let next = std::f32::consts::FRAC_PI_2 * (corner + 1) as f32;
                    let p0 = pos + egui::vec2(angle.cos(), angle.sin()) * 6.0;
                    let p1 = pos + egui::vec2(next.cos(), next.sin()) * 6.0;
                    painter.line_segment([p0, p1], egui::Stroke::new(1.5, color));
                }
            }
            SnapKind::Horizontal => {
                let color = egui::Color32::from_rgb(120, 220, 130);
                painter.line_segment(
                    [pos + egui::vec2(-9.0, 0.0), pos + egui::vec2(9.0, 0.0)],
                    egui::Stroke::new(2.0, color),
                );
            }
            SnapKind::Vertical => {
                let color = egui::Color32::from_rgb(120, 220, 130);
                painter.line_segment(
                    [pos + egui::vec2(0.0, -9.0), pos + egui::vec2(0.0, 9.0)],
                    egui::Stroke::new(2.0, color),
                );
            }
            SnapKind::Grid => {
                painter.circle_filled(pos, 2.5, egui::Color32::from_rgb(170, 180, 195));
            }
        }
    }
}

/// Строка состояния эскиза поверх холста: координаты курсора, длина текущего
/// сегмента, привязка, подсказки и сообщение об ошибке.
fn draw_sketch_overlay(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    cursor_world: Option<[f64; 2]>,
    hover_snap: Option<SnapResult>,
) {
    let mut status = format!("Инструмент: {}", session.editor.tool.label());
    if let Some(world) = cursor_world {
        status.push_str(&format!(" · X: {:.2} мм  Y: {:.2} мм", world[0], world[1]));
    }
    if let Some(snap) = hover_snap {
        status.push_str(&format!(" · привязка: {}", snap.kind.label()));
        if let Some(&anchor) = session.editor.pending.last() {
            status.push_str(&format!(
                " · длина: {:.2} мм",
                point_distance(anchor, snap.pos)
            ));
        }
    }
    painter.text(
        rect.left_top() + egui::vec2(10.0, 8.0),
        egui::Align2::LEFT_TOP,
        status,
        egui::FontId::proportional(13.0),
        egui::Color32::from_rgb(220, 228, 240),
    );
    if let Some(message) = &session.message {
        painter.text(
            rect.left_top() + egui::vec2(10.0, 28.0),
            egui::Align2::LEFT_TOP,
            message,
            egui::FontId::proportional(13.0),
            egui::Color32::from_rgb(235, 110, 100),
        );
    }
    let hints = "ЛКМ — точка · ПКМ/СКМ — пан · колесо — зум · F — вписать · Enter — готово · Esc — отмена · Ctrl+Z — отменить";
    painter.text(
        rect.left_bottom() + egui::vec2(10.0, -8.0),
        egui::Align2::LEFT_BOTTOM,
        hints,
        egui::FontId::proportional(11.5),
        egui::Color32::from_gray(145),
    );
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

/// Стол плиты по умолчанию: `bed` из `slicer.json` (`"250x210x210"` → `(250, 210)`),
/// иначе [`DEFAULT_PLATE_BED`].
fn plate_default_bed() -> (f64, f64) {
    if let Some(text) = slicer::load_config().bed.as_deref()
        && let Some(bed) = parse_plate_bed_xy(text)
    {
        return bed;
    }
    DEFAULT_PLATE_BED
}

/// Разбирает `"XxYxZ"`/`"XxY"` в `(X, Y)`; нечисловое/неположительное — `None`.
fn parse_plate_bed_xy(text: &str) -> Option<(f64, f64)> {
    let mut parts = text.split(['x', 'X', '*']).map(str::trim);
    let x: f64 = parts.next()?.parse().ok()?;
    let y: f64 = parts.next()?.parse().ok()?;
    if !x.is_finite() || !y.is_finite() || x <= 0.0 || y <= 0.0 {
        return None;
    }
    Some((x, y))
}

/// Собирает сводную сетку плиты: все детали со сдвигом `(x, y)` и поворотом
/// на 90° вокруг Z. Нормали поворачиваются так же, как вершины.
fn combined_plate_mesh(items: &[PlateItem]) -> Option<MeshData> {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    for item in items {
        let placement = item.placement.unwrap_or(Placement::new(0.0, 0.0, false));
        let mesh = &item.mesh;
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        // Минимум габарита сетки после поворота (если он есть).
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        for p in &mesh.positions {
            let (rx, ry) = if placement.rotated {
                (-p[1], p[0])
            } else {
                (p[0], p[1])
            };
            min_x = min_x.min(rx);
            min_y = min_y.min(ry);
        }
        let tx = placement.x as f32 - min_x;
        let ty = placement.y as f32 - min_y;
        let base = positions.len() as u32;
        for p in &mesh.positions {
            let (rx, ry) = if placement.rotated {
                (-p[1], p[0])
            } else {
                (p[0], p[1])
            };
            positions.push([rx + tx, ry + ty, p[2]]);
        }
        if mesh.normals.len() == mesh.positions.len() {
            for n in &mesh.normals {
                let (nx, ny) = if placement.rotated {
                    (-n[1], n[0])
                } else {
                    (n[0], n[1])
                };
                normals.push([nx, ny, n[2]]);
            }
        } else {
            for _ in 0..mesh.positions.len() {
                normals.push([0.0, 0.0, 1.0]);
            }
        }
        for &index in &mesh.indices {
            indices.push(base + index);
        }
    }
    if indices.len() < 3 || positions.is_empty() {
        return None;
    }
    Some(MeshData {
        positions,
        normals,
        indices,
    })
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

/// Подпись операции для меню «Правка → Отменить/Повторить».
fn history_label(command: &HistoryCommand) -> &'static str {
    match command {
        HistoryCommand::Add { .. } => "добавить фичу",
        HistoryCommand::Update { .. } => "изменить фичу",
        HistoryCommand::Delete { .. } => "удалить фичу",
        HistoryCommand::Move { .. } => "переместить фичу",
        HistoryCommand::Rename { .. } => "переименовать фичу",
        HistoryCommand::SetEnabled { enabled, .. } => {
            if *enabled {
                "включить фичу"
            } else {
                "подавить фичу"
            }
        }
        HistoryCommand::Duplicate { .. } => "дублировать фичу",
        HistoryCommand::SetRollback { .. } => "изменить откат истории",
    }
}

/// Строка «режим» для выпадающего списка и списка фич.
fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Add => "add",
        Mode::Cut => "cut",
        Mode::Intersect => "intersect",
    }
}

/// Компактное представление числа для поля редактора: без хвостовых нулей,
/// `-0` нормализуется в `0`.
fn format_value(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    value.to_string()
}

/// Разбирает число из поля редактора; пустая строка и `NaN`/`∞` — ошибка.
fn parse_number(field: &str, raw: &str) -> Result<f64, CadError> {
    let text = raw.trim();
    let value: f64 = text.parse().map_err(|_| {
        CadError::InvalidParameter(format!("{field}: ожидается число, получено «{text}»"))
    })?;
    if !value.is_finite() {
        return Err(CadError::InvalidParameter(format!(
            "{field}: ожидается конечное число, получено «{text}»"
        )));
    }
    Ok(value)
}

/// Путь к числовому полю фичи по ключу редактора (`size_x`, `radius`, ...).
fn feature_field_path(kind: &FeatureKind, key: &str) -> Result<JsonPath, CadError> {
    let key = key.trim().to_ascii_lowercase().replace('.', "_");
    let at = |name: &str| match name {
        "at_x" | "at0" => Some(JsonPath::Item("at", 0)),
        "at_y" | "at1" => Some(JsonPath::Item("at", 1)),
        "at_z" | "at2" => Some(JsonPath::Item("at", 2)),
        _ => None,
    };
    let path = match kind {
        FeatureKind::Box { .. } => match key.as_str() {
            "size_x" | "size0" | "x" => Some(JsonPath::Item("size", 0)),
            "size_y" | "size1" | "y" => Some(JsonPath::Item("size", 1)),
            "size_z" | "size2" | "z" => Some(JsonPath::Item("size", 2)),
            _ => at(&key),
        },
        FeatureKind::Cylinder { .. } | FeatureKind::Cone { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            "height" | "h" => Some(JsonPath::Scalar("height")),
            _ => at(&key),
        },
        FeatureKind::Sphere { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            _ => at(&key),
        },
        FeatureKind::Extrude { .. } | FeatureKind::SketchExtrude { .. } => match key.as_str() {
            "height" | "h" => Some(JsonPath::Scalar("height")),
            _ => at(&key),
        },
        FeatureKind::Revolve { .. } => match key.as_str() {
            "angle" | "angle_deg" | "a" | "height" | "h" => Some(JsonPath::Scalar("angle_deg")),
            _ => at(&key),
        },
        FeatureKind::FilletAll { .. } | FeatureKind::FilletEdges { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            _ => None,
        },
        FeatureKind::ChamferAll { .. }
        | FeatureKind::ChamferEdges { .. }
        | FeatureKind::Offset { .. } => match key.as_str() {
            "distance" | "d" => Some(JsonPath::Scalar("distance")),
            _ => None,
        },
        FeatureKind::Hole { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            "depth" | "d" => Some(JsonPath::Scalar("depth")),
            _ => at(&key),
        },
        FeatureKind::Shell { .. } => match key.as_str() {
            "thickness" | "t" => Some(JsonPath::Scalar("thickness")),
            _ => None,
        },
        FeatureKind::LinearPattern { .. } => match key.as_str() {
            "dx" => Some(JsonPath::Scalar("dx")),
            "dy" => Some(JsonPath::Scalar("dy")),
            "dz" => Some(JsonPath::Scalar("dz")),
            _ => None,
        },
        FeatureKind::Mirror { .. } => match key.as_str() {
            "offset" => Some(JsonPath::Scalar("offset")),
            _ => None,
        },
        FeatureKind::Coil { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            _ => at(&key),
        },
        FeatureKind::Step { .. } => match key.as_str() {
            "scale" => Some(JsonPath::Scalar("scale")),
            _ => at(&key),
        },
        FeatureKind::Text { .. } => match key.as_str() {
            "height" | "h" => Some(JsonPath::Scalar("height")),
            "depth" | "d" => Some(JsonPath::Scalar("depth")),
            _ => at(&key),
        },
        _ => None,
    };
    path.ok_or_else(|| {
        CadError::InvalidParameter(format!(
            "у фичи {} нет параметра «{key}» (size_x/size_y/size_z, radius, height, at_x/at_y/at_z, angle_deg)",
            kind.type_name()
        ))
    })
}

/// Разбирает значение параметра из поля ввода: конечное число или выражение.
fn parse_parameter_value(raw: &str) -> Result<ParamValue, CadError> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(CadError::InvalidParameter(
            "E035: пустое выражение параметра".to_string(),
        ));
    }
    if let Ok(number) = text.parse::<f64>() {
        if number.is_finite() {
            return Ok(ParamValue::Number(number));
        }
        return Err(CadError::InvalidParameter(format!(
            "E032: значение параметра не является конечным числом: «{text}»"
        )));
    }
    Ok(ParamValue::Text(text.to_string()))
}

/// Разбирает неотрицательное целое из поля редактора (`of`, `count`).
fn parse_uint(field: &str, raw: &str) -> Result<u32, CadError> {
    let text = raw.trim();
    text.parse().map_err(|_| {
        CadError::InvalidParameter(format!(
            "{field}: ожидается целое неотрицательное число, получено «{text}»"
        ))
    })
}

/// Пустая строка/`xy` → `None` (плоскость XY по умолчанию), иначе строка.
fn parse_optional_plane(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("xy") {
        None
    } else {
        Some(text.to_lowercase())
    }
}

/// Разбирает JSON-селектор рёбер из поля редактора.
fn parse_edges(raw: &str) -> Result<EdgeSelector, CadError> {
    serde_json::from_str(raw.trim()).map_err(|err| {
        CadError::InvalidParameter(format!(
            "edges: ожидается JSON-селектор (например {{\"dir\":[0,0,1],\"tol\":0.05}}): {err}"
        ))
    })
}

/// Строка редактора «подпись — текстовое поле» (число или выражение).
fn number_row(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(120.0))
        .on_hover_text("Число или выражение (например, width/2)");
    ui.end_row();
}

/// Редактор параметров выбранной фичи. Возвращает действие «Применить»/
/// «Сбросить поля» или [`PanelAction::None`].
///
/// Набор полей зависит от типа: `Box` — size x/y/z; `Cylinder`/`Cone` —
/// radius/height; `Sphere` — radius; `Extrude`/`SketchExtrude` — height;
/// `Revolve` — угол (хранится в `height` черновика); у всех — at x/y/z и режим.
fn feature_editor_ui(
    ui: &mut egui::Ui,
    editor: &mut FeatureEditor,
    index: usize,
    feature: &Feature,
) -> PanelAction {
    let mut action = PanelAction::None;

    ui.horizontal_wrapped(|ui| {
        ui.monospace(format!("{:02}", index + 1));
        ui.label(egui::RichText::new(feature.kind.display_name()).strong());
        ui.weak(format!("[{}]", mode_label(editor.mode)));
    });

    egui::Grid::new("qc-feature-editor")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            match &feature.kind {
                FeatureKind::Box { .. } => {
                    number_row(ui, "size x", &mut editor.size[0]);
                    number_row(ui, "size y", &mut editor.size[1]);
                    number_row(ui, "size z", &mut editor.size[2]);
                }
                FeatureKind::Cylinder { .. } | FeatureKind::Cone { .. } => {
                    number_row(ui, "radius", &mut editor.radius);
                    number_row(ui, "height", &mut editor.height);
                }
                FeatureKind::Sphere { .. } => {
                    number_row(ui, "radius", &mut editor.radius);
                }
                FeatureKind::SketchExtrude { .. } => {
                    number_row(ui, "height", &mut editor.height);
                }
                FeatureKind::Revolve { .. } => {
                    number_row(ui, "angle, °", &mut editor.height);
                }
                FeatureKind::FilletAll { .. } => {
                    number_row(ui, "radius", &mut editor.radius);
                }
                FeatureKind::ChamferAll { .. } => {
                    number_row(ui, "distance", &mut editor.radius);
                }
                FeatureKind::Hole { .. } => {
                    number_row(ui, "radius", &mut editor.radius);
                    number_row(ui, "depth (пусто — насквозь)", &mut editor.depth);
                }
                FeatureKind::Extrude { .. } => {
                    number_row(ui, "height", &mut editor.height);
                    ui.label("symmetric");
                    ui.checkbox(&mut editor.symmetric, "");
                    ui.end_row();
                    number_row(ui, "plane (xy/xz/yz)", &mut editor.on_plane);
                }
                FeatureKind::Shell { .. } => {
                    number_row(ui, "thickness", &mut editor.thickness);
                    ui.label("open top");
                    ui.checkbox(&mut editor.open_top, "");
                    ui.end_row();
                }
                FeatureKind::FilletEdges { .. } => {
                    number_row(ui, "radius", &mut editor.radius);
                    number_row(ui, "edges JSON", &mut editor.edges);
                }
                FeatureKind::ChamferEdges { .. } => {
                    number_row(ui, "distance", &mut editor.radius);
                    number_row(ui, "edges JSON", &mut editor.edges);
                }
                FeatureKind::LinearPattern { .. } => {
                    number_row(ui, "of (индекс)", &mut editor.of);
                    number_row(ui, "count", &mut editor.count);
                    number_row(ui, "dx", &mut editor.step[0]);
                    number_row(ui, "dy", &mut editor.step[1]);
                    number_row(ui, "dz", &mut editor.step[2]);
                }
                FeatureKind::Mirror { .. } => {
                    number_row(ui, "of (индекс)", &mut editor.of);
                    number_row(ui, "plane (yz/xz/xy)", &mut editor.mirror_plane);
                    number_row(ui, "offset", &mut editor.offset);
                }
                FeatureKind::Step { path, .. } => {
                    ui.label("STEP (без истории)");
                    ui.weak(path.as_str());
                    ui.end_row();
                }
                FeatureKind::Loft { .. } => {
                    ui.label("сечения loop");
                    ui.weak("задаются в JSON");
                    ui.end_row();
                }
                FeatureKind::Sweep { .. } => {
                    ui.label("траектория sweep");
                    ui.weak("задаётся в JSON");
                    ui.end_row();
                }
                FeatureKind::Coil { .. } => {
                    number_row(ui, "radius", &mut editor.radius);
                }
                FeatureKind::Scale { .. }
                | FeatureKind::Split { .. }
                | FeatureKind::Offset { .. }
                | FeatureKind::Thread { .. }
                | FeatureKind::Text { .. }
                | FeatureKind::Rib { .. } => {
                    ui.label("параметры");
                    ui.weak("задаются в JSON");
                    ui.end_row();
                }
            }
            number_row(ui, "at x", &mut editor.at[0]);
            number_row(ui, "at y", &mut editor.at[1]);
            number_row(ui, "at z", &mut editor.at[2]);
            ui.label("режим");
            egui::ComboBox::from_id_salt("qc-feature-mode")
                .selected_text(mode_label(editor.mode))
                .show_ui(ui, |ui| {
                    for mode in [Mode::Add, Mode::Cut, Mode::Intersect] {
                        ui.selectable_value(&mut editor.mode, mode, mode_label(mode));
                    }
                });
            ui.end_row();
        });

    ui.horizontal(|ui| {
        if ui.button("Применить").clicked() {
            action = PanelAction::Apply;
        }
        if ui.button("Сбросить поля").clicked() {
            action = PanelAction::ResetDraft;
        }
    });

    action
}

/// Имя типа фичи для списка.
fn feature_icon(kind: &FeatureKind) -> &'static str {
    match kind {
        FeatureKind::Box { .. } => "▦",
        FeatureKind::Cylinder { .. } => "◯",
        FeatureKind::Sphere { .. } => "●",
        FeatureKind::Cone { .. } => "△",
        FeatureKind::Extrude { .. } => "⬆",
        FeatureKind::SketchExtrude { .. } => "✎",
        FeatureKind::Revolve { .. } => "↻",
        FeatureKind::FilletAll { .. } => "◜",
        FeatureKind::ChamferAll { .. } => "◸",
        FeatureKind::Hole { .. } => "⊙",
        FeatureKind::Shell { .. } => "▣",
        FeatureKind::FilletEdges { .. } => "◜",
        FeatureKind::ChamferEdges { .. } => "◸",
        FeatureKind::LinearPattern { .. } => "⋯",
        FeatureKind::Mirror { .. } => "⇄",
        FeatureKind::Step { .. } => "⬇",
        FeatureKind::Loft { .. } => "◫",
        FeatureKind::Sweep { .. } => "⤳",
        FeatureKind::Coil { .. } => "◎",
        FeatureKind::Scale { .. } => "⤢",
        FeatureKind::Split { .. } => "✂",
        FeatureKind::Offset { .. } => "⇲",
        FeatureKind::Thread { .. } => "⌇",
        FeatureKind::Text { .. } => "T",
        FeatureKind::Rib { .. } => "▥",
    }
}

/// Короткий статус фичи для строки таймлайна.
fn status_chip(status: Option<&FeatureStatus>) -> &'static str {
    match status {
        Some(FeatureStatus::Ok) => "ok",
        Some(FeatureStatus::Disabled) => "off",
        Some(FeatureStatus::Error { .. }) => "!",
        Some(FeatureStatus::Blocked) => "blocked",
        Some(FeatureStatus::AfterRollback) => "…",
        None => "",
    }
}

/// Название 2D-профиля для списка фич.
fn profile_kind(profile: &Profile) -> &'static str {
    match profile {
        Profile::Circle { .. } => "круг",
        Profile::Polygon { .. } => "полигон",
        Profile::Plate { .. } => "пластина",
    }
}

/// Параметры фичи и режим применения одной строкой.
fn feature_params(feature: &Feature) -> String {
    // Операции над телом не имеют режима: режим показывается только у примитивов.
    let (params, mode) = match &feature.kind {
        FeatureKind::Box { size, mode, .. } => (
            format!("{:.2}×{:.2}×{:.2}", size[0], size[1], size[2]),
            Some(*mode),
        ),
        FeatureKind::Cylinder {
            radius,
            height,
            mode,
            ..
        } => (format!("r={radius:.2}, h={height:.2}"), Some(*mode)),
        FeatureKind::Sphere { radius, mode, .. } => (format!("r={radius:.2}"), Some(*mode)),
        FeatureKind::Cone {
            radius,
            height,
            mode,
            ..
        } => (format!("r={radius:.2}, h={height:.2}"), Some(*mode)),
        FeatureKind::Extrude {
            profile,
            height,
            symmetric,
            on_plane,
            mode,
            ..
        } => (
            format!(
                "{}, h={height:.2}{}{}",
                profile_kind(profile),
                if *symmetric { ", sym" } else { "" },
                on_plane
                    .as_deref()
                    .map(|plane| format!(", {plane}"))
                    .unwrap_or_default()
            ),
            Some(*mode),
        ),
        FeatureKind::SketchExtrude {
            sketch,
            height,
            mode,
            ..
        } => (
            format!("скетч ({} точек), h={height:.2}", sketch.points.len()),
            Some(*mode),
        ),
        FeatureKind::Revolve {
            profile,
            angle_deg,
            mode,
            ..
        } => (
            format!("{}, angle={angle_deg:.2}°", profile_kind(profile)),
            Some(*mode),
        ),
        FeatureKind::FilletAll { radius } => (format!("r={radius:.2}"), None),
        FeatureKind::ChamferAll { distance } => (format!("d={distance:.2}"), None),
        FeatureKind::Hole {
            radius,
            depth,
            mode,
            ..
        } => (
            format!(
                "r={radius:.2}, {}",
                depth
                    .map(|depth| format!("h={depth:.2}"))
                    .unwrap_or_else(|| "насквозь".to_string())
            ),
            Some(*mode),
        ),
        FeatureKind::Shell { thickness, .. } => (format!("t={thickness:.2}"), None),
        FeatureKind::FilletEdges { radius, .. } => (format!("r={radius:.2}"), None),
        FeatureKind::ChamferEdges { distance, .. } => (format!("d={distance:.2}"), None),
        FeatureKind::LinearPattern {
            of,
            dx,
            dy,
            dz,
            count,
        } => (
            format!("of={of}, {count}×({dx:.2}, {dy:.2}, {dz:.2})"),
            None,
        ),
        FeatureKind::Mirror { of, plane, offset } => {
            (format!("of={of}, {plane}, off={offset:.2}"), None)
        }
        FeatureKind::Step {
            path, scale, mode, ..
        } => (
            match scale {
                Some(scale) => format!("STEP {path}, ×{scale:.3}"),
                None => format!("STEP {path}"),
            },
            Some(*mode),
        ),
        FeatureKind::Loft {
            sections,
            ruled,
            mode,
        } => (
            format!(
                "сечений: {}, {}",
                sections.len(),
                if *ruled {
                    "линейчатый"
                } else {
                    "гладкий"
                }
            ),
            Some(*mode),
        ),
        FeatureKind::Sweep {
            profile,
            path,
            mode,
            ..
        } => (
            format!(
                "{}, {}",
                profile_kind(profile),
                match path {
                    crate::part::PathSpec::Polyline { points, .. } => {
                        format!("ломаная ({} точек)", points.len())
                    }
                    crate::part::PathSpec::Helix { .. } => "спираль".to_string(),
                    crate::part::PathSpec::Spline { .. } => "сплайн".to_string(),
                }
            ),
            Some(*mode),
        ),
        FeatureKind::Coil {
            radius,
            wire_radius,
            pitch,
            turns,
            mode,
            ..
        } => (
            format!(
                "r={radius:.2}, провод {:.2}, шаг {pitch:.2}, витков {turns:.2}",
                wire_radius
            ),
            Some(*mode),
        ),
        FeatureKind::Scale { factor, center } => (
            match center {
                Some(center) => format!(
                    "×{factor:.2} @ ({:.2}, {:.2}, {:.2})",
                    center[0], center[1], center[2]
                ),
                None => format!("×{factor:.2}, центр габарита"),
            },
            None,
        ),
        FeatureKind::Split {
            point,
            normal,
            keep,
        } => (
            format!(
                "точка ({:.1}, {:.1}, {:.1}), нормаль ({:.1}, {:.1}, {:.1}), {}",
                point[0],
                point[1],
                point[2],
                normal[0],
                normal[1],
                normal[2],
                match keep {
                    crate::part::SplitKeep::Positive => "positive",
                    crate::part::SplitKeep::Negative => "negative",
                }
            ),
            None,
        ),
        FeatureKind::Offset { distance } => (format!("distance={distance:.2}"), None),
        FeatureKind::Thread {
            kind,
            standard,
            diameter,
            pitch,
            length,
            mode,
            ..
        } => {
            let size = match standard {
                Some(standard) => standard.clone(),
                None => format!(
                    "⌀{:.2}×{:.2}",
                    diameter.unwrap_or(0.0),
                    pitch.unwrap_or(0.0)
                ),
            };
            let kind_label = match kind {
                crate::part::ThreadKind::External => "наруж.",
                crate::part::ThreadKind::Internal => "внут.",
            };
            (format!("{size} {kind_label} l={length:.2}"), *mode)
        }
        FeatureKind::Text {
            text,
            height,
            depth,
            at,
            mode,
        } => (
            format!(
                "«{}» h={height:.2} d={depth:.2} @ ({:.2}, {:.2}, {:.2})",
                text, at[0], at[1], at[2]
            ),
            Some(*mode),
        ),
        FeatureKind::Rib {
            start,
            end,
            thickness,
            height,
            mode,
        } => (
            format!(
                "({:.2}, {:.2}, {:.2})→({:.2}, {:.2}, {:.2}), t={thickness:.2}, h={height:.2}",
                start[0], start[1], start[2], end[0], end[1], end[2]
            ),
            Some(*mode),
        ),
    };
    let Some(mode) = mode else {
        return params;
    };
    let mode = mode_label(mode);
    format!("{params} [{mode}]")
}

/// Размер файла в байтах (0, если метаданные недоступны).
fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Допуск тесселяции, зависящий от размера детали: 0.2% диагонали габарита,
/// но не меньше [`DEFAULT_TESSELLATION`] и не больше 2 мм. Иначе 0.05 мм на
/// крупном корпусе даёт миллионы треугольников и software-рендер умирает.
fn tessellation_for(bbox: ([f32; 3], [f32; 3])) -> f64 {
    let (min, max) = bbox;
    let dx = (max[0] - min[0]) as f64;
    let dy = (max[1] - min[1]) as f64;
    let dz = (max[2] - min[2]) as f64;
    let diagonal = (dx * dx + dy * dy + dz * dz).sqrt();
    (diagonal * 0.002).clamp(DEFAULT_TESSELLATION, 2.0)
}

/// Целевой размер offscreen-таргета по свободному прямоугольнику вьюпорта:
/// сохраняет пропорции, квантует стороны до [`SIZE_STEP`], зажимает в
/// [`MIN_SIDE`]..[`MAX_SIDE`].
fn target_size(rect: egui::Rect, pixels_per_point: f32) -> (u32, u32) {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let aspect = (rect.width() / rect.height().max(1.0)).clamp(0.15, 6.0);
    let width_px = (rect.width() * ppp).clamp(MIN_SIDE as f32, MAX_SIDE as f32);
    let width = quantize(width_px);
    let height = quantize((width as f32 / aspect).clamp(MIN_SIDE as f32, MAX_SIDE as f32));
    (width, height)
}

/// Квантует сторону до шага [`SIZE_STEP`] в пределах [`MIN_SIDE`]..[`MAX_SIDE`].
fn quantize(value: f32) -> u32 {
    let value = if value.is_finite() {
        value.clamp(MIN_SIDE as f32, MAX_SIDE as f32)
    } else {
        MAX_SIDE as f32
    };
    let steps = (value / SIZE_STEP as f32).round().max(1.0) as u32;
    (steps * SIZE_STEP).clamp(MIN_SIDE, MAX_SIDE)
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

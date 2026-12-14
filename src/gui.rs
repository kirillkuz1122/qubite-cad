//! Окно Qubite CAD на eframe 0.38 (feature `gui`).
//!
//! Поверх offscreen-вьюпорта ([`crate::viewport`]) добавлен оконный слой:
//! верхнее меню (открыть/сохранить part.json, экспорт STEP/STL, Reload),
//! боковая панель (список фич, редактор параметров выбранной фичи, панель
//! «Печать» с фоновой нарезкой через OrcaSlicer CLI, статистика)
//! и центральная панель с 3D-вьюпортом (орбита, зум, F — вписать).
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

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cadrum::Solid;
use eframe::egui;

use crate::atomic;
use crate::error::CadError;
use crate::history::{self, HistoryCommand};
use crate::io;
use crate::part::{
    EdgeSelector, EvalReport, Feature, FeatureKind, FeatureStatus, Mode, Part, Profile,
    validate_kind,
};
use crate::slicer;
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
const DEFAULT_TESSELLATION: f64 = 0.05;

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

/// Действие кнопки панели/меню. Выполняется после построения виджетов,
/// чтобы не держать заём на `self` во время их отрисовки.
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
    Slice,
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
    /// если фича `None`).
    fn sync(&mut self, feature: Option<&Feature>) {
        let Some(feature) = feature else {
            return;
        };
        match feature.kind.clone() {
            FeatureKind::Box { size, at, mode } => {
                self.size = std::array::from_fn(|i| format_value(size[i]));
                self.at = std::array::from_fn(|i| format_value(at[i]));
                self.mode = mode;
            }
            FeatureKind::Cylinder {
                radius,
                height,
                at,
                mode,
                ..
            } => {
                self.radius = format_value(radius);
                self.height = format_value(height);
                self.at = std::array::from_fn(|i| format_value(at[i]));
                self.mode = mode;
            }
            FeatureKind::Sphere {
                radius, at, mode, ..
            } => {
                self.radius = format_value(radius);
                self.at = std::array::from_fn(|i| format_value(at[i]));
                self.mode = mode;
            }
            FeatureKind::Cone {
                radius,
                height,
                at,
                mode,
                ..
            } => {
                self.radius = format_value(radius);
                self.height = format_value(height);
                self.at = std::array::from_fn(|i| format_value(at[i]));
                self.mode = mode;
            }
            FeatureKind::SketchExtrude {
                height, at, mode, ..
            } => {
                self.height = format_value(height);
                self.at = std::array::from_fn(|i| format_value(at[i]));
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
                self.height = format_value(angle_deg);
                self.at = std::array::from_fn(|i| format_value(at[i]));
                self.mode = mode;
            }
            FeatureKind::FilletAll { radius } => {
                self.radius = format_value(radius);
            }
            FeatureKind::ChamferAll { distance } => {
                self.radius = format_value(distance);
            }
            FeatureKind::Hole {
                radius,
                depth,
                at,
                mode,
            } => {
                self.radius = format_value(radius);
                self.depth = depth.map(format_value).unwrap_or_default();
                self.at = std::array::from_fn(|i| format_value(at[i]));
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
                self.height = format_value(height);
                self.symmetric = symmetric;
                self.on_plane = on_plane.unwrap_or_else(|| "xy".to_string());
                self.at = std::array::from_fn(|i| format_value(at[i]));
                self.mode = mode;
            }
            FeatureKind::Shell {
                thickness,
                open_top,
            } => {
                self.thickness = format_value(thickness);
                self.open_top = open_top;
            }
            FeatureKind::FilletEdges { radius, edges } => {
                self.radius = format_value(radius);
                self.edges = serde_json::to_string(&edges).unwrap_or_default();
            }
            FeatureKind::ChamferEdges { distance, edges } => {
                self.radius = format_value(distance);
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
                self.step = [format_value(dx), format_value(dy), format_value(dz)];
            }
            FeatureKind::Mirror { of, plane, offset } => {
                self.of = of.to_string();
                self.mirror_plane = plane;
                self.offset = format_value(offset);
            }
        }
    }

    /// Меняет выбранную фичу и подтягивает её параметры в черновик.
    fn select(&mut self, index: Option<usize>, feature: Option<&Feature>) {
        self.selected = index;
        if feature.is_some() {
            self.sync(feature);
        }
    }

    /// Собирает новую фичу того же типа из полей черновика; `base` даёт
    /// неизменяемые поля (`segments`, `id`, `name`, `enabled`) и определяет
    /// вариант `FeatureKind`.
    fn parse(&self, base: &Feature) -> Result<Feature, CadError> {
        let at = [
            parse_number("at.x", &self.at[0])?,
            parse_number("at.y", &self.at[1])?,
            parse_number("at.z", &self.at[2])?,
        ];
        let mode = self.mode;
        let kind = match base.kind.clone() {
            FeatureKind::Box { .. } => FeatureKind::Box {
                size: [
                    parse_number("size.x", &self.size[0])?,
                    parse_number("size.y", &self.size[1])?,
                    parse_number("size.z", &self.size[2])?,
                ],
                at,
                mode,
            },
            FeatureKind::Cylinder { segments, .. } => FeatureKind::Cylinder {
                radius: parse_number("radius", &self.radius)?,
                height: parse_number("height", &self.height)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Sphere { segments, .. } => FeatureKind::Sphere {
                radius: parse_number("radius", &self.radius)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Cone { segments, .. } => FeatureKind::Cone {
                radius: parse_number("radius", &self.radius)?,
                height: parse_number("height", &self.height)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Extrude { profile, .. } => FeatureKind::Extrude {
                profile,
                height: parse_number("height", &self.height)?,
                symmetric: self.symmetric,
                on_plane: parse_optional_plane(&self.on_plane),
                at,
                mode,
            },
            FeatureKind::SketchExtrude { sketch, .. } => FeatureKind::SketchExtrude {
                sketch,
                height: parse_number("height", &self.height)?,
                at,
                mode,
            },
            FeatureKind::Revolve { profile, .. } => FeatureKind::Revolve {
                profile,
                angle_deg: parse_number("angle_deg", &self.height)?,
                at,
                mode,
            },
            FeatureKind::FilletAll { .. } => FeatureKind::FilletAll {
                radius: parse_number("radius", &self.radius)?,
            },
            FeatureKind::ChamferAll { .. } => FeatureKind::ChamferAll {
                distance: parse_number("distance", &self.radius)?,
            },
            FeatureKind::Hole { .. } => FeatureKind::Hole {
                radius: parse_number("radius", &self.radius)?,
                depth: if self.depth.trim().is_empty() {
                    None
                } else {
                    Some(parse_number("depth", &self.depth)?)
                },
                at,
                mode,
            },
            FeatureKind::Shell { .. } => FeatureKind::Shell {
                thickness: parse_number("thickness", &self.thickness)?,
                open_top: self.open_top,
            },
            FeatureKind::FilletEdges { .. } => FeatureKind::FilletEdges {
                radius: parse_number("radius", &self.radius)?,
                edges: parse_edges(&self.edges)?,
            },
            FeatureKind::ChamferEdges { .. } => FeatureKind::ChamferEdges {
                distance: parse_number("distance", &self.radius)?,
                edges: parse_edges(&self.edges)?,
            },
            FeatureKind::LinearPattern { .. } => FeatureKind::LinearPattern {
                of: parse_uint("of", &self.of)? as usize,
                dx: parse_number("dx", &self.step[0])?,
                dy: parse_number("dy", &self.step[1])?,
                dz: parse_number("dz", &self.step[2])?,
                count: parse_uint("count", &self.count)?,
            },
            FeatureKind::Mirror { .. } => FeatureKind::Mirror {
                of: parse_uint("of", &self.of)? as usize,
                plane: self.mirror_plane.trim().to_string(),
                offset: parse_number("offset", &self.offset)?,
            },
        };
        Ok(Feature {
            id: base.id,
            name: base.name.clone(),
            enabled: base.enabled,
            folder: base.folder,
            kind,
        })
    }
}

/// Приложение eframe: 3D-вьюпорт + боковая панель детали.
pub struct QcApp {
    part: Option<Part>,
    /// Последний отчёт о построении: тело хранится здесь же.
    last_report: Option<EvalReport>,
    mesh: Option<MeshData>,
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
}

impl QcApp {
    /// Создаёт приложение. Если передан `initial` — путь к part.json, деталь
    /// загружается сразу; ошибка загрузки не паникует, а попадает в статус.
    pub fn new(initial: Option<PathBuf>) -> Self {
        let mut app = Self {
            part: None,
            last_report: None,
            mesh: None,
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
        };
        if let Some(path) = initial {
            let _ = app.load_part(&path);
        }
        app
    }

    /// Загружает деталь из файла: читает JSON, строит тело и сетку, вписывает
    /// камеру. При ошибке статус становится [`Status::Error`], а уже
    /// показанная деталь остаётся на экране.
    pub fn load_part(&mut self, path: &Path) -> Result<(), CadError> {
        let json = match std::fs::read_to_string(path) {
            Ok(json) => json,
            Err(source) => {
                let err = CadError::Io {
                    path: path.to_path_buf(),
                    source,
                };
                self.status = Status::Error(err.to_string());
                return Err(err);
            }
        };
        self.load_part_str(&json)?;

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
        self.slice_output = dir.join(format!("{stem}.gcode")).display().to_string();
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
        let report = part.evaluate_report();
        self.part = Some(part);
        if let Err(err) = self.apply_report(report) {
            self.status = Status::Error(err.to_string());
            return Err(err);
        }
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
        }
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
        self.editor.select(selected, feature.as_ref());
    }

    /// Пересобирает деталь: тело строится до первой ошибки/маркера, статусы
    /// фич обновляются. Геометрическая ошибка не откатывает модель — она
    /// попадает в статус и в таймлайн, а на экране остаётся тело-префикс.
    fn commit_part(&mut self, part: Part) -> Result<(), CadError> {
        let report = part.evaluate_report();
        self.part = Some(part);
        self.apply_report(report)?;
        self.refresh_commit_status();
        // Камера не сбрасывается: правка параметров не должна менять ракурс.
        Ok(())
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
        self.commit_part(part)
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
        self.commit_part(part)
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
            self.editor.select(Some(index), Some(&feature));
        } else {
            self.editor.select(None, None);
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
        let edited = match self.editor.parse(&base) {
            Ok(feature) => feature,
            Err(err) => return self.fail(err),
        };
        if let Err(err) = validate_kind(&edited.kind) {
            return self.fail(err);
        }
        part.features[index] = edited;
        self.commit_part(part)
    }

    /// Возвращает поля редактора к значениям модели (несохранённые правки
    /// отбрасываются).
    pub fn reset_feature_edit(&mut self) {
        let selected = self.editor.selected;
        let feature = selected
            .and_then(|index| self.part.as_ref().and_then(|part| part.features.get(index)))
            .cloned();
        self.editor.select(selected, feature.as_ref());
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
                    self.apply_history(HistoryCommand::SetEnabled {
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
                self.apply_history(HistoryCommand::Delete { position: index });
            }
            TimelineAction::RollbackTo(built) => {
                self.apply_history(HistoryCommand::SetRollback { built });
            }
            TimelineAction::RollbackEnd => {
                self.apply_history(HistoryCommand::SetRollback { built: len });
            }
            TimelineAction::Rename(index, name) => {
                let name = if name.trim().is_empty() {
                    None
                } else {
                    Some(name)
                };
                self.apply_history(HistoryCommand::Rename {
                    position: index,
                    name,
                });
            }
        }
    }

    /// Применяет команду истории к текущей детали и пересобирает отчёт.
    fn apply_history(&mut self, command: HistoryCommand) {
        let Some(mut part) = self.part.clone() else {
            return;
        };
        match history::apply_with_previous(&mut part, command, &mut self.last_report) {
            Ok(change) => {
                self.part = Some(part);
                if change.geometry_changed {
                    match self.apply_report(change.report) {
                        Ok(()) => self.refresh_commit_status(),
                        Err(err) => self.status = Status::Error(err.to_string()),
                    }
                } else {
                    self.apply_report_metadata(change.report);
                    self.refresh_commit_status();
                }
            }
            Err(err) => {
                self.status = Status::Error(err.to_string());
            }
        }
    }

    /// Сохраняет текущую деталь в JSON (через [`Part::to_json`]).
    /// Родительские директории создаются автоматически. Запись атомарная:
    /// уникальный temp рядом с целью, `fsync` и `rename`.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена;
    /// [`CadError::Json`] — значения не сериализуются;
    /// [`CadError::Io`] — ошибка записи файла.
    pub fn save_part(&self, path: &Path) -> Result<(), CadError> {
        let part = self.part.as_ref().ok_or_else(|| {
            CadError::InvalidParameter("нет загруженной детали — сохранять нечего".to_string())
        })?;
        let json = part.to_json()?;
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
        })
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
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
            self.dirty = true;
            self.status = Status::Ok("Камера вписана в деталь".to_string());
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

    /// Описание wgpu-адаптера вьюпорта (если рендерер уже создан).
    pub fn adapter_info(&self) -> Option<&str> {
        self.renderer
            .as_ref()
            .map(|renderer| renderer.adapter_info())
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

    /// Строит всё окно: верхнее меню, панель слева, вьюпорт по центру.
    fn draw(&mut self, ui: &mut egui::Ui) {
        let mut action = PanelAction::None;
        self.poll_slice();

        egui::Panel::top("qc-top-menu").show(ui, |ui| {
            let top_action = self.top_menu(ui);
            if top_action != PanelAction::None {
                action = top_action;
            }
        });

        egui::Panel::left("qc-side-panel")
            .resizable(true)
            .default_size(330.0)
            .show(ui, |ui| {
                let side_action = self.side_panel(ui);
                if side_action != PanelAction::None {
                    action = side_action;
                }
            });
        egui::CentralPanel::default().show(ui, |ui| self.viewport_panel(ui));

        // Действия выполняются после отрисовки, чтобы не держать заём на self
        // внутри виджетов. Статус нового действия виден со следующего кадра.
        self.run_action(action);
        if self.slice_rx.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Верхнее меню: открыть/сохранить part.json, экспорт STEP/STL, Reload,
    /// сброс камеры и FPS/время кадра.
    fn top_menu(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;

        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Файл", |ui| {
                ui.set_min_width(400.0);

                ui.label("Open part.json");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.path_input)
                            .hint_text("examples/parts/cube.json")
                            .desired_width(280.0),
                    );
                    if ui.button("Открыть").clicked() {
                        action = PanelAction::Load;
                        ui.close();
                    }
                });

                ui.separator();
                ui.label("Save as part.json");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_path)
                            .hint_text("part.json")
                            .desired_width(280.0),
                    );
                    if ui.button("Сохранить").clicked() {
                        action = PanelAction::Save;
                        ui.close();
                    }
                });

                ui.separator();
                ui.label("Export STEP");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.step_path).desired_width(280.0));
                    if ui
                        .add_enabled(self.solid().is_some(), egui::Button::new("Экспорт STEP"))
                        .clicked()
                    {
                        action = PanelAction::ExportStep;
                        ui.close();
                    }
                });

                ui.label("Export STL");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.stl_path).desired_width(280.0));
                    if ui
                        .add_enabled(self.solid().is_some(), egui::Button::new("Экспорт STL"))
                        .clicked()
                    {
                        action = PanelAction::ExportStl;
                        ui.close();
                    }
                });
            });

            ui.menu_button("Вид", |ui| {
                if ui.button("Сбросить камеру (F)").clicked() {
                    action = PanelAction::ResetCamera;
                    ui.close();
                }
            });

            ui.menu_button("Печать", |ui| {
                let can_slice = self.solid().is_some() && self.slice_rx.is_none();
                if ui
                    .add_enabled(can_slice, egui::Button::new("Нарезать (OrcaSlicer)"))
                    .clicked()
                {
                    action = PanelAction::Slice;
                    ui.close();
                }
            });

            if ui.button("Reload").clicked() {
                action = PanelAction::Reload;
            }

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

        ui.separator();
        ui.label(egui::RichText::new("Параметры детали").strong());
        let window = ui.ctx().content_rect().size();
        egui::Grid::new("qc-stats")
            .num_columns(2)
            .spacing([10.0, 2.0])
            .show(ui, |ui| {
                ui.label("Окно");
                ui.label(format!("{:.0} × {:.0} px", window.x, window.y));
                ui.end_row();
                if let Some(stats) = &self.stats {
                    let (dx, dy, dz) = stats.size_mm();
                    ui.label("Габарит");
                    ui.label(format!("{dx:.2} × {dy:.2} × {dz:.2} мм"));
                    ui.end_row();
                    ui.label("Объём");
                    ui.label(format!("{:.2} мм³", stats.volume));
                    ui.end_row();
                    ui.label("Граней");
                    ui.label(stats.faces.to_string());
                    ui.end_row();
                }
                if let Some(mesh) = &self.mesh {
                    ui.label("Треугольников");
                    ui.label(mesh.triangle_count().to_string());
                    ui.end_row();
                }
                ui.label("Кадр вьюпорта");
                ui.label(match self.last_frame {
                    Some(duration) => format!("{} мс", duration.as_millis()),
                    None => "—".to_string(),
                });
                ui.end_row();
                if let Some(info) = self
                    .renderer
                    .as_ref()
                    .map(|renderer| renderer.adapter_info())
                {
                    ui.label("Адаптер");
                    ui.weak(info);
                    ui.end_row();
                }
            });

        ui.separator();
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

        action
    }

    /// Выполняет действие, накопленное панелями.
    fn run_action(&mut self, action: PanelAction) {
        match action {
            PanelAction::None => {}
            PanelAction::Load => {
                let path = PathBuf::from(self.path_input.trim());
                let _ = self.load_part(&path);
            }
            PanelAction::Save => {
                let path = PathBuf::from(self.save_path.trim());
                if path.as_os_str().is_empty() {
                    self.status = Status::Error("путь сохранения part.json пуст".to_string());
                } else {
                    match self.save_part(&path) {
                        Ok(()) => {
                            let size = file_size(&path);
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
                match self.export_step(&path) {
                    Ok(()) => {
                        let size = file_size(&path);
                        self.status =
                            Status::Ok(format!("STEP записан: {} — {size} байт", path.display()));
                    }
                    Err(err) => self.status = Status::Error(err.to_string()),
                }
            }
            PanelAction::ExportStl => {
                let path = PathBuf::from(self.stl_path.trim());
                match self.export_stl(&path) {
                    Ok(()) => {
                        let size = file_size(&path);
                        self.status =
                            Status::Ok(format!("STL записан: {} — {size} байт", path.display()));
                    }
                    Err(err) => self.status = Status::Error(err.to_string()),
                }
            }
            PanelAction::Slice => self.start_slice(),
        }
    }

    /// Панель «Печать»: профили, путь G-code, кнопка нарезки и строка итога.
    fn print_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        ui.label(egui::RichText::new("Печать (OrcaSlicer)").strong());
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

    fn viewport_panel(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return;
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

        // F — вписать деталь в кадр по габариту. Не срабатывает, пока
        // клавиатурный фокус в текстовом поле (иначе «f» в пути к файлу
        // сбрасывала бы камеру).
        if !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|state| state.key_pressed(egui::Key::F))
        {
            self.reset_camera();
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
                let message = if self.mesh.is_some() {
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
        ui.painter().text(
            rect.left_bottom() + egui::vec2(10.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            "ЛКМ — орбита · колесо — зум · F — вписать деталь",
            egui::FontId::proportional(12.0),
            egui::Color32::from_gray(150),
        );
    }

    /// Считает кадр, если он помечен грязным, и заливает его в единственную
    /// текстуру. Троттлит рендер по времени, чтобы software-растеризация не
    /// блокировала UI на каждом кадре egui.
    fn render_if_needed(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if !self.dirty || self.mesh.is_none() {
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

        let Some(mesh) = self.mesh.as_ref() else {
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

/// Строка редактора «подпись — текстовое поле».
fn number_row(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(120.0));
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

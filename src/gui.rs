//! Окно Qubite CAD на eframe 0.38 (feature `gui`).
//!
//! Поверх offscreen-вьюпорта ([`crate::viewport`]) добавлен оконный слой:
//! боковая панель (путь к part.json, список фич, экспорт STEP/STL, параметры
//! детали) и центральная панель с 3D-вьюпортом (орбита, зум, F — вписать).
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

use crate::error::CadError;
use crate::io;
use crate::part::{Feature, Mode, Part, Profile};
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

/// Действие кнопки боковой панели. Выполняется после построения виджетов,
/// чтобы не держать заём на `self` во время их отрисовки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelAction {
    None,
    Load,
    ExportStep,
    ExportStl,
}

/// Приложение eframe: 3D-вьюпорт + боковая панель детали.
pub struct QcApp {
    part: Option<Part>,
    solid: Option<Solid>,
    mesh: Option<MeshData>,
    camera: Camera,
    stats: Option<ModelStats>,
    /// Offscreen-рендерер; `None`, пока не было первого кадра или нет адаптера.
    renderer: Option<OffscreenRenderer>,
    texture: Option<egui::TextureHandle>,
    status: Status,
    last_frame: Option<Duration>,
    path_input: String,
    step_path: String,
    stl_path: String,
    /// Размер, под который создан текущий `renderer`.
    view_size: (u32, u32),
    /// Нужен ли новый кадр (деталь/камера/размер изменились).
    dirty: bool,
    /// Время последнего реального рендера — для троттлинга.
    last_render_at: Option<Instant>,
}

impl QcApp {
    /// Создаёт приложение. Если передан `initial` — путь к part.json, деталь
    /// загружается сразу; ошибка загрузки не паникует, а попадает в статус.
    pub fn new(initial: Option<PathBuf>) -> Self {
        let mut app = Self {
            part: None,
            solid: None,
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
            step_path: "part.step".to_string(),
            stl_path: "part.stl".to_string(),
            view_size: (0, 0),
            dirty: false,
            last_render_at: None,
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
        Ok(())
    }

    /// Загружает деталь из JSON-строки.
    ///
    /// # Errors
    /// - [`CadError::Json`] / [`CadError::InvalidParameter`] — JSON или метаданные;
    /// - [`CadError::BooleanFailed`] — булева операция не дала тело;
    /// - [`CadError::Viewport`] — тесселяция не дала сетку.
    pub fn load_part_str(&mut self, json: &str) -> Result<(), CadError> {
        match Self::build(json) {
            Ok((part, solid, mesh, stats)) => {
                self.camera.fit(stats.bbox);
                self.status = Status::Ok(format!(
                    "Загружено: {} — {} фич(и), {} граней, {} треугольников",
                    part.name,
                    part.features.len(),
                    stats.faces,
                    mesh.triangle_count()
                ));
                self.part = Some(part);
                self.solid = Some(solid);
                self.mesh = Some(mesh);
                self.stats = Some(stats);
                self.dirty = true;
                Ok(())
            }
            Err(err) => {
                self.status = Status::Error(err.to_string());
                Err(err)
            }
        }
    }

    /// Разбирает JSON и строит три результата разом, чтобы при ошибке не
    /// оставить `self` в полуобновлённом состоянии.
    fn build(json: &str) -> Result<(Part, Solid, MeshData, ModelStats), CadError> {
        let part = Part::from_json(json)?;
        let solid = part.evaluate()?;
        let stats = ModelStats::from_solid(&solid);
        let mesh = MeshData::from_solid(&solid, stats.tolerance)?;
        Ok((part, solid, mesh, stats))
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
        self.solid.as_ref().ok_or_else(|| {
            CadError::InvalidParameter("нет загруженной детали — загрузите part.json".to_string())
        })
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
        self.solid.as_ref()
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

    /// Описание wgpu-адаптера вьюпорта (если рендерер уже создан).
    pub fn adapter_info(&self) -> Option<&str> {
        self.renderer
            .as_ref()
            .map(|renderer| renderer.adapter_info())
    }

    // ---- UI ----

    /// Строит всё окно: панель слева, вьюпорт по центру.
    fn draw(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("qc-side-panel")
            .resizable(true)
            .default_size(330.0)
            .show(ui, |ui| self.side_panel(ui));
        egui::CentralPanel::default().show(ui, |ui| self.viewport_panel(ui));
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let mut action = PanelAction::None;

        ui.heading("Qubite CAD");
        ui.separator();
        ui.label("Деталь (part.json)");
        ui.add(
            egui::TextEdit::singleline(&mut self.path_input)
                .hint_text("examples/parts/cube.json")
                .desired_width(f32::INFINITY),
        );
        if ui
            .add_enabled(
                !self.path_input.trim().is_empty(),
                egui::Button::new("Загрузить"),
            )
            .clicked()
        {
            action = PanelAction::Load;
        }

        ui.separator();
        match &self.part {
            Some(part) => {
                ui.label(
                    egui::RichText::new(format!("{} · {} фич", part.name, part.features.len()))
                        .strong(),
                );
                egui::ScrollArea::vertical()
                    .id_salt("qc-features")
                    .max_height(150.0)
                    .show(ui, |ui| {
                        for (index, feature) in part.features.iter().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                ui.monospace(format!("{:02}", index + 1));
                                ui.label(feature_kind(feature));
                                ui.weak(feature_params(feature));
                            });
                        }
                    });
            }
            None => {
                ui.weak("Деталь не загружена — укажите путь и нажмите «Загрузить».");
            }
        }

        ui.separator();
        ui.label(egui::RichText::new("Экспорт").strong());
        ui.horizontal(|ui| {
            ui.label("STEP");
            ui.add(
                egui::TextEdit::singleline(&mut self.step_path).desired_width(ui.available_width()),
            );
        });
        ui.horizontal(|ui| {
            ui.label("STL");
            ui.add(
                egui::TextEdit::singleline(&mut self.stl_path).desired_width(ui.available_width()),
            );
        });
        let has_solid = self.solid.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(has_solid, egui::Button::new("Export STEP"))
                .clicked()
            {
                action = PanelAction::ExportStep;
            }
            if ui
                .add_enabled(has_solid, egui::Button::new("Export STL"))
                .clicked()
            {
                action = PanelAction::ExportStl;
            }
        });

        ui.separator();
        ui.label(egui::RichText::new("Параметры").strong());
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
                ui.label("Кадр");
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

        match action {
            PanelAction::None => {}
            PanelAction::Load => {
                let path = PathBuf::from(self.path_input.trim());
                let _ = self.load_part(&path);
            }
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
        }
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
            if let Some(stats) = self.stats {
                self.camera.fit(stats.bbox);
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

/// Открывает окно Qubite CAD — сокращение для [`QcApp::run`].
///
/// # Errors
/// [`eframe::Error`], если не удалось создать окно/графический контекст
/// (например, на headless-сервере без X11/Wayland).
pub fn run(initial: Option<PathBuf>) -> eframe::Result<()> {
    QcApp::run(initial)
}

/// Имя типа фичи для списка.
fn feature_kind(feature: &Feature) -> &'static str {
    match feature {
        Feature::Box { .. } => "Box",
        Feature::Cylinder { .. } => "Cylinder",
        Feature::Sphere { .. } => "Sphere",
        Feature::Cone { .. } => "Cone",
        Feature::Extrude { .. } => "Extrude",
        Feature::FilletAll { .. } => "Fillet",
        Feature::ChamferAll { .. } => "Chamfer",
    }
}

/// Параметры фичи и режим применения одной строкой.
fn feature_params(feature: &Feature) -> String {
    // Операции над телом не имеют режима: режим показывается только у примитивов.
    let (params, mode) = match feature {
        Feature::Box { size, mode, .. } => (
            format!("{:.2}×{:.2}×{:.2}", size[0], size[1], size[2]),
            Some(*mode),
        ),
        Feature::Cylinder {
            radius,
            height,
            mode,
            ..
        } => (format!("r={radius:.2}, h={height:.2}"), Some(*mode)),
        Feature::Sphere { radius, mode, .. } => (format!("r={radius:.2}"), Some(*mode)),
        Feature::Cone {
            radius,
            height,
            mode,
            ..
        } => (format!("r={radius:.2}, h={height:.2}"), Some(*mode)),
        Feature::Extrude {
            profile,
            height,
            mode,
            ..
        } => {
            let kind = match profile {
                Profile::Circle { .. } => "круг",
                Profile::Polygon { .. } => "полигон",
                Profile::Plate { .. } => "пластина",
            };
            (format!("{kind}, h={height:.2}"), Some(*mode))
        }
        Feature::FilletAll { radius } => (format!("r={radius:.2}"), None),
        Feature::ChamferAll { distance } => (format!("d={distance:.2}"), None),
    };
    let Some(mode) = mode else {
        return params;
    };
    let mode = match mode {
        Mode::Add => "add",
        Mode::Cut => "cut",
        Mode::Intersect => "intersect",
    };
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
        let feature = Feature::Box {
            size: [10.0, 20.0, 30.0],
            at: [0.0; 3],
            mode: Mode::Cut,
        };
        let text = feature_params(&feature);
        assert!(text.contains("10.00×20.00×30.00"), "{text}");
        assert!(text.contains("[cut]"), "{text}");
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

//! Offscreen-рендер вьюпорта Qubite CAD (feature `viewport`).
//!
//! Три кирпича будущего GUI-вьюпорта:
//! - [`Camera`] — орбитальная камера с `Z`-вверх (как в CAD-ядре);
//! - [`MeshData`] — треугольная сетка из [`cadrum::Solid`] (тесселяция OpenCASCADE);
//! - [`OffscreenRenderer`] — растеризация сетки в RGBA8-буфер и PNG **без окна**
//!   и без поверхности: wgpu рисует в текстуру, кадр читается обратно через
//!   `copy_texture_to_buffer` + `map_async`.
//!
//! Весь модуль живёт под `#[cfg(feature = "viewport")]`: без фичи крейт не тянет
//! wgpu/glam и собирается как чистое геометрическое ядро.
//!
//! Проверено на headless-сервере: Vulkan/lavapipe (software) реально рисует,
//! GL/llvmpipe — резервный бэкенд; см. `qc-gui-proto/docs/GUI-PROTO.md`.
//!
//! # Ограничения
//! - Кадр целиком на CPU-адаптере: ~50–400 мс на 640×480 (3–18 fps), годится для
//!   CI-скриншотов и превью, но не для интерактивного окна.
//! - Буферы вершин/индексов пересоздаются на каждый [`OffscreenRenderer::render`]
//!   (простота важнее пары микросекунд); при переходе к GUI их нужно кэшировать.
//! - `f32`-координаты: для моделей в сотнях метров от начала координат нужна
//!   локальная система координат (перенос модели относительно `target`).

use std::fs;
use std::io::BufWriter;
use std::path::Path;

use cadrum::{Solid, Tessellation};
use glam::camera::rh::{proj::directx, view::look_at_mat4};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::atomic;
use crate::error::CadError;

/// Формат цветового таргета: 8 бит на канал, sRGB (байты в буфере — уже
/// sRGB-кодированные, поэтому PNG пишется как есть).
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Формат буфера глубины (поддерживается lavapipe/llvmpipe и любым GPU).
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Желаемая кратность MSAA; если адаптер не умеет — рендер пойдёт в 1×.
const MSAA_SAMPLES: u32 = 4;
/// Сколько байт на пиксель в [`COLOR_FORMAT`].
const BYTES_PER_PIXEL: u32 = 4;

const BACKGROUND_WGSL: &str = include_str!("viewport_background.wgsl");
const SOLID_WGSL: &str = include_str!("viewport_solid.wgsl");

// ==================== Камера ====================

/// Минимальный полярный угол (от `+Z`), чтобы `up` не совпал с направлением взгляда.
const POLAR_MIN: f32 = 0.01;
/// Максимальный полярный угол (от `+Z`).
const POLAR_MAX: f32 = std::f32::consts::PI - 0.01;
/// Направление камеры по умолчанию: изометрический ракурс из октанта `+X+Y+Z`
/// (азимут 45°, подъём над горизонтом 30°), уже нормированное.
const DEFAULT_DIRECTION: [f32; 3] = [0.612_372_4, 0.612_372_4, 0.5];

/// Орбитальная камера в мировых координатах (`Z`-вверх).
///
/// Поля публичные: сцену можно собрать руками, а [`Camera::orbit`],
/// [`Camera::zoom`] и [`Camera::fit`] двигают камеру относительно `target`.
/// Углы — в радианах, дистанция — в единицах модели.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// Положение камеры.
    pub eye: [f32; 3],
    /// Точка, на которую смотрит камера (центр вращения).
    pub target: [f32; 3],
    /// Вектор «вверх» в мире; для CAD — `+Z`.
    pub up: [f32; 3],
    /// Вертикальный угол обзора, радианы.
    pub fov_y: f32,
    /// Ближняя плоскость отсечения (должна быть > 0).
    pub near: f32,
    /// Дальняя плоскость отсечения (должна быть > `near`).
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self::new()
    }
}

impl Camera {
    /// Камера по умолчанию: начало координат в центре, изометрический ракурс,
    /// дистанция 10, `fov_y = 45°`, `near = 0.1`, `far = 1000`.
    ///
    /// Для произвольной модели после создания вызывайте [`Camera::fit`].
    pub fn new() -> Self {
        let distance = 10.0_f32;
        let azimuth = std::f32::consts::FRAC_PI_4;
        let polar = 60.0_f32.to_radians();
        Self {
            eye: orbit_point([0.0; 3], distance, azimuth, polar),
            target: [0.0; 3],
            up: [0.0, 0.0, 1.0],
            fov_y: 45.0_f32.to_radians(),
            near: 0.1,
            far: 1000.0,
        }
    }

    /// Вращает камеру вокруг `target` на `dx_rad` по азимуту (вокруг `Z`) и
    /// `dy_rad` по подъёму: положительный `dy_rad` поднимает камеру к зениту.
    ///
    /// Дистанция и `target` не меняются; полярный угол зажимается, чтобы камера
    /// не проходила через полюс (иначе `up` становится параллелен взгляду).
    /// Некорректные (`NaN`/`∞`) приращения игнорируются.
    pub fn orbit(&mut self, dx_rad: f32, dy_rad: f32) {
        if !dx_rad.is_finite() || !dy_rad.is_finite() {
            return;
        }
        let target = Vec3::from_array(self.target);
        let mut offset = Vec3::from_array(self.eye) - target;
        if offset.length_squared() < 1e-8 {
            offset = Vec3::from_array(DEFAULT_DIRECTION) * 10.0;
        }
        let radius = offset.length();
        let mut azimuth = offset.y.atan2(offset.x);
        let mut polar = (offset.z / radius).clamp(-1.0, 1.0).acos();

        azimuth += dx_rad;
        polar = (polar - dy_rad).clamp(POLAR_MIN, POLAR_MAX);

        self.eye = orbit_point(self.target, radius, azimuth, polar);
    }

    /// Масштабирует дистанцию до `target` в `factor` раз (`> 1` — отъехать,
    /// `< 1` — приблизиться). Некорректный множитель игнорируется.
    pub fn zoom(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let target = Vec3::from_array(self.target);
        let offset = Vec3::from_array(self.eye) - target;
        let dir = if offset.length_squared() > 1e-12 {
            offset.normalize()
        } else {
            Vec3::from_array(DEFAULT_DIRECTION)
        };
        let radius = (offset.length() * factor).clamp(1e-3, 1e7);
        self.eye = (target + dir * radius).to_array();
    }

    /// Ставит камеру так, чтобы габаритный ящик `bbox = (min, max)` целиком
    /// попадал в кадр: `target` — центр ящика, направление взгляда сохраняется,
    /// дистанция считается по описанной сфере, `near`/`far` подгоняются.
    ///
    /// Некорректный (не конечный) ящик игнорируется; перепутанные `min`/`max`
    /// меняются местами.
    pub fn fit(&mut self, bbox: ([f32; 3], [f32; 3])) {
        let (mut min, mut max) = bbox;
        if !finite3(min) || !finite3(max) {
            return;
        }
        for (lo, hi) in min.iter_mut().zip(max.iter_mut()) {
            if lo > hi {
                std::mem::swap(lo, hi);
            }
        }

        let min_v = Vec3::from_array(min);
        let max_v = Vec3::from_array(max);
        let center = (min_v + max_v) * 0.5;
        let radius = ((max_v - min_v).length() * 0.5).max(1e-3);
        let fov = self.fov_y.clamp(0.01, std::f32::consts::PI - 0.01);

        // Описанная сфера: dist = r / sin(fov/2) + 15% запаса по краям кадра.
        let distance = radius / (fov * 0.5).sin() * 1.15;
        let dir = self.view_direction();

        self.target = center.to_array();
        self.eye = (center + dir * distance).to_array();
        self.near = (distance - 2.0 * radius).max(distance * 1e-3).max(1e-4);
        self.far = distance + 8.0 * radius;
    }

    /// Матрица `view_proj` для wgpu (правосторонняя, `Y`-вверх в NDC, `Z ∈ [0, 1]`).
    ///
    /// `aspect` — отношение ширины кадра к высоте. Вырожденные значения
    /// (нулевой `aspect`, `near >= far`, нулевой `up`) санируются, чтобы
    /// glam не паниковал.
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let eye = Vec3::from_array(self.eye);
        let target = Vec3::from_array(self.target);

        let mut dir = target - eye;
        if dir.length_squared() < 1e-12 {
            dir = -Vec3::from_array(DEFAULT_DIRECTION);
        }
        let dir = dir.normalize();

        let mut up = Vec3::from_array(self.up);
        if up.length_squared() < 1e-12 {
            up = Vec3::Z;
        }
        let up = up.normalize();
        // `up`, параллельный взгляду, ломает look_at: берём запасную ось.
        let up = if dir.cross(up).length_squared() < 1e-8 {
            if dir.z.abs() < 0.9 { Vec3::Z } else { Vec3::Y }
        } else {
            up
        };
        // look_at считает `dir` из center - eye; при eye == target подставляем
        // точку впереди, чтобы матрица осталась корректной.
        let target = if (target - eye).length_squared() < 1e-12 {
            eye + dir
        } else {
            target
        };

        let view = look_at_mat4(eye, target, up);
        let aspect = if aspect.is_finite() && aspect > 1e-4 {
            aspect
        } else {
            1.0
        };
        let fov_y = self.fov_y.clamp(0.01, std::f32::consts::PI - 0.01);
        let near = if self.near.is_finite() && self.near > 0.0 {
            self.near
        } else {
            0.1
        };
        let far = if self.far.is_finite() && self.far > near {
            self.far
        } else {
            near + 100.0
        };

        let proj = directx::perspective(fov_y, aspect, near, far);
        proj * view
    }

    /// Единичное направление от `target` к `eye` (при вырожденном `eye` —
    /// изометрия по умолчанию).
    fn view_direction(&self) -> Vec3 {
        let offset = Vec3::from_array(self.eye) - Vec3::from_array(self.target);
        if offset.length_squared() > 1e-12 {
            offset.normalize()
        } else {
            Vec3::from_array(DEFAULT_DIRECTION)
        }
    }
}

/// Точка на сфере вокруг `target`: `azimuth` — вокруг `Z`, `polar` — от `+Z`.
fn orbit_point(target: [f32; 3], radius: f32, azimuth: f32, polar: f32) -> [f32; 3] {
    let (sin_polar, cos_polar) = polar.sin_cos();
    let (sin_az, cos_az) = azimuth.sin_cos();
    [
        target[0] + radius * sin_polar * cos_az,
        target[1] + radius * sin_polar * sin_az,
        target[2] + radius * cos_polar,
    ]
}

/// Все три компоненты — конечные числа.
fn finite3(v: [f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

// ==================== Сетка ====================

/// Треугольная сетка для GPU: позиции и нормали по вершинам, индексы по три.
///
/// `positions.len() == normals.len()`, `indices.len() % 3 == 0`. Готовится из
/// [`cadrum::Solid`] через [`MeshData::from_solid`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeshData {
    /// Позиции вершин в мировых координатах.
    pub positions: Vec<[f32; 3]>,
    /// Единичные нормали (по одной на вершину, параллельно `positions`).
    pub normals: Vec<[f32; 3]>,
    /// Индексы вершин, по три на треугольник.
    pub indices: Vec<u32>,
}

#[cfg(feature = "gui")]
pub(crate) struct MeshProvenance {
    pub(crate) face_ids: Vec<u64>,
    pub(crate) small_mesh_world_vertices: Option<Vec<cadrum::DVec3>>,
}

impl MeshData {
    /// Тесселирует тело в треугольники.
    ///
    /// `tolerance` — линейный (хордовый) допуск отклонения грани от точной
    /// поверхности в единицах модели; абсолютный, не относительный. Меньше —
    /// точнее и тяжелее сетка.
    ///
    /// Нормали берутся из OpenCASCADE (точные нормали поверхности, а не средние
    /// по треугольникам); если ядро их не отдало, нормали считаются по
    /// треугольникам с взвешиванием по площади.
    ///
    /// # Errors
    /// - [`CadError::InvalidParameter`] — `tolerance` не положителен или не конечен;
    /// - [`CadError::Viewport`] — тесселяция упала, дала пустую сетку или
    ///   координаты не влезают в `f32`.
    pub fn from_solid(solid: &Solid, tolerance: f64) -> Result<Self, CadError> {
        Self::tessellate(solid, tolerance, |_| ()).map(|(mesh, ())| mesh)
    }

    /// Retain the pointer tags for the ordinary face picker and the original
    /// f64 coordinates only for a potential twelve-triangle located prism.
    /// Both come from the same kernel mesh as the rendered f32 vertices.
    #[cfg(feature = "gui")]
    pub(crate) fn from_solid_with_provenance(
        solid: &Solid,
        tolerance: f64,
    ) -> Result<(Self, MeshProvenance), CadError> {
        Self::tessellate(solid, tolerance, |mesh| {
            let small = mesh.indices.len() == 36 && mesh.vertices.len() <= 24;
            MeshProvenance {
                face_ids: mesh.face_ids,
                small_mesh_world_vertices: small.then_some(mesh.vertices),
            }
        })
    }

    fn tessellate<R>(
        solid: &Solid,
        tolerance: f64,
        provenance: impl FnOnce(cadrum::Mesh) -> R,
    ) -> Result<(Self, R), CadError> {
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err(CadError::InvalidParameter(format!(
                "tolerance: ожидается положительное конечное число, получено {tolerance}"
            )));
        }

        let tessellation = Tessellation {
            deflection_linear: tolerance,
            relative_linear: false,
            ..Tessellation::default()
        };
        let mesh = Solid::mesh(std::slice::from_ref(solid), tessellation)
            .map_err(|err| CadError::Viewport(format!("тесселяция тела: {err}")))?;

        if mesh.vertices.is_empty() || mesh.indices.len() < 3 {
            return Err(CadError::Viewport(
                "тесселяция тела дала пустую сетку".to_string(),
            ));
        }
        if mesh.indices.len() % 3 != 0 {
            return Err(CadError::Viewport(format!(
                "тесселяция: число индексов {} не кратно 3",
                mesh.indices.len()
            )));
        }

        let mut positions = Vec::with_capacity(mesh.vertices.len());
        for vertex in &mesh.vertices {
            let position = [vertex.x as f32, vertex.y as f32, vertex.z as f32];
            if !finite3(position) {
                return Err(CadError::Viewport(format!(
                    "вершина вне диапазона f32: ({}, {}, {})",
                    vertex.x, vertex.y, vertex.z
                )));
            }
            positions.push(position);
        }

        let mut indices = Vec::with_capacity(mesh.indices.len());
        for &index in &mesh.indices {
            if index >= positions.len() {
                return Err(CadError::Viewport(format!(
                    "индекс {index} выходит за пределы {} вершин",
                    positions.len()
                )));
            }
            let index = u32::try_from(index)
                .map_err(|_| CadError::Viewport(format!("индекс {index} не влезает в u32")))?;
            indices.push(index);
        }

        // A bad normal falls back to mesh normals without changing triangle order.
        let normals: Vec<_> = mesh
            .normals
            .iter()
            .map(|n| [n.x as f32, n.y as f32, n.z as f32])
            .collect();
        let normals = if normals.len() == positions.len()
            && normals
                .iter()
                .all(|n| finite3(*n) && n.iter().map(|c| c * c).sum::<f32>() >= 1e-20)
        {
            normals
        } else {
            normals_by_triangles(&positions, &indices)
        };

        Ok((
            Self {
                positions,
                normals,
                indices,
            },
            provenance(mesh),
        ))
    }

    /// Число вершин.
    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    /// Число треугольников.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Нет ли в сетке треугольников.
    pub fn is_empty(&self) -> bool {
        self.indices.len() < 3 || self.positions.is_empty()
    }
}

/// Нормали по треугольникам: площадь-взвешенная сумма нормалей смежных
/// треугольников, затем нормировка. Вырожденные вершины получают `+Z`.
fn normals_by_triangles(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut accumulated = vec![Vec3::ZERO; positions.len()];
    for triangle in indices.as_chunks::<3>().0 {
        let [i0, i1, i2] = [triangle[0], triangle[1], triangle[2]];
        let (a, b, c) = (
            Vec3::from_array(positions[i0 as usize]),
            Vec3::from_array(positions[i1 as usize]),
            Vec3::from_array(positions[i2 as usize]),
        );
        // Длина векторного произведения пропорциональна площади треугольника —
        // так большие грани вносят больший вклад (как в затенении по площади).
        let normal = (b - a).cross(c - a);
        accumulated[i0 as usize] += normal;
        accumulated[i1 as usize] += normal;
        accumulated[i2 as usize] += normal;
    }
    accumulated
        .into_iter()
        .map(|normal| {
            if normal.length_squared() > 1e-20 {
                normal.normalize().to_array()
            } else {
                [0.0, 0.0, 1.0]
            }
        })
        .collect()
}

// ==================== Вершина и униформа ====================

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CameraUniform {
    view_proj: [[f32; 4]; 4],
    /// `xyz` — положение камеры, `w` — выравнивание до 16 байт.
    eye: [f32; 4],
}

// ==================== Offscreen-рендерер ====================

#[cfg(feature = "gui")]
struct SharedTexture {
    view: wgpu::TextureView,
    // Downlevel adapters use a bit-preserving GPU copy when an alternate
    // UNORM view of the sRGB target is unavailable.
    copy: Option<wgpu::Texture>,
}

#[cfg(feature = "gui")]
const PRESENT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Рендерер без окна: wgpu-устройство, текстура-таргет и пайплайны.
///
/// Создаётся один раз на размер кадра, дальше [`OffscreenRenderer::render`]
/// вызывается сколько нужно. Если на машине нет ни одного wgpu-адаптера
/// (CI без Vulkan/GL), [`OffscreenRenderer::new`] возвращает ошибку с текстом
/// `no adapter` — тесты по этому признаку пропускаются.
pub struct OffscreenRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    width: u32,
    height: u32,
    /// Человекочитаемое описание выбранного адаптера (для логов и тестов).
    adapter: String,
    sample_count: u32,
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    #[cfg(feature = "gui")]
    shared: Option<SharedTexture>,
    msaa_view: Option<wgpu::TextureView>,
    depth_view: wgpu::TextureView,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    background: wgpu::RenderPipeline,
    solid: wgpu::RenderPipeline,
}

impl OffscreenRenderer {
    /// Создаёт offscreen-таргет `width`×`height` и выбирает адаптер:
    /// дискретный GPU → встроенный → виртуальный → CPU (lavapipe/llvmpipe).
    ///
    /// # Errors
    /// - [`CadError::InvalidParameter`] — нулевой размер или размер больше
    ///   предела адаптера;
    /// - [`CadError::Viewport`] — нет wgpu-адаптера (`no adapter`) или
    ///   `request_device` не удался.
    pub fn new(width: u32, height: u32) -> Result<Self, CadError> {
        if width == 0 || height == 0 {
            return Err(CadError::InvalidParameter(format!(
                "viewport size: ожидается width > 0 и height > 0, получено {width}x{height}"
            )));
        }

        let instance = make_instance();
        let adapter = pick_adapter(&instance)?;
        let limits = adapter.limits();
        Self::validate_target(width, height, &limits)?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("qubite-viewport-device"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            ..Default::default()
        }))
        .map_err(|err| CadError::Viewport(format!("wgpu request_device: {err}")))?;
        Self::with_device(width, height, &adapter, device, queue, false)
    }

    /// Build a target on eframe's own device/queue, not another GPU device.
    #[cfg(feature = "gui")]
    pub(crate) fn new_shared(
        width: u32,
        height: u32,
        state: &eframe::egui_wgpu::RenderState,
    ) -> Result<Self, CadError> {
        Self::with_device(
            width,
            height,
            &state.adapter,
            state.device.clone(),
            state.queue.clone(),
            true,
        )
    }

    #[cfg(all(feature = "gui", test))]
    pub(crate) fn test_readback_on_state(
        width: u32,
        height: u32,
        state: &eframe::egui_wgpu::RenderState,
    ) -> Result<Self, CadError> {
        Self::with_device(
            width,
            height,
            &state.adapter,
            state.device.clone(),
            state.queue.clone(),
            false,
        )
    }

    fn validate_target(width: u32, height: u32, limits: &wgpu::Limits) -> Result<(), CadError> {
        if width == 0
            || height == 0
            || width > limits.max_texture_dimension_2d
            || height > limits.max_texture_dimension_2d
        {
            return Err(CadError::InvalidParameter(format!(
                "viewport size {width}x{height}: требуется 1..={}",
                limits.max_texture_dimension_2d
            )));
        }
        Ok(())
    }

    fn with_device(
        width: u32,
        height: u32,
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        #[cfg_attr(not(feature = "gui"), allow(unused_variables))] share: bool,
    ) -> Result<Self, CadError> {
        Self::validate_target(width, height, &device.limits())?;
        let info = adapter.get_info();
        let adapter_label = format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);

        // Both attachments in the same pass must support the sample count.
        let sample_count = if [COLOR_FORMAT, DEPTH_FORMAT].into_iter().all(|format| {
            adapter
                .get_texture_format_features(format)
                .flags
                .sample_count_supported(MSAA_SAMPLES)
        }) {
            MSAA_SAMPLES
        } else {
            1
        };

        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let color_usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        #[cfg(feature = "gui")]
        let alias = share
            && adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::VIEW_FORMATS);
        #[cfg(feature = "gui")]
        let (color_usage, view_formats) = if alias {
            (
                color_usage | wgpu::TextureUsages::TEXTURE_BINDING,
                &[PRESENT_FORMAT][..],
            )
        } else {
            (color_usage, &[][..])
        };
        #[cfg(not(feature = "gui"))]
        let view_formats = &[];
        #[cfg(feature = "gui")]
        if share {
            let present = adapter.get_texture_format_features(PRESENT_FORMAT);
            let needed = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
            if !present.allowed_usages.contains(needed)
                || !present
                    .flags
                    .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE)
            {
                return Err(CadError::Viewport(
                    "адаптер не поддерживает текстуру для предпросмотра egui".to_string(),
                ));
            }
        }
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport-color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: color_usage,
            view_formats,
        });
        #[cfg(feature = "gui")]
        let shared = share.then(|| {
            let copy = (!alias).then(|| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("viewport-present-copy"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: PRESENT_FORMAT,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
            });
            // The alternate format keeps sRGB bytes unchanged when sampled.
            let view = copy
                .as_ref()
                .unwrap_or(&color)
                .create_view(&wgpu::TextureViewDescriptor {
                    label: Some("viewport-egui-unorm"),
                    format: Some(PRESENT_FORMAT),
                    usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
                    ..Default::default()
                });
            SharedTexture { view, copy }
        });
        let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
        let msaa_view = (sample_count > 1).then(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewport-msaa"),
                size: extent,
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        });
        let depth_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("viewport-depth"),
                size: extent,
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());

        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport-camera"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viewport-camera-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewport-camera-bind-group"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewport-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let background_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport-background"),
            source: wgpu::ShaderSource::Wgsl(BACKGROUND_WGSL.into()),
        });
        let solid_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport-solid"),
            source: wgpu::ShaderSource::Wgsl(SOLID_WGSL.into()),
        });

        let multisample = wgpu::MultisampleState {
            count: sample_count,
            mask: !0,
            alpha_to_coverage_enabled: false,
        };
        let background = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport-background-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &background_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample,
            fragment: Some(wgpu::FragmentState {
                module: &background_module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &VERTEX_ATTRIBUTES,
        };
        let solid = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport-solid-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &solid_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                // CAD-сетка может прийти с любым обходом (зависит от ориентации
                // грани в B-rep), поэтому не отсекаем грани, а освещаем
                // двусторонне (нормаль разворачивается к камере в шейдере).
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample,
            fragment: Some(wgpu::FragmentState {
                module: &solid_module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        Ok(Self {
            device,
            queue,
            width,
            height,
            adapter: adapter_label,
            sample_count,
            color,
            color_view,
            #[cfg(feature = "gui")]
            shared,
            msaa_view,
            depth_view,
            uniform,
            bind_group,
            background,
            solid,
        })
    }

    /// Рисует сетку `mesh` камерой `cam` и возвращает кадр RGBA8,
    /// `width * height * 4` байт (по 4 байта на пиксель, построчно сверху вниз).
    ///
    /// # Errors
    /// - [`CadError::InvalidParameter`] — пустая сетка, индексы вне диапазона,
    ///   число нормалей не совпадает с числом вершин;
    /// - [`CadError::Viewport`] — ошибка wgpu (валидация, `map_async`, чтение).
    pub fn render(&mut self, mesh: &MeshData, cam: &Camera) -> Result<Vec<u8>, CadError> {
        let encoder = self.encode_frame(mesh, cam)?;
        self.read_rgba(encoder)
    }

    #[cfg(feature = "gui")]
    pub(crate) fn presentation_view(&self) -> Option<&wgpu::TextureView> {
        Some(&self.shared.as_ref()?.view)
    }

    /// Same CAD pipeline as PNG/render(), but it never maps a buffer,
    /// allocates a CPU frame, or waits for GPU completion.
    #[cfg(feature = "gui")]
    pub(crate) fn submit_shared(&self, mesh: &MeshData, cam: &Camera) -> Result<(), CadError> {
        let presentation = self
            .shared
            .as_ref()
            .ok_or_else(|| CadError::Viewport("у вьюпорта нет текстуры для egui".to_string()))?;
        let mut encoder = self.encode_frame(mesh, cam)?;
        if let Some(copy) = &presentation.copy {
            encoder.copy_texture_to_texture(
                self.color.as_image_copy(),
                copy.as_image_copy(),
                self.color.size(),
            );
        }
        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    fn encode_frame(
        &self,
        mesh: &MeshData,
        cam: &Camera,
    ) -> Result<wgpu::CommandEncoder, CadError> {
        if mesh.is_empty() || !mesh.indices.len().is_multiple_of(3) {
            return Err(CadError::InvalidParameter(format!(
                "mesh: ожидается непустая сетка с числом индексов, кратным 3; \
                 получено {} вершин и {} индексов",
                mesh.positions.len(),
                mesh.indices.len()
            )));
        }
        if mesh.normals.len() != mesh.positions.len() {
            return Err(CadError::InvalidParameter(format!(
                "mesh: {} нормалей на {} вершин",
                mesh.normals.len(),
                mesh.positions.len()
            )));
        }
        if let Some(bad) = mesh
            .indices
            .iter()
            .find(|&&index| index as usize >= mesh.positions.len())
        {
            return Err(CadError::InvalidParameter(format!(
                "mesh: индекс {bad} выходит за пределы {} вершин",
                mesh.positions.len()
            )));
        }

        let vertices: Vec<Vertex> = mesh
            .positions
            .iter()
            .zip(&mesh.normals)
            .map(|(position, normal)| Vertex {
                position: *position,
                normal: *normal,
            })
            .collect();
        let vertex_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("viewport-vertices"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
        let index_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("viewport-indices"),
                contents: bytemuck::cast_slice(&mesh.indices),
                usage: wgpu::BufferUsages::INDEX,
            });

        let aspect = self.width as f32 / self.height as f32;
        let uniform = CameraUniform {
            view_proj: cam.view_proj(aspect).to_cols_array_2d(),
            eye: [cam.eye[0], cam.eye[1], cam.eye[2], 1.0],
        };
        self.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport-encoder"),
            });
        {
            // При MSAA 1× resolve-таргета быть не должно, иначе валидатор падает.
            let (view, resolve_target) = match &self.msaa_view {
                Some(msaa) => (msaa, Some(&self.color_view)),
                None => (&self.color_view, None),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.02,
                            g: 0.03,
                            b: 0.05,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });

            pass.set_pipeline(&self.background);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);

            pass.set_pipeline(&self.solid);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, vertex_buffer.slice(..));
            pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.indices.len() as u32, 0, 0..1);
        }

        Ok(encoder)
    }

    fn read_rgba(&self, mut encoder: wgpu::CommandEncoder) -> Result<Vec<u8>, CadError> {
        let bytes_per_row = padded_bytes_per_row(self.width);
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport-readback"),
            size: u64::from(bytes_per_row) * u64::from(self.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.color,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|err| CadError::Viewport(format!("wgpu poll: {err}")))?;
        receiver
            .recv()
            .map_err(|_| CadError::Viewport("wgpu map_async: канал закрыт".to_string()))?
            .map_err(|err| CadError::Viewport(format!("wgpu map_async: {err}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|err| CadError::Viewport(format!("wgpu get_mapped_range: {err}")))?;
        let row_bytes = (self.width * BYTES_PER_PIXEL) as usize;
        let stride = bytes_per_row as usize;
        let mut pixels = Vec::with_capacity(row_bytes * self.height as usize);
        for row in 0..self.height as usize {
            let start = row * stride;
            pixels.extend_from_slice(&mapped[start..start + row_bytes]);
        }
        drop(mapped);
        readback.unmap();

        Ok(pixels)
    }

    /// Рисует кадр и пишет его в PNG (RGBA8). Родительские каталоги создаются.
    ///
    /// # Errors
    /// - всё, что возвращает [`OffscreenRenderer::render`];
    /// - [`CadError::Io`] — файл не создан/не записан;
    /// - [`CadError::Viewport`] — ошибка кодера PNG.
    pub fn save_png(&mut self, mesh: &MeshData, cam: &Camera, path: &Path) -> Result<(), CadError> {
        let pixels = self.render(mesh, cam)?;
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|source| CadError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut temp = atomic::TempFile::create(path).map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        {
            let mut encoder = png::Encoder::new(BufWriter::new(&mut temp), self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|err| CadError::Viewport(format!("png header: {err}")))?;
            writer
                .write_image_data(&pixels)
                .map_err(|err| CadError::Viewport(format!("png data: {err}")))?;
            writer
                .finish()
                .map_err(|err| CadError::Viewport(format!("png finish: {err}")))?;
        }
        temp.commit(path).map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Размер кадра в пикселях.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Кратность MSAA, с которой реально работает рендерер (4 или 1).
    pub fn sample_count(&self) -> u32 {
        self.sample_count
    }

    /// Описание выбранного wgpu-адаптера: имя, бэкенд, тип устройства.
    pub fn adapter_info(&self) -> &str {
        &self.adapter
    }
}

/// wgpu 30: у `InstanceDescriptor` нет `Default` — строим его конструктором
/// без display handle и явно просим все бэкенды (Vulkan + GL на Linux).
fn make_instance() -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::all();
    wgpu::Instance::new(descriptor)
}

/// Выбирает адаптер: сначала перебор с приоритетом по типу устройства, затем
/// явный software-fallback через `request_adapter`.
fn pick_adapter(instance: &wgpu::Instance) -> Result<wgpu::Adapter, CadError> {
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    let mut ranked: Vec<(u8, wgpu::Adapter)> = adapters
        .into_iter()
        .map(|adapter| {
            let rank = match adapter.get_info().device_type {
                wgpu::DeviceType::DiscreteGpu => 0,
                wgpu::DeviceType::IntegratedGpu => 1,
                wgpu::DeviceType::VirtualGpu => 2,
                wgpu::DeviceType::Cpu => 3,
                wgpu::DeviceType::Other => 4,
            };
            (rank, adapter)
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    if let Some((_, adapter)) = ranked.into_iter().next() {
        return Ok(adapter);
    }

    // Адаптеров нет в перечислении — просим fallback (CI/контейнер без ICD).
    for power_preference in [
        wgpu::PowerPreference::LowPower,
        wgpu::PowerPreference::HighPerformance,
    ] {
        let options = wgpu::RequestAdapterOptions {
            power_preference,
            force_fallback_adapter: true,
            compatible_surface: None,
            ..Default::default()
        };
        if let Ok(adapter) = pollster::block_on(instance.request_adapter(&options)) {
            return Ok(adapter);
        }
    }

    Err(CadError::Viewport(
        "no adapter: wgpu не нашёл ни одного адаптера (нужен Vulkan или GL; \
         на headless-сервере — lavapipe/llvmpipe)"
            .to_string(),
    ))
}

/// `bytes_per_row` для `copy_texture_to_buffer`: wgpu требует кратность 256.
fn padded_bytes_per_row(width: u32) -> u32 {
    let unaligned = width * BYTES_PER_PIXEL;
    unaligned.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normals_are_computed_from_triangles_when_missing() {
        // Квадрат в плоскости XY из двух треугольников: нормаль — +Z.
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let indices = vec![0, 1, 2, 0, 2, 3];
        let normals = normals_by_triangles(&positions, &indices);
        assert_eq!(normals.len(), positions.len());
        for normal in normals {
            assert!((normal[0]).abs() < 1e-6 && (normal[1]).abs() < 1e-6);
            assert!((normal[2] - 1.0).abs() < 1e-6, "нормаль {normal:?}");
        }
    }

    #[test]
    fn padded_rows_are_256_byte_aligned() {
        for width in [1, 63, 64, 65, 320, 640] {
            let stride = padded_bytes_per_row(width);
            assert_eq!(
                stride % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT,
                0,
                "width {width}"
            );
            assert!(stride >= width * BYTES_PER_PIXEL);
        }
    }

    #[test]
    fn camera_orbit_keeps_distance_and_target() {
        let mut camera = Camera::new();
        let target = camera.target;
        let radius = distance(&camera);
        camera.orbit(0.7, 0.3);
        assert!((distance(&camera) - radius).abs() < 1e-4);
        assert_eq!(camera.target, target);
        assert_ne!(camera.eye, Camera::new().eye);
    }

    fn distance(camera: &Camera) -> f32 {
        let offset = Vec3::from_array(camera.eye) - Vec3::from_array(camera.target);
        offset.length()
    }
}

# Проект GUI и 3D-вьюпорта Qubite CAD (wgpu + egui)

> Черновик-дизайн. Дата: 2026-12-14. Только чтение и анализ исходников — код ядра (truck) и крейтов проверен по
> локальному кэшу `~/.cargo/registry` (truck-meshalgo 0.4.0, truck-polymesh 0.6.0, truck-topology 0.6.0) и по актуальной
> документации docs.rs. Компиляция не производилась. Версии крейтов сняты с crates.io на момент написания.

## 1. Выбор стека

### Рекомендация: `eframe` (egui) + `wgpu` с кастомным рендером через `egui_wgpu::Callback`

| Крейт | Версия | Назначение |
|---|---|---|
| `eframe` | 0.38 | каркас окна/цикла событий (winit 0.30) |
| `egui` / `egui-wgpu` | 0.38 | UI-панели, окна, тулбары; вьюпорт рисуется через `egui_wgpu::Callback` |
| `wgpu` | **30.0** (patch `30.0.2`) | весь рендер вьюпорта |
| `winit` | 0.30.13 (тянет eframe) | окно, ввод |
| `glam` | 0.34 | математика (матрицы, камера, лучи) с `f32` |
| `bytemuck` | 1.25 | Pod-каст вершин в GPU-буферы |
| `truck-meshalgo` / `truck-polymesh` | 0.4 / 0.6 | триангуляция, уже в Cargo.toml |

**Жёсткое ограничение совместимости:** `eframe 0.38` зависит от `wgpu ^30.0`, а последний на сегодня — `wgpu 31`. Чтобы не тащить две версии wgpu, **пиним `wgpu = "30.0"`** (и `egui-wgpu ^0.38`, который тоже требует `^30`). Обновление до wgpu 31 возможно только когда eframe поднимет требование. Это главный подводный камень стека.

### Почему не альтернативы

- **Чистый wgpu + winit без egui** — максимум контроля, но придётся писать всю UI-обвязку (панели, тулбары, дерево истории) руками. Для CAD с плотным GUI это напрасно.
- **Bevy + bevy_egui** — удобный ECS, но перевешивает стек (архетипы, системы), для тонкого клиента неоправданно; критичные пайплайны пришлось бы вырывать из Bevy.
- **three-d / glance / kiss3d** — меньше настраиваемости под кастомный рендер и picking, кривые сообщества как у wgpu/egui.
- **OpenGL (glow) напрямую** — fallback на слабых/старых драйверах проще, но держать отдельный GL-рендерер при живом wgpu-стеке неоправданно.

**Обоснование wgpu:** один кросс-API рендерер (Vulkan → Metal 2/3 → GL → DX12 → WebGPU), безопасные объекты, явная триангуляция под контролем, прямой `queue.write_buffer`. Для полигонального CAD без фанси-шейдинга wgpu даёт 90% возможностей классического D3D/Vulkan при малой стоимости написания. egui покрывает 2D-UI, а вьюпорт — кастомный `Callback`: рисует solid/edges в собственный offscreen-таргет (с MSAA и depth), затем блитит его в пасс egui в прямоугольник вьюпорта.

Ссылки:
- egui-wgpu CallbackTrait (prepare/finish_prepare/paint): https://docs.rs/egui-wgpu/0.38.0/egui_wgpu/trait.CallbackTrait.html
- wgpu 30 API: https://docs.rs/wgpu/30.0.0/wgpu/
- Матрица версий eframe: https://docs.rs/eframe/0.38.0/eframe/ (deps: wgpu `^30`)

## 2. Архитектура рендера

### Поток данных: B-rep → триангуляция → GPU-буферы

```
Solid<Point3,Curve,Surface>
   │  .triangulation(tol)            // truck-meshalgo, tol>0, f64
   ▼
CompressedShell<Point3, PolylineCurve, Option<PolygonMesh>>
   │  (по-граням; см. выбор точки, п.4)
   ▼
CPU MeshUpload { vertices: Vec<Vec3>, normals: Vec<Vec3>, index: Vec<u32>,
                 tri_to_face: Vec<u32>, edges: Vec<[Vec3;2]> }
   │  queue.write_buffer (staging → vertex/index)
   ▼
GPU: solid_pass (depth, лит) + edge_pass (line list) + grid_pass
```

**Ключевой выбор:** вместо `to_polygon()` (который сливает всё в один монолитный `PolygonMesh` и теряет принадлежность треугольников граням) **итерируем грани по отдельности**. `CompressedShell` содержит `faces: Vec<CompressedFace<Option<PolygonMesh>>>` — тесселяция сохраняет сетку на грань. Это даёт бесплатную связь «треугольник → грань» для picking и подсветки. `PolygonMesh::merge` используем только если нужен слитный меш для фич (например, симметрия), тогда копируем face_idx до merge.

Сама тесселяция в truck — constrained Delaunay через `spade`, параллелится через глобальный пул `rayon` (у `triangulation` есть и однопоточный wasm-путь); `tol` задаётся в размерностях модели (типично 0.001…0.01). Нормали генерим `add_smooth_normals(angle_tol, ...)` из `filters::NormalFilters` — для плавных поверхностей соседние треугольники делят вершинный индекс.

### Буферы и вершины

`PolygonMesh` хранит позиции/нормали отдельными массивами, а грани — индексами `StandardVertex { pos: usize, uv: Option<usize>, nor: Option<usize> }` (см. truck-polymesh `lib.rs:56-66`). `StandardVertex` — `Copy+Hash+Eq`, поэтому:

```rust
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuVertex { position: [f32; 3], normal: [f32; 3] }   // 24 байта

// расширение: для каждой грани и каждой вершины-`StandardVertex` ключ — (pos, nor);
// ключ → уникальная GPU-вершина; жёсткие рёбра дают дубли позиции с разными нормалями
```

- **Vertex buffer**: `BufferUsages::VERTEX`, `queue.write_buffer` при апдейте, стейджинг не обязателен для малых мешей (CAD-деталям хватает одного `write_buffer`).
- **Index buffer**: `u32`, `BufferUsages::INDEX`, топология в pass — `TriangleList`.
- **Uniforms**: единый per-frame `CameraUniform { view_proj: Mat4, view_pos: Vec3, projection: Mat4 }` (плюс отдельные `model` для частей). Всего 1–2 буфера.

### Depth buffer и MSAA

- Формат **`Depth32Float`** (не Depth16 — на больших моделях точность важна для ребер и picking).
- **MSAA = 4** как дефолт (баланс качества/скорости). На слабой встроенной графике — переключатель в настройках на **1 (выкл)** и масштаб рендера `render_scale` (0.5–1.0): пишем в offscreen-текстуру `Bgra8UnormSrgb` с sample_count и апскейлим в `paint`-проходе. egui рисует поверх полного кадра, поэтому вьюпорт сам отвечает за свой MSAA-fbo.
- Итог: solid и edges — **два пайплайна в одном `RenderPass`** (edges на той же depth), всё внутри нашего fbo (color + depth). Готовый color блитится полноэкранным треугольником в egui-пасс в прямоугольник вьюпорта. При `MSAA=1` можно рисовать прямо в пасс egui через `pass.set_viewport`, без блита.

Дескриптор прохода (один на solid+edges, отличаются pipeline):

```rust
wgpu::RenderPassDescriptor {
  color_attachments: &[Some(wgpu::RenderPassColorAttachment {
     view: msaa_view, resolve_target: Some(fbo.view), ops: LoadOp::Clear(...) })],
  depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
     view: &depth_view, depth_ops: Some(Operations { load: Clear(1.0), store: Store }), stencil_ops: None }),
  ..Default::default(),
}
```

### Два прохода (solid + edges)

| Проход | Topology | Cull | Depth | Цель |
|---|---|---|---|---|
| **solid** | `TriangleList`, `Ccw` | `Back` (или `None` для прозрачности) | `<`, write on | диффуз + ambient, сглаженное освещение, цвет по грани/части |
| **edges** | `LineList`, `None` | `None` | `<` , write **off** | только видимые рёбра поверх; на слабом GPU — выкл. |
| **grid/axes** | `LineList` | — | `<` write off | сетка на базовой плоскости XZ + оси XYZ |

`PrimitiveState::polygon_mode` — `Fill` для solid; каркас делаем отдельным проходом (`LineList`), а не через `polygon_mode: Line`. Рёбра берём из полилиний `PolylineCurve(pub Vec<P>)` (`edge.curve().0`) тессированного шелла — так они **точно лежат на** кривых B-rep, а не по диагоналям треугольной сетки. Ограничение WebGPU: у `LineList` толщина 1 px — выбранное ребро для жирной подсветки рисуем отдельно как узкую полосу/трубку из треугольников.

### Материалы / цвет

- Палитра: `base` (diffuse RGB) + `emissive` для выделения + `tint` для подсветки грани. Цвет на грань — отдельный storage-buffer `face_colors: Vec<[f32;4]>` (индексируется `face_id` из вершинного/инстанс-атрибута) либо общий цвет части.
- Подсветка выбора — `selected_faces: Vec<u32>` / выделенный `edge_id`/`vertex_id` отдельными uniform/buffer, шейдер подмешивает цвет подсветки; меш не пересоздаётся.
- Амбиентное + одно направленное солнце (фикс-в-мире), альбедо по сценарию «художественный» сине-серый; **без теней** на этапе 1 (риск производительности на слабых GPU). Тень — опциональный второй проход позже.

Шейдеры — wgsl: solid (world → vp, lighting), edge (звено линии, единый цвет), grid (сетка с затуханием). Пример пайплайна (wgpu 30, поля актуальны):

```rust
wgpu::RenderPipelineDescriptor {
  label: Some("solid"),
  layout: Some(&pipeline_layout),
  vertex: wgpu::VertexState { module: &vs, entry_point: Some("vs_main"),
      compilation_options: Default::default(), buffers: &[vertex_layout] },
  primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList,
      front_face: wgpu::FrontFace::Ccw, cull_mode: Some(wgpu::Face::Back), ..Default::default() },
  depth_stencil: Some(wgpu::DepthStencilState { format: wgpu::TextureFormat::Depth32Float,
      depth_write_enabled: true, depth_compare: wgpu::CompareFunction::Less, stencil: Default::default(),
      bias: Default::default() }),
  multisample: wgpu::MultisampleState { count: msaa, mask: !0, alpha_to_coverage_enabled: false },
  fragment: Some(wgpu::FragmentState { module: &fs, entry_point: Some("fs_main"),
      compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState{
          format: target_format, blend: Some(wgpu::BlendState::ALPHA_BLENDING),
          write_mask: wgpu::ColorWrites::ALL }) ] }),
  multiview: None,
  cache: None,
}
```

## 3. Камера

- Две проекции: **перспективная** (дефолт, fov 45°–60°) и **ортографическая** (для 2D-эскизов и инженерных видов). Переключаются кнопкой; fit-to-view обе.
- Состояние: `dist`, `target: Vec3`, `yaw`, `pitch` (сферические координаты орбиты), флаги `perspective`. Матрицы — `glam::Mat4`.
- **Орбита вокруг курсора:** на старте drag пускаю луч; если он попадает в модель — `pivot = точка попадания`, иначе `pivot = target`. При движении вращаю камеру (`yaw`/`pitch`) вокруг `pivot`, пересчитывая `target` и `dist` так, чтобы `pivot` оставался неподвижным на экране. Это «поворот под курсором» в духе Onshape/Fusion.
- **Pan:** сдвиг `target` на `ray_right*dx + ray_up*dy`, масштабированный на `dist*tan(fov/2)` (в орто — пиксельный масштаб).
- **Zoom:** от `mouse_wheel` / pinch — `dist *= 0.9^(scroll)`, с clamp до `[min_dist, max_dist]`; в орто меняю масштаб `ortho_size`.
- **fit-to-view:** по `bounding_box()` модели считаю центр и радиус описанной сферы: `target = center`, `dist = radius / sin(fov/2)`.
- **near/far:** задаю **относительно радиуса** сцены: `near = radius * 1e-3`, `far = radius * 1e3` (при необходимости диапазон расширяется до 1e-4…1e4). Абсолютные значения не годятся — модели бывают от 1e-6 до 1e6 мм; при относительных near/far 32-битная глубина остаётся стабильной.
- Проекции: `proj = glam::Mat4::perspective_rh(fov, aspect, near, far)`; view — `look_at_rh(eye, target, up)`. Преобразование координат в экран/pix — через `viewport.size_in_points` и `pixels_per_point`.

## 4. Picking

### Точный raycast по треугольникам (Möller–Trumbore)

Луч из пикселя (f64 во всех вычислениях picking):

```rust
fn unproject_ray(cam: &Camera, pos: Pos2, size: Vec2) -> Ray {
    let ndc = Vec2::new(pos.x / size.x * 2.0 - 1.0, 1.0 - pos.y / size.y * 2.0);
    let inv = cam.view_proj.inverse();               // f64
    let near3 = inv.project_point3(Vec3::new(ndc.x, ndc.y, 0.0));
    let far3  = inv.project_point3(Vec3::new(ndc.x, ndc.y, 1.0));
    Ray { origin: near3, dir: (far3 - near3).normalize() }
}
```

- Перебираем все треугольники buffer'а (кэш на CPU: `Vec<(Vec3,Vec3,Vec3)>` + `tri_to_face`), считаем `t` пересечения и `bary`-координаты. Держим ближайший (min t).
- Для крупных мешей — BVH-обёртка позже; стартуем с линейного перебора (детали CAD обычно 1e2–1e6 треугольников, линейно ок до ~1e6).

### Выбор грани / ребра / вершины

- **Грань:** ближайший треугольник → `face_index = tri_to_face[idx]` → `CompressedFace` (поверхность, ориентация). Подсветка — tint через buffer высвеченных граней.
- **Ребро:** если расстояние до луча < порога (в пикселях: `eps_px * dist / tan(fov/2)`) — ищем по `edges` (`[Vec3;2]`), берём ближайшее; `edge_id` — индекс в `CompressedShell.edges` → `CompressedEdge { vertices, curve }`.
- **Вершина:** если ближе к концу выбранного ребра, чем радиус в px, — вершина `vertices[idx]`.

Порядок приоритета: вершина → ребро → грань (стандарт CAD). Для ребра применяем тот же подход к `PolylineCurve` сегментам.

### Связь треугольника с топологическим элементом B-rep

Главный трюк — **переносим маппинг при тесселяции**, а не после слияния:
- `CompressedSolid::triangulation(tol)` → `CompressedShell<_, PolylineCurve, Option<PolygonMesh>>`; **сохраняем порядок граней**: `faces[k]` соответствует треугольникам, собранным из `Option<PolygonMesh>` этой грани.
- Идём по `faces.iter().enumerate()`; каждый `face_idx` добавляет в `tri_to_face` свои треугольники из `face.surface` (`Option<PolygonMesh>`), триангулируя quads как `(0,1,2),(0,2,3)`.
- Инвертируем порядок вершин, если `!face.orientation` (и нормали), как в `to_polygon`.

Так при клике: `tri_idx → face_idx → CompressedFace.surface` (и, при необходимости, `search_parameter` по поверхности для UV). Для «грань + точка» в параметрическом пространстве можно потом привязать размер-фичи. Связка с `Solid`-топологией (не сжатой) — через соответствие `CompressedFace`↔`Face` в момент загрузки модели, хранить `solid_face_id` рядом с `tri_to_face`.

## 5. Каркас кода

Начальные структуры (сигнатуры):

```rust
// app.rs
pub struct App {
    cam: Camera,
    renderer: Renderer,
    // модель и кэш меша; версия для инвалидации
    part_mesh: Option<MeshUpload>,
    scene_dirty: bool,
    sel: Selection,            // { face: Option<u32>, edge: Option<u32>, vertex: Option<u32> }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) { /* UI + viewport */ }
}
fn ui_topbar(&mut self, ctx: &egui::Context, ui: &mut UiState) {}   // панели, тулбары, дерево фич
fn draw_viewport(&mut self, ui: &mut egui::Ui) {}                   // добавляет Callback в paint

// camera.rs
pub struct Camera { target: Vec3, dist: f64, yaw: f64, pitch: f64,
                    projection: Projection, near: f64, far: f64 }
impl Camera {
    pub fn view_proj(&self, aspect: f64) -> Mat4;
    pub fn view(&self) -> Mat4;
    pub fn unproject_ray(&self, pos: Pos2, viewport: Rect, aspect: f64) -> Ray;
    pub fn orbit(&mut self, pivot: Vec3, delta: Vec2);
    pub fn pan(&mut self, delta: Vec2);        // привязать к экранным сдвигам
    pub fn zoom(&mut self, factor: f64);
    pub fn fit(&mut self, bbox: &BoundingBox);
    pub fn update_io(&mut self, ctx: &egui::Context);   // считываю input
}

// renderer.rs
pub struct Renderer { device: Arc<Device>, queue: Arc<Queue>,
    solid_pl: RenderPipeline, edge_pl: RenderPipeline, grid_pl: RenderPipeline,
    depth: Texture, depth_view: TextureView, msaa: Option<(Texture,TextureView)>,
    cam_ubuf: Buffer, bind_group: BindGroup, // uniforms: view_proj, view_pos
    target_fmt: TextureFormat, sample_count: u32 }
impl Renderer {
    pub fn from_egui_render_state(rs: &egui_wgpu::RenderState, msaa: u32) -> Result<Self>;
    pub fn update_mesh(&self, queue:&Queue, mesh:&MeshUpload);   // write_buffer
    pub fn resize(&self, dev:&Device, size: Size, scale:f32);
    pub fn render(&self, enc:&mut CommandEncoder, mesh:&MeshUpload, cam:&Camera);
}
struct ViewportCallback { state: egui_wgpu::RenderState, renderer: Renderer, mesh: Arc<MeshUpload> }
impl egui_wgpu::CallbackTrait for ViewportCallback {
    fn prepare(&self, d:&Device, q:&Queue, sd:&ScreenDescriptor, enc:&mut CommandEncoder, cr:&mut CallbackResources) -> Vec<CommandBuffer> { /* апд. uniforms → 1 CB */ }
    fn paint(&self, info: PaintCallbackInfo, pass:&mut RenderPass<'static>, cr:&CallbackResources);
}
// в update:  ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, cb));

// mesh.rs
pub struct MeshUpload { vertex: Buffer, index: Buffer, n_verts:u32, n_idx:u32, edge: Buffer, n_edge:u32,
    cpu: CpuMeshCache, dirty: bool, epoch: u64 }   // cpu: позиции+нормали+tri_to_face+edges
pub fn build_mesh(shell: &CompressedShell<_,PolylineCurve,Option<PolygonMesh>>) -> MeshUpload;
```

Обновление меша при изменении модели:
- Каждая фича меняет параметры → `part.dirty()` → пере-триангуляция (только изменённые грани по `face hash` оптимизация позже) → `queue.write_buffer` целиком (для мелких дельт — `write_buffer` по поддиапазону). Кадр видит новую версию, старый буфер переиспользуется (двойной буферинг не нужен для write_buffer).

Интеграция с egui: в `eframe::App::update` беру `frame.wgpu_render_state()` (feature `wgpu`), собираю `Renderer` один раз; вьюпорт — прямоугольник `CentralPanel`/`TopBottomPanel` без фона, поверх кладу `Callback`. Камера-ввод читаю из `ctx.input(|i| ...)`, сглаживая `smooth_scroll_delta` и `zoom_delta()`, кнопки МБ1=rotate, МБ2 или shift+LMB=pan, колесо=zoom; `ctx.request_repaint()` на каждый кадр во время drag.

## 6. План по шагам и риски

### Этапы

1. **Каркас окна**: `eframe` + пустой `CentralPanel`, проверка запуска на Wayland и X11.
2. **Минимальный вьюпорт**: `wgpu_render_state`, `Callback`, пустой fbo, `clear` синий/серый фон, resize + MSAA.
3. **Камера + сетка/оси**: orbit/pan/zoom из `ctx.input`, grid-pass XZ, fit-to-view.
4. **Solid-меш**: `build_mesh` из `CompressedShell` (перенос `tri_to_face`), solid-pass, освещение, смена цветов граней.
5. **Рёбра**: edge-pass из `PolylineCurve` (полилинии), переключатель wireframe-on/off.
6. **Picking**: unproject → Möller–Trumbore → привязка (грань/ребро/вершина), подсветка tint.
7. **Обновление при редактировании**: `dirty`-флаг, пере-триангуляция, `write_buffer`.
8. **Perf/слабые GPU**: render_scale, MSAA-переключатель, BVH (если нужно), профилировка.

### Риски

- **Драйверы/бэкенды**: wgpu по умолчанию выбирает Vulkan; на кривом Vulkan (старые Intel/Nouveau) — падать. План: `WGPU_BACKEND=gl` / `Backends::GL` fallback, `request_adapter` с `fallback`; сборка с `Backends::all()`.
- **Vulkan без девайса**: если нет Vulkan — wgpu GL fallback на llvmpipe (ужасно медленно, но работает). Для «программного» пробного старта `WGPU_BACKEND=gl` + `LIBGL_ALWAYS_SOFTWARE=1`.
- **Wayland/X11:** winit 0.30 поддерживает оба; риск — `pixels_per_point` на HiDPI в Wayland (всё завязано на `pixels_per_point`, важный параметр и для MSAA fbo). Проверить ранний запуск на обоих.
- **Дублирование wgpu-версий**: eframe 0.38 ↔ wgpu 30; нельзя `wgpu = "31"` — соберутся две версии и будет тип-несовместимость (`RenderState.device` из одной версии не примет ресурсы из другой). `cargo add wgpu` без точной версии подтянет 31, поэтому после добавления проверять `Cargo.lock`.
- **NVIDIA**: Vulkan ок, GL 4.x ок; MSAA 8 на слабых NVIDIA дольше — профилируем, ставим дефолт 4.
- **Триангуляция больших полей**: перетесселяция при каждом изменении дорога; сначала полная пересборка, потом инкрементальное по граням. `tol` выносить в настройки.
- **f64→f32**: truck — cgmath `f64`; конвертация в `glam::Vec3` теряет мантиссу на больших координатах — опасность z-fight. Фикс: локальная система координат около `target` (модель относительно центра bbox) в shader; picking в f64.
- **Прозрачность**: alpha-сортировка в CAD — боль; этап 1 делаем без прозрачных граней (только tint), позже — отдельный translucency-pass.

## Приложения: API-замечания, проверенные по исходникам

- `CompressedSolid::triangulation(tol) -> CompressedSolid<Point3, PolylineCurve, Option<PolygonMesh>>`; `CompressedShell { vertices, edges: Vec<CompressedEdge<C>>, faces: Vec<CompressedFace<S>> }` — см. `truck_topology::compress`.
- `CompressedFace { boundaries: Vec<Vec<CompressedEdgeIndex>>, orientation: bool, surface: S }`; `surface: Option<PolygonMesh>` после тесселяции.
- `PolygonMesh::face_iter()`, `attributes.positions()`, `attributes.normals()`; `PolylineCurve(pub Vec<P>)` — рёбра из `edge.curve().0`.
- `PolygonMesh.merge()` — паттерн смещения атрибутов; теряет face-маппинг → для прототипа подходит, для picking — нет.
- Фильтры: `NormalFilters::add_smooth_normals(tol, ov)`, `StructuringFilter::{put_together_same_attrs/remove_degenerate_faces}` — см. `truck_meshalgo::filters`.

## Ссылки

- truck (геометрия/тесселяция): https://github.com/ricosjp/truck ; truck-meshalgo docs: https://docs.rs/truck-meshalgo
- egui/eframe/egui-wgpu: https://docs.rs/eframe, https://docs.rs/egui-wgpu (CallbackTrait: https://docs.rs/egui-wgpu/0.38.0/egui_wgpu/trait.CallbackTrait.html)
- wgpu (30): https://docs.rs/wgpu/30.0.0/wgpu/
- glam: https://docs.rs/glam ; spade (CDT): https://docs.rs/spade
- Пример кастомного wgpu-рендера в egui: https://github.com/emilk/egui/blob/main/crates/egui_demo_app/src/apps/custom3d_wgpu.rs
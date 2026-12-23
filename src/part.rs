//! Параметрическая модель детали, описанная JSON.
//!
//! Деталь — упорядоченный список фич (история построения). Первая фича
//! создаёт тело и обязана быть режима [`Mode::Add`]; каждая следующая
//! применяется к накопленному телу:
//! - [`Mode::Add`] — [`boolean::union`];
//! - [`Mode::Cut`] — [`boolean::difference`];
//! - [`Mode::Intersect`] — [`boolean::intersection`].
//!
//! Фичи [`FeatureKind::FilletAll`] и [`FeatureKind::ChamferAll`] — не
//! примитивы, а операции над текущим телом ([`fillet::fillet_all_edges`] и
//! [`fillet::chamfer_all_edges`]); они не имеют `mode` и не могут быть первой
//! фичей детали.
//!
//! Геометрия строится функциями [`kernel`] и [`cadrum::Solid::extrude`] на
//! точном B-rep `cadrum` (OpenCASCADE): `segments` валидируется ядром, но на
//! B-rep не влияет.
//!
//! # История и формат JSON
//!
//! Схема `schema_version: 2`. Каждая запись истории — [`Feature`]: обёртка с
//! полями `id` (стабильный), `name` (подпись в UI/CLI), `enabled`
//! (подавлена / нет) и [`FeatureKind`] — «телом» фичи, которое сериализуется
//! в тот же плоский объект через `#[serde(flatten)]`:
//!
//! ```json
//! {
//!   "schema_version": 2,
//!   "name": "фланец",
//!   "units": "mm",
//!   "rollback": 2,
//!   "next_feature_id": 4,
//!   "features": [
//!     { "id": 1, "name": "base", "type": "cylinder", "radius": 20.0, "height": 10.0, "at": [0, 0, 0], "mode": "add" },
//!     { "id": 2, "name": "bore",  "type": "cylinder", "radius": 8.0,  "height": 20.0, "at": [0, 0, -5], "mode": "cut" }
//!   ]
//! }
//! ```
//!
//! Старые файлы `schema_version: 1` читаются как есть (имена внутри фич
//! сохраняются — раньше они молча терялись), при загрузке им назначаются
//! `id` по порядку `1..n`, `enabled = true`, `rollback = None`,
//! `next_feature_id = n + 1`, а при сохранении файл становится v2.
//!
//! `rollback` — сколько первых фич строить (`0..=len`); `Some(len)`
//! нормализуется в `None`. `None` — вся история.
//!
//! Сборка не падает на одной сломанной фиче: [`Part::evaluate_report`]
//! возвращает тело-префикс (до первой ошибки или до маркера `rollback`) и
//! статус каждой фичи. [`Part::evaluate`] — совместимая обёртка, которая
//! возвращает `Err`, если тело не построилось.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use cadrum::{Boolean, Boundary, DVec3, Edge, Frame, Solid};

use crate::boolean;
use crate::error::CadError;
use crate::expr;
use crate::fillet;
use crate::kernel;
use crate::shell;
use crate::sketch::{Constraint, Sketch};

pub use crate::expr::ParamValue;
pub use crate::materials::PartMaterial;
pub use crate::topology::located_prism::{FaceSupport, PrismSide};
#[path = "part_face_boss.rs"]
mod face_boss;
pub use face_boss::FaceSketchBoss;

/// Допуск булевых операций при вычислении детали.
///
/// `cadrum` не передаёт его в OpenCASCADE (точность задаётся внутренними
/// допусками OCCT), но API требует положительное конечное значение.
pub const BOOLEAN_TOL: f64 = 1.0e-4;

/// `segments` по умолчанию, если поле не указано в JSON.
pub const DEFAULT_SEGMENTS: u32 = 64;

thread_local! {
    /// Накопленное время `build_report` в текущем потоке, наносекунды.
    /// Нужно только для `qc --verbose`; на вычисления не влияет.
    static EVAL_TIME_NS: Cell<u64> = const { Cell::new(0) };
}

/// Сбрасывает таймер `evaluate` текущего потока (для `qc --verbose`).
pub fn reset_eval_timing() {
    EVAL_TIME_NS.with(|cell| cell.set(0));
}

/// Накопленное время `evaluate` с последнего [`reset_eval_timing`].
pub fn eval_timing() -> Duration {
    Duration::from_nanos(EVAL_TIME_NS.with(Cell::get))
}

/// Версия схемы JSON, которую понимает и всегда пишет этот модуль.
pub const SCHEMA_VERSION: u32 = 2;

/// Старая версия схемы, которая читается при миграции.
const SCHEMA_VERSION_V1: u32 = 1;

/// Единицы измерения, поддерживаемые модулем.
pub const UNITS_MM: &str = "mm";

/// Ограничение длины имени фичи, символов.
pub const MAX_FEATURE_NAME_LEN: usize = 64;

/// Максимум копий линейного массива (`linear_pattern.count`).
pub const MAX_PATTERN_COUNT: u32 = 1000;

/// Ограничение длины строки фичи `text`, символов.
pub const MAX_TEXT_LEN: usize = 200;

/// Число строк глифа шрифта `text` (высота заглавной = `height`).
const TEXT_ROWS: usize = 7;

/// Шаг буквы в клетках глифа: 5 клеток ширины + 1 клетка пробела.
const TEXT_LETTER_STEP: usize = 6;

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

fn default_units() -> String {
    UNITS_MM.to_string()
}

fn default_segments() -> u32 {
    DEFAULT_SEGMENTS
}

fn enabled_default() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn default_true() -> bool {
    true
}

fn default_cut_mode() -> Mode {
    Mode::Cut
}

fn default_at_tol() -> f64 {
    1.0e-6
}

fn default_dir_tol() -> f64 {
    0.05
}

fn default_pattern_count() -> u32 {
    2
}

fn default_mirror_plane() -> String {
    "yz".to_string()
}

fn default_circular_angle() -> f64 {
    360.0
}

fn default_up_axis() -> [f64; 3] {
    [0.0, 0.0, 1.0]
}

/// Ось мировой системы координат для спирали [`FeatureKind::Coil`] и
/// helix-траектории [`PathSpec::Helix`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    /// Ось X.
    X,
    /// Ось Y.
    Y,
    /// Ось Z (по умолчанию).
    #[default]
    Z,
}

impl Axis {
    /// Единичный вектор оси.
    pub fn vector(self) -> DVec3 {
        match self {
            Axis::X => DVec3::X,
            Axis::Y => DVec3::Y,
            Axis::Z => DVec3::Z,
        }
    }

    /// Единичный вектор, перпендикулярный оси (начальное направление
    /// спирали `x_ref`).
    fn x_ref(self) -> DVec3 {
        match self {
            Axis::X => DVec3::Y,
            Axis::Y => DVec3::Z,
            Axis::Z => DVec3::X,
        }
    }
}

/// Направление навивки спирали или helix-траектории.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Handedness {
    /// Правая спираль (по умолчанию).
    #[default]
    Right,
    /// Левая спираль.
    Left,
}

/// Сторона плоскости, которую оставляет [`FeatureKind::Split`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitKeep {
    /// Положительная сторона: `(p - point) · normal > 0`.
    Positive,
    /// Отрицательная сторона: `(p - point) · normal < 0`.
    Negative,
}

/// Тип резьбы [`FeatureKind::Thread`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThreadKind {
    /// Наружная резьба (болт/шпилька): витки добавляются (`add`) и могут
    /// быть первой фичей.
    #[default]
    External,
    /// Внутренняя резьба (гайка/отверстие): резьбовой инструмент вырезается
    /// (`cut`) из уже построенного тела.
    Internal,
}

/// Шаг по умолчанию для `standard` без явного `x<шаг>` (ISO 261, мм).
const METRIC_THREAD_PITCHES: &[(f64, f64)] = &[
    (3.0, 0.5),
    (4.0, 0.7),
    (5.0, 0.8),
    (6.0, 1.0),
    (8.0, 1.25),
    (10.0, 1.5),
    (12.0, 1.75),
    (16.0, 2.0),
    (20.0, 2.5),
];

/// Зазор внутренней резьбы по умолчанию (на диаметр), мм.
pub const DEFAULT_THREAD_CLEARANCE: f64 = 0.1;

/// Секция [`FeatureKind::Loft`]: 2D-профиль в плоскости `z = at[2]` с
/// центром в `(at[0], at[1])`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoftSection {
    /// Контур сечения (`circle` или `polygon`).
    pub profile: Profile,
    /// Положение плоскости сечения; используется только `at[2]` (плоскость
    /// `z = at[2]`, профиль центрирован в начале координат).
    #[serde(default)]
    pub at: [f64; 3],
}

/// Траектория для [`FeatureKind::Sweep`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PathSpec {
    /// Ломаная в 3D; углы при `corner_radius > 0` скругляются дугами.
    Polyline {
        /// Точки траектории в мировых координатах, мм (≥ 2).
        points: Vec<[f64; 3]>,
        /// Радиус скругления внутренних углов, мм; `None` или `0` — резкие углы.
        #[serde(default)]
        corner_radius: Option<f64>,
    },
    /// Винтовая линия вокруг оси `axis` с началом в `at`.
    Helix {
        /// Радиус спирали, мм (> 0).
        radius: f64,
        /// Шаг спирали, мм (> 0).
        pitch: f64,
        /// Высота спирали, мм (> 0).
        height: f64,
        /// Начало спирали.
        #[serde(default)]
        at: [f64; 3],
        /// Ось спирали (по умолчанию Z).
        #[serde(default)]
        axis: Axis,
        /// Направление навивки.
        #[serde(default)]
        handedness: Handedness,
    },
    /// Гладкая B-spline через точки.
    Spline {
        /// Точки интерполяции, мм (≥ 2; для `closed` — ≥ 3).
        points: Vec<[f64; 3]>,
        /// Замкнутая периодическая кривая.
        #[serde(default)]
        closed: bool,
    },
}

/// Ориентация профиля вдоль траектории [`FeatureKind::Sweep`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FrameSpec {
    /// Авто: `up` по нормали плоскости для плоской траектории, иначе
    /// `torsion` (для спирали — `up` по оси).
    Auto,
    /// Профиль переносится без поворота (прямые траектории).
    Fixed,
    /// Профиль следует главной нормали кривой (винтовые, пространственные).
    Torsion,
    /// Профиль сохраняет заданное направление как бинормаль.
    Up {
        /// Направление «вверх» (ненулевой вектор).
        #[serde(default = "default_up_axis")]
        axis: [f64; 3],
    },
}

/// Селектор рёбер тела для фич [`FeatureKind::FilletEdges`] и
/// [`FeatureKind::ChamferEdges`].
///
/// JSON — один из вариантов (без тега `type`):
/// - `{"indices": [0, 1]}` — рёбра по 0-based индексу в порядке
///   `Solid::iter_edge()`;
/// - `{"at": [x, y, z], "tol": 1.0}` — рёбра, середина или обе вершины которых
///   лежат не дальше `tol` от точки (по умолчанию `tol = 1e-6`);
/// - `{"dir": [dx, dy, dz], "tol": 0.05}` — рёбра, направление которых
///   параллельно `dir` (допуск на синус угла, по умолчанию `0.05`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EdgeSelector {
    /// Индексы рёбер (0-based в порядке `Solid::iter_edge()`).
    Indices {
        /// Список индексов рёбер.
        indices: Vec<usize>,
    },
    /// Рёбра около точки.
    At {
        /// Точка, мм.
        at: [f64; 3],
        /// Допуск, мм.
        #[serde(default = "default_at_tol")]
        tol: f64,
    },
    /// Рёбра заданного направления.
    Dir {
        /// Направление (нормируется); противоположное направление тоже подходит.
        dir: [f64; 3],
        /// Допуск на синус угла между направлениями.
        #[serde(default = "default_dir_tol")]
        tol: f64,
    },
}

/// Способ применения фичи к накопленному телу.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Объединение с телом.
    #[default]
    Add,
    /// Вычитание фичи из тела.
    Cut,
    /// Пересечение тела с фичей.
    Intersect,
}

/// Замкнутый 2D-контур в плоскости `XY`, который выдавливается фичей
/// [`FeatureKind::Extrude`].
///
/// Координаты профиля — локальные: начало координат профиля совпадает с
/// `(at[0], at[1])`, высота `z` берётся из `at[2]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Profile {
    /// Круг радиуса `radius` с центром в начале координат профиля.
    Circle {
        /// Радиус, мм.
        radius: f64,
    },
    /// Замкнутый многоугольник: не меньше 3 точек, порядок — обход контура.
    Polygon {
        /// Вершины контура в плоскости `XY`, мм.
        points: Vec<[f64; 2]>,
    },
    /// Пластина: внешний контур и круглые отверстия внутри него.
    Plate {
        /// Внешний замкнутый контур (не меньше 3 точек).
        outer: Vec<[f64; 2]>,
        /// Круглые отверстия; каждое должно целиком лежать внутри `outer`.
        #[serde(default)]
        holes: Vec<Circle2>,
    },
    /// Versioned analytic profile: stable anchors and closed, directed wires.
    /// Used by exact extrusions, through-all cuts and local face bosses.
    SketchV1 {
        sketch: Box<crate::exact_sketch::ExactSketch>,
    },
}

/// Круглое отверстие в [`Profile::Plate`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Circle2 {
    /// Радиус отверстия, мм.
    pub radius: f64,
    /// Центр в координатах профиля (плоскость `XY`).
    pub center: [f64; 2],
}

/// Описание 2D-скетча для [`FeatureKind::SketchExtrude`]: точки, линии и
/// ограничения в миллиметрах в локальной плоскости скетча.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SketchSpec {
    /// Точки скетча `[x, y]`, мм.
    pub points: Vec<[f64; 2]>,
    /// Линии — пары индексов точек `[p0, p1]`.
    pub lines: Vec<[usize; 2]>,
    /// Ограничения скетча.
    pub constraints: Vec<ConstraintSpec>,
}

/// Ограничение скетча в JSON (соответствует [`crate::sketch::Constraint`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConstraintSpec {
    /// Точки `a` и `b` совпадают.
    Coincident {
        /// Индекс первой точки.
        a: usize,
        /// Индекс второй точки.
        b: usize,
    },
    /// Линия `line` горизонтальна.
    Horizontal {
        /// Индекс линии.
        line: usize,
    },
    /// Линия `line` вертикальна.
    Vertical {
        /// Индекс линии.
        line: usize,
    },
    /// Расстояние между точками `a` и `b` равно `d` мм.
    Distance {
        /// Индекс первой точки.
        a: usize,
        /// Индекс второй точки.
        b: usize,
        /// Целевое расстояние, мм.
        d: f64,
    },
    /// Точка `p` закреплена в исходном положении.
    FixedPoint {
        /// Индекс точки.
        p: usize,
    },
}

/// «Тело» фичи: тип и параметры, без полей истории. Сериализуется в тот же
/// плоский объект, что и фича целиком (см. [`Feature`]).
///
/// Позиционирование `at` — как у функций [`kernel`]: для `Box` — центр,
/// для `Cylinder`/`Cone`/`Extrude` — центр основания (ось `Z`), для `Sphere` —
/// центр.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FeatureKind {
    /// Параллелепипед с размерами `size` и центром `at`.
    Box {
        /// Размеры по `X`, `Y`, `Z`, мм.
        size: [f64; 3],
        /// Центр габаритной области.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Цилиндр радиуса `radius` и высоты `height`; ось `Z`, центр основания в `at`.
    Cylinder {
        /// Радиус, мм.
        radius: f64,
        /// Высота, мм.
        height: f64,
        /// Число сегментов профиля (на B-rep не влияет).
        #[serde(default = "default_segments")]
        segments: u32,
        /// Центр основания.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Сфера радиуса `radius` с центром `at`.
    Sphere {
        /// Радиус, мм.
        radius: f64,
        /// Число сегментов профиля (на B-rep не влияет).
        #[serde(default = "default_segments")]
        segments: u32,
        /// Центр сферы.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Конус радиуса `radius` и высоты `height`; ось `Z`, центр основания в `at`.
    Cone {
        /// Радиус основания, мм.
        radius: f64,
        /// Высота, мм.
        height: f64,
        /// Число сегментов профиля (на B-rep не влияет).
        #[serde(default = "default_segments")]
        segments: u32,
        /// Центр основания.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Выдавливание 2D-профиля вдоль нормали плоскости профиля на высоту `height`.
    ///
    /// Профиль собирается в локальной плоскости `XY` (`z = 0`), затем
    /// поворачивается на выбранную плоскость (`on_plane`) и сдвигается на `at`
    /// в мировых координатах:
    /// - `"xy"` (по умолчанию) — `(u, v, 0)`, выдавливание вдоль `+Z`;
    /// - `"xz"` — `(u, 0, v)`, выдавливание вдоль `-Y` (правая тройка: нормаль `−Y`);
    /// - `"yz"` — `(0, u, v)`, выдавливание вдоль `+X` (нормаль `+X`).
    ///
    /// `symmetric = true` — выдавливание от `-height/2` до `+height/2` вдоль
    /// нормали плоскости (один `Solid::extrude`, без булевых).
    Extrude {
        /// Контур выдавливания.
        profile: Profile,
        /// Высота выдавливания, мм (> 0).
        height: f64,
        /// Симметричное выдавливание от `-height/2` до `+height/2`.
        #[serde(default)]
        symmetric: bool,
        /// Плоскость профиля: `"xy"` (по умолчанию), `"xz"` или `"yz"`.
        #[serde(default)]
        on_plane: Option<String>,
        /// Мировой сдвиг профиля после посадки на плоскость.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Cut the current history body through its projected bounds, recomputed at each rebuild.
    ThroughAllCut(ThroughAll),
    /// An outward pad on a semantic face of a verified rectangular extrusion.
    FaceSketchBoss(FaceSketchBoss),
    /// Выдавливание контура, построенного решением 2D-скетча.
    ///
    /// Скетч решается [`Sketch::solve`], его линии должны образовывать один
    /// замкнутый цикл; найденные точки выдавливаются вдоль `+Z` из плоскости
    /// `z = at[2]` и сдвигаются на `(at[0], at[1])`.
    SketchExtrude {
        /// Скетч: точки, линии и ограничения.
        sketch: SketchSpec,
        /// Высота выдавливания, мм (> 0).
        height: f64,
        /// Точка начала координат скетча (`at[2]` — плоскость скетча).
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Тело вращения: сечение [`Profile`] в полуплоскости `(r, z)`.
    ///
    /// Точка профиля `[x, y]` переводится в 3D как `(x, 0, y)`, то есть
    /// `r = x, z = y`; требуется `x >= 0`. Сечение вращается вокруг
    /// вертикальной оси через `(at[0], at[1])` на угол `angle_deg`, затем
    /// сдвигается на `at`.
    Revolve {
        /// Сечение вращения; поддерживается только [`Profile::Polygon`].
        profile: Profile,
        /// Угол вращения в градусах: `0 < angle_deg <= 360`.
        angle_deg: f64,
        /// Точка на оси вращения (`at[2]` — начало отсчёта `z` профиля).
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Тело по сечениям (loft): гладкая или линейчатая поверхность через
    /// последовательность замкнутых контуров в плоскостях `z = at[2]`.
    ///
    /// Нужно не меньше двух секций. Для полигональных секций число точек
    /// должно совпадать; стартовая вершина циклически сдвигается для
    /// минимальной суммы квадратов расстояний (анти-twist). `ruled = false` —
    /// гладкая C² B-spline через все секции, `ruled = true` — линейчатые панели
    /// между соседними секциями. `Profile::Plate` не поддержан (нужен один
    /// замкнутый контур).
    Loft {
        /// Сечения в порядке обхода.
        sections: Vec<LoftSection>,
        /// Линейчатая поверхность (`true`) или гладкая интерполяция (`false`).
        #[serde(default)]
        ruled: bool,
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Профиль, протянутый вдоль траектории (sweep).
    ///
    /// Профиль строится в локальной плоскости `XY` (`+Z` — касательная на
    /// старте) и переносится в начало траектории. `plate` не поддержан (нужен
    /// один замкнутый контур).
    Sweep {
        /// Контур профиля (`circle` или `polygon`).
        profile: Profile,
        /// Траектория (`polyline`, `helix`, `spline`).
        path: PathSpec,
        /// Ориентация профиля вдоль пути; `None` — авто.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<FrameSpec>,
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Пружина (coil): круглый профиль `wire_radius` по винтовой линии
    /// радиуса `radius` с шагом `pitch` на `turns` витков.
    ///
    /// `height = pitch * turns`; ось `axis`, навивка `handedness`, начало
    /// спирали в `at`. `pitch < 2 * wire_radius` отвергается: витки
    /// самопересекаются.
    Coil {
        /// Радиус спирали по оси провода, мм (> 0).
        radius: f64,
        /// Радиус провода (профиля), мм (> 0).
        wire_radius: f64,
        /// Шаг витка, мм (> 0, не меньше `2 * wire_radius`).
        pitch: f64,
        /// Число витков (> 0).
        turns: f64,
        /// Начало спирали.
        #[serde(default)]
        at: [f64; 3],
        /// Ось спирали (по умолчанию Z).
        #[serde(default)]
        axis: Axis,
        /// Направление навивки.
        #[serde(default)]
        handedness: Handedness,
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Равномерное масштабирование текущего тела относительно `center`;
    /// не имеет `mode`.
    ///
    /// `center = None` — центр габаритной области тела. `factor > 0`;
    /// масштабирование пересобирает топологию, поэтому история граней
    /// (`id()`/`iter_history()`) сбрасывается.
    Scale {
        /// Коэффициент масштабирования (> 0).
        factor: f64,
        /// Центр масштабирования; `None` — центр габарита тела.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<[f64; 3]>,
    },
    /// Разрез текущего тела плоскостью `(point, normal)` с сохранением
    /// одной стороны (`keep`); не имеет `mode`.
    ///
    /// Плоскость обязана пересекать габарит тела на две непустые части:
    /// касание грани и плоскость мимо тела — [`CadError::InvalidParameter`].
    Split {
        /// Точка на режущей плоскости.
        #[serde(default)]
        point: [f64; 3],
        /// Ненулевая нормаль плоскости; задаёт положительную сторону.
        normal: [f64; 3],
        /// Какую сторону оставить.
        keep: SplitKeep,
    },
    /// Отступ всех граней текущего тела наружу (`distance > 0`) или внутрь
    /// (`distance < 0`); не имеет `mode`.
    Offset {
        /// Смещение граней, мм (ненулевое конечное число).
        distance: f64,
    },
    /// Резьба (thread): наружная (`kind: "external"`) или внутренняя
    /// (`kind: "internal"`).
    ///
    /// Размер задаётся `standard` (`"M3"`…`"M20"`, `"M10x1.5"`) или парой
    /// `diameter` + `pitch`; при наличии `standard` явные поля его
    /// переопределяют. Профиль — треугольник ISO 68-1 (`H = √3/2·P`) на
    /// винтовой линии с шагом `pitch` и длиной `length`: наружная резьба
    /// объединяется со стержнем и обрезается цилиндром номинального диаметра
    /// (`add`, может быть первой фичей). Внутренняя резьба вырезает такой же
    /// резьбовой инструмент диаметра `diameter + clearance` (`cut`, только по
    /// уже построенному телу; `clearance` по умолчанию
    /// [`DEFAULT_THREAD_CLEARANCE`] мм).
    Thread {
        /// Наружная или внутренняя резьба.
        kind: ThreadKind,
        /// Стандартная запись: `M3`…`M20` или `M10x1.5`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        standard: Option<String>,
        /// Наружный диаметр, мм; обязателен без `standard`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diameter: Option<f64>,
        /// Шаг резьбы, мм; обязателен без `standard`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pitch: Option<f64>,
        /// Длина резьбы вдоль оси, мм (> 0).
        length: f64,
        /// Начало резьбы (центр торца).
        #[serde(default)]
        at: [f64; 3],
        /// Ось резьбы (по умолчанию Z).
        #[serde(default)]
        axis: Axis,
        /// Направление навивки (по умолчанию правая).
        #[serde(default)]
        handedness: Handedness,
        /// Зазор внутренней резьбы на диаметр, мм (по умолчанию 0.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clearance: Option<f64>,
        /// Режим фиксирован типом (`external` — `add`, `internal` — `cut`);
        /// поле проверяется, если задано.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<Mode>,
    },
    /// Импортированное STEP-тело (без истории).
    ///
    /// `path` — путь к STEP-файлу относительно каталога `part.json` (для
    /// `Part::from_json` без файла — относительно текущего каталога).
    /// Тело читается `crate::io::read_step`; несколько тел объединяются булевым
    /// объединением. `scale` масштабирует тело относительно начала координат
    /// (по умолчанию 1), затем тело сдвигается на `at`.
    Step {
        /// Путь к STEP-файлу.
        path: String,
        /// Сдвиг тела после импорта.
        #[serde(default)]
        at: [f64; 3],
        /// Масштаб относительно начала координат; `None` — без масштаба.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale: Option<f64>,
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Плоская 3D-надпись встроенным сегментным шрифтом 5×7.
    ///
    /// Текст лежит в плоскости XY: высота заглавных букв — `height` мм,
    /// клетка глифа — `height / 7`, шаг буквы — 6 клеток. Нижняя грань текста
    /// на уровне `at[1]`, центр нижней грани — `at[0]` (выравнивание по центру
    /// по X). Выдавливается вдоль `+Z` от `at[2]` до `at[2] + depth`.
    /// Поддерживаются заглавные латинские `A–Z`, цифры `0–9`, заглавные
    /// кириллические `А–Я`/`Ё`, пробел и знаки `- _ . , : / ! ?`; строчные
    /// приводятся к заглавным. `mode: add` — выступ, `cut` — гравировка.
    Text {
        /// Текст надписи (непустой, до [`MAX_TEXT_LEN`] символов).
        text: String,
        /// Высота заглавных букв, мм (> 0).
        height: f64,
        /// Глубина выдавливания вдоль `+Z`, мм (> 0).
        depth: f64,
        /// Центр нижней грани текста: низ — `at[1]`, плоскость — `at[2]`.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения (`add` или `cut`).
        #[serde(default)]
        mode: Mode,
    },
    /// Ребро жёсткости (rib): пластина шириной `thickness` вокруг отрезка
    /// `start`→`end` в плоскости XY, поднятая на `height` вдоль `+Z`.
    ///
    /// Отрезок обязан быть горизонтальным (`start[2] == end[2]`) и ненулевой
    /// длины по XY; в плане получается прямоугольник ±`thickness / 2`
    /// перпендикулярно отрезку, который выдавливается на `height`.
    Rib {
        /// Начало ребра, мм.
        start: [f64; 3],
        /// Конец ребра, мм (`end[2] == start[2]`).
        end: [f64; 3],
        /// Толщина пластины, мм (> 0).
        thickness: f64,
        /// Высота пластины вдоль `+Z`, мм (> 0).
        height: f64,
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
    /// Скругление всех рёбер текущего тела; не имеет `mode`.
    FilletAll {
        /// Радиус скругления, мм (> 0).
        radius: f64,
    },
    /// Фаска со всех рёбер текущего тела; не имеет `mode`.
    ChamferAll {
        /// Расстояние фаски, мм (> 0).
        distance: f64,
    },
    /// Отверстие по оси `Z`: цилиндр радиуса `radius` вычитается из тела.
    ///
    /// Отверстие начинается в `at` и идёт вниз по `-Z`:
    /// - `depth: Some(d)` — глухое, от `at[2]` до `at[2] - d`;
    /// - `depth: None` — насквозь: цилиндр охватывает весь габарит тела по `Z`
    ///   с запасом 1 мм сверху и снизу (требует уже построенного тела).
    Hole {
        /// Радиус отверстия, мм (> 0).
        radius: f64,
        /// Глубина; `None` — насквозь.
        #[serde(default)]
        depth: Option<f64>,
        /// Центр отверстия: `(x, y)` и начало отсчёта глубины `z`.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения; по умолчанию `cut`.
        #[serde(default = "default_cut_mode")]
        mode: Mode,
    },
    /// Тонкостенная оболочка текущего тела; не имеет `mode`.
    ///
    /// Стенка толщиной `thickness` растёт внутрь тела (`Solid::shell(-t, …)`).
    /// При `open_top = true` (по умолчанию) снимается верхняя грань с внешней
    /// нормалью `+Z`; при `open_top = false` получается замкнутая полость.
    Shell {
        /// Толщина стенки, мм (> 0).
        thickness: f64,
        /// Открыть верхнюю грань (нормаль `+Z`).
        #[serde(default = "default_true")]
        open_top: bool,
    },
    /// Скругление выбранных рёбер текущего тела; не имеет `mode`.
    FilletEdges {
        /// Радиус скругления, мм (> 0).
        radius: f64,
        /// Какие рёбра скруглять.
        edges: EdgeSelector,
    },
    /// Фаска на выбранных рёбрах текущего тела; не имеет `mode`.
    ChamferEdges {
        /// Расстояние фаски, мм (> 0).
        distance: f64,
        /// Какие рёбра снимать.
        edges: EdgeSelector,
    },
    /// Линейный массив фичи `of`: повторяет инструмент со сдвигом
    /// `k * (dx, dy, dz)` для `k = 1..count - 1` и применяет его к телу в том
    /// же режиме, что и исходная фича.
    LinearPattern {
        /// 0-based индекс предыдущей фичи-источника (`0 <= of < index`).
        of: usize,
        /// Шаг по `X`, мм.
        #[serde(default)]
        dx: f64,
        /// Шаг по `Y`, мм.
        #[serde(default)]
        dy: f64,
        /// Шаг по `Z`, мм.
        #[serde(default)]
        dz: f64,
        /// Общее число вхождений, включая исходное (>= 1).
        #[serde(default = "default_pattern_count")]
        count: u32,
    },
    /// Круговой массив фичи `of`: повторяет инструмент поворотом на
    /// `k * шаг` вокруг оси `axis` через точку `at` для `k = 1..count - 1`
    /// и применяет его к телу в том же режиме, что и исходная фича.
    ///
    /// Полный угол `angle_deg` (`(0, 360]`, по умолчанию 360): если он равен
    /// 360, шаг = `360 / count` (равномерно по кругу); если меньше 360 —
    /// шаг = `angle_deg / (count - 1)` (последняя копия на полном угле, как в
    /// Fusion). Ось `axis` (`x`, `y`, `z`, по умолчанию `z`) проходит через
    /// центр вращения `at`.
    CircularPattern {
        /// 0-based индекс предыдущей фичи-источника (`0 <= of < index`).
        of: usize,
        /// Общее число вхождений, включая исходное (2..=[`MAX_PATTERN_COUNT`]).
        #[serde(default = "default_pattern_count")]
        count: u32,
        /// Ось вращения (`x`, `y` или `z`) через точку `at`.
        #[serde(default)]
        axis: Axis,
        /// Центр вращения (точка на оси вращения).
        #[serde(default)]
        at: [f64; 3],
        /// Полный угол распределения в градусах `(0, 360]`; 360 — полный круг.
        #[serde(default = "default_circular_angle", alias = "angle")]
        angle_deg: f64,
    },
    /// Зеркальная копия инструмента фичи `of` относительно плоскости
    /// (`"yz"`, `"xz"` или `"xy"`), применённая в том же режиме; не имеет `mode`.
    Mirror {
        /// 0-based индекс предыдущей фичи-источника (`0 <= of < index`).
        of: usize,
        /// Плоскость зеркала: `"yz"` (`x = offset`), `"xz"` (`y = offset`),
        /// `"xy"` (`z = offset`).
        #[serde(default = "default_mirror_plane")]
        plane: String,
        /// Смещение плоскости вдоль её нормали, мм.
        #[serde(default)]
        offset: f64,
    },
}

impl FeatureKind {
    /// Shared exact-profile access for relation preservation and edits.
    pub(crate) fn exact_profile(
        &self,
    ) -> Option<(&crate::exact_sketch::ExactSketch, Option<&str>)> {
        match self {
            Self::Extrude {
                profile: Profile::SketchV1 { sketch },
                on_plane,
                ..
            }
            | Self::ThroughAllCut(ThroughAll {
                profile: Profile::SketchV1 { sketch },
                on_plane,
                ..
            }) => Some((sketch, on_plane.as_deref())),
            Self::FaceSketchBoss(FaceSketchBoss {
                profile: Profile::SketchV1 { sketch },
                ..
            }) => Some((sketch, None)),
            _ => None,
        }
    }
    pub(crate) fn exact_profile_mut(&mut self) -> Option<&mut crate::exact_sketch::ExactSketch> {
        match self {
            Self::Extrude {
                profile: Profile::SketchV1 { sketch },
                ..
            }
            | Self::ThroughAllCut(ThroughAll {
                profile: Profile::SketchV1 { sketch },
                ..
            })
            | Self::FaceSketchBoss(FaceSketchBoss {
                profile: Profile::SketchV1 { sketch },
                ..
            }) => Some(sketch),
            _ => None,
        }
    }
    /// Saved constraints belong to exact profiles, including local face sketches.
    pub fn saved_sketch_relations(&self) -> Option<&crate::exact_sketch::relations::RelationSet> {
        self.exact_profile()?.0.relations.as_ref()
    }

    /// Guard a generic feature replacement against discarding or rewriting
    /// accepted sketch relations. Explicit relation commands can be added
    /// separately.
    ///
    /// # Errors
    /// If this feature has a saved set and the replacement does not preserve it.
    pub fn preserve_saved_sketch_relations_on_update(
        &self,
        replacement: &Self,
    ) -> Result<(), CadError> {
        if let Self::FaceSketchBoss(previous) = self
            && !matches!(replacement, Self::FaceSketchBoss(next) if next.support == previous.support)
        {
            return Err(CadError::InvalidParameter(
                "Обновление не может заменить опору эскиза на грани.".into(),
            ));
        }
        let Some((previous, _)) = self.exact_profile() else {
            return Ok(());
        };
        let Some(relations) = &previous.relations else {
            return Ok(());
        };
        if let Some((next, _)) = replacement.exact_profile()
            && next.relations.as_ref() == Some(relations)
        {
            return previous.preserve_bound_line_endpoints(next);
        }
        Err(CadError::InvalidParameter(
            "update: existing saved SketchV1 relations cannot be replaced by a feature edit".into(),
        ))
    }

    /// Validate stored relations without evaluating the solid or moving it.
    ///
    /// # Errors
    /// If relations are unsupported on this feature, invalid, or unsatisfied.
    pub fn validate_saved_sketch_relations(&self) -> Result<(), CadError> {
        let unsupported = |profile: &Profile| {
            if matches!(profile, Profile::SketchV1 { sketch } if sketch.relations.is_some()) {
                return Err(CadError::InvalidParameter(
                    "this feature does not accept a relation-bearing SketchV1 profile".into(),
                ));
            }
            Ok(())
        };
        match self {
            Self::Extrude {
                profile: Profile::SketchV1 { sketch },
                ..
            }
            | Self::ThroughAllCut(ThroughAll {
                profile: Profile::SketchV1 { sketch },
                ..
            }) => sketch.validate_relations(),
            Self::FaceSketchBoss(boss) => boss.validate_local(),
            Self::Revolve { profile, .. } | Self::Sweep { profile, .. } => unsupported(profile),
            Self::Loft { sections, .. } => {
                for section in sections {
                    unsupported(&section.profile)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// `true`, если фича — операция над телом, а не примитив с `mode`.
    pub fn is_body_operation(&self) -> bool {
        matches!(
            self,
            FeatureKind::ThroughAllCut(_)
                | FeatureKind::FaceSketchBoss(_)
                | FeatureKind::FilletAll { .. }
                | FeatureKind::ChamferAll { .. }
                | FeatureKind::Shell { .. }
                | FeatureKind::FilletEdges { .. }
                | FeatureKind::ChamferEdges { .. }
                | FeatureKind::LinearPattern { .. }
                | FeatureKind::CircularPattern { .. }
                | FeatureKind::Mirror { .. }
                | FeatureKind::Scale { .. }
                | FeatureKind::Split { .. }
                | FeatureKind::Offset { .. }
        )
    }

    /// Машинное имя типа (совпадает с тегом JSON), для ошибок, CLI и MCP.
    pub fn type_name(&self) -> &'static str {
        match self {
            FeatureKind::Box { .. } => "box",
            FeatureKind::Cylinder { .. } => "cylinder",
            FeatureKind::Sphere { .. } => "sphere",
            FeatureKind::Cone { .. } => "cone",
            FeatureKind::ThroughAllCut(_) => "through_all_cut",
            FeatureKind::FaceSketchBoss(_) => "face_sketch_boss",
            FeatureKind::Extrude { .. } => "extrude",
            FeatureKind::SketchExtrude { .. } => "sketch_extrude",
            FeatureKind::Revolve { .. } => "revolve",
            FeatureKind::Loft { .. } => "loft",
            FeatureKind::Sweep { .. } => "sweep",
            FeatureKind::Coil { .. } => "coil",
            FeatureKind::Scale { .. } => "scale",
            FeatureKind::Split { .. } => "split",
            FeatureKind::Offset { .. } => "offset",
            FeatureKind::Thread { .. } => "thread",
            FeatureKind::Step { .. } => "step",
            FeatureKind::FilletAll { .. } => "fillet_all",
            FeatureKind::ChamferAll { .. } => "chamfer_all",
            FeatureKind::Hole { .. } => "hole",
            FeatureKind::Shell { .. } => "shell",
            FeatureKind::FilletEdges { .. } => "fillet_edges",
            FeatureKind::ChamferEdges { .. } => "chamfer_edges",
            FeatureKind::LinearPattern { .. } => "linear_pattern",
            FeatureKind::CircularPattern { .. } => "circular_pattern",
            FeatureKind::Mirror { .. } => "mirror",
            FeatureKind::Text { .. } => "text",
            FeatureKind::Rib { .. } => "rib",
        }
    }

    /// Человекочитаемое название типа («Box», «Cylinder» и т.п.).
    pub fn display_name(&self) -> &'static str {
        match self {
            FeatureKind::Box { .. } => "Box",
            FeatureKind::Cylinder { .. } => "Cylinder",
            FeatureKind::Sphere { .. } => "Sphere",
            FeatureKind::Cone { .. } => "Cone",
            FeatureKind::ThroughAllCut(_) => "Сквозь всё",
            FeatureKind::FaceSketchBoss(_) => "Выступ на грани",
            FeatureKind::Extrude { .. } => "Extrude",
            FeatureKind::SketchExtrude { .. } => "SketchExtrude",
            FeatureKind::Revolve { .. } => "Revolve",
            FeatureKind::Loft { .. } => "Loft",
            FeatureKind::Sweep { .. } => "Sweep",
            FeatureKind::Coil { .. } => "Coil",
            FeatureKind::Scale { .. } => "Scale",
            FeatureKind::Split { .. } => "Split",
            FeatureKind::Offset { .. } => "Offset",
            FeatureKind::Thread { .. } => "Thread",
            FeatureKind::Step { .. } => "Step",
            FeatureKind::FilletAll { .. } => "Fillet",
            FeatureKind::ChamferAll { .. } => "Chamfer",
            FeatureKind::Hole { .. } => "Hole",
            FeatureKind::Shell { .. } => "Shell",
            FeatureKind::FilletEdges { .. } => "FilletEdges",
            FeatureKind::ChamferEdges { .. } => "ChamferEdges",
            FeatureKind::LinearPattern { .. } => "LinearPattern",
            FeatureKind::CircularPattern { .. } => "CircularPattern",
            FeatureKind::Mirror { .. } => "Mirror",
            FeatureKind::Text { .. } => "Text",
            FeatureKind::Rib { .. } => "Rib",
        }
    }

    /// Режим применения у примитивов и отверстия; у операций над телом — `None`.
    pub fn mode(&self) -> Option<Mode> {
        match self {
            FeatureKind::FilletAll { .. }
            | FeatureKind::ChamferAll { .. }
            | FeatureKind::Shell { .. }
            | FeatureKind::FilletEdges { .. }
            | FeatureKind::ChamferEdges { .. }
            | FeatureKind::LinearPattern { .. }
            | FeatureKind::CircularPattern { .. }
            | FeatureKind::Mirror { .. }
            | FeatureKind::Scale { .. }
            | FeatureKind::Split { .. }
            | FeatureKind::Offset { .. } => None,
            kind => kind.mode_field(),
        }
    }

    fn mode_field(&self) -> Option<Mode> {
        Some(match self {
            FeatureKind::Box { mode, .. }
            | FeatureKind::Cylinder { mode, .. }
            | FeatureKind::Sphere { mode, .. }
            | FeatureKind::Cone { mode, .. }
            | FeatureKind::Extrude { mode, .. }
            | FeatureKind::SketchExtrude { mode, .. }
            | FeatureKind::Revolve { mode, .. }
            | FeatureKind::Loft { mode, .. }
            | FeatureKind::Sweep { mode, .. }
            | FeatureKind::Coil { mode, .. }
            | FeatureKind::Step { mode, .. }
            | FeatureKind::Text { mode, .. }
            | FeatureKind::Rib { mode, .. }
            | FeatureKind::Hole { mode, .. } => *mode,
            FeatureKind::Thread { kind, .. } => match kind {
                ThreadKind::External => Mode::Add,
                ThreadKind::Internal => Mode::Cut,
            },
            _ => return None,
        })
    }
}

/// Which half-spaces of the sketch plane participate. No frozen distance is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutDirection {
    Forward,
    Reverse,
    Both,
}

impl CutDirection {
    /// Short Russian caption for the inspector and feature history.
    pub fn label(self) -> &'static str {
        match self {
            Self::Forward => "По нормали",
            Self::Reverse => "Против нормали",
            Self::Both => "В обе стороны",
        }
    }
}

/// Explicit stock-dependent profile cut. A separate type makes older readers
/// fail closed instead of silently substituting a saved finite distance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThroughAll {
    pub profile: Profile,
    pub direction: CutDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_plane: Option<String>,
    #[serde(default)]
    pub at: [f64; 3],
}

/// Стабильная запись истории построения.
///
/// Обёртка вокруг [`FeatureKind`]: `id` не меняется при перестановке,
/// переименовании и дублировании; `name` — подпись для UI/CLI (может быть
/// пустой); `enabled = false` — фича подавлена, не строится и не
/// валидируется. Поля истории и «тело» фичи сериализуются в один плоский
/// объект:
///
/// ```json
/// { "id": 3, "name": "hole", "type": "cylinder", "radius": 4.0, ... }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Feature {
    /// Стабильный идентификатор записи; `1..`, уникален в рамках детали.
    #[serde(default)]
    pub id: u32,
    /// Подпись фичи; `None` — показывается подпись по типу и `id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `false` — подавлена (suppressed), не строится.
    #[serde(default = "enabled_default", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// P1: ссылка на `Part.folders[].id`; в P0 всегда `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<u32>,
    /// Тип и параметры фичи.
    #[serde(flatten)]
    pub kind: FeatureKind,
}

impl Feature {
    /// Собирает запись истории из «тела» фичи и нового `id`.
    pub fn with_kind(kind: FeatureKind, id: u32) -> Self {
        Self {
            id,
            name: None,
            enabled: true,
            folder: None,
            kind,
        }
    }

    /// Имя для показа: подпись `name`, а пустое имя — подпись по типу и `id`.
    pub fn display_name(&self) -> String {
        match &self.name {
            Some(name) if !name.trim().is_empty() => name.clone(),
            _ => format!("{} #{}", self.kind.display_name(), self.id),
        }
    }

    /// Меняет числовой параметр по имени ключа (см. [`FeatureKind`]).
    ///
    /// Ключи (регистр и `.`/`_` не важны):
    /// - `Box`: `size_x`/`size_y`/`size_z` (алиасы `x`/`y`/`z`), `at_*`;
    /// - `Cylinder`/`Cone`/`Sphere`: `radius` (`r`), `height` (`h`), `at_*`;
    /// - `Extrude`/`SketchExtrude`: `height`, `at_*`;
    /// - `Revolve`: `angle_deg` (`a`), `at_*`;
    /// - `FilletAll`: `radius`; `ChamferAll`: `distance`;
    /// - `Hole`: `radius` (`r`), `depth` (`d`), `at_*`;
    /// - `Shell`: `thickness` (`t`);
    /// - `FilletEdges`: `radius`; `ChamferEdges`: `distance`;
    /// - `LinearPattern`: `of`, `dx`, `dy`, `dz`, `count`;
    /// - `CircularPattern`: `of`, `count`, `at_*`, `angle_deg`;
    /// - `Mirror`: `of`, `offset`;
    /// - `Scale`: `factor`, `center_x`/`center_y`/`center_z`;
    /// - `Split`: `point_*`, `normal_*`;
    /// - `Offset`: `distance`;
    /// - `Text`: `height` (`h`), `depth` (`d`), `at_*`;
    /// - `Rib`: `thickness` (`t`), `height` (`h`), `start_*`, `end_*`.
    pub fn set_param(&mut self, key: &str, value: f64) -> Result<(), CadError> {
        if !value.is_finite() {
            return Err(CadError::InvalidParameter(format!(
                "{key}: ожидается конечное число, получено {value}"
            )));
        }
        let key = key.trim().to_ascii_lowercase().replace('.', "_");
        let matched = match &mut self.kind {
            FeatureKind::Box { size, at, .. } => match key.as_str() {
                "size_x" | "size0" | "x" => {
                    size[0] = value;
                    true
                }
                "size_y" | "size1" | "y" => {
                    size[1] = value;
                    true
                }
                "size_z" | "size2" | "z" => {
                    size[2] = value;
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::Cylinder {
                radius, height, at, ..
            }
            | FeatureKind::Cone {
                radius, height, at, ..
            } => match key.as_str() {
                "radius" | "r" => {
                    *radius = value;
                    true
                }
                "height" | "h" => {
                    *height = value;
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::Sphere { radius, at, .. } => {
                if matches!(key.as_str(), "radius" | "r") {
                    *radius = value;
                    true
                } else {
                    set_at(at, &key, value)
                }
            }
            FeatureKind::ThroughAllCut(cut) => set_at(&mut cut.at, &key, value),
            FeatureKind::FaceSketchBoss(boss) => {
                if matches!(key.as_str(), "height" | "h") {
                    boss.height = value;
                    true
                } else {
                    false
                }
            }
            FeatureKind::Extrude { height, at, .. }
            | FeatureKind::SketchExtrude { height, at, .. } => {
                if matches!(key.as_str(), "height" | "h") {
                    *height = value;
                    true
                } else {
                    set_at(at, &key, value)
                }
            }
            FeatureKind::Revolve { angle_deg, at, .. } => {
                if matches!(key.as_str(), "angle" | "angle_deg" | "a") {
                    *angle_deg = value;
                    true
                } else {
                    set_at(at, &key, value)
                }
            }
            FeatureKind::Loft { .. } | FeatureKind::Sweep { .. } => false,
            FeatureKind::Coil {
                radius,
                wire_radius,
                pitch,
                turns,
                at,
                ..
            } => match key.as_str() {
                "radius" | "r" => {
                    *radius = value;
                    true
                }
                "wire_radius" | "wire" | "wr" => {
                    *wire_radius = value;
                    true
                }
                "pitch" | "p" => {
                    *pitch = value;
                    true
                }
                "turns" | "t" => {
                    *turns = value;
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::Thread {
                diameter,
                pitch,
                length,
                clearance,
                at,
                ..
            } => match key.as_str() {
                "diameter" | "d" => {
                    *diameter = Some(value);
                    true
                }
                "pitch" | "p" => {
                    *pitch = Some(value);
                    true
                }
                "length" | "l" => {
                    *length = value;
                    true
                }
                "clearance" | "c" => {
                    *clearance = Some(value);
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::Text {
                height, depth, at, ..
            } => match key.as_str() {
                "height" | "h" => {
                    *height = value;
                    true
                }
                "depth" | "d" => {
                    *depth = value;
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::Rib {
                start,
                end,
                thickness,
                height,
                ..
            } => match key.as_str() {
                "thickness" | "t" => {
                    *thickness = value;
                    true
                }
                "height" | "h" => {
                    *height = value;
                    true
                }
                "start_x" | "start0" => {
                    start[0] = value;
                    true
                }
                "start_y" | "start1" => {
                    start[1] = value;
                    true
                }
                "start_z" | "start2" => {
                    start[2] = value;
                    true
                }
                "end_x" | "end0" => {
                    end[0] = value;
                    true
                }
                "end_y" | "end1" => {
                    end[1] = value;
                    true
                }
                "end_z" | "end2" => {
                    end[2] = value;
                    true
                }
                _ => false,
            },
            FeatureKind::Step { at, scale, .. } => match key.as_str() {
                "scale" => {
                    *scale = Some(value);
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::FilletAll { radius } => {
                if matches!(key.as_str(), "radius" | "r") {
                    *radius = value;
                    true
                } else {
                    false
                }
            }
            FeatureKind::ChamferAll { distance } => {
                if matches!(key.as_str(), "distance" | "d") {
                    *distance = value;
                    true
                } else {
                    false
                }
            }
            FeatureKind::Hole {
                radius, depth, at, ..
            } => match key.as_str() {
                "radius" | "r" => {
                    *radius = value;
                    true
                }
                "depth" | "d" => {
                    *depth = Some(value);
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::Shell { thickness, .. } => {
                if matches!(key.as_str(), "thickness" | "t") {
                    *thickness = value;
                    true
                } else {
                    false
                }
            }
            FeatureKind::FilletEdges { radius, .. } => {
                if matches!(key.as_str(), "radius" | "r") {
                    *radius = value;
                    true
                } else {
                    false
                }
            }
            FeatureKind::ChamferEdges { distance, .. } => {
                if matches!(key.as_str(), "distance" | "d") {
                    *distance = value;
                    true
                } else {
                    false
                }
            }
            FeatureKind::LinearPattern {
                of,
                dx,
                dy,
                dz,
                count,
            } => match key.as_str() {
                "of" => {
                    *of = value.max(0.0).round() as usize;
                    true
                }
                "dx" => {
                    *dx = value;
                    true
                }
                "dy" => {
                    *dy = value;
                    true
                }
                "dz" => {
                    *dz = value;
                    true
                }
                "count" => {
                    *count = value.max(0.0).round() as u32;
                    true
                }
                _ => false,
            },
            FeatureKind::CircularPattern {
                of,
                count,
                at,
                angle_deg,
                ..
            } => match key.as_str() {
                "of" => {
                    *of = value.max(0.0).round() as usize;
                    true
                }
                "count" => {
                    *count = value.max(0.0).round() as u32;
                    true
                }
                "angle_deg" | "angle" | "a" => {
                    *angle_deg = value;
                    true
                }
                _ => set_at(at, &key, value),
            },
            FeatureKind::Mirror { of, offset, .. } => match key.as_str() {
                "of" => {
                    *of = value.max(0.0).round() as usize;
                    true
                }
                "offset" => {
                    *offset = value;
                    true
                }
                _ => false,
            },
            FeatureKind::Scale { factor, center } => match key.as_str() {
                "factor" | "f" => {
                    *factor = value;
                    true
                }
                "center_x" | "center0" | "cx" => set_center(center, 0, value),
                "center_y" | "center1" | "cy" => set_center(center, 1, value),
                "center_z" | "center2" | "cz" => set_center(center, 2, value),
                _ => false,
            },
            FeatureKind::Split { point, normal, .. } => match key.as_str() {
                "point_x" | "point0" | "px" => {
                    point[0] = value;
                    true
                }
                "point_y" | "point1" | "py" => {
                    point[1] = value;
                    true
                }
                "point_z" | "point2" | "pz" => {
                    point[2] = value;
                    true
                }
                "normal_x" | "normal0" | "nx" => {
                    normal[0] = value;
                    true
                }
                "normal_y" | "normal1" | "ny" => {
                    normal[1] = value;
                    true
                }
                "normal_z" | "normal2" | "nz" => {
                    normal[2] = value;
                    true
                }
                _ => false,
            },
            FeatureKind::Offset { distance } => {
                if matches!(key.as_str(), "distance" | "d") {
                    *distance = value;
                    true
                } else {
                    false
                }
            }
        };
        if matched {
            Ok(())
        } else {
            Err(CadError::InvalidParameter(format!(
                "у фичи {} нет параметра «{key}» (size_x/size_y/size_z, radius, height, at_x/at_y/at_z, angle_deg)",
                self.kind.type_name()
            )))
        }
    }

    /// Меняет режим применения; у операций над телом — no-op.
    pub fn set_mode(&mut self, mode: Mode) {
        match &mut self.kind {
            FeatureKind::Box { mode: current, .. }
            | FeatureKind::Cylinder { mode: current, .. }
            | FeatureKind::Sphere { mode: current, .. }
            | FeatureKind::Cone { mode: current, .. }
            | FeatureKind::Extrude { mode: current, .. }
            | FeatureKind::SketchExtrude { mode: current, .. }
            | FeatureKind::Revolve { mode: current, .. }
            | FeatureKind::Loft { mode: current, .. }
            | FeatureKind::Sweep { mode: current, .. }
            | FeatureKind::Coil { mode: current, .. }
            | FeatureKind::Step { mode: current, .. }
            | FeatureKind::Text { mode: current, .. }
            | FeatureKind::Rib { mode: current, .. }
            | FeatureKind::Hole { mode: current, .. } => *current = mode,
            FeatureKind::Thread { mode: current, .. } => *current = Some(mode),
            FeatureKind::FilletAll { .. }
            | FeatureKind::ChamferAll { .. }
            | FeatureKind::Shell { .. }
            | FeatureKind::FilletEdges { .. }
            | FeatureKind::ChamferEdges { .. }
            | FeatureKind::LinearPattern { .. }
            | FeatureKind::CircularPattern { .. }
            | FeatureKind::Mirror { .. }
            | FeatureKind::Scale { .. }
            | FeatureKind::Split { .. }
            | FeatureKind::ThroughAllCut(_)
            | FeatureKind::FaceSketchBoss(_)
            | FeatureKind::Offset { .. } => {}
        }
    }
}

/// Помогает разбирать `center_x`/`center_y`/`center_z` у [`FeatureKind::Scale`].
fn set_center(center: &mut Option<[f64; 3]>, axis: usize, value: f64) -> bool {
    center.get_or_insert([0.0; 3])[axis] = value;
    true
}

/// Помогает разбирать `at_x`/`at_y`/`at_z`.
fn set_at(at: &mut [f64; 3], key: &str, value: f64) -> bool {
    let axis = match key {
        "at_x" | "at0" => Some(0),
        "at_y" | "at1" => Some(1),
        "at_z" | "at2" => Some(2),
        _ => None,
    };
    if let Some(axis) = axis {
        at[axis] = value;
    }
    axis.is_some()
}

impl std::ops::Deref for Feature {
    type Target = FeatureKind;

    fn deref(&self) -> &FeatureKind {
        &self.kind
    }
}

/// Параметрическая деталь: метаданные и история построения.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    /// Версия схемы JSON; всегда записывается [`SCHEMA_VERSION`] (2).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Человекочитаемое имя детали.
    pub name: String,
    /// Единицы измерения; поддерживаются только [`UNITS_MM`].
    #[serde(default = "default_units")]
    pub units: String,
    /// Именованные параметры: число или строка-выражение.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, ParamValue>,
    /// Блок `material` из `part.json` (сохраняется при любом сохранении).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<PartMaterial>,
    /// Сколько первых фич строить: `0..=len`; `None` — вся история.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<usize>,
    /// Следующий свободный `id` фичи; монотонно не уменьшается.
    #[serde(default)]
    pub next_feature_id: u32,
    /// Фичи в порядке построения; не может быть пустым.
    pub features: Vec<Feature>,
    /// Исходные JSON фич с выражениями (кэш для пересчёта и сохранения);
    /// в JSON детали не попадает, восстанавливается при загрузке.
    #[serde(skip)]
    pub expression_sources: BTreeMap<u32, Value>,
    /// Каталог файла `part.json` для относительных путей STEP; не
    /// сериализуется и не участвует в сравнении деталей.
    #[serde(skip)]
    pub base_dir: Option<PathBuf>,
}

impl PartialEq for Part {
    fn eq(&self, other: &Self) -> bool {
        self.schema_version == other.schema_version
            && self.name == other.name
            && self.units == other.units
            && self.parameters == other.parameters
            && self.material == other.material
            && self.rollback == other.rollback
            && self.next_feature_id == other.next_feature_id
            && self.features == other.features
    }
}

/// Статус одной фичи таймлайна (заполняет [`EvalReport`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeatureStatus {
    /// Построена без ошибок.
    Ok,
    /// Подавлена (`enabled = false`) — не строится и не валидируется.
    Disabled,
    /// Построение упало; сообщение в формате
    /// `features[i] (id=…, «имя», тип): причина`.
    Error { message: String },
    /// Сломалось что-то выше по истории; эта фича не считалась.
    Blocked,
    /// Находится за маркером `rollback` — не строится.
    AfterRollback,
}

/// Отчёт о построении детали: тело-префикс и статус каждой фичи.
///
/// `solid` — тело после последней успешно применённой фичи (`last_applied`),
/// а не после первой ошибки; если ошибка на первой фиче или `rollback = 0`,
/// `solid = None` (это не паника и не потеря файла).
#[derive(Debug)]
pub struct EvalReport {
    /// Тело до первой ошибки/маркера; `None`, если ничего не построено.
    pub solid: Option<Solid>,
    /// Статус каждой фичи; длина == `features.len()`.
    pub statuses: Vec<FeatureStatus>,
    /// Позиция первой ошибки, если была.
    pub failed_at: Option<usize>,
    /// Позиция последней реально применённой фичи.
    pub last_applied: Option<usize>,
}

impl Part {
    /// Читает деталь из файла `part.json` и запоминает его каталог как
    /// `base_dir`: относительные пути STEP в фичах ищутся от него.
    ///
    /// # Errors
    /// - [`CadError::Io`] — файл не читается;
    /// - остальные ошибки — как у [`Part::from_json`].
    pub fn from_file(path: &Path) -> Result<Part, CadError> {
        let text = std::fs::read_to_string(path).map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut part = Part::from_json(&text)?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let base_dir = if parent.is_absolute() {
            parent.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|source| CadError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?
                .join(parent)
        };
        part.base_dir = Some(base_dir);
        Ok(part)
    }

    /// Пересчитывает относительные пути STEP под новый каталог `part.json`.
    ///
    /// Используется при сохранении в другой каталог. Относительные пути
    /// сохраняют источник и остаются относительными, если у каталогов общий
    /// корень. Абсолютные пути не меняются. Выражения фич сохраняются.
    pub fn rebase_step_paths(&mut self, new_base_dir: &Path) {
        let new_base = absolute_dir(new_base_dir);
        let old_base = self
            .base_dir
            .as_deref()
            .map(absolute_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        if new_base != old_base && self.features.iter().any(|feature| {
            matches!(&feature.kind, FeatureKind::Step { path, .. } if Path::new(path).is_relative())
        }) {
            let from = directory_anchor(&new_base);
            let source = directory_anchor(&old_base);
            let prefix = relative_path(&from, &source);
            for feature in &mut self.features {
                let FeatureKind::Step { path, .. } = &mut feature.kind else {
                    continue;
                };
                let current = Path::new(path.as_str());
                if current.is_absolute() {
                    continue;
                }
                // Не схлопываем `link/../asset.step`: link может вести
                // в другой каталог, и тогда `..` относится к его цели.
                let rebased = prefix.as_ref().unwrap_or(&source).join(current);
                *path = rebased.to_string_lossy().into_owned();
                // При изменении параметров состояние заново читается из
                // объекта с выражениями, включая литеральное поле path.
                if let Some(source) = self.expression_sources.get_mut(&feature.id)
                    && let Some(obj) = source.as_object_mut()
                {
                    obj.insert("path".into(), Value::String(path.clone()));
                }
            }
        }
        self.base_dir = Some(new_base);
    }

    /// Разбирает деталь из JSON, разрешает выражения параметров и фич,
    /// мигрирует v1 → v2 и проверяет метаданные и сохранённые связи SketchV1.
    ///
    /// # Errors
    /// - [`CadError::Json`] — синтаксическая или структурная ошибка JSON;
    /// - [`CadError::InvalidParameter`] — `schema_version` не 1 и не 2,
    ///   `units != "mm"`, пустой список `features`, повторный/нулевой `id` в
    ///   v2, `rollback` больше длины истории или ошибка выражения (`E030`–`E036`).
    pub fn from_json(json: &str) -> Result<Part, CadError> {
        let mut value: Value = serde_json::from_str(json)?;
        let parameters: BTreeMap<String, ParamValue> = match value.get("parameters") {
            Some(raw) => serde_json::from_value(raw.clone())?,
            None => BTreeMap::new(),
        };
        let env = expr::resolve_parameters(&parameters)
            .map_err(|err| CadError::InvalidParameter(format!("parameters: {err}")))?;

        let mut sources: BTreeMap<u32, Value> = BTreeMap::new();
        if let Some(features) = value.get_mut("features").and_then(Value::as_array_mut) {
            for (index, feature) in features.iter_mut().enumerate() {
                let source = feature.clone();
                let base = format!("features[{index}]");
                resolve_feature_value_in_place(feature, &env, &base)?;
                if source != *feature {
                    let id = match source.get("id").and_then(Value::as_u64) {
                        Some(id) if id > 0 && id <= u64::from(u32::MAX) => id as u32,
                        _ => (index + 1) as u32,
                    };
                    if id > 0 {
                        sources.insert(id, source);
                    }
                }
            }
        }

        let mut part: Part = serde_json::from_value(value)?;
        part.expression_sources = sources;
        part.validate_and_migrate()?;
        Ok(part)
    }

    /// Сериализует деталь в JSON-значение, сохраняя строки-выражения в
    /// `parameters` и в числовых полях фич (по кэшу исходных выражений).
    ///
    /// # Errors
    /// [`CadError::Json`], если значения не сериализуются (например, `NaN`
    /// в координатах).
    pub fn to_value(&self) -> Result<Value, CadError> {
        let mut value = serde_json::to_value(self)?;
        if let Some(features) = value.get_mut("features").and_then(Value::as_array_mut) {
            for feature in features {
                let id = feature
                    .get("id")
                    .and_then(Value::as_u64)
                    .and_then(|id| u32::try_from(id).ok());
                if let Some(source) = id.and_then(|id| self.expression_sources.get(&id)) {
                    overlay_expressions(feature, source);
                }
            }
        }
        Ok(value)
    }

    /// Сериализует деталь в компактный JSON (`schema_version: 2`).
    ///
    /// # Errors
    /// [`CadError::Json`], если значения не сериализуются (например, `NaN`
    /// в координатах).
    pub fn to_json(&self) -> Result<String, CadError> {
        Ok(serde_json::to_string(&self.to_value()?)?)
    }

    /// Разрешает таблицу параметров детали в числовые значения.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] с кодом `E03x` при неизвестном
    /// параметре, цикле, ошибке арифметики или недопустимом имени.
    pub fn resolved_parameters(&self) -> Result<BTreeMap<String, f64>, CadError> {
        expr::resolve_parameters(&self.parameters)
            .map_err(|err| CadError::InvalidParameter(format!("parameters: {err}")))
    }

    /// Пересчитывает выражения в полях фич по текущим `parameters`.
    /// При ошибке деталь не меняется.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] с кодом `E03x` или ошибкой параметров
    /// фичи.
    pub fn resolve_expressions(&mut self) -> Result<(), CadError> {
        let env = self.resolved_parameters()?;
        if self.expression_sources.is_empty() {
            return Ok(());
        }
        let mut updates: Vec<(usize, FeatureKind)> = Vec::new();
        let mut stale: Vec<u32> = Vec::new();
        for (id, source) in &self.expression_sources {
            let Some(position) = self.features.iter().position(|feature| feature.id == *id) else {
                stale.push(*id);
                continue;
            };
            let base = format!("features[{position}]");
            let mut resolved = source.clone();
            resolve_feature_value_in_place(&mut resolved, &env, &base)?;
            let feature: Feature = serde_json::from_value(resolved)
                .map_err(|err| CadError::InvalidParameter(format!("{base}: {err}")))?;
            validate_kind(&feature.kind)
                .map_err(|err| CadError::InvalidParameter(format!("{base}: {err}")))?;
            updates.push((position, feature.kind));
        }
        for id in stale {
            self.expression_sources.remove(&id);
        }
        for (position, kind) in updates {
            self.features[position].kind = kind;
        }
        Ok(())
    }

    /// Заменяет таблицу параметров и пересчитывает выражения фич.
    /// При ошибке деталь не меняется.
    ///
    /// # Errors
    /// Как у [`Part::resolve_expressions`].
    pub fn set_parameters(
        &mut self,
        parameters: BTreeMap<String, ParamValue>,
    ) -> Result<(), CadError> {
        let mut candidate = self.clone();
        candidate.parameters = parameters;
        candidate.resolve_expressions()?;
        *self = candidate;
        Ok(())
    }

    /// Исходный JSON фичи с выражениями, если он сохранён.
    pub fn feature_expression_source(&self, id: u32) -> Option<&Value> {
        self.expression_sources.get(&id)
    }

    /// Запоминает исходный JSON фичи (для пересчёта и сохранения выражений).
    pub fn set_feature_expression_source(&mut self, id: u32, source: Value) {
        self.expression_sources.insert(id, source);
    }

    /// Забывает исходные выражения фичи (после правки её числовых полей).
    pub fn clear_feature_expression_source(&mut self, id: u32) {
        self.expression_sources.remove(&id);
    }

    /// JSON фичи с подставленными обратно строками-выражениями.
    pub fn feature_value_preserving_expressions(&self, feature: &Feature) -> Value {
        let mut value = serde_json::to_value(feature).unwrap_or(Value::Null);
        if let Some(source) = self.expression_sources.get(&feature.id) {
            overlay_expressions(&mut value, source);
        }
        value
    }

    /// Число фич, которые реально строятся: `rollback.unwrap_or(len)`.
    pub fn built_count(&self) -> usize {
        self.rollback
            .unwrap_or(self.features.len())
            .min(self.features.len())
    }

    /// Позиция фичи по стабильному `id`, или `None`.
    pub fn position_of(&self, id: u32) -> Option<usize> {
        self.features.iter().position(|feature| feature.id == id)
    }

    /// Фича по стабильному `id`.
    pub fn feature_by_id(&self, id: u32) -> Option<&Feature> {
        self.features.iter().find(|feature| feature.id == id)
    }

    /// Строит тело детали: первая построенная фича — `Add`, остальные
    /// применяются по режиму. Уважает `enabled` и `rollback`.
    ///
    /// Совместимая обёртка над [`Part::evaluate_report`]:
    /// - возвращает `Ok(solid)`, если тело построилось;
    /// - `Err`, если отчёт пуст или в нём есть ошибка. Код ошибки сохраняет
    ///   причину: `InvalidParameter` для неверных параметров/первой фичи,
    ///   `BooleanFailed` для геометрического сбоя, `SketchUnsatisfied` для
    ///   несовместных ограничений скетча.
    pub fn evaluate(&self) -> Result<Solid, CadError> {
        let (report, error) = self.build_report();
        if report.failed_at.is_some()
            && let Some(error) = error
        {
            return Err(error);
        }
        if let Some(solid) = report.solid {
            return Ok(solid);
        }
        if let Some(error) = error {
            return Err(error);
        }
        Err(CadError::InvalidParameter(
            "нет построенного тела: все фичи до маркера подавлены или rollback равен 0".to_string(),
        ))
    }

    /// Строит только первые `n` фич истории (уважая `enabled`), до первой
    /// ошибки. Используется для префиксов и будущего кэша подсветки.
    ///
    /// # Errors
    /// Как у [`Part::evaluate`]; при `n == 0` — `InvalidParameter`
    /// «ничего не построено».
    pub fn evaluate_prefix(&self, n: usize) -> Result<Solid, CadError> {
        let mut solid: Option<Solid> = None;
        let mut error: Option<CadError> = None;
        let bound = n.min(self.features.len());
        for i in 0..bound {
            let feature = &self.features[i];
            if !feature.enabled {
                continue;
            }
            match apply_kind(solid.as_ref(), &self.features, i, self.base_dir.as_deref()) {
                Ok(next) => solid = Some(next),
                Err(err) => {
                    error = Some(err);
                    break;
                }
            }
        }
        if let Some(solid) = solid {
            return Ok(solid);
        }
        if let Some(error) = error {
            return Err(error);
        }
        Err(CadError::InvalidParameter(
            "ничего не построено: все фичи префикса подавлены".to_string(),
        ))
    }

    /// Строит деталь и возвращает отчёт по каждой фиче, не падая на первой
    /// ошибке. См. [`EvalReport`].
    pub fn evaluate_report(&self) -> EvalReport {
        self.build_report().0
    }

    /// Строит отчёт и первичную ошибку одним проходом (для обогащения ошибки
    /// индексом проблемной фичи в MCP).
    pub fn evaluate_detailed(&self) -> (EvalReport, Option<CadError>) {
        self.build_report()
    }

    /// Внутренний построитель: возвращает отчёт и первичную ошибку в виде
    /// [`CadError`], чтобы [`Part::evaluate`] сохранял её вариант
    /// (`InvalidParameter`/`BooleanFailed`/`SketchUnsatisfied`).
    fn build_report(&self) -> (EvalReport, Option<CadError>) {
        let started = Instant::now();
        let result = self.build_report_inner();
        let elapsed = started.elapsed();
        EVAL_TIME_NS.with(|cell| {
            let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
            cell.set(cell.get().saturating_add(nanos));
        });
        result
    }

    /// Тело [`Part::build_report`] без замера времени.
    fn build_report_inner(&self) -> (EvalReport, Option<CadError>) {
        let n = self.features.len();
        let built = self.rollback.unwrap_or(n).min(n);

        let mut statuses: Vec<FeatureStatus> = vec![FeatureStatus::Ok; n];
        for status in statuses.iter_mut().skip(built) {
            *status = FeatureStatus::AfterRollback;
        }

        let mut solid: Option<Solid> = None;
        let mut last_applied: Option<usize> = None;
        let mut failed_at: Option<usize> = None;
        let mut error: Option<CadError> = None;

        for (i, feature) in self.features.iter().enumerate().take(built) {
            if failed_at.is_some() {
                statuses[i] = FeatureStatus::Blocked;
                continue;
            }
            if !feature.enabled {
                statuses[i] = FeatureStatus::Disabled;
                continue;
            }
            match apply_kind(solid.as_ref(), &self.features, i, self.base_dir.as_deref()) {
                Ok(next) => {
                    solid = Some(next);
                    last_applied = Some(i);
                }
                Err(err) => {
                    let message = format_error_at(i, feature, &err);
                    statuses[i] = FeatureStatus::Error { message };
                    failed_at = Some(i);
                    error = Some(err);
                }
            }
        }

        if let Some(failed) = failed_at {
            for status in statuses.iter_mut().take(built).skip(failed + 1) {
                *status = FeatureStatus::Blocked;
            }
        }

        (
            EvalReport {
                solid,
                statuses,
                failed_at,
                last_applied,
            },
            error,
        )
    }

    /// Проверяет метаданные, мигрирует v1 → v2 и нормализует `rollback`.
    fn validate_and_migrate(&mut self) -> Result<(), CadError> {
        if self.units != UNITS_MM {
            return Err(CadError::InvalidParameter(format!(
                "units: поддерживаются только миллиметры (\"{UNITS_MM}\"), получено \"{}\"",
                self.units
            )));
        }
        if self.features.is_empty() {
            return Err(CadError::InvalidParameter(
                "features: деталь должна содержать хотя бы одну фичу".to_string(),
            ));
        }

        if self.schema_version != SCHEMA_VERSION
            && self
                .features
                .iter()
                .any(|f| matches!(f.kind, FeatureKind::FaceSketchBoss(_)))
        {
            return Err(CadError::InvalidParameter(
                "эскиз на грани требует явных ID схемы 2".into(),
            ));
        }
        match self.schema_version {
            SCHEMA_VERSION_V1 => {
                for (index, feature) in self.features.iter_mut().enumerate() {
                    let id = (index + 1) as u32;
                    feature.id = if feature.id == 0 { id } else { feature.id };
                    feature.enabled = true;
                }
            }
            SCHEMA_VERSION => {
                // id уже заданы: проверить уникальность и ненулевость.
                let mut seen = std::collections::HashSet::new();
                for (index, feature) in self.features.iter().enumerate() {
                    if feature.id == 0 {
                        return Err(CadError::InvalidParameter(format!(
                            "features[{index}].id: в схеме v2 id обязателен и больше нуля"
                        )));
                    }
                    if !seen.insert(feature.id) {
                        return Err(CadError::InvalidParameter(format!(
                            "features[{index}].id: повторный id {}",
                            feature.id
                        )));
                    }
                }
            }
            other => {
                return Err(CadError::InvalidParameter(format!(
                    "schema_version: поддерживаются 1 и {SCHEMA_VERSION}, получено {other}"
                )));
            }
        }

        // next_feature_id поднимается до max(id) + 1, если в файле меньше.
        let max_id = self
            .features
            .iter()
            .map(|feature| feature.id)
            .max()
            .unwrap_or(0);
        let min_next = max_id.checked_add(1).ok_or_else(|| {
            CadError::InvalidParameter(
                "features: id фичи не может быть максимальным u32 (next_feature_id переполнен)"
                    .to_string(),
            )
        })?;
        if self.next_feature_id < min_next {
            self.next_feature_id = min_next;
        }

        // rollback в диапазоне 0..=len; Some(len) → None.
        if let Some(rollback) = self.rollback {
            if rollback > self.features.len() {
                return Err(CadError::InvalidParameter(format!(
                    "rollback: {rollback} больше длины истории ({})",
                    self.features.len()
                )));
            }
            if rollback == self.features.len() {
                self.rollback = None;
            }
        }

        // A saved relation has to be satisfied by the file as written,
        // even on disabled or rolled-back steps. Do not solve on read.
        for (index, feature) in self.features.iter().enumerate() {
            feature
                .kind
                .validate_saved_sketch_relations()
                .map_err(|error| {
                    CadError::InvalidParameter(format!("features[{index}]: {error}"))
                })?;
        }

        // Резьба: `standard` должен разбираться, а без него обязательны
        // `diameter` и `pitch` — ошибка ловится уже при чтении JSON.
        for (index, feature) in self.features.iter().enumerate() {
            if let FeatureKind::Thread {
                kind,
                standard,
                diameter,
                pitch,
                length,
                at,
                clearance,
                mode,
                ..
            } = &feature.kind
            {
                validate_thread(
                    *kind,
                    standard.as_deref(),
                    *diameter,
                    *pitch,
                    *length,
                    *at,
                    *clearance,
                    *mode,
                )
                .map_err(|err| match err {
                    CadError::InvalidParameter(message) => {
                        CadError::InvalidParameter(format!("features[{index}]: {message}"))
                    }
                    other => other,
                })?;
            }
        }

        // Файл всегда читаем как актуальную схему.
        self.schema_version = SCHEMA_VERSION;
        Ok(())
    }
}

/// Разрешает строки-выражения в JSON-описании фичи по таблице параметров.
///
/// Возвращает копию с подставленными числами; поля-строки, не являющиеся
/// числовыми (тип, режим, имя, плоскость), не трогаются.
///
/// # Errors
/// [`CadError::InvalidParameter`] с кодом `E03x` и путём до поля.
pub fn resolve_feature_value(
    value: &Value,
    parameters: &BTreeMap<String, ParamValue>,
    base_path: &str,
) -> Result<Value, CadError> {
    let env = expr::resolve_parameters(parameters)
        .map_err(|err| CadError::InvalidParameter(format!("parameters: {err}")))?;
    let mut resolved = value.clone();
    resolve_feature_value_in_place(&mut resolved, &env, base_path)?;
    Ok(resolved)
}

/// Рекурсивно подставляет числа вместо строк-выражений в известных числовых
/// полях фичи (`size`, `at`, `radius`, `height`, `distance`, `thickness`,
/// `angle_deg`, `dx/dy/dz`, `offset`, `depth`, профилях, скетче и селекторе
/// рёбер).
fn resolve_feature_value_in_place(
    feature: &mut Value,
    env: &BTreeMap<String, f64>,
    base: &str,
) -> Result<(), CadError> {
    let Some(obj) = feature.as_object_mut() else {
        return Ok(());
    };
    for key in ["size", "at", "center", "point", "normal", "start", "end"] {
        if let Some(value) = obj.get_mut(key) {
            resolve_numeric_array(value, env, &format!("{base}.{key}"))?;
        }
    }
    for key in [
        "radius",
        "height",
        "distance",
        "thickness",
        "angle_deg",
        "dx",
        "dy",
        "dz",
        "offset",
        "depth",
        "scale",
        "factor",
        "wire_radius",
        "pitch",
        "turns",
        "corner_radius",
        "diameter",
        "length",
        "clearance",
    ] {
        if let Some(value) = obj.get_mut(key)
            && !value.is_null()
        {
            resolve_scalar_expr(value, env, &format!("{base}.{key}"))?;
        }
    }
    if let Some(profile) = obj.get_mut("profile") {
        resolve_profile_in_place(profile, env, &format!("{base}.profile"))?;
    }
    if let Some(sections) = obj.get_mut("sections").and_then(Value::as_array_mut) {
        for (index, section) in sections.iter_mut().enumerate() {
            let Some(section_obj) = section.as_object_mut() else {
                continue;
            };
            let section_base = format!("{base}.sections[{index}]");
            if let Some(at) = section_obj.get_mut("at") {
                resolve_numeric_array(at, env, &format!("{section_base}.at"))?;
            }
            if let Some(profile) = section_obj.get_mut("profile") {
                resolve_profile_in_place(profile, env, &format!("{section_base}.profile"))?;
            }
        }
    }
    if let Some(path) = obj.get_mut("path") {
        resolve_path_in_place(path, env, &format!("{base}.path"))?;
    }
    if let Some(sketch) = obj.get_mut("sketch") {
        resolve_sketch_in_place(sketch, env, &format!("{base}.sketch"))?;
    }
    if let Some(edges) = obj.get_mut("edges") {
        resolve_edges_selector_in_place(edges, env, &format!("{base}.edges"))?;
    }
    Ok(())
}

fn resolve_path_in_place(
    path: &mut Value,
    env: &BTreeMap<String, f64>,
    base: &str,
) -> Result<(), CadError> {
    let Some(obj) = path.as_object_mut() else {
        return Ok(());
    };
    if let Some(points) = obj.get_mut("points") {
        resolve_points_in_place(points, env, &format!("{base}.points"))?;
    }
    if let Some(at) = obj.get_mut("at") {
        resolve_numeric_array(at, env, &format!("{base}.at"))?;
    }
    for key in ["radius", "pitch", "height", "corner_radius"] {
        if let Some(value) = obj.get_mut(key)
            && !value.is_null()
        {
            resolve_scalar_expr(value, env, &format!("{base}.{key}"))?;
        }
    }
    Ok(())
}

fn resolve_scalar_expr(
    value: &mut Value,
    env: &BTreeMap<String, f64>,
    path: &str,
) -> Result<(), CadError> {
    if let Value::String(text) = value {
        let number = expr::evaluate(text, env)
            .map_err(|err| CadError::InvalidParameter(format!("{path}: {err}")))?;
        let json_number = Number::from_f64(number).ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "{path}: значение выражения «{text}» не является конечным числом"
            ))
        })?;
        *value = Value::Number(json_number);
    }
    Ok(())
}

fn resolve_numeric_array(
    value: &mut Value,
    env: &BTreeMap<String, f64>,
    path: &str,
) -> Result<(), CadError> {
    if let Some(items) = value.as_array_mut() {
        for (index, item) in items.iter_mut().enumerate() {
            resolve_scalar_expr(item, env, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

fn resolve_points_in_place(
    value: &mut Value,
    env: &BTreeMap<String, f64>,
    path: &str,
) -> Result<(), CadError> {
    if let Some(points) = value.as_array_mut() {
        for (index, point) in points.iter_mut().enumerate() {
            if let Some(coords) = point.as_array_mut() {
                for (axis, coord) in coords.iter_mut().enumerate() {
                    resolve_scalar_expr(coord, env, &format!("{path}[{index}][{axis}]"))?;
                }
            }
        }
    }
    Ok(())
}

fn resolve_profile_in_place(
    profile: &mut Value,
    env: &BTreeMap<String, f64>,
    base: &str,
) -> Result<(), CadError> {
    let Some(obj) = profile.as_object_mut() else {
        return Ok(());
    };
    if obj.get("type").and_then(Value::as_str) == Some("sketch_v1") {
        if let Some(sketch) = obj.get_mut("sketch") {
            resolve_exact_sketch_in_place(sketch, env, &format!("{base}.sketch"))?;
        }
        return Ok(());
    }
    if let Some(radius) = obj.get_mut("radius") {
        resolve_scalar_expr(radius, env, &format!("{base}.radius"))?;
    }
    for key in ["points", "outer"] {
        if let Some(points) = obj.get_mut(key) {
            resolve_points_in_place(points, env, &format!("{base}.{key}"))?;
        }
    }
    if let Some(holes) = obj.get_mut("holes").and_then(Value::as_array_mut) {
        for (index, hole) in holes.iter_mut().enumerate() {
            let Some(hole_obj) = hole.as_object_mut() else {
                continue;
            };
            if let Some(radius) = hole_obj.get_mut("radius") {
                resolve_scalar_expr(radius, env, &format!("{base}.holes[{index}].radius"))?;
            }
            if let Some(center) = hole_obj.get_mut("center") {
                resolve_numeric_array(center, env, &format!("{base}.holes[{index}].center"))?;
            }
        }
    }
    Ok(())
}

fn resolve_exact_sketch_in_place(
    sketch: &mut Value,
    env: &BTreeMap<String, f64>,
    base: &str,
) -> Result<(), CadError> {
    let Some(obj) = sketch.as_object_mut() else {
        return Ok(());
    };
    // An arc radius owns at least one through-point coordinate. Reject a
    // competing numeric expression while the source still exposes it, not
    // after deserialization where a formula looks like a fixed number.
    let targets: std::collections::BTreeSet<_> = obj
        .get("relations")
        .and_then(|r| r.get("items"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r["type"] == "arc_radius")
        .filter_map(|r| r["arc"].as_u64())
        .collect();
    let driven_through: std::collections::BTreeSet<_> = if targets.is_empty() {
        Default::default()
    } else {
        obj.get("outer")
            .into_iter()
            .chain(
                obj.get("holes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten(),
            )
            .flat_map(|c| c["curves"].as_array().into_iter().flatten())
            .filter(|c| {
                c["type"] == "arc" && c["id"].as_u64().is_some_and(|id| targets.contains(&id))
            })
            .filter_map(|c| c["through"].as_u64())
            .collect()
    };
    let slot_anchors: std::collections::BTreeSet<_> = obj
        .get("relations")
        .and_then(|r| r.get("items"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r["type"] == "straight_slot")
        .flat_map(|r| r["slot"]["points"].as_array().into_iter().flatten())
        .filter_map(Value::as_u64)
        .collect();
    if let Some(points) = obj.get_mut("points").and_then(Value::as_array_mut) {
        for (i, point) in points.iter_mut().enumerate() {
            if point["id"]
                .as_u64()
                .is_some_and(|id| slot_anchors.contains(&id))
                && point["xy"]
                    .as_array()
                    .is_some_and(|xy| xy.iter().any(Value::is_string))
            {
                return Err(CadError::InvalidParameter(format!(
                    "{base}.points[{i}]: formula coordinates cannot own generated slot anchors"
                )));
            }
            if point["id"]
                .as_u64()
                .is_some_and(|id| driven_through.contains(&id))
                && point["xy"]
                    .as_array()
                    .is_some_and(|xy| xy.iter().any(Value::is_string))
            {
                return Err(CadError::InvalidParameter(format!(
                    "{base}.points[{i}]: formula coordinates cannot own the through point of a driving arc radius"
                )));
            }
            if let Some(xy) = point.get_mut("xy") {
                resolve_numeric_array(xy, env, &format!("{base}.points[{i}].xy"))?;
            }
        }
    }
    if let Some(plane) = obj.get_mut("plane") {
        for field in ["origin", "normal", "x_axis"] {
            if let Some(value) = plane.get_mut(field) {
                resolve_numeric_array(value, env, &format!("{base}.plane.{field}"))?;
            }
        }
    }
    let resolve_contour = |contour: &mut Value, path: &str| -> Result<(), CadError> {
        if let Some(curves) = contour.get_mut("curves").and_then(Value::as_array_mut) {
            for (i, curve) in curves.iter_mut().enumerate() {
                if let Some(radius) = curve.get_mut("radius") {
                    resolve_scalar_expr(radius, env, &format!("{path}.curves[{i}].radius"))?;
                }
            }
        }
        Ok(())
    };
    if let Some(outer) = obj.get_mut("outer") {
        resolve_contour(outer, &format!("{base}.outer"))?;
    }
    if let Some(holes) = obj.get_mut("holes").and_then(Value::as_array_mut) {
        for (i, hole) in holes.iter_mut().enumerate() {
            resolve_contour(hole, &format!("{base}.holes[{i}]"))?;
        }
    }
    Ok(())
}

fn resolve_sketch_in_place(
    sketch: &mut Value,
    env: &BTreeMap<String, f64>,
    base: &str,
) -> Result<(), CadError> {
    let Some(obj) = sketch.as_object_mut() else {
        return Ok(());
    };
    if let Some(points) = obj.get_mut("points") {
        resolve_points_in_place(points, env, &format!("{base}.points"))?;
    }
    if let Some(constraints) = obj.get_mut("constraints").and_then(Value::as_array_mut) {
        for (index, constraint) in constraints.iter_mut().enumerate() {
            if let Some(constraint_obj) = constraint.as_object_mut()
                && let Some(distance) = constraint_obj.get_mut("d")
            {
                resolve_scalar_expr(distance, env, &format!("{base}.constraints[{index}].d"))?;
            }
        }
    }
    Ok(())
}

fn resolve_edges_selector_in_place(
    selector: &mut Value,
    env: &BTreeMap<String, f64>,
    base: &str,
) -> Result<(), CadError> {
    let Some(obj) = selector.as_object_mut() else {
        return Ok(());
    };
    if let Some(at) = obj.get_mut("at") {
        resolve_numeric_array(at, env, &format!("{base}.at"))?;
    }
    if let Some(tol) = obj.get_mut("tol") {
        resolve_scalar_expr(tol, env, &format!("{base}.tol"))?;
    }
    if let Some(dir) = obj.get_mut("dir") {
        resolve_numeric_array(dir, env, &format!("{base}.dir"))?;
    }
    Ok(())
}

/// Переносит строки-выражения из исходного JSON фичи в сериализованную фичу
/// (поверх разрешённых чисел).
fn overlay_expressions(target: &mut Value, source: &Value) {
    if matches!((&*target, source), (Value::Number(_), Value::String(_))) {
        *target = source.clone();
        return;
    }
    match (target, source) {
        (Value::Array(target_items), Value::Array(source_items)) => {
            for (target_item, source_item) in target_items.iter_mut().zip(source_items) {
                overlay_expressions(target_item, source_item);
            }
        }
        (Value::Object(target_map), Value::Object(source_map)) => {
            for (key, source_value) in source_map {
                if let Some(target_value) = target_map.get_mut(key) {
                    overlay_expressions(target_value, source_value);
                }
            }
        }
        _ => {}
    }
}

/// Форматирует сообщение об ошибке фичи в каноническом виде
/// `features[i] (id=…, «имя», тип): причина`.
fn format_error_at(position: usize, feature: &Feature, err: &CadError) -> String {
    let name = feature
        .name
        .clone()
        .unwrap_or_else(|| feature.kind.type_name().to_string());
    format!(
        "features[{position}] (id={}, «{}», {}): {err}",
        feature.id,
        name,
        feature.kind.type_name()
    )
}

/// Применяет одну фичу по индексу `index` к накопленному телу (или строит
/// первое тело). `features` нужен фичам `linear_pattern`/`mirror`, которые
/// ссылаются на предыдущую фичу по индексу `of`.
///
/// Если `solid` пуст и фича — примитив не режима `add` или операция над
/// телом, возвращается `InvalidParameter` (деталь не из чего строить).
pub(crate) fn apply_kind(
    solid: Option<&Solid>,
    features: &[Feature],
    index: usize,
    base_dir: Option<&Path>,
) -> Result<Solid, CadError> {
    let kind = &features[index].kind;
    match kind {
        FeatureKind::ThroughAllCut(cut) => cut.apply(solid_as_body(solid)?),
        FeatureKind::FaceSketchBoss(boss) => boss.apply(solid, &features[..index]),
        FeatureKind::FilletAll { radius } => {
            fillet::fillet_all_edges(solid_as_body(solid)?, *radius)
        }
        FeatureKind::ChamferAll { distance } => {
            fillet::chamfer_all_edges(solid_as_body(solid)?, *distance)
        }
        FeatureKind::Shell {
            thickness,
            open_top,
        } => shell::shell_solid(solid_as_body(solid)?, *thickness, *open_top),
        FeatureKind::FilletEdges { radius, edges } => {
            fillet::fillet_selected_edges(solid_as_body(solid)?, *radius, edges)
        }
        FeatureKind::ChamferEdges { distance, edges } => {
            fillet::chamfer_selected_edges(solid_as_body(solid)?, *distance, edges)
        }
        FeatureKind::LinearPattern { .. } => apply_pattern(solid, features, index, base_dir),
        FeatureKind::CircularPattern { .. } => apply_circular(solid, features, index, base_dir),
        FeatureKind::Mirror { .. } => apply_mirror(solid, features, index, base_dir),
        FeatureKind::Scale { factor, center } => {
            apply_scale(solid_as_body(solid)?, *factor, *center)
        }
        FeatureKind::Split {
            point,
            normal,
            keep,
        } => apply_split(solid_as_body(solid)?, *point, *normal, *keep),
        FeatureKind::Offset { distance } => apply_offset(solid_as_body(solid)?, *distance),
        FeatureKind::Hole {
            radius,
            depth,
            at,
            mode,
        } => {
            let tool = build_hole(*radius, *depth, *at, solid)?;
            apply_tool(solid, *mode, tool)
        }
        FeatureKind::Thread { .. } => apply_thread(solid, &features[index].kind, base_dir),
        FeatureKind::Text { .. } => apply_text(solid, &features[index].kind),
        _ => {
            let (mode, tool) = build_feature(kind, base_dir)?;
            apply_tool(solid, mode, tool)
        }
    }
}

/// Применяет готовый инструмент к телу в режиме `mode` (или делает его первым
/// телом детали).
fn apply_tool(solid: Option<&Solid>, mode: Mode, tool: Solid) -> Result<Solid, CadError> {
    match solid {
        None => {
            if mode != Mode::Add {
                return Err(CadError::InvalidParameter(format!(
                    "первая фича должна быть режима add (сейчас {}), иначе деталь не из чего строить",
                    mode_name(mode)
                )));
            }
            Ok(tool)
        }
        Some(body) => combine(body, mode, &tool),
    }
}

/// Применяет инструмент к телу булевой операцией по режиму.
fn combine(body: &Solid, mode: Mode, tool: &Solid) -> Result<Solid, CadError> {
    match mode {
        Mode::Add => boolean::union(body, tool, BOOLEAN_TOL),
        Mode::Cut => boolean::difference(body, tool, BOOLEAN_TOL),
        Mode::Intersect => boolean::intersection(body, tool, BOOLEAN_TOL),
    }
}

impl ThroughAll {
    fn apply(&self, stock: &Solid) -> Result<Solid, CadError> {
        // Use the same right-handed frame and placement as build_extrude.
        let (normal, _, plane_origin) = extrusion_frame(&self.profile, self.on_plane.as_deref())?;
        let at = kernel::point(self.at)?;
        let origin = plane_origin + at;
        let [min, max] = stock.bounding_box();
        // As for the exact sketch editor, bound world coordinates before
        // projection. Large cancellations (e.g. a plane at 1e100) must be
        // rejected rather than moving the tool silently to an unrelated point.
        if [at, origin, min, max]
            .into_iter()
            .any(|p| !p.is_finite() || p.abs().max_element() > crate::exact_sketch::MAX_COORD_MM)
        {
            return Err(CadError::InvalidParameter(
                "Сквозь всё: координаты вне поддерживаемого диапазона ±1 000 000 мм.".into(),
            ));
        }
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        // Project all eight corners, not just min/max: mixed signs occur on tilted planes.
        for x in [min.x, max.x] {
            for y in [min.y, max.y] {
                for z in [min.z, max.z] {
                    let projection = (DVec3::new(x, y, z) - origin).dot(normal);
                    lo = lo.min(projection);
                    hi = hi.max(projection);
                }
            }
        }
        if !lo.is_finite() || !hi.is_finite() || lo > hi {
            return Err(CadError::InvalidParameter(
                "through_all_cut: invalid stock bounds".into(),
            ));
        }
        // The clearance belongs only to the far/outside end(s); a one-sided
        // operation must never cut material on the other side of the plane.
        let pad = 1.0_f64.max((hi - lo) * 1e-8);
        let (start, end) = match self.direction {
            CutDirection::Forward => ((lo - pad).max(0.), hi + pad),
            CutDirection::Reverse => (lo - pad, (hi + pad).min(0.)),
            CutDirection::Both => (lo - pad, hi + pad),
        };
        let missed = || {
            CadError::InvalidParameter(
                "Сквозь всё: вырез не снимает материал. Проверьте профиль и направление.".into(),
            )
        };
        if end <= start {
            return Err(missed());
        }
        let tool = build_extrude(
            &self.profile,
            end - start,
            false,
            self.on_plane.as_deref(),
            (at + normal * start).to_array(),
        )?;
        let result = combine(stock, Mode::Cut, &tool)?;
        let (before, after) = (stock.volume(), result.volume());
        if !before.is_finite()
            || !after.is_finite()
            || after <= 0.
            || before - after <= 1e-8_f64.max(before.abs() * 1e-12)
        {
            return Err(missed());
        }
        Ok(result)
    }
}

/// Строит инструмент-отверстие по оси `Z` (цилиндр, направленный вниз).
///
/// Для глухого отверстия (`depth = Some(d)`) цилиндр идёт от `at[2]` до
/// `at[2] - d`; для сквозного (`None`) охватывает габарит тела по `Z` с
/// запасом 1 мм сверху и снизу.
fn build_hole(
    radius: f64,
    depth: Option<f64>,
    at: [f64; 3],
    body: Option<&Solid>,
) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    kernel::point(at)?;
    let (z0, height) = match depth {
        Some(depth) => {
            let depth = positive("depth", depth)?;
            (at[2] - depth, depth)
        }
        None => {
            let solid = body.ok_or_else(|| {
                CadError::InvalidParameter(
                    "hole: сквозное отверстие (depth = null) требует уже построенного тела \
                     для определения высоты"
                        .to_string(),
                )
            })?;
            let [min, max] = solid.bounding_box();
            let margin = 1.0;
            let z0 = min.z - margin;
            (z0, (max.z + margin) - z0)
        }
    };
    Ok(Solid::cylinder(radius, DVec3::Z * height).translate(DVec3::new(at[0], at[1], z0)))
}

/// Проверяет, что фича `of` — предыдущая и даёт инструмент (примитив или
/// отверстие), пригодный для паттерна/зеркала.
fn referenced_feature<'a>(
    features: &'a [Feature],
    index: usize,
    of: usize,
    feature_name: &str,
) -> Result<(&'a FeatureKind, Mode), CadError> {
    if of >= index {
        return Err(CadError::InvalidParameter(format!(
            "features[{index}].{feature_name}.of: индекс {of} должен указывать на предыдущую \
             фичу (0 <= of < {index})"
        )));
    }
    let referenced = &features[of].kind;
    let mode = referenced.mode().ok_or_else(|| {
        CadError::InvalidParameter(format!(
            "features[{index}].{feature_name}.of: фича #{of} ({}) — операция над телом, её нельзя \
             повторять; постройте паттерн/зеркало до неё",
            referenced.type_name()
        ))
    })?;
    Ok((referenced, mode))
}

/// Строит инструмент для фичи `kind`, которая может дать инструмент (в том
/// числе сквозное отверстие — ему нужно тело для габарита).
fn build_tool(
    kind: &FeatureKind,
    body: Option<&Solid>,
    base_dir: Option<&Path>,
) -> Result<Solid, CadError> {
    match kind {
        FeatureKind::Hole {
            radius, depth, at, ..
        } => build_hole(*radius, *depth, *at, body),
        _ => Ok(build_feature(kind, base_dir)?.1),
    }
}

/// Линейный массив: копии инструмента `of` со сдвигом `k * (dx, dy, dz)`.
fn apply_pattern(
    solid: Option<&Solid>,
    features: &[Feature],
    index: usize,
    base_dir: Option<&Path>,
) -> Result<Solid, CadError> {
    let body = solid_as_body(solid)?;
    let FeatureKind::LinearPattern {
        of,
        dx,
        dy,
        dz,
        count,
    } = &features[index].kind
    else {
        unreachable!("apply_pattern called for non-pattern feature");
    };
    let (referenced, mode) = referenced_feature(features, index, *of, "linear_pattern")?;
    if *count == 0 {
        return Err(CadError::InvalidParameter(
            "count: ожидается не меньше 1".to_string(),
        ));
    }
    if *count > MAX_PATTERN_COUNT {
        return Err(CadError::InvalidParameter(format!(
            "count: допустимо 1..={MAX_PATTERN_COUNT}, получено {count}"
        )));
    }
    if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() {
        return Err(CadError::InvalidParameter(
            "dx/dy/dz: ожидаются конечные числа".to_string(),
        ));
    }
    let step = DVec3::new(*dx, *dy, *dz);
    let mut current = body.clone();
    for k in 1..*count {
        let tool = build_tool(referenced, Some(&current), base_dir)?;
        let tool = tool.translate(step * k as f64);
        current = combine(&current, mode, &tool)?;
    }
    Ok(current)
}

/// Круговой массив: копии инструмента `of` поворотом вокруг оси `axis`
/// через центр `at` на `k * шаг`.
fn apply_circular(
    solid: Option<&Solid>,
    features: &[Feature],
    index: usize,
    base_dir: Option<&Path>,
) -> Result<Solid, CadError> {
    let body = solid_as_body(solid)?;
    let FeatureKind::CircularPattern {
        of,
        count,
        axis,
        at,
        angle_deg,
    } = &features[index].kind
    else {
        unreachable!("apply_circular called for non-circular feature");
    };
    let (referenced, mode) = referenced_feature(features, index, *of, "circular_pattern")?;
    if *count < 2 {
        return Err(CadError::InvalidParameter(
            "count: ожидается не меньше 2".to_string(),
        ));
    }
    if *count > MAX_PATTERN_COUNT {
        return Err(CadError::InvalidParameter(format!(
            "count: допустимо 2..={MAX_PATTERN_COUNT}, получено {count}"
        )));
    }
    if !angle_deg.is_finite() || *angle_deg <= 0.0 || *angle_deg > 360.0 {
        return Err(CadError::InvalidParameter(format!(
            "angle_deg: ожидается число в (0, 360], получено {angle_deg}"
        )));
    }
    finite_point("at", *at)?;
    let origin = kernel::point(*at)?;
    let direction = axis.vector();
    // При 360° — равномерно по кругу (шаг = 360 / count); при меньшем полном
    // угле — последняя копия на полном угле (шаг = angle_deg / (count - 1)).
    let step_deg = if (*angle_deg - 360.0).abs() < 1.0e-9 {
        *angle_deg / *count as f64
    } else {
        *angle_deg / (*count - 1) as f64
    };
    let mut current = body.clone();
    for k in 1..*count {
        let tool = build_tool(referenced, Some(&current), base_dir)?;
        let tool = tool.rotate(origin, direction, (step_deg * k as f64).to_radians());
        current = combine(&current, mode, &tool)?;
    }
    Ok(current)
}

/// Зеркальная копия инструмента `of` относительно плоскости.
fn apply_mirror(
    solid: Option<&Solid>,
    features: &[Feature],
    index: usize,
    base_dir: Option<&Path>,
) -> Result<Solid, CadError> {
    let body = solid_as_body(solid)?;
    let FeatureKind::Mirror { of, plane, offset } = &features[index].kind else {
        unreachable!("apply_mirror called for non-mirror feature");
    };
    let (referenced, mode) = referenced_feature(features, index, *of, "mirror")?;
    if !offset.is_finite() {
        return Err(CadError::InvalidParameter(format!(
            "offset: ожидается конечное число, получено {offset}"
        )));
    }
    let (origin, normal) = match plane.trim().to_ascii_lowercase().as_str() {
        "yz" => (DVec3::new(*offset, 0.0, 0.0), DVec3::X),
        "xz" => (DVec3::new(0.0, *offset, 0.0), DVec3::Y),
        "xy" => (DVec3::new(0.0, 0.0, *offset), DVec3::Z),
        other => {
            return Err(CadError::InvalidParameter(format!(
                "plane: ожидается \"yz\", \"xz\" или \"xy\", получено «{other}»"
            )));
        }
    };
    let tool = build_tool(referenced, Some(body), base_dir)?;
    let mirrored = tool.mirror(origin, normal);
    combine(body, mode, &mirrored)
}

/// Тело для операции над телом; если его ещё нет — понятная ошибка.
fn solid_as_body(solid: Option<&Solid>) -> Result<&Solid, CadError> {
    solid.ok_or_else(|| {
        CadError::InvalidParameter(
            "операция над телом (fillet_all, chamfer_all, shell, fillet_edges, \
             chamfer_edges, linear_pattern, circular_pattern, mirror, scale, split, offset) применяется \
             к уже построенному телу и не может быть первой фичей"
                .to_string(),
        )
    })
}

// ==================== Scale, Split, Offset ====================

/// Структурная валидация [`FeatureKind::Scale`].
fn validate_scale(factor: f64, center: Option<[f64; 3]>) -> Result<(), CadError> {
    positive("factor", factor)?;
    if let Some(center) = center {
        finite_point("center", center)?;
    }
    Ok(())
}

/// Равномерно масштабирует тело; `center = None` — центр габарита.
fn apply_scale(body: &Solid, factor: f64, center: Option<[f64; 3]>) -> Result<Solid, CadError> {
    validate_scale(factor, center)?;
    let center = match center {
        Some(center) => kernel::point(center)?,
        None => {
            let [min, max] = body.bounding_box();
            (min + max) * 0.5
        }
    };
    Ok(body.scale(center, factor))
}

/// Структурная валидация [`FeatureKind::Split`].
fn validate_split(point: [f64; 3], normal: [f64; 3]) -> Result<(), CadError> {
    finite_point("point", point)?;
    finite_point("normal", normal)?;
    let magnitude = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if magnitude <= 1.0e-12 {
        return Err(CadError::InvalidParameter(
            "normal: вектор нормали плоскости не должен быть нулевым".to_string(),
        ));
    }
    Ok(())
}

/// Оставляет часть тела по одну сторону плоскости `(point, normal)`.
///
/// Плоскость должна разрезать габарит тела на две непустые части: если она
/// проходит мимо или касается грани, возвращается [`CadError::InvalidParameter`].
fn apply_split(
    body: &Solid,
    point: [f64; 3],
    normal: [f64; 3],
    keep: SplitKeep,
) -> Result<Solid, CadError> {
    validate_split(point, normal)?;
    let origin = kernel::point(point)?;
    let normal = DVec3::new(normal[0], normal[1], normal[2]).normalize();

    // Расстояния до плоскости в углах габарита: плоскость пересекает тело,
    // только если углы есть строго по обе стороны (касание грани — вырожденный
    // случай и отклоняется).
    let [min, max] = body.bounding_box();
    let mut min_dist = f64::INFINITY;
    let mut max_dist = f64::NEG_INFINITY;
    for corner in 0..8 {
        let point = DVec3::new(
            if corner & 1 == 0 { min.x } else { max.x },
            if corner & 2 == 0 { min.y } else { max.y },
            if corner & 4 == 0 { min.z } else { max.z },
        );
        let dist = (point - origin).dot(normal);
        min_dist = min_dist.min(dist);
        max_dist = max_dist.max(dist);
    }
    let tolerance = ((max - min).length() * 1.0e-6).max(1.0e-6);
    if min_dist >= -tolerance || max_dist <= tolerance {
        return Err(CadError::InvalidParameter(
            "split: плоскость не разрезает тело на две части (мимо тела или касается грани)"
                .to_string(),
        ));
    }

    let half = Solid::half_space(origin, normal);
    match keep {
        SplitKeep::Positive => boolean::intersection(body, &half, BOOLEAN_TOL),
        SplitKeep::Negative => boolean::difference(body, &half, BOOLEAN_TOL),
    }
}

/// Структурная валидация [`FeatureKind::Offset`].
fn validate_offset(distance: f64) -> Result<(), CadError> {
    if !distance.is_finite() || distance == 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "distance: ожидается ненулевое конечное смещение, получено {distance}"
        )));
    }
    Ok(())
}

/// Смещает все грани тела наружу (`distance > 0`) или внутрь (`distance < 0`).
fn apply_offset(body: &Solid, distance: f64) -> Result<Solid, CadError> {
    validate_offset(distance)?;
    body.offset(distance, body.iter_face())
        .map_err(|_| CadError::BooleanFailed)
}

/// Локальная проверка параметров фичи до записи в историю (add/edit).
///
/// Для примитивов строит инструмент (это проверяет radius/height/размеры/
/// профиль), для операций над телом проверяет только положительность
/// радиуса/толщины и корректность селектора (сама операция требует тела и
/// проверяется при построении). Ссылка `of` у паттерна/зеркала проверяется
/// при построении, где известен индекс фичи.
///
/// # Errors
/// [`CadError::InvalidParameter`] — параметры фичи некорректны.
pub fn validate_kind(kind: &FeatureKind) -> Result<(), CadError> {
    match kind {
        FeatureKind::FaceSketchBoss(boss) => boss.validate_local(),
        FeatureKind::ThroughAllCut(cut) => {
            build_extrude(&cut.profile, 1., false, cut.on_plane.as_deref(), cut.at)?;
            Ok(())
        }
        FeatureKind::FilletAll { radius } => {
            positive("radius", *radius)?;
            Ok(())
        }
        FeatureKind::ChamferAll { distance } => {
            positive("distance", *distance)?;
            Ok(())
        }
        FeatureKind::Hole {
            radius, depth, at, ..
        } => {
            positive("radius", *radius)?;
            if let Some(depth) = depth {
                positive("depth", *depth)?;
            }
            kernel::point(*at)?;
            Ok(())
        }
        FeatureKind::Shell { thickness, .. } => {
            positive("thickness", *thickness)?;
            Ok(())
        }
        FeatureKind::Scale { factor, center } => validate_scale(*factor, *center),
        FeatureKind::Split { point, normal, .. } => validate_split(*point, *normal),
        FeatureKind::Offset { distance } => validate_offset(*distance),
        FeatureKind::Text {
            text,
            height,
            depth,
            at,
            mode,
        } => {
            if *mode == Mode::Intersect {
                return Err(CadError::InvalidParameter(
                    "text: режим intersect не поддерживается (используйте add или cut)".to_string(),
                ));
            }
            let _ = text_layout(text, *height, *depth, *at, 0.0)?;
            Ok(())
        }
        FeatureKind::Rib {
            start,
            end,
            thickness,
            height,
            ..
        } => validate_rib(*start, *end, *thickness, *height),
        FeatureKind::FilletEdges { radius, edges } => {
            positive("radius", *radius)?;
            validate_edge_selector(edges)
        }
        FeatureKind::ChamferEdges { distance, edges } => {
            positive("distance", *distance)?;
            validate_edge_selector(edges)
        }
        FeatureKind::LinearPattern {
            dx, dy, dz, count, ..
        } => {
            for (name, value) in [("dx", dx), ("dy", dy), ("dz", dz)] {
                if !value.is_finite() {
                    return Err(CadError::InvalidParameter(format!(
                        "{name}: ожидается конечное число, получено {value}"
                    )));
                }
            }
            if *count == 0 {
                return Err(CadError::InvalidParameter(
                    "count: ожидается не меньше 1".to_string(),
                ));
            }
            if *count > MAX_PATTERN_COUNT {
                return Err(CadError::InvalidParameter(format!(
                    "count: допустимо 1..={MAX_PATTERN_COUNT}, получено {count}"
                )));
            }
            Ok(())
        }
        FeatureKind::CircularPattern {
            count,
            at,
            angle_deg,
            ..
        } => {
            if *count < 2 {
                return Err(CadError::InvalidParameter(
                    "count: ожидается не меньше 2".to_string(),
                ));
            }
            if *count > MAX_PATTERN_COUNT {
                return Err(CadError::InvalidParameter(format!(
                    "count: допустимо 2..={MAX_PATTERN_COUNT}, получено {count}"
                )));
            }
            finite_point("at", *at)?;
            if !angle_deg.is_finite() || *angle_deg <= 0.0 || *angle_deg > 360.0 {
                return Err(CadError::InvalidParameter(format!(
                    "angle_deg: ожидается число в (0, 360], получено {angle_deg}"
                )));
            }
            Ok(())
        }
        FeatureKind::Mirror { plane, offset, .. } => {
            if !matches!(
                plane.trim().to_ascii_lowercase().as_str(),
                "xy" | "xz" | "yz"
            ) {
                return Err(CadError::InvalidParameter(format!(
                    "plane: ожидается \"yz\", \"xz\" или \"xy\", получено «{plane}»"
                )));
            }
            if !offset.is_finite() {
                return Err(CadError::InvalidParameter(format!(
                    "offset: ожидается конечное число, получено {offset}"
                )));
            }
            Ok(())
        }
        FeatureKind::Revolve { .. } => {
            let _ = build_feature(kind, None)?;
            Ok(())
        }
        FeatureKind::Loft { sections, .. } => validate_loft(sections),
        FeatureKind::Sweep {
            profile,
            path,
            frame,
            ..
        } => validate_sweep(profile, path, frame.as_ref()),
        FeatureKind::Coil {
            radius,
            wire_radius,
            pitch,
            turns,
            at,
            ..
        } => validate_coil(*radius, *wire_radius, *pitch, *turns, *at),
        FeatureKind::Thread {
            kind,
            standard,
            diameter,
            pitch,
            length,
            at,
            clearance,
            mode,
            ..
        } => validate_thread(
            *kind,
            standard.as_deref(),
            *diameter,
            *pitch,
            *length,
            *at,
            *clearance,
            *mode,
        )
        .map(|_| ()),
        FeatureKind::Step {
            path, at, scale, ..
        } => {
            if path.trim().is_empty() {
                return Err(CadError::InvalidParameter(
                    "path: путь к STEP не должен быть пустым".to_string(),
                ));
            }
            kernel::point(*at)?;
            if let Some(scale) = scale
                && (!scale.is_finite() || *scale <= 0.0)
            {
                return Err(CadError::InvalidParameter(format!(
                    "scale: ожидается положительное конечное число, получено {scale}"
                )));
            }
            Ok(())
        }
        _ => {
            let _ = build_feature(kind, None)?;
            Ok(())
        }
    }
}

/// Проверяет структуру селектора рёбер (резолв против тела — при построении).
fn validate_edge_selector(selector: &EdgeSelector) -> Result<(), CadError> {
    match selector {
        EdgeSelector::Indices { indices } => {
            if indices.is_empty() {
                return Err(CadError::InvalidParameter(
                    "edges.indices: список индексов рёбер не должен быть пустым".to_string(),
                ));
            }
            Ok(())
        }
        EdgeSelector::At { at, tol } => {
            for (axis, value) in ["x", "y", "z"].iter().zip(at.iter()) {
                if !value.is_finite() {
                    return Err(CadError::InvalidParameter(format!(
                        "edges.at.{axis}: координата должна быть конечным числом, получено {value}"
                    )));
                }
            }
            positive("edges.tol", *tol)?;
            Ok(())
        }
        EdgeSelector::Dir { dir, tol } => {
            let magnitude = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
            if dir.iter().any(|value| !value.is_finite()) || magnitude <= 1.0e-12 {
                return Err(CadError::InvalidParameter(
                    "edges.dir: ожидается ненулевой конечный вектор направления".to_string(),
                ));
            }
            positive("edges.tol", *tol)?;
            Ok(())
        }
    }
}

/// Проверяет, что значение — положительное конечное число.
fn positive(name: &str, value: f64) -> Result<f64, CadError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "{name}: ожидается положительное конечное число, получено {value}"
        )));
    }
    Ok(value)
}

/// Проверяет, что профиль — один замкнутый контур (`circle`/`polygon`),
/// пригодный для loft/sweep.
fn validate_single_contour_profile(
    profile: &Profile,
    name: &str,
    feature: &str,
) -> Result<(), CadError> {
    match profile {
        Profile::Circle { radius } => {
            positive(&format!("{name}.radius"), *radius)?;
            Ok(())
        }
        Profile::Polygon { points } => validate_polygon(&format!("{name}.points"), points),
        Profile::Plate { .. } => Err(CadError::InvalidParameter(format!(
            "{feature}: profile plate (внешний контур с отверстиями) не поддержан — нужен \
             один замкнутый контур (circle или polygon)"
        ))),
        Profile::SketchV1 { .. } => Err(CadError::InvalidParameter(format!(
            "{name}: {feature} does not yet support sketch_v1; use extrude"
        ))),
    }
}

/// Проверяет координаты точки на конечность.
fn finite_point(name: &str, point: [f64; 3]) -> Result<(), CadError> {
    for (axis, value) in ["x", "y", "z"].iter().zip(point.iter()) {
        if !value.is_finite() {
            return Err(CadError::InvalidParameter(format!(
                "{name}.{axis}: координата должна быть конечным числом, получено {value}"
            )));
        }
    }
    Ok(())
}

// ==================== Loft ====================

/// Структурная валидация [`FeatureKind::Loft`].
fn validate_loft(sections: &[LoftSection]) -> Result<(), CadError> {
    if sections.len() < 2 {
        return Err(CadError::InvalidParameter(format!(
            "sections: для loft нужно не меньше 2 сечений, получено {}",
            sections.len()
        )));
    }
    let mut polygon_count: Option<(usize, usize)> = None;
    for (index, section) in sections.iter().enumerate() {
        finite_point(&format!("sections[{index}].at"), section.at)?;
        validate_single_contour_profile(
            &section.profile,
            &format!("sections[{index}].profile"),
            "loft",
        )?;
        if let Profile::Polygon { points } = &section.profile {
            match polygon_count {
                Some((first, count)) if count != points.len() => {
                    return Err(CadError::InvalidParameter(format!(
                        "sections[{index}].profile.points: у polygon-секций должно быть \
                         одинаковое число точек (в sections[{first}] их {count}, здесь {})",
                        points.len()
                    )));
                }
                None => polygon_count = Some((index, points.len())),
                _ => {}
            }
        }
    }
    Ok(())
}

/// Циклический сдвиг вершин `current`, минимизирующий сумму квадратов
/// расстояний до `prev` (анти-twist loft по полигональным секциям).
fn best_cyclic_shift(prev: &[[f64; 2]], current: &[[f64; 2]]) -> usize {
    let n = prev.len();
    if n == 0 || n != current.len() {
        return 0;
    }
    let mut best_shift = 0;
    let mut best_cost = f64::INFINITY;
    for shift in 0..n {
        let mut cost = 0.0;
        for i in 0..n {
            let a = prev[i];
            let b = current[(i + shift) % n];
            let dx = a[0] - b[0];
            let dy = a[1] - b[1];
            cost += dx * dx + dy * dy;
        }
        if cost < best_cost - 1e-12 {
            best_cost = cost;
            best_shift = shift;
        }
    }
    best_shift
}

/// Строит тело по сечениям [`FeatureKind::Loft`].
fn build_loft(sections: &[LoftSection], ruled: bool) -> Result<Solid, CadError> {
    validate_loft(sections)?;
    let mut built: Vec<Vec<Edge>> = Vec::with_capacity(sections.len());
    let mut previous_polygon: Option<Vec<[f64; 2]>> = None;
    for section in sections {
        let z = section.at[2];
        match &section.profile {
            Profile::Circle { radius } => {
                let radius = positive("sections[].profile.radius", *radius)?;
                let circle = Edge::circle(radius, DVec3::Z).map_err(|_| CadError::BooleanFailed)?;
                built.push(vec![circle.translate(DVec3::new(0.0, 0.0, z))]);
                previous_polygon = None;
            }
            Profile::Polygon { points } => {
                let mut shifted = points.clone();
                if let Some(previous) = &previous_polygon {
                    let shift = best_cyclic_shift(previous, &shifted);
                    if shift != 0 {
                        shifted.rotate_left(shift);
                    }
                }
                let edges = raw_polygon_edges(&shifted, z)?;
                built.push(edges);
                previous_polygon = Some(shifted);
            }
            Profile::Plate { .. } | Profile::SketchV1 { .. } => {
                unreachable!("unsupported profile rejected by validate_loft")
            }
        }
    }
    Solid::loft(built.iter().map(Vec::as_slice), ruled).map_err(|_| CadError::BooleanFailed)
}

// ==================== Sweep ====================

/// Проверяет траекторию [`PathSpec`].
fn validate_path(path: &PathSpec) -> Result<(), CadError> {
    match path {
        PathSpec::Polyline {
            points,
            corner_radius,
        } => {
            if points.len() < 2 {
                return Err(CadError::InvalidParameter(format!(
                    "path.points: для polyline нужно не меньше 2 точек, получено {}",
                    points.len()
                )));
            }
            for (index, point) in points.iter().enumerate() {
                finite_point(&format!("path.points[{index}]"), *point)?;
            }
            for (index, pair) in points.windows(2).enumerate() {
                let dx = pair[1][0] - pair[0][0];
                let dy = pair[1][1] - pair[0][1];
                let dz = pair[1][2] - pair[0][2];
                if (dx * dx + dy * dy + dz * dz).sqrt() <= 1e-12 {
                    return Err(CadError::InvalidParameter(format!(
                        "path.points: звено {index} имеет нулевую длину (точки {index} и {})",
                        index + 1
                    )));
                }
            }
            if let Some(radius) = corner_radius
                && (!radius.is_finite() || *radius < 0.0)
            {
                return Err(CadError::InvalidParameter(format!(
                    "path.corner_radius: ожидается неотрицательное конечное число, получено {radius}"
                )));
            }
            // Резкий излом ломаной MakePipeShell строит с самопересечением
            // (неверный объём), поэтому без corner_radius допускаем только
            // прямую линию.
            if corner_radius.unwrap_or(0.0) == 0.0 {
                for (index, pair) in points.windows(2).enumerate() {
                    let next = points.get(index + 2);
                    let Some(next) = next else {
                        break;
                    };
                    let a = DVec3::from_array(pair[1]) - DVec3::from_array(pair[0]);
                    let b = DVec3::from_array(*next) - DVec3::from_array(pair[1]);
                    if let (Some(a), Some(b)) = (a.try_normalize(), b.try_normalize())
                        && a.cross(b).length() > 1e-9
                    {
                        return Err(CadError::InvalidParameter(format!(
                            "path.corner_radius: у polyline излом в точке {} — задайте \
                             corner_radius > 0 (резкие изломы не поддержаны)",
                            index + 1
                        )));
                    }
                }
            }
            Ok(())
        }
        PathSpec::Helix {
            radius,
            pitch,
            height,
            at,
            ..
        } => {
            positive("path.radius", *radius)?;
            positive("path.pitch", *pitch)?;
            positive("path.height", *height)?;
            finite_point("path.at", *at)?;
            Ok(())
        }
        PathSpec::Spline { points, closed } => {
            let min = if *closed { 3 } else { 2 };
            if points.len() < min {
                return Err(CadError::InvalidParameter(format!(
                    "path.points: для spline ({}) нужно не меньше {min} точек, получено {}",
                    if *closed { "closed" } else { "open" },
                    points.len()
                )));
            }
            for (index, point) in points.iter().enumerate() {
                finite_point(&format!("path.points[{index}]"), *point)?;
            }
            if *closed && points.first() == points.last() {
                return Err(CadError::InvalidParameter(
                    "path.points: у замкнутого spline первая и последняя точки не должны \
                     совпадать (замкнутость задаёт closed: true)"
                        .to_string(),
                ));
            }
            Ok(())
        }
    }
}

/// Проверяет ориентацию [`FrameSpec`].
fn validate_frame(frame: Option<&FrameSpec>) -> Result<(), CadError> {
    if let Some(FrameSpec::Up { axis }) = frame {
        if axis.iter().any(|value| !value.is_finite()) {
            return Err(CadError::InvalidParameter(
                "frame.axis: координаты должны быть конечными числами".to_string(),
            ));
        }
        let length = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        if length <= 1e-12 {
            return Err(CadError::InvalidParameter(
                "frame.axis: ожидается ненулевой вектор направления".to_string(),
            ));
        }
    }
    Ok(())
}

/// Структурная валидация [`FeatureKind::Sweep`].
fn validate_sweep(
    profile: &Profile,
    path: &PathSpec,
    frame: Option<&FrameSpec>,
) -> Result<(), CadError> {
    validate_single_contour_profile(profile, "profile", "sweep")?;
    validate_path(path)?;
    validate_frame(frame)
}

/// Результат построения траектории sweep.
struct BuiltPath {
    edges: Vec<Edge>,
    /// Нормаль плоскости, если траектория плоская.
    plane_normal: Option<DVec3>,
    /// Ось helix-траектории (для авто-ориентации — `Up(axis)`).
    helix_axis: Option<DVec3>,
    /// Все точки лежат на одной прямой.
    straight: bool,
}

/// Определяет плоскость и прямолинейность по точкам траектории.
fn analyze_path_points(points: &[[f64; 3]]) -> (Option<DVec3>, bool) {
    let mut first_direction: Option<DVec3> = None;
    let mut normal: Option<DVec3> = None;
    for pair in points.windows(2) {
        let direction = DVec3::from_array(pair[1]) - DVec3::from_array(pair[0]);
        let Some(direction) = direction.try_normalize() else {
            continue;
        };
        match first_direction {
            None => first_direction = Some(direction),
            Some(first) => {
                let cross = first.cross(direction);
                if cross.length() > 1e-6 {
                    let candidate = cross.normalize();
                    match normal {
                        None => normal = Some(candidate),
                        Some(existing) => {
                            if existing.cross(candidate).length() > 1e-6
                                || existing.dot(candidate).abs() < 1.0 - 1e-6
                            {
                                // Не все направления лежат в одной плоскости.
                                return (None, false);
                            }
                        }
                    }
                }
            }
        }
    }
    match normal {
        Some(normal) => (Some(normal), false),
        None => (None, true),
    }
}

/// Скруглённый внутренний угол ломаной.
struct PolylineCorner {
    /// Точка касания на следующем ребре (от вершины к `p[i+1]`).
    start: DVec3,
    /// Точка касания на предыдущем ребре (от вершины к `p[i-1]`).
    end: DVec3,
    /// Середина дуги скругления.
    mid: DVec3,
}

/// Строит рёбра ломаной траектории, скругляя внутренние углы дугами радиуса
/// `corner_radius`.
fn build_polyline_edges(
    points: &[[f64; 3]],
    corner_radius: Option<f64>,
) -> Result<Vec<Edge>, CadError> {
    let pts: Vec<DVec3> = points
        .iter()
        .map(|&point| DVec3::from_array(point))
        .collect();
    let n = pts.len();
    let radius = corner_radius.unwrap_or(0.0);
    let mut corners: Vec<Option<PolylineCorner>> = (0..n).map(|_| None).collect();
    if radius > 0.0 {
        for index in 1..n - 1 {
            let prev = pts[index - 1] - pts[index];
            let next = pts[index + 1] - pts[index];
            let prev_len = prev.length();
            let next_len = next.length();
            if prev_len <= 1e-12 || next_len <= 1e-12 {
                return Err(CadError::InvalidParameter(format!(
                    "path.points[{index}]: вырожденное звено ломаной"
                )));
            }
            let prev_dir = prev / prev_len;
            let next_dir = next / next_len;
            let dot = prev_dir.dot(next_dir).clamp(-1.0, 1.0);
            if dot < -1.0 + 1e-9 {
                // Развёрнутый угол: точка лежит на прямой, скруглять нечего.
                continue;
            }
            if dot > 1.0 - 1e-9 {
                return Err(CadError::InvalidParameter(format!(
                    "path.points[{index}]: излом 180° (луч возвращается назад) — \
                     corner_radius неприменим"
                )));
            }
            let half = dot.acos() / 2.0;
            let tangent_len = radius / half.tan();
            if !tangent_len.is_finite() || tangent_len <= 0.0 {
                return Err(CadError::InvalidParameter(format!(
                    "path.corner_radius: недопустимый радиус {radius} для вершины {index}"
                )));
            }
            if tangent_len > prev_len + 1e-9 || tangent_len > next_len + 1e-9 {
                return Err(CadError::InvalidParameter(format!(
                    "path.corner_radius: радиус {radius} слишком велик для вершины {index} \
                     (точка касания выходит за длину звена)"
                )));
            }
            let Some(bisector) = (prev_dir + next_dir).try_normalize() else {
                return Err(CadError::InvalidParameter(format!(
                    "path.points[{index}]: не удалось построить биссектрису угла"
                )));
            };
            let center_distance = radius / half.sin();
            let mid = pts[index] + bisector * (center_distance - radius);
            corners[index] = Some(PolylineCorner {
                start: pts[index] + next_dir * tangent_len,
                end: pts[index] + prev_dir * tangent_len,
                mid,
            });
        }
    }

    // Скругления соседних углов не должны перекрывать общий сегмент.
    for index in 1..n - 1 {
        let segment_start = corners[index]
            .as_ref()
            .map_or(pts[index], |corner| corner.start);
        let segment_end = corners[index + 1]
            .as_ref()
            .map_or(pts[index + 1], |corner| corner.end);
        let length = (pts[index + 1] - pts[index]).length();
        let used = segment_start.distance(pts[index]) + segment_end.distance(pts[index + 1]);
        if used > length + 1e-9 {
            return Err(CadError::InvalidParameter(format!(
                "path.corner_radius: скругления углов перекрывают сегмент {index} \
                 (нужно уменьшить радиус)"
            )));
        }
    }

    let mut edges = Vec::new();
    for index in 0..n - 1 {
        let segment_start = if index == 0 {
            pts[0]
        } else {
            corners[index]
                .as_ref()
                .map_or(pts[index], |corner| corner.start)
        };
        let segment_end = if index == n - 2 {
            pts[n - 1]
        } else {
            corners[index + 1]
                .as_ref()
                .map_or(pts[index + 1], |corner| corner.end)
        };
        if segment_start.distance(segment_end) > 1e-9 {
            edges.push(Edge::line(segment_start, segment_end).map_err(|_| {
                CadError::InvalidParameter(format!(
                    "path.polyline: не удалось построить звено {index}"
                ))
            })?);
        }
        if index < n - 2
            && let Some(corner) = &corners[index + 1]
        {
            edges.push(
                Edge::arc_3pts(corner.end, corner.mid, corner.start).map_err(|_| {
                    CadError::InvalidParameter(format!(
                        "path.polyline: не удалось построить дугу скругления в вершине {}",
                        index + 1
                    ))
                })?,
            );
        }
    }
    Ok(edges)
}

/// Строит рёбра траектории и информацию для авто-ориентации.
fn build_path(path: &PathSpec) -> Result<BuiltPath, CadError> {
    match path {
        PathSpec::Polyline {
            points,
            corner_radius,
        } => {
            let edges = build_polyline_edges(points, *corner_radius)?;
            let (plane_normal, straight) = analyze_path_points(points);
            Ok(BuiltPath {
                edges,
                plane_normal,
                helix_axis: None,
                straight,
            })
        }
        PathSpec::Helix {
            radius,
            pitch,
            height,
            at,
            axis,
            handedness,
        } => {
            let axis_vec = axis.vector();
            let x_ref = axis.x_ref();
            let mut edge =
                Edge::helix(*radius, *pitch, *height, axis_vec, x_ref).map_err(|_| {
                    CadError::InvalidParameter(
                        "path: не удалось построить винтовую линию (проверьте radius/pitch/height)"
                            .to_string(),
                    )
                })?;
            if *handedness == Handedness::Left {
                let normal = axis_vec.cross(x_ref).normalize();
                edge = edge.mirror(DVec3::ZERO, normal);
            }
            let origin = kernel::point(*at)?;
            if origin != DVec3::ZERO {
                edge = edge.translate(origin);
            }
            Ok(BuiltPath {
                edges: vec![edge],
                plane_normal: None,
                helix_axis: Some(axis_vec),
                straight: false,
            })
        }
        PathSpec::Spline { points, closed } => {
            let pts: Vec<DVec3> = points
                .iter()
                .map(|&point| DVec3::from_array(point))
                .collect();
            let boundary = if *closed {
                Boundary::Periodic
            } else {
                Boundary::NotAKnot
            };
            let edge = Edge::bspline(&pts, boundary).map_err(|_| {
                CadError::InvalidParameter(
                    "path: не удалось построить сплайн по точкам".to_string(),
                )
            })?;
            let (plane_normal, straight) = analyze_path_points(points);
            Ok(BuiltPath {
                edges: vec![edge],
                plane_normal,
                helix_axis: None,
                straight,
            })
        }
    }
}

/// Выбирает рамку `cadrum::Frame` и направление «вверх» для выравнивания
/// профиля на старте траектории.
fn resolve_sweep_frame(
    frame: Option<&FrameSpec>,
    path: &BuiltPath,
    tangent: DVec3,
) -> Result<(Frame<'static>, DVec3), CadError> {
    let fallback_up = if tangent.cross(DVec3::Z).length() > 1e-6 {
        DVec3::Z
    } else {
        DVec3::Y
    };
    match frame.unwrap_or(&FrameSpec::Auto) {
        FrameSpec::Auto => {
            if let Some(axis) = path.helix_axis {
                Ok((Frame::Up(axis), axis))
            } else if let Some(normal) = path.plane_normal {
                Ok((Frame::Up(normal), normal))
            } else if path.straight {
                Ok((Frame::Up(fallback_up), fallback_up))
            } else {
                Ok((Frame::Torsion, fallback_up))
            }
        }
        FrameSpec::Fixed => Ok((Frame::Fixed, fallback_up)),
        FrameSpec::Torsion => Ok((Frame::Torsion, fallback_up)),
        FrameSpec::Up { axis } => {
            let direction = DVec3::from_array(*axis).try_normalize().ok_or_else(|| {
                CadError::InvalidParameter("frame.axis: ожидается ненулевой вектор".to_string())
            })?;
            Ok((Frame::Up(direction), direction))
        }
    }
}

/// Подбирает `x_hint` для `Edge::align_z`: локальная ось Y профиля ложится
/// на `up`, ось X — на `up × tangent`.
fn alignment_x_hint(tangent: DVec3, up: DVec3) -> DVec3 {
    if let Some(hint) = up.cross(tangent).try_normalize() {
        return hint;
    }
    if tangent.cross(DVec3::X).length() > 1e-6 {
        DVec3::X
    } else {
        DVec3::Y
    }
}

/// Строит тело [`FeatureKind::Sweep`]: профиль в локальной `XY` переносится
/// в начало траектории (`+Z` → касательная) и протягивается вдоль неё.
fn build_sweep(
    profile: &Profile,
    path: &PathSpec,
    frame: Option<&FrameSpec>,
) -> Result<Solid, CadError> {
    validate_sweep(profile, path, frame)?;
    let built = build_path(path)?;
    let first = built
        .edges
        .first()
        .ok_or_else(|| CadError::InvalidParameter("path: траектория пуста".to_string()))?;
    let start = first.start_point();
    let tangent = first.start_tangent().try_normalize().ok_or_else(|| {
        CadError::InvalidParameter("path: у траектории нет касательной на старте".to_string())
    })?;
    let (cad_frame, up) = resolve_sweep_frame(frame, &built, tangent)?;
    let x_hint = alignment_x_hint(tangent, up);
    let local_edges = profile_edges(profile, 0.0)?;
    let profile_edges: Vec<Edge> = local_edges
        .into_iter()
        .map(|edge| edge.align_z(tangent, x_hint).translate(start))
        .collect();
    let spine = built.edges;
    Solid::sweep(&profile_edges, &spine, cad_frame).map_err(|_| CadError::BooleanFailed)
}

// ==================== Coil ====================

/// Структурная валидация [`FeatureKind::Coil`].
fn validate_coil(
    radius: f64,
    wire_radius: f64,
    pitch: f64,
    turns: f64,
    at: [f64; 3],
) -> Result<(), CadError> {
    positive("radius", radius)?;
    positive("wire_radius", wire_radius)?;
    positive("pitch", pitch)?;
    positive("turns", turns)?;
    kernel::point(at)?;
    if pitch < 2.0 * wire_radius {
        return Err(CadError::InvalidParameter(format!(
            "pitch: шаг {pitch} меньше диаметра провода {} — витки самопересекаются \
             (нужно pitch >= 2 * wire_radius)",
            2.0 * wire_radius
        )));
    }
    if !(pitch * turns).is_finite() {
        return Err(CadError::InvalidParameter(format!(
            "turns: высота спирали pitch*turns не является конечным числом ({pitch} * {turns})"
        )));
    }
    Ok(())
}

/// Строит тело [`FeatureKind::Coil`]: круглый профиль `wire_radius` по
/// винтовой линии радиуса `radius` с шагом `pitch` на `turns` витков.
fn build_coil(
    radius: f64,
    wire_radius: f64,
    pitch: f64,
    turns: f64,
    at: [f64; 3],
    axis: Axis,
    handedness: Handedness,
) -> Result<Solid, CadError> {
    validate_coil(radius, wire_radius, pitch, turns, at)?;
    let height = pitch * turns;
    let axis_vec = axis.vector();
    let x_ref = axis.x_ref();
    let mut helix =
        Edge::helix(radius, pitch, height, axis_vec, x_ref).map_err(|_| CadError::BooleanFailed)?;
    if handedness == Handedness::Left {
        let normal = axis_vec.cross(x_ref).normalize();
        helix = helix.mirror(DVec3::ZERO, normal);
    }
    let origin = kernel::point(at)?;
    if origin != DVec3::ZERO {
        helix = helix.translate(origin);
    }
    let start = helix.start_point();
    let tangent = helix.start_tangent().try_normalize().ok_or_else(|| {
        CadError::InvalidParameter("coil: у спирали нет касательной на старте".to_string())
    })?;
    let profile = Edge::circle(wire_radius, DVec3::Z).map_err(|_| CadError::BooleanFailed)?;
    let profile = profile.align_z(tangent, x_ref).translate(start);
    Solid::sweep(&[profile], &[helix], Frame::Up(axis_vec)).map_err(|_| CadError::BooleanFailed)
}

// ==================== Thread ====================

/// Режим, закреплённый за типом резьбы: наружная — `add`, внутренняя — `cut`.
fn thread_mode(kind: ThreadKind) -> Mode {
    match kind {
        ThreadKind::External => Mode::Add,
        ThreadKind::Internal => Mode::Cut,
    }
}

/// Разбирает `standard` резьбы: `M3`…`M20` (шаг из таблицы) или `M10x1.5`.
fn parse_thread_standard(standard: &str) -> Result<(f64, f64), CadError> {
    let text = standard.trim();
    let Some(rest) = text.strip_prefix('M').or_else(|| text.strip_prefix('m')) else {
        return Err(CadError::InvalidParameter(format!(
            "standard: ожидается запись вида M8 или M10x1.5, получено «{standard}»"
        )));
    };
    let rest = rest.trim();
    let split = rest
        .char_indices()
        .find(|(_, ch)| matches!(ch, 'x' | 'X' | '×' | '*'));
    let (diameter_text, pitch_text) = match split {
        Some((pos, sep)) => (&rest[..pos], Some(&rest[pos + sep.len_utf8()..])),
        None => (rest, None),
    };
    let diameter: f64 = diameter_text.trim().parse().map_err(|_| {
        CadError::InvalidParameter(format!(
            "standard: не удалось разобрать диаметр в «{standard}»"
        ))
    })?;
    positive("standard.diameter", diameter)?;
    if let Some(pitch_text) = pitch_text {
        let pitch: f64 = pitch_text.trim().parse().map_err(|_| {
            CadError::InvalidParameter(format!("standard: не удалось разобрать шаг в «{standard}»"))
        })?;
        positive("standard.pitch", pitch)?;
        return Ok((diameter, pitch));
    }
    METRIC_THREAD_PITCHES
        .iter()
        .find(|(known, _)| (*known - diameter).abs() < 1.0e-9)
        .map(|(_, pitch)| (diameter, *pitch))
        .ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "standard: неизвестная резьба «{standard}»; поддержаны M3, M4, M5, M6, M8, \
                 M10, M12, M16, M20 или запись M10x1.5"
            ))
        })
}

/// Возвращает `(diameter, pitch)` резьбы из `standard` и/или явных полей.
fn resolve_thread_dims(
    standard: Option<&str>,
    diameter: Option<f64>,
    pitch: Option<f64>,
) -> Result<(f64, f64), CadError> {
    match standard {
        Some(text) => {
            let (base_diameter, base_pitch) = parse_thread_standard(text)?;
            let diameter = diameter.unwrap_or(base_diameter);
            let pitch = pitch.unwrap_or(base_pitch);
            positive("diameter", diameter)?;
            positive("pitch", pitch)?;
            Ok((diameter, pitch))
        }
        None => match (diameter, pitch) {
            (Some(diameter), Some(pitch)) => {
                positive("diameter", diameter)?;
                positive("pitch", pitch)?;
                Ok((diameter, pitch))
            }
            _ => Err(CadError::InvalidParameter(
                "thread: укажите standard (M3…M20 или M10x1.5) либо оба поля diameter и pitch"
                    .to_string(),
            )),
        },
    }
}

/// Структурная валидация [`FeatureKind::Thread`]; возвращает `(diameter, pitch)`.
#[allow(clippy::too_many_arguments)]
fn validate_thread(
    kind: ThreadKind,
    standard: Option<&str>,
    diameter: Option<f64>,
    pitch: Option<f64>,
    length: f64,
    at: [f64; 3],
    clearance: Option<f64>,
    mode: Option<Mode>,
) -> Result<(f64, f64), CadError> {
    let (diameter, pitch) = resolve_thread_dims(standard, diameter, pitch)?;
    positive("length", length)?;
    kernel::point(at)?;
    if pitch >= diameter {
        return Err(CadError::InvalidParameter(format!(
            "pitch: шаг {pitch} должен быть меньше диаметра {diameter}"
        )));
    }
    if let Some(clearance) = clearance
        && (!clearance.is_finite() || clearance < 0.0)
    {
        return Err(CadError::InvalidParameter(format!(
            "clearance: ожидается неотрицательное конечное число, получено {clearance}"
        )));
    }
    let required = thread_mode(kind);
    if let Some(mode) = mode
        && mode != required
    {
        return Err(CadError::InvalidParameter(format!(
            "mode: для резьбы kind \"{}\" допустим только режим {}",
            match kind {
                ThreadKind::External => "external",
                ThreadKind::Internal => "internal",
            },
            mode_name(required)
        )));
    }
    // ISO 68-1: H = √3/2·P; спираль идёт по радиусу впадины, вершина
    // треугольника выступает на H/8 за номинальный радиус и срезается
    // цилиндром, стержень поднимается до r − 5H/8.
    let h = 3f64.sqrt() / 2.0 * pitch;
    let major_r = diameter / 2.0;
    let root_r = major_r - 5.0 * h / 8.0;
    let helix_r = major_r - 7.0 * h / 8.0;
    if root_r <= 0.0 || helix_r <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "pitch: шаг {pitch} слишком велик для диаметра {diameter} — профиль вырождается \
             (радиус спирали {helix_r}, стержня {root_r})"
        )));
    }
    if !(pitch * (length / pitch)).is_finite() {
        return Err(CadError::InvalidParameter(format!(
            "length: длина резьбы {length} не является конечным числом"
        )));
    }
    Ok((diameter, pitch))
}

/// Строит наружную резьбу (стержень с витками) диаметра `diameter` и шага
/// `pitch`: треугольник ISO 68-1 по спирали + стержень, пересечение с
/// цилиндром номинального диаметра (срез вершин до наружного диаметра).
fn build_threaded_rod(
    diameter: f64,
    pitch: f64,
    length: f64,
    at: [f64; 3],
    axis: Axis,
    handedness: Handedness,
) -> Result<Solid, CadError> {
    let h = 3f64.sqrt() / 2.0 * pitch;
    let major_r = diameter / 2.0;
    let helix_r = major_r - 7.0 * h / 8.0;
    let root_r = major_r - 5.0 * h / 8.0;
    let axis_vec = axis.vector();
    let x_ref = axis.x_ref();
    let origin = kernel::point(at)?;

    let mut helix = Edge::helix(helix_r, pitch, length, axis_vec, x_ref).map_err(|_| {
        CadError::InvalidParameter(format!(
            "thread: не удалось построить винтовую линию (d={diameter}, pitch={pitch}, \
             length={length})"
        ))
    })?;
    if handedness == Handedness::Left {
        let normal = axis_vec.cross(x_ref).normalize();
        helix = helix.mirror(DVec3::ZERO, normal);
    }
    if origin != DVec3::ZERO {
        helix = helix.translate(origin);
    }
    let start = helix.start_point();
    let tangent = helix.start_tangent().try_normalize().ok_or_else(|| {
        CadError::InvalidParameter("thread: у спирали нет касательной на старте".to_string())
    })?;
    let triangle = [
        DVec3::new(0.0, -pitch / 2.0, 0.0),
        DVec3::new(h, 0.0, 0.0),
        DVec3::new(0.0, pitch / 2.0, 0.0),
    ];
    let profile: Vec<Edge> = Edge::polygon(&triangle)
        .map_err(|_| CadError::BooleanFailed)?
        .into_iter()
        .map(|edge| edge.align_z(tangent, x_ref).translate(start))
        .collect();
    let thread = Solid::sweep(&profile, &[helix], Frame::Up(axis_vec))
        .map_err(|_| CadError::BooleanFailed)?;

    let margin = pitch;
    let shaft_length = length + 2.0 * margin;
    let shaft =
        Solid::cylinder(root_r, axis_vec * shaft_length).translate(origin - axis_vec * margin);
    let crest = Solid::cylinder(major_r, axis_vec * length).translate(origin);
    let shafted = boolean::union(&thread, &shaft, BOOLEAN_TOL)?;
    boolean::intersection(&shafted, &crest, BOOLEAN_TOL)
}

/// Строит тело резьбы: наружная — стержень с витками, внутренняя — резьбовой
/// инструмент (наружная резьба диаметра `diameter + clearance`), который
/// затем вырезается из тела в [`apply_thread`].
#[allow(clippy::too_many_arguments)]
fn build_thread(
    kind: ThreadKind,
    standard: Option<&str>,
    diameter: Option<f64>,
    pitch: Option<f64>,
    length: f64,
    at: [f64; 3],
    axis: Axis,
    handedness: Handedness,
    clearance: Option<f64>,
    mode: Option<Mode>,
) -> Result<Solid, CadError> {
    let (diameter, pitch) =
        validate_thread(kind, standard, diameter, pitch, length, at, clearance, mode)?;
    match kind {
        ThreadKind::External => build_threaded_rod(diameter, pitch, length, at, axis, handedness),
        ThreadKind::Internal => {
            let clearance = clearance.unwrap_or(DEFAULT_THREAD_CLEARANCE);
            build_threaded_rod(diameter + clearance, pitch, length, at, axis, handedness)
        }
    }
}

/// Применяет [`FeatureKind::Thread`]: наружная добавляется булевым `union`,
/// внутренняя вырезается (`cut`) из уже построенного тела.
fn apply_thread(
    solid: Option<&Solid>,
    kind: &FeatureKind,
    base_dir: Option<&Path>,
) -> Result<Solid, CadError> {
    let FeatureKind::Thread {
        kind: thread_kind, ..
    } = kind
    else {
        unreachable!("apply_thread вызван не для Thread");
    };
    match thread_kind {
        ThreadKind::External => {
            let (_, tool) = build_feature(kind, base_dir)?;
            apply_tool(solid, Mode::Add, tool)
        }
        ThreadKind::Internal => {
            let body = solid.ok_or_else(|| {
                CadError::InvalidParameter(
                    "thread: внутренняя резьба (kind \"internal\") вырезается из уже \
                     построенного тела и не может быть первой фичей"
                        .to_string(),
                )
            })?;
            let (_, tool) = build_feature(kind, base_dir)?;
            combine(body, Mode::Cut, &tool)
        }
    }
}

/// Прямоугольник клеток/серий клеток текста в плоскости XY.
#[derive(Debug, Clone, Copy)]
struct TextRect {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
}

impl TextRect {
    /// Выдавливает прямоугольник вдоль +Z от `at[2]` на `depth`.
    fn extrusion(self, at: [f64; 3], depth: f64) -> Solid {
        Solid::cube(
            DVec3::new(self.x0, self.y0, at[2]),
            DVec3::new(self.x1, self.y1, at[2] + depth),
        )
    }
}

/// Раскладка строки `text` в набор прямоугольников (горизонтальные серии
/// заполненных клеток, склеенные по вертикали при совпадении X-диапазона).
///
/// Координаты мировые: нижняя грань текста — `at[1]`, центр — `at[0]`,
/// плоскость — `at[2]`; клетка — `height / 7`, шаг буквы — 6 клеток.
/// `inflate` расширяет каждый прямоугольник по X/Y (нужно только для
/// сборки отдельного тела из угловых касаний; для булевых с телом — 0).
fn text_layout(
    text: &str,
    height: f64,
    depth: f64,
    at: [f64; 3],
    inflate: f64,
) -> Result<Vec<TextRect>, CadError> {
    let height = positive("height", height)?;
    positive("depth", depth)?;
    kernel::point(at)?;
    if text.is_empty() {
        return Err(CadError::InvalidParameter(
            "text: строка не должна быть пустой".to_string(),
        ));
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > MAX_TEXT_LEN {
        return Err(CadError::InvalidParameter(format!(
            "text: длина не больше {MAX_TEXT_LEN} символов, получено {}",
            chars.len()
        )));
    }
    let cell = height / TEXT_ROWS as f64;
    let width = (chars.len() * TEXT_LETTER_STEP - 1) as f64 * cell;
    let start_x = at[0] - width / 2.0;
    let mut rects: Vec<TextRect> = Vec::new();
    for (index, ch) in chars.iter().enumerate() {
        let rows = crate::font5x7::glyph(*ch).ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "text: неизвестный символ «{ch}» (поддерживаются латинские A–Z, цифры 0–9, \
                 кириллица А–Я/Ё, пробел и знаки - _ . , : / ! ?)"
            ))
        })?;
        let base_x = start_x + index as f64 * TEXT_LETTER_STEP as f64 * cell;
        for (row_index, row) in rows.iter().enumerate() {
            let mut col = 0usize;
            while col < 5 {
                if row & (1 << (4 - col)) == 0 {
                    col += 1;
                    continue;
                }
                let run_start = col;
                while col < 5 && (row & (1 << (4 - col))) != 0 {
                    col += 1;
                }
                let x0 = base_x + run_start as f64 * cell;
                let x1 = base_x + col as f64 * cell;
                let y_hi = at[1] + (7 - row_index) as f64 * cell;
                let y_lo = at[1] + (6 - row_index) as f64 * cell;
                if let Some(prev) = rects.iter_mut().find(|rect| {
                    (rect.x0 - x0).abs() <= 1e-12
                        && (rect.x1 - x1).abs() <= 1e-12
                        && (rect.y0 - y_hi).abs() <= 1e-12
                }) {
                    prev.y0 = y_lo;
                } else {
                    rects.push(TextRect {
                        x0,
                        x1,
                        y0: y_lo,
                        y1: y_hi,
                    });
                }
            }
        }
    }
    if rects.is_empty() {
        return Err(CadError::InvalidParameter(
            "text: строка не содержит видимых символов (только пробелы)".to_string(),
        ));
    }
    if inflate > 0.0 {
        for rect in &mut rects {
            rect.x0 -= inflate;
            rect.x1 += inflate;
            rect.y0 -= inflate;
            rect.y1 += inflate;
        }
    }
    Ok(rects)
}

/// Число связных групп прямоугольников (касание стороной или углом — связь).
fn text_component_count(rects: &[TextRect]) -> usize {
    let mut visited = vec![false; rects.len()];
    let mut components = 0usize;
    for start in 0..rects.len() {
        if visited[start] {
            continue;
        }
        components += 1;
        visited[start] = true;
        let mut stack = vec![start];
        while let Some(current) = stack.pop() {
            let a = rects[current];
            for (index, b) in rects.iter().enumerate() {
                if visited[index] {
                    continue;
                }
                if a.x0 <= b.x1 + 1e-9
                    && b.x0 <= a.x1 + 1e-9
                    && a.y0 <= b.y1 + 1e-9
                    && b.y0 <= a.y1 + 1e-9
                {
                    visited[index] = true;
                    stack.push(index);
                }
            }
        }
    }
    components
}

/// Применяет [`FeatureKind::Text`] к телу (или строит отдельное тело).
///
/// Все прямоугольники надписи применяются одной булевой DNF-операцией
/// (`Boolean` из cadrum): `add` — объединение, `cut` — разность. Режим
/// `intersect` для текста не поддерживается. Отдельным телом (первой фичей)
/// текст может быть только из одной связной части (например, «H»); связные
/// между собой буквы набираются на пластине.
fn apply_text(solid: Option<&Solid>, kind: &FeatureKind) -> Result<Solid, CadError> {
    let FeatureKind::Text {
        text,
        height,
        depth,
        at,
        mode,
    } = kind
    else {
        unreachable!("apply_text вызван не для Text");
    };
    if *mode == Mode::Intersect {
        return Err(CadError::InvalidParameter(
            "text: режим intersect не поддерживается (используйте add или cut)".to_string(),
        ));
    }
    match solid {
        None => {
            if *mode != Mode::Add {
                return Err(CadError::InvalidParameter(format!(
                    "первая фича должна быть режима add (сейчас {}), иначе деталь не из чего строить",
                    mode_name(*mode)
                )));
            }
            build_text_standalone(text, *height, *depth, *at)
        }
        Some(body) => {
            // Микро-перекрытие нужно и здесь: соседние клетки глифа часто
            // касаются только углом, и без перекрытия булева операция оставляет
            // неманифолдное ребро (в месте касания сходятся 4 грани).
            const OVERLAP: f64 = 1.0e-4;
            let rects = text_layout(text, *height, *depth, *at, OVERLAP)?;
            let boxes: Vec<Solid> = rects
                .iter()
                .map(|rect| rect.extrusion(*at, *depth))
                .collect();
            let mut iter = boxes.iter();
            let Some(first) = iter.next() else {
                return Err(CadError::BooleanFailed);
            };
            let mut expr = match mode {
                Mode::Add => body + first,
                Mode::Cut => body - first,
                Mode::Intersect => unreachable!(),
            };
            for tool in iter {
                expr = match mode {
                    Mode::Add => expr + tool,
                    Mode::Cut => expr - tool,
                    Mode::Intersect => unreachable!(),
                };
            }
            match expr.build_vec() {
                Ok(mut solids) if solids.len() == 1 => Ok(solids.pop().expect("len == 1")),
                Ok(_) | Err(_) => Err(CadError::BooleanFailed),
            }
        }
    }
}

/// Собирает текст как отдельное тело (первая фича, режим `add`).
///
/// Буквы разделены пробелом-клеткой, поэтому несколько букв — несколько
/// несвязных тел; `Solid` в Qubite одно тело, поэтому такой текст
/// отвергается с подсказкой, а одна связная буква (например, «H») строится.
fn build_text_standalone(
    text: &str,
    height: f64,
    depth: f64,
    at: [f64; 3],
) -> Result<Solid, CadError> {
    // Небольшое перекрытие превращает касание клеток углом в общий объём,
    // иначе OpenCASCADE не объединяет их в одно тело.
    const OVERLAP: f64 = 1.0e-4;
    let rects = text_layout(text, height, depth, at, OVERLAP)?;
    let components = text_component_count(&rects);
    if components != 1 {
        return Err(CadError::InvalidParameter(format!(
            "text: надпись «{text}» состоит из {components} несвязных частей и не может быть \
             отдельным телом (первой фичей); добавьте её к пластине в режиме add/cut или \
             используйте одну связную букву"
        )));
    }
    let boxes: Vec<Solid> = rects.iter().map(|rect| rect.extrusion(at, depth)).collect();
    let mut expr: Boolean<'_, Solid> = Boolean::default();
    for tool in &boxes {
        expr = expr + tool;
    }
    match expr.build_vec() {
        Ok(mut solids) if solids.len() == 1 => Ok(solids.pop().expect("len == 1")),
        Ok(_) | Err(_) => Err(CadError::BooleanFailed),
    }
}

/// Структурная валидация [`FeatureKind::Rib`].
fn validate_rib(
    start: [f64; 3],
    end: [f64; 3],
    thickness: f64,
    height: f64,
) -> Result<(), CadError> {
    kernel::point(start)?;
    kernel::point(end)?;
    positive("thickness", thickness)?;
    positive("height", height)?;
    if (start[2] - end[2]).abs() > 1.0e-9 {
        return Err(CadError::InvalidParameter(format!(
            "rib: ребро должно быть горизонтальным: start[2] = {} и end[2] = {} не совпадают",
            start[2], end[2]
        )));
    }
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    if (dx * dx + dy * dy).sqrt() <= 1.0e-12 {
        return Err(CadError::InvalidParameter(
            "rib: длина отрезка start→end по XY должна быть больше нуля".to_string(),
        ));
    }
    Ok(())
}

/// Вершины прямоугольника-пластины вокруг отрезка `start`→`end` в плане XY.
fn rib_points(start: [f64; 3], end: [f64; 3], thickness: f64) -> Vec<[f64; 2]> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let length = (dx * dx + dy * dy).sqrt();
    let half = thickness / 2.0;
    let nx = -dy / length * half;
    let ny = dx / length * half;
    vec![
        [start[0] + nx, start[1] + ny],
        [end[0] + nx, end[1] + ny],
        [end[0] - nx, end[1] - ny],
        [start[0] - nx, start[1] - ny],
    ]
}

/// Строит [`FeatureKind::Rib`]: прямоугольник в плане → выдавливание на `height`
/// вдоль `+Z` от `start[2]` (переиспользует [`build_extrude`]).
fn build_rib(
    start: [f64; 3],
    end: [f64; 3],
    thickness: f64,
    height: f64,
) -> Result<Solid, CadError> {
    validate_rib(start, end, thickness, height)?;
    let points = rib_points(start, end, thickness);
    build_extrude(
        &Profile::Polygon { points },
        height,
        false,
        Some("xy"),
        [0.0, 0.0, start[2]],
    )
}

/// Строит примитив фичи и возвращает его режим применения.
///
/// [`FeatureKind::FilletAll`], [`FeatureKind::ChamferAll`], `Shell`,
/// `FilletEdges`, `ChamferEdges`, `LinearPattern`, `Mirror` — операции над
/// телом/историей, а не примитивы: сюда они попадать не должны, поэтому
/// возвращают ошибку, а не панику.
fn build_feature(kind: &FeatureKind, base_dir: Option<&Path>) -> Result<(Mode, Solid), CadError> {
    let (mode, solid) = match kind {
        FeatureKind::Box { size, at, mode } => (*mode, kernel::make_box(*size, *at)?),
        FeatureKind::Cylinder {
            radius,
            height,
            segments,
            at,
            mode,
        } => (
            *mode,
            kernel::make_cylinder(*radius, *height, *segments, *at)?,
        ),
        FeatureKind::Sphere {
            radius,
            segments,
            at,
            mode,
        } => (*mode, kernel::make_sphere(*radius, *segments, *at)?),
        FeatureKind::Cone {
            radius,
            height,
            segments,
            at,
            mode,
        } => (*mode, kernel::make_cone(*radius, *height, *segments, *at)?),
        FeatureKind::Extrude {
            profile,
            height,
            symmetric,
            on_plane,
            at,
            mode,
        } => (
            *mode,
            build_extrude(profile, *height, *symmetric, on_plane.as_deref(), *at)?,
        ),
        FeatureKind::SketchExtrude {
            sketch,
            height,
            at,
            mode,
        } => (*mode, build_sketch_extrude(sketch, *height, *at)?),
        FeatureKind::Revolve {
            profile,
            angle_deg,
            at,
            mode,
        } => (*mode, build_revolve(profile, *angle_deg, *at)?),
        FeatureKind::Loft {
            sections,
            ruled,
            mode,
        } => (*mode, build_loft(sections, *ruled)?),
        FeatureKind::Sweep {
            profile,
            path,
            frame,
            mode,
        } => (*mode, build_sweep(profile, path, frame.as_ref())?),
        FeatureKind::Coil {
            radius,
            wire_radius,
            pitch,
            turns,
            at,
            axis,
            handedness,
            mode,
        } => (
            *mode,
            build_coil(
                *radius,
                *wire_radius,
                *pitch,
                *turns,
                *at,
                *axis,
                *handedness,
            )?,
        ),
        FeatureKind::Thread {
            kind,
            standard,
            diameter,
            pitch,
            length,
            at,
            axis,
            handedness,
            clearance,
            mode,
        } => (
            thread_mode(*kind),
            build_thread(
                *kind,
                standard.as_deref(),
                *diameter,
                *pitch,
                *length,
                *at,
                *axis,
                *handedness,
                *clearance,
                *mode,
            )?,
        ),
        FeatureKind::Step {
            path,
            at,
            scale,
            mode,
        } => (*mode, build_step(path, *at, *scale, base_dir)?),
        FeatureKind::Text {
            text,
            height,
            depth,
            at,
            mode,
        } => (*mode, build_text_standalone(text, *height, *depth, *at)?),
        FeatureKind::Rib {
            start,
            end,
            thickness,
            height,
            mode,
        } => (*mode, build_rib(*start, *end, *thickness, *height)?),
        FeatureKind::FilletAll { .. }
        | FeatureKind::ChamferAll { .. }
        | FeatureKind::Hole { .. }
        | FeatureKind::Shell { .. }
        | FeatureKind::FilletEdges { .. }
        | FeatureKind::ChamferEdges { .. }
        | FeatureKind::LinearPattern { .. }
        | FeatureKind::CircularPattern { .. }
        | FeatureKind::Mirror { .. }
        | FeatureKind::Scale { .. }
        | FeatureKind::Split { .. }
        | FeatureKind::ThroughAllCut(_)
        | FeatureKind::FaceSketchBoss(_)
        | FeatureKind::Offset { .. } => {
            return Err(CadError::InvalidParameter(format!(
                "фича {} не строит примитив напрямую (операция над телом или отверстие)",
                kind.type_name()
            )));
        }
    };
    Ok((mode, solid))
}

/// Делает каталог абсолютным (если возможно), не требуя его существования.
fn absolute_dir(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Лексически убирает `.` и `..` из пути (без обращения к файловой системе).
fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Раскрывает существующие симлинки каталогов, не требуя, чтобы папка
/// назначения уже существовала. Импортируемый файл не открывается.
fn directory_anchor(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let canonical = std::fs::canonicalize(ancestor).ok()?;
            let suffix = path.strip_prefix(ancestor).ok()?;
            Some(canonical.join(suffix))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// Относительный путь между каталогами (после раскрытия симлинков).
fn relative_path(from: &Path, to: &Path) -> Option<PathBuf> {
    let from = normalize_lexical(from);
    let to = normalize_lexical(to);
    let from_parts: Vec<_> = from.components().collect();
    let to_parts: Vec<_> = to.components().collect();
    let common = from_parts
        .iter()
        .zip(&to_parts)
        .take_while(|(left, right)| left == right)
        .count();
    if from.is_absolute() != to.is_absolute()
        || (common == 0
            && matches!(
                from_parts.first().or(to_parts.first()),
                Some(std::path::Component::Prefix(_))
            ))
    {
        return None;
    }
    let mut relative = PathBuf::new();
    for _ in common..from_parts.len() {
        relative.push("..");
    }
    for component in &to_parts[common..] {
        relative.push(component.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    Some(relative)
}

/// Путь к STEP-файлу: абсолютный путь берётся как есть, относительный —
/// от каталога `part.json` (`base_dir`), а без него — от текущего каталога.
fn resolve_step_path(path: &str, base_dir: Option<&Path>) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let base = base_dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok());
    match base {
        Some(base) => base.join(path),
        None => path.to_path_buf(),
    }
}

/// Импортирует STEP-тело: читает все тела из файла, объединяет их (если тел
/// несколько), масштабирует и сдвигает.
fn build_step(
    path: &str,
    at: [f64; 3],
    scale: Option<f64>,
    base_dir: Option<&Path>,
) -> Result<Solid, CadError> {
    if path.trim().is_empty() {
        return Err(CadError::InvalidParameter(
            "path: путь к STEP не должен быть пустым".to_string(),
        ));
    }
    kernel::point(at)?;
    if let Some(scale) = scale
        && (!scale.is_finite() || scale <= 0.0)
    {
        return Err(CadError::InvalidParameter(format!(
            "scale: ожидается положительное конечное число, получено {scale}"
        )));
    }
    let resolved = resolve_step_path(path, base_dir);
    let mut file = std::fs::File::open(&resolved).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            CadError::StepImport(format!("файл STEP не найден: {}", resolved.display()))
        } else {
            CadError::StepImport(format!(
                "не удалось открыть STEP {}: {source}",
                resolved.display()
            ))
        }
    })?;
    let solids = crate::io::read_step(&mut file).map_err(|err| {
        CadError::StepImport(format!(
            "не удалось разобрать STEP {}: {err}",
            resolved.display()
        ))
    })?;
    let count = solids.len();
    let mut solids = solids.into_iter();
    let Some(mut solid) = solids.next() else {
        return Err(CadError::StepImport(format!(
            "STEP {} не содержит тел",
            resolved.display()
        )));
    };
    for other in solids {
        solid = boolean::union(&solid, &other, BOOLEAN_TOL).map_err(|_| {
            CadError::StepImport(format!(
                "STEP {} содержит {count} тел; объединить их в одно тело не удалось",
                resolved.display()
            ))
        })?;
    }
    if let Some(scale) = scale
        && (scale - 1.0).abs() > f64::EPSILON
    {
        solid = solid.scale(DVec3::new(0.0, 0.0, 0.0), scale);
    }
    if at != [0.0, 0.0, 0.0] {
        solid = solid.translate(DVec3::new(at[0], at[1], at[2]));
    }
    Ok(solid)
}

/// Строит тело выдавливанием 2D-профиля [`Profile`].
///
/// Профиль разворачивается в локальной плоскости `XY` (`z = 0`), поворачивается
/// на плоскость `on_plane` (`"xy"` → `+Z`, `"xz"` → `-Y`, `"yz"` → `+X`),
/// выдавливается на `height` (при `symmetric` от `-height/2` до `+height/2`) и
/// сдвигается на `at`.
fn build_extrude(
    profile: &Profile,
    height: f64,
    symmetric: bool,
    on_plane: Option<&str>,
    at: [f64; 3],
) -> Result<Solid, CadError> {
    let height = positive("height", height)?;
    let origin = kernel::point(at)?;
    let (normal, u_axis, plane_origin) = extrusion_frame(profile, on_plane)?;
    let (edges, expected_volume) = if let Profile::SketchV1 { sketch } = profile {
        let resolved = sketch.resolve()?;
        let volume = resolved.area_mm2 * height;
        if !volume.is_finite() {
            return Err(CadError::InvalidParameter(
                "profile.sketch_v1 volume overflows".into(),
            ));
        }
        (resolved.exact_edges()?, Some(volume))
    } else {
        (profile_edges(profile, 0.0)?, None)
    };

    let start = if symmetric { -height / 2.0 } else { 0.0 };
    let edges: Vec<Edge> = edges
        .into_iter()
        .map(|edge| edge.align_z(normal, u_axis).translate(normal * start))
        .collect();
    let solid = Solid::extrude(&edges, normal * height).map_err(|error| {
        if expected_volume.is_some() {
            CadError::InvalidParameter(format!("profile.sketch_v1: OCCT extrusion failed: {error}"))
        } else {
            CadError::BooleanFailed
        }
    })?;
    if let Some(expected) = expected_volume {
        let actual = solid.volume();
        if !actual.is_finite() || (actual - expected).abs() > 1e-8 + expected * 1e-7 {
            return Err(CadError::InvalidParameter(format!(
                "profile.sketch_v1: OCCT volume {actual} mm³ disagrees with analytic volume {expected} mm³"
            )));
        }
    }
    Ok(solid.translate(origin + plane_origin))
}

/// Resolve an explicit or named profile plane identically for finite and adaptive tools.
fn extrusion_frame(
    profile: &Profile,
    on_plane: Option<&str>,
) -> Result<(DVec3, DVec3, DVec3), CadError> {
    if let Profile::SketchV1 { sketch } = profile
        && let Some(plane) = sketch.plane
    {
        plane.validate()?;
        if on_plane.is_some() {
            return Err(CadError::InvalidParameter(
                "profile.sketch_v1 plane conflicts with extrude on_plane; specify one".into(),
            ));
        }
        return Ok((
            DVec3::from_array(plane.normal).normalize(),
            DVec3::from_array(plane.x_axis).normalize(),
            DVec3::from_array(plane.origin),
        ));
    }
    let (n, x) = plane_axes(on_plane)?;
    Ok((n, x, DVec3::ZERO))
}

/// Оси плоскости профиля: `(нормаль, ось локального u)`.
///
/// `xy` → `(u, v, 0)` вдоль `+Z`; `xz` → `(u, 0, v)` вдоль `-Y`;
/// `yz` → `(0, u, v)` вдоль `+X` (правые тройки, без зеркалирования).
fn plane_axes(on_plane: Option<&str>) -> Result<(DVec3, DVec3), CadError> {
    match on_plane
        .unwrap_or("xy")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "xy" => Ok((DVec3::Z, DVec3::X)),
        "xz" => Ok((DVec3::NEG_Y, DVec3::X)),
        "yz" => Ok((DVec3::X, DVec3::Y)),
        other => Err(CadError::InvalidParameter(format!(
            "on_plane: ожидается \"xy\", \"xz\" или \"yz\", получено «{other}»"
        ))),
    }
}

/// Допуск сшивки концов линий скетча в вершину контура, мм.
const SKETCH_JOIN_TOL: f64 = 1.0e-6;

/// Строит тело [`FeatureKind::SketchExtrude`]: решает скетч и выдавливает его
/// замкнутый контур вдоль `+Z`.
///
/// Порядок: валидация точек/линий, решение ограничений [`Sketch::solve`],
/// проверка, что линии образуют один замкнутый цикл, [`Edge::polygon`] в
/// плоскости `z = at[2]`, [`Solid::extrude`] и сдвиг на `(at[0], at[1])`.
///
/// # Errors
/// - [`CadError::InvalidParameter`] — некорректные `height`/`at`, меньше трёх
///   точек, битые индексы линий, контур разорван или распадается на несколько
///   циклов;
/// - [`CadError::SketchUnsatisfied`] — ограничения скетча несовместны;
/// - [`CadError::BooleanFailed`] — OpenCASCADE не смог построить тело.
fn build_sketch_extrude(spec: &SketchSpec, height: f64, at: [f64; 3]) -> Result<Solid, CadError> {
    let height = positive("height", height)?;
    kernel::point(at)?;

    if spec.points.len() < 3 {
        return Err(CadError::InvalidParameter(format!(
            "sketch.points: для замкнутого контура нужно не меньше 3 точек, получено {}",
            spec.points.len()
        )));
    }

    let mut sketch = Sketch::new();
    for (index, point) in spec.points.iter().enumerate() {
        for (axis, value) in ["x", "y"].iter().zip(point.iter()) {
            if !value.is_finite() {
                return Err(CadError::InvalidParameter(format!(
                    "sketch.points[{index}].{axis}: координата должна быть конечным числом, \
                     получено {value}"
                )));
            }
        }
        sketch.add_point(point[0], point[1]);
    }

    for (index, line) in spec.lines.iter().enumerate() {
        for (end, point) in [("p0", line[0]), ("p1", line[1])] {
            if point >= spec.points.len() {
                return Err(CadError::InvalidParameter(format!(
                    "sketch.lines[{index}].{end}: точка #{point} не существует (всего {})",
                    spec.points.len()
                )));
            }
        }
        sketch.add_line(line[0], line[1]);
    }

    for constraint in &spec.constraints {
        sketch.add_constraint(match *constraint {
            ConstraintSpec::Coincident { a, b } => Constraint::Coincident { a, b },
            ConstraintSpec::Horizontal { line } => Constraint::Horizontal { line },
            ConstraintSpec::Vertical { line } => Constraint::Vertical { line },
            ConstraintSpec::Distance { a, b, d } => Constraint::Distance { a, b, d },
            ConstraintSpec::FixedPoint { p } => Constraint::FixedPoint { p },
        });
    }

    // Несовместные ограничения дают SketchUnsatisfied, битые ссылки —
    // InvalidParameter; паники в решателе нет.
    sketch.solve()?;
    let contour = sketch_contour(&sketch)?;

    let vertices: Vec<DVec3> = contour
        .iter()
        .map(|point| DVec3::new(point[0], point[1], at[2]))
        .collect();
    let edges = Edge::polygon(&vertices).map_err(|_| CadError::BooleanFailed)?;
    let solid = Solid::extrude(&edges, DVec3::Z * height).map_err(|_| CadError::BooleanFailed)?;
    Ok(solid.translate(DVec3::new(at[0], at[1], 0.0)))
}

/// Проверяет, что линии решённого скетча образуют один замкнутый цикл, и
/// возвращает вершины контура в порядке обхода.
///
/// Линии берутся по порядку `sketch.lines()`; каждая следующая должна
/// начинаться там, где закончилась предыдущая (направление `p0`/`p1` у линии
/// может быть любым — обход выбирает подходящий конец), а конец последней —
/// совпадать с началом первой. Разрыв больше [`SKETCH_JOIN_TOL`], повтор
/// вершины (несколько циклов, «восьмёрка») или вырожденная линия — ошибка
/// [`CadError::InvalidParameter`].
fn sketch_contour(sketch: &Sketch) -> Result<Vec<[f64; 2]>, CadError> {
    let lines = sketch.lines();
    let points = sketch.points();
    if lines.len() < 3 {
        return Err(CadError::InvalidParameter(format!(
            "sketch.lines: для замкнутого контура нужно не меньше 3 линий, получено {}",
            lines.len()
        )));
    }

    let point_at = |index: usize, what: &str| {
        points.get(index).copied().ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "{what}: точка #{index} не существует (всего {})",
                points.len()
            ))
        })
    };

    let first = lines[0];
    let start = point_at(first.p0, "sketch.lines[0].p0")?;
    let mut current = point_at(first.p1, "sketch.lines[0].p1")?;
    let mut contour = vec![[start.x, start.y]];

    for (index, line) in lines.iter().enumerate().skip(1) {
        let a = point_at(line.p0, &format!("sketch.lines[{index}].p0"))?;
        let b = point_at(line.p1, &format!("sketch.lines[{index}].p1"))?;

        // Линия неориентирована: подходит тот конец, который совпал с текущей
        // вершиной, вторым концом идём дальше.
        let (vertex, next) = if a.distance(current) <= SKETCH_JOIN_TOL {
            (a, b)
        } else if b.distance(current) <= SKETCH_JOIN_TOL {
            (b, a)
        } else {
            return Err(CadError::InvalidParameter(format!(
                "sketch.lines: линия #{index} не присоединяется к концу линии #{} — разрыв \
                 {:.6} мм, контур не замкнут в порядке линий",
                index - 1,
                a.distance(current).min(b.distance(current))
            )));
        };
        if vertex.distance(next) <= SKETCH_JOIN_TOL {
            return Err(CadError::InvalidParameter(format!(
                "sketch.lines[{index}]: линия вырождена (длина {} мм)",
                vertex.distance(next)
            )));
        }
        contour.push([vertex.x, vertex.y]);
        current = next;
    }

    let gap = current.distance(start);
    if gap > SKETCH_JOIN_TOL {
        return Err(CadError::InvalidParameter(format!(
            "sketch.lines: конец последней линии не совпадает с началом первой — контур не \
             замкнут (разрыв {gap:.6} мм)"
        )));
    }

    // Один цикл: вершины не повторяются (иначе это несколько контуров или
    // самопересечение по вершинам).
    for i in 0..contour.len() {
        for j in (i + 1)..contour.len() {
            let dx = contour[i][0] - contour[j][0];
            let dy = contour[i][1] - contour[j][1];
            if dx.hypot(dy) <= SKETCH_JOIN_TOL {
                return Err(CadError::InvalidParameter(format!(
                    "sketch.lines: вершина ({:.6}, {:.6}) встречается дважды (линии #{i} и \
                     #{j}) — граф не образует один цикл",
                    contour[i][0], contour[i][1]
                )));
            }
        }
    }

    validate_polygon("sketch.lines", &contour)?;
    Ok(contour)
}

/// Строит тело [`FeatureKind::Revolve`]: полигональное сечение в полуплоскости
/// `(r, z)` вращается вокруг вертикальной оси через `(at[0], at[1])`.
///
/// Точка профиля `[x, y]` — это `(r, z) = (x, y)`, в 3D `(x, 0, y)`.
/// Отрицательный `x` (сечение заходит за ось) отвергается
/// [`CadError::InvalidParameter`]. [`Profile::Circle`] и [`Profile::Plate`] не
/// поддержаны: у них нет явной радиальной координаты центра, и неоднозначно,
/// на каком расстоянии от оси ставить сечение.
fn build_revolve(profile: &Profile, angle_deg: f64, at: [f64; 3]) -> Result<Solid, CadError> {
    if !angle_deg.is_finite() || angle_deg <= 0.0 || angle_deg > 360.0 {
        return Err(CadError::InvalidParameter(format!(
            "angle_deg: ожидается угол в интервале (0, 360], получено {angle_deg}"
        )));
    }
    let origin = kernel::point(at)?;

    let points = match profile {
        Profile::Polygon { points } => points,
        Profile::Circle { .. } => {
            return Err(CadError::InvalidParameter(
                "profile: тело вращения поддерживает только polygon; у circle нет радиальной \
                 координаты центра в полуплоскости (r, z)"
                    .to_string(),
            ));
        }
        Profile::Plate { .. } => {
            return Err(CadError::InvalidParameter(
                "profile: тело вращения поддерживает только polygon; plate (внешний контур + \
                 отверстия) пока не поддержан"
                    .to_string(),
            ));
        }
        Profile::SketchV1 { .. } => {
            return Err(CadError::InvalidParameter(
                "profile: revolve does not yet support sketch_v1; use extrude".into(),
            ));
        }
    };
    validate_polygon("profile.points", points)?;

    let mut vertices = Vec::with_capacity(points.len());
    for (index, point) in points.iter().enumerate() {
        if point[0] < 0.0 {
            return Err(CadError::InvalidParameter(format!(
                "profile.points[{index}].x: радиус сечения не может быть отрицательным \
                 (x = {}); сечение задаётся в полуплоскости (r, z) с r >= 0",
                point[0]
            )));
        }
        vertices.push(DVec3::new(point[0], 0.0, point[1]));
    }

    let edges = Edge::polygon(&vertices).map_err(|_| CadError::BooleanFailed)?;
    // Ось — вертикальная прямая через начало координат; `at` переносит её
    // вместе с сечением уже после вращения.
    let solid = Solid::revolve(&edges, DVec3::ZERO, DVec3::Z, angle_deg.to_radians())
        .map_err(|_| CadError::BooleanFailed)?;
    Ok(solid.translate(origin))
}

/// Разворачивает 2D-профиль в набор рёбер в плоскости `z`.
///
/// Для [`Profile::Plate`] первым идёт внешний контур, затем контуры отверстий:
/// `cadrum` собирает проволочные контуры по связности, а `make_extrude`
/// считает первый контур внешним, остальные — отверстиями.
fn profile_edges(profile: &Profile, z: f64) -> Result<Vec<Edge>, CadError> {
    match profile {
        Profile::Circle { radius } => {
            let radius = positive("profile.radius", *radius)?;
            let circle = Edge::circle(radius, DVec3::Z).map_err(|_| CadError::BooleanFailed)?;
            Ok(vec![circle.translate(DVec3::new(0.0, 0.0, z))])
        }
        Profile::Polygon { points } => polygon_edges("profile.points", points, z),
        Profile::Plate { outer, holes } => {
            validate_polygon("profile.outer", outer)?;
            validate_holes(outer, holes)?;

            let mut edges = raw_polygon_edges(outer, z)?;
            for (index, hole) in holes.iter().enumerate() {
                let radius = positive(&format!("profile.holes[{index}].radius"), hole.radius)?;
                let circle = Edge::circle(radius, DVec3::Z).map_err(|_| CadError::BooleanFailed)?;
                edges.push(circle.translate(DVec3::new(hole.center[0], hole.center[1], z)));
            }
            Ok(edges)
        }
        Profile::SketchV1 { .. } => Err(CadError::InvalidParameter(
            "profile: sketch_v1 requires the dedicated extrude path".into(),
        )),
    }
}

/// Проверяет многоугольник и строит его рёбра в плоскости `z`.
fn polygon_edges(name: &str, points: &[[f64; 2]], z: f64) -> Result<Vec<Edge>, CadError> {
    validate_polygon(name, points)?;
    raw_polygon_edges(points, z)
}

/// Строит замкнутый контур из точек без повторной валидации.
fn raw_polygon_edges(points: &[[f64; 2]], z: f64) -> Result<Vec<Edge>, CadError> {
    let vertices: Vec<DVec3> = points
        .iter()
        .map(|point| DVec3::new(point[0], point[1], z))
        .collect();
    Edge::polygon(&vertices).map_err(|_| CadError::BooleanFailed)
}

/// Проверяет, что контур замкнут, не вырожден и состоит из конечных координат.
fn validate_polygon(name: &str, points: &[[f64; 2]]) -> Result<(), CadError> {
    if points.len() < 3 {
        return Err(CadError::InvalidParameter(format!(
            "{name}: нужно не меньше 3 точек, получено {}",
            points.len()
        )));
    }
    for (index, point) in points.iter().enumerate() {
        for (axis, value) in ["x", "y"].iter().zip(point.iter()) {
            if !value.is_finite() {
                return Err(CadError::InvalidParameter(format!(
                    "{name}[{index}].{axis}: координата должна быть конечным числом, получено {value}"
                )));
            }
        }
    }
    let area = polygon_area(points);
    if area <= 1e-9 {
        return Err(CadError::InvalidParameter(format!(
            "{name}: контур вырожден (площадь {area}), нужен ненулевой замкнутый профиль"
        )));
    }
    Ok(())
}

/// Проверяет отверстия пластины: положительный радиус и положение внутри
/// внешнего контура (центр внутри и круг не пересекает границу).
///
/// Проверка консервативная: для простого (несамопересекающегося) контура
/// «центр внутри + зазор до рёбер не меньше радиуса» означает, что отверстие
/// целиком лежит внутри. Самопересечения контура проверяет уже OpenCASCADE.
fn validate_holes(outer: &[[f64; 2]], holes: &[Circle2]) -> Result<(), CadError> {
    for (index, hole) in holes.iter().enumerate() {
        let radius = positive(&format!("profile.holes[{index}].radius"), hole.radius)?;
        for (axis, value) in ["x", "y"].iter().zip(hole.center.iter()) {
            if !value.is_finite() {
                return Err(CadError::InvalidParameter(format!(
                    "profile.holes[{index}].center.{axis}: координата должна быть конечным \
                     числом, получено {value}"
                )));
            }
        }
        if !point_in_polygon(outer, hole.center) {
            return Err(CadError::InvalidParameter(format!(
                "profile.holes[{index}]: центр {:?} лежит вне внешнего контура",
                hole.center
            )));
        }
        let clearance = outer
            .iter()
            .enumerate()
            .map(|(i, start)| {
                let end = outer[(i + 1) % outer.len()];
                distance_to_segment(hole.center, *start, end)
            })
            .fold(f64::INFINITY, f64::min);
        if clearance + 1e-9 < radius {
            return Err(CadError::InvalidParameter(format!(
                "profile.holes[{index}]: отверстие r={radius} выходит за внешний контур \
                 (зазор до границы {clearance})"
            )));
        }
    }
    Ok(())
}

/// Площадь многоугольника по формуле шнуровки (модуль ориентированной).
fn polygon_area(points: &[[f64; 2]]) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let mut doubled = 0.0;
    for (index, start) in points.iter().enumerate() {
        let end = points[(index + 1) % points.len()];
        doubled += start[0] * end[1] - end[0] * start[1];
    }
    doubled.abs() / 2.0
}

/// Принадлежность точки многоугольнику (алгоритм трассировки луча).
///
/// Точка на границе считается лежащей внутри: для отверстий это отсекается
/// отдельной проверкой зазора до рёбер.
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
        // Пересечение стороны с горизонтальным лучом вправо от точки.
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

/// Расстояние от точки до отрезка `start`–`end`.
fn distance_to_segment(point: [f64; 2], start: [f64; 2], end: [f64; 2]) -> f64 {
    let (dx, dy) = (end[0] - start[0], end[1] - start[1]);
    let length_squared = dx * dx + dy * dy;
    let t = if length_squared <= f64::EPSILON {
        0.0
    } else {
        (((point[0] - start[0]) * dx + (point[1] - start[1]) * dy) / length_squared).clamp(0.0, 1.0)
    };
    let (cx, cy) = (start[0] + t * dx, start[1] + t * dy);
    ((point[0] - cx).powi(2) + (point[1] - cy).powi(2)).sqrt()
}

/// Имя режима для сообщений об ошибках (совпадает с JSON).
fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Add => "add",
        Mode::Cut => "cut",
        Mode::Intersect => "intersect",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygon_area_of_unit_square_is_one() {
        let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        assert!((polygon_area(&square) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn point_in_polygon_detects_inside_and_outside() {
        let square = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
        assert!(point_in_polygon(&square, [2.0, 2.0]));
        assert!(!point_in_polygon(&square, [5.0, 2.0]));
        assert!(!point_in_polygon(&square, [2.0, -1.0]));
        assert!(!point_in_polygon(&[], [0.0, 0.0]));
    }

    #[test]
    fn distance_to_segment_handles_inside_and_endpoints() {
        let a = [0.0, 0.0];
        let b = [10.0, 0.0];
        assert!((distance_to_segment([5.0, 3.0], a, b) - 3.0).abs() < 1e-12);
        assert!((distance_to_segment([-4.0, 3.0], a, b) - 5.0).abs() < 1e-12);
        // Вырожденный отрезок — расстояние до точки.
        assert!((distance_to_segment([3.0, 4.0], a, a) - 5.0).abs() < 1e-12);
    }

    #[test]
    fn validate_polygon_rejects_degenerate_input() {
        assert!(validate_polygon("p", &[[0.0, 0.0], [1.0, 0.0]]).is_err());
        assert!(validate_polygon("p", &[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]]).is_err());
        assert!(validate_polygon("p", &[[0.0, 0.0], [f64::NAN, 0.0], [1.0, 1.0]]).is_err());
        assert!(validate_polygon("p", &[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]).is_ok());
    }

    #[test]
    fn validate_holes_rejects_hole_outside_outer() {
        let outer = [[-4.0, -4.0], [4.0, -4.0], [4.0, 4.0], [-4.0, 4.0]];
        let inside = Circle2 {
            radius: 1.0,
            center: [0.0, 0.0],
        };
        assert!(validate_holes(&outer, &[inside]).is_ok());

        let outside = Circle2 {
            radius: 1.0,
            center: [10.0, 0.0],
        };
        assert!(validate_holes(&outer, &[outside]).is_err());

        // Центр внутри, но круг протыкает границу.
        let crossing = Circle2 {
            radius: 3.0,
            center: [3.0, 0.0],
        };
        assert!(validate_holes(&outer, &[crossing]).is_err());

        let bad_radius = Circle2 {
            radius: 0.0,
            center: [0.0, 0.0],
        };
        assert!(validate_holes(&outer, &[bad_radius]).is_err());
    }
}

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

use serde::{Deserialize, Serialize};

use cadrum::{DVec3, Edge, Solid};

use crate::boolean;
use crate::error::CadError;
use crate::fillet;
use crate::kernel;
use crate::sketch::{Constraint, Sketch};

/// Допуск булевых операций при вычислении детали.
///
/// `cadrum` не передаёт его в OpenCASCADE (точность задаётся внутренними
/// допусками OCCT), но API требует положительное конечное значение.
pub const BOOLEAN_TOL: f64 = 1.0e-4;

/// `segments` по умолчанию, если поле не указано в JSON.
pub const DEFAULT_SEGMENTS: u32 = 64;

/// Версия схемы JSON, которую понимает и всегда пишет этот модуль.
pub const SCHEMA_VERSION: u32 = 2;

/// Старая версия схемы, которая читается при миграции.
const SCHEMA_VERSION_V1: u32 = 1;

/// Единицы измерения, поддерживаемые модулем.
pub const UNITS_MM: &str = "mm";

/// Ограничение длины имени фичи, символов.
pub const MAX_FEATURE_NAME_LEN: usize = 64;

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
    /// Выдавливание 2D-профиля вдоль `+Z` на высоту `height`.
    ///
    /// Профиль собирается в плоскости `z = at[2]`, затем сдвигается в
    /// `(at[0], at[1])`: вершины `points` — координаты относительно этого
    /// начала. Ось выдавливания всегда `+Z`.
    Extrude {
        /// Контур выдавливания.
        profile: Profile,
        /// Высота выдавливания, мм (> 0).
        height: f64,
        /// Начало координат профиля.
        #[serde(default)]
        at: [f64; 3],
        /// Режим применения.
        #[serde(default)]
        mode: Mode,
    },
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
}

impl FeatureKind {
    /// `true`, если фича — операция над телом, а не примитив с `mode`.
    pub fn is_body_operation(&self) -> bool {
        matches!(
            self,
            FeatureKind::FilletAll { .. } | FeatureKind::ChamferAll { .. }
        )
    }

    /// Машинное имя типа (совпадает с тегом JSON), для ошибок, CLI и MCP.
    pub fn type_name(&self) -> &'static str {
        match self {
            FeatureKind::Box { .. } => "box",
            FeatureKind::Cylinder { .. } => "cylinder",
            FeatureKind::Sphere { .. } => "sphere",
            FeatureKind::Cone { .. } => "cone",
            FeatureKind::Extrude { .. } => "extrude",
            FeatureKind::SketchExtrude { .. } => "sketch_extrude",
            FeatureKind::Revolve { .. } => "revolve",
            FeatureKind::FilletAll { .. } => "fillet_all",
            FeatureKind::ChamferAll { .. } => "chamfer_all",
        }
    }

    /// Человекочитаемое название типа («Box», «Cylinder» и т.п.).
    pub fn display_name(&self) -> &'static str {
        match self {
            FeatureKind::Box { .. } => "Box",
            FeatureKind::Cylinder { .. } => "Cylinder",
            FeatureKind::Sphere { .. } => "Sphere",
            FeatureKind::Cone { .. } => "Cone",
            FeatureKind::Extrude { .. } => "Extrude",
            FeatureKind::SketchExtrude { .. } => "SketchExtrude",
            FeatureKind::Revolve { .. } => "Revolve",
            FeatureKind::FilletAll { .. } => "Fillet",
            FeatureKind::ChamferAll { .. } => "Chamfer",
        }
    }

    /// Режим применения у примитивов; у операций над телом — `None`.
    pub fn mode(&self) -> Option<Mode> {
        match self {
            FeatureKind::FilletAll { .. } | FeatureKind::ChamferAll { .. } => None,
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
            | FeatureKind::Revolve { mode, .. } => *mode,
            _ => return None,
        })
    }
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
    /// - `FilletAll`: `radius`; `ChamferAll`: `distance`.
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
            | FeatureKind::Revolve { mode: current, .. } => *current = mode,
            FeatureKind::FilletAll { .. } | FeatureKind::ChamferAll { .. } => {}
        }
    }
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// Версия схемы JSON; всегда записывается [`SCHEMA_VERSION`] (2).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Человекочитаемое имя детали.
    pub name: String,
    /// Единицы измерения; поддерживаются только [`UNITS_MM`].
    #[serde(default = "default_units")]
    pub units: String,
    /// Сколько первых фич строить: `0..=len`; `None` — вся история.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<usize>,
    /// Следующий свободный `id` фичи; монотонно не уменьшается.
    #[serde(default)]
    pub next_feature_id: u32,
    /// Фичи в порядке построения; не может быть пустым.
    pub features: Vec<Feature>,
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
    /// Разбирает деталь из JSON, мигрирует v1 → v2 и проверяет метаданные.
    ///
    /// # Errors
    /// - [`CadError::Json`] — синтаксическая или структурная ошибка JSON;
    /// - [`CadError::InvalidParameter`] — `schema_version` не 1 и не 2,
    ///   `units != "mm"`, пустой список `features`, повторный/нулевой `id` в
    ///   v2 или `rollback` больше длины истории.
    pub fn from_json(json: &str) -> Result<Part, CadError> {
        let mut part: Part = serde_json::from_str(json)?;
        part.validate_and_migrate()?;
        Ok(part)
    }

    /// Сериализует деталь в компактный JSON (`schema_version: 2`).
    ///
    /// # Errors
    /// [`CadError::Json`], если значения не сериализуются (например, `NaN`
    /// в координатах).
    pub fn to_json(&self) -> Result<String, CadError> {
        Ok(serde_json::to_string(self)?)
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
            let is_first = solid.is_none();
            match apply_kind(solid.as_ref(), feature) {
                Ok(next) => solid = Some(next),
                Err(err) => {
                    error = Some(err);
                    break;
                }
            }
            debug_assert!(is_first || solid.is_some());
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

    /// Внутренний построитель: возвращает отчёт и первичную ошибку в виде
    /// [`CadError`], чтобы [`Part::evaluate`] сохранял её вариант
    /// (`InvalidParameter`/`BooleanFailed`/`SketchUnsatisfied`).
    fn build_report(&self) -> (EvalReport, Option<CadError>) {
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
            match apply_kind(solid.as_ref(), feature) {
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
        let min_next = max_id + 1;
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

        // Файл всегда читаем как актуальную схему.
        self.schema_version = SCHEMA_VERSION;
        Ok(())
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

/// Применяет одну фичу к накопленному телу (или строит первое тело).
///
/// Если `solid` пуст и фича — примитив не режима `add` или операция над
/// телом, возвращается `InvalidParameter` (деталь не из чего строить).
fn apply_kind(solid: Option<&Solid>, feature: &Feature) -> Result<Solid, CadError> {
    let kind = &feature.kind;
    if kind.is_body_operation() {
        return match kind {
            FeatureKind::FilletAll { radius } => {
                fillet::fillet_all_edges(solid_as_body(solid)?, *radius)
            }
            FeatureKind::ChamferAll { distance } => {
                fillet::chamfer_all_edges(solid_as_body(solid)?, *distance)
            }
            _ => unreachable!(),
        };
    }

    let (mode, tool) = build_feature(kind)?;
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
        Some(body) => match mode {
            Mode::Add => boolean::union(body, &tool, BOOLEAN_TOL),
            Mode::Cut => boolean::difference(body, &tool, BOOLEAN_TOL),
            Mode::Intersect => boolean::intersection(body, &tool, BOOLEAN_TOL),
        },
    }
}

/// Тело для операции над телом; если его ещё нет — понятная ошибка.
fn solid_as_body(solid: Option<&Solid>) -> Result<&Solid, CadError> {
    solid.ok_or_else(|| {
        CadError::InvalidParameter(
            "скругление (fillet_all) и фаска (chamfer_all) применяются к уже \
             построенному телу и не могут быть первой фичей"
                .to_string(),
        )
    })
}

/// Локальная проверка параметров фичи до записи в историю (add/edit).
///
/// Для примитивов строит инструмент (это проверяет radius/height/размеры/
/// профиль), для операций над телом проверяет только положительность
/// радиуса/расстояния (сама операция требует тела и проверяется при
/// построении).
///
/// # Errors
/// [`CadError::InvalidParameter`] — параметры фичи некорректны.
pub fn validate_kind(kind: &FeatureKind) -> Result<(), CadError> {
    match kind {
        FeatureKind::FilletAll { radius } => {
            positive("radius", *radius)?;
            Ok(())
        }
        FeatureKind::ChamferAll { distance } => {
            positive("distance", *distance)?;
            Ok(())
        }
        _ => {
            let _ = build_feature(kind)?;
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

/// Строит примитив фичи и возвращает его режим применения.
///
/// [`FeatureKind::FilletAll`] и [`FeatureKind::ChamferAll`] — операции над
/// телом, а не примитивы: сюда они попадать не должны, поэтому возвращают
/// ошибку, а не панику.
fn build_feature(kind: &FeatureKind) -> Result<(Mode, Solid), CadError> {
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
            at,
            mode,
        } => (*mode, build_extrude(profile, *height, *at)?),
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
        FeatureKind::FilletAll { .. } | FeatureKind::ChamferAll { .. } => {
            return Err(CadError::InvalidParameter(
                "скругление (fillet_all) и фаска (chamfer_all) применяются к готовому телу и не \
                 могут быть первой фичей"
                    .to_string(),
            ));
        }
    };
    Ok((mode, solid))
}

/// Строит тело выдавливанием 2D-профиля [`Profile`] вдоль `+Z`.
///
/// Профиль разворачивается в 3D в плоскости `z = at[2]`, выдавливается на
/// `height` и сдвигается на `(at[0], at[1])` в плоскости `XY`.
fn build_extrude(profile: &Profile, height: f64, at: [f64; 3]) -> Result<Solid, CadError> {
    let height = positive("height", height)?;
    kernel::point(at)?;

    let edges = profile_edges(profile, at[2])?;
    let solid = Solid::extrude(&edges, DVec3::Z * height).map_err(|_| CadError::BooleanFailed)?;
    Ok(solid.translate(DVec3::new(at[0], at[1], 0.0)))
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

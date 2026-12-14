//! Параметрическая модель детали, описанная JSON.
//!
//! Деталь — упорядоченный список [`Feature`]. Первая фича создаёт тело и
//! обязана быть режима [`Mode::Add`]; каждая следующая применяется к
//! накопленному телу:
//! - [`Mode::Add`] — [`boolean::union`];
//! - [`Mode::Cut`] — [`boolean::difference`];
//! - [`Mode::Intersect`] — [`boolean::intersection`].
//!
//! Фичи [`Feature::FilletAll`] и [`Feature::ChamferAll`] — не примитивы, а
//! операции над текущим телом ([`fillet::fillet_all_edges`] и
//! [`fillet::chamfer_all_edges`]); они не имеют `mode` и не могут быть первой
//! фичей детали.
//!
//! Геометрия строится функциями [`kernel`] и [`cadrum::Solid::extrude`] на
//! точном B-rep `cadrum` (OpenCASCADE): `segments` валидируется ядром, но на
//! B-rep не влияет.
//!
//! # Формат JSON
//!
//! ```json
//! {
//!   "schema_version": 1,
//!   "name": "фланец",
//!   "units": "mm",
//!   "features": [
//!     { "type": "cylinder", "radius": 20.0, "height": 10.0, "at": [0, 0, 0], "mode": "add" },
//!     { "type": "cylinder", "radius": 8.0, "height": 20.0, "at": [0, 0, -5], "mode": "cut" }
//!   ]
//! }
//! ```
//!
//! Выдавливание 2D-профиля ([`Feature::Extrude`]) и фичи [`Profile`]:
//!
//! ```json
//! {
//!   "schema_version": 1,
//!   "name": "пластина",
//!   "units": "mm",
//!   "features": [
//!     { "type": "extrude", "height": 2.0, "at": [0, 0, 0], "mode": "add",
//!       "profile": {
//!         "type": "plate",
//!         "outer": [[-40, -30], [40, -30], [40, 30], [-40, 30]],
//!         "holes": [{ "radius": 15.0, "center": [0, 0] }]
//!       } },
//!     { "type": "fillet_all", "radius": 2.0 }
//!   ]
//! }
//! ```
//!
//! Режим (`mode`) по умолчанию — `add`, координаты `at` — `[0, 0, 0]`,
//! `segments` — [`DEFAULT_SEGMENTS`].

use serde::{Deserialize, Serialize};

use cadrum::{DVec3, Edge, Solid};

use crate::boolean;
use crate::error::CadError;
use crate::fillet;
use crate::kernel;

/// Допуск булевых операций при вычислении детали.
///
/// `cadrum` не передаёт его в OpenCASCADE (точность задаётся внутренними
/// допусками OCCT), но API требует положительное конечное значение.
pub const BOOLEAN_TOL: f64 = 1.0e-4;

/// `segments` по умолчанию, если поле не указано в JSON.
pub const DEFAULT_SEGMENTS: u32 = 64;

/// Версия схемы JSON, которую понимает этот модуль.
pub const SCHEMA_VERSION: u32 = 1;

/// Единицы измерения, поддерживаемые модулем.
pub const UNITS_MM: &str = "mm";

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

fn default_units() -> String {
    UNITS_MM.to_string()
}

fn default_segments() -> u32 {
    DEFAULT_SEGMENTS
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
/// [`Feature::Extrude`].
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

/// Фича детали в целевых координатах.
///
/// Позиционирование `at` — как у функций [`kernel`]: для `Box` — центр,
/// для `Cylinder`/`Cone`/`Extrude` — центр основания (ось `Z`), для `Sphere` —
/// центр.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Feature {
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

impl Feature {
    /// `true`, если фича — операция над телом, а не примитив с `mode`.
    fn is_body_operation(&self) -> bool {
        matches!(self, Feature::FilletAll { .. } | Feature::ChamferAll { .. })
    }
}

/// Параметрическая деталь: метаданные и упорядоченный список фич.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// Версия схемы JSON; поддерживается только [`SCHEMA_VERSION`].
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Человекочитаемое имя детали.
    pub name: String,
    /// Единицы измерения; поддерживаются только [`UNITS_MM`].
    #[serde(default = "default_units")]
    pub units: String,
    /// Фичи в порядке применения; не может быть пустым.
    pub features: Vec<Feature>,
}

impl Part {
    /// Разбирает деталь из JSON и проверяет метаданные модели.
    ///
    /// # Errors
    /// - [`CadError::Json`] — синтаксическая или структурная ошибка JSON;
    /// - [`CadError::InvalidParameter`] — `schema_version != 1`, `units != "mm"`
    ///   или пустой список `features`.
    pub fn from_json(json: &str) -> Result<Part, CadError> {
        let part: Part = serde_json::from_str(json)?;
        part.validate_meta()?;
        Ok(part)
    }

    /// Сериализует деталь в компактный JSON.
    ///
    /// # Errors
    /// [`CadError::Json`], если значения не сериализуются (например, `NaN`
    /// в координатах).
    pub fn to_json(&self) -> Result<String, CadError> {
        Ok(serde_json::to_string(self)?)
    }

    /// Строит тело детали: первая фича — `Add`, остальные применяются по режиму.
    ///
    /// # Errors
    /// - [`CadError::InvalidParameter`] — пустой список фич, первая фича не
    ///   `Add`, первая фича — `FilletAll`/`ChamferAll` или параметры фичи
    ///   некорректны (проверяют [`kernel`] и [`build_extrude`]);
    /// - [`CadError::BooleanFailed`] — булева операция не дала одно тело,
    ///   выдавливание не удалось или скругление/фаска не вмещаются в геометрию.
    pub fn evaluate(&self) -> Result<Solid, CadError> {
        let (first, rest) = self.features.split_first().ok_or_else(|| {
            CadError::InvalidParameter(
                "features: деталь должна содержать хотя бы одну фичу".to_string(),
            )
        })?;

        if first.is_body_operation() {
            return Err(CadError::InvalidParameter(
                "features[0]: скругление (fillet_all) и фаска (chamfer_all) применяются к уже \
                 построенному телу и не могут быть первой фичей"
                    .to_string(),
            ));
        }

        let (first_mode, mut solid) = build_feature(first)?;
        if first_mode != Mode::Add {
            return Err(CadError::InvalidParameter(format!(
                "features[0]: первая фича должна быть режима add (сейчас {}), иначе деталь не из чего строить",
                mode_name(first_mode)
            )));
        }

        for feature in rest {
            solid = match feature {
                Feature::FilletAll { radius } => fillet::fillet_all_edges(&solid, *radius)?,
                Feature::ChamferAll { distance } => fillet::chamfer_all_edges(&solid, *distance)?,
                primitive => {
                    let (mode, tool) = build_feature(primitive)?;
                    match mode {
                        Mode::Add => boolean::union(&solid, &tool, BOOLEAN_TOL)?,
                        Mode::Cut => boolean::difference(&solid, &tool, BOOLEAN_TOL)?,
                        Mode::Intersect => boolean::intersection(&solid, &tool, BOOLEAN_TOL)?,
                    }
                }
            };
        }

        Ok(solid)
    }

    /// Проверяет версию схемы, единицы и непустой список фич.
    fn validate_meta(&self) -> Result<(), CadError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(CadError::InvalidParameter(format!(
                "schema_version: поддерживается только {SCHEMA_VERSION}, получено {}",
                self.schema_version
            )));
        }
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
        Ok(())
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
/// [`Feature::FilletAll`] и [`Feature::ChamferAll`] — операции над телом, а не
/// примитивы: сюда они попадать не должны, поэтому возвращают ошибку, а не
/// панику (первую фичу `evaluate` отсекает отдельно).
fn build_feature(feature: &Feature) -> Result<(Mode, Solid), CadError> {
    let (mode, solid) = match feature {
        Feature::Box { size, at, mode } => (*mode, kernel::make_box(*size, *at)?),
        Feature::Cylinder {
            radius,
            height,
            segments,
            at,
            mode,
        } => (
            *mode,
            kernel::make_cylinder(*radius, *height, *segments, *at)?,
        ),
        Feature::Sphere {
            radius,
            segments,
            at,
            mode,
        } => (*mode, kernel::make_sphere(*radius, *segments, *at)?),
        Feature::Cone {
            radius,
            height,
            segments,
            at,
            mode,
        } => (*mode, kernel::make_cone(*radius, *height, *segments, *at)?),
        Feature::Extrude {
            profile,
            height,
            at,
            mode,
        } => (*mode, build_extrude(profile, *height, *at)?),
        Feature::FilletAll { .. } | Feature::ChamferAll { .. } => {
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

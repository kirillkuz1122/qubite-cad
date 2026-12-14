//! Параметрическая модель детали, описанная JSON.
//!
//! Деталь — упорядоченный список [`Feature`] (примитивов). Первая фича
//! создаёт тело и обязана быть режима [`Mode::Add`]; каждая следующая
//! применяется к накопленному телу:
//! - [`Mode::Add`] — [`boolean::union`];
//! - [`Mode::Cut`] — [`boolean::difference`];
//! - [`Mode::Intersect`] — [`boolean::intersection`].
//!
//! Геометрия строится функциями [`kernel`] на точном B-rep `cadrum`
//! (OpenCASCADE): `segments` валидируется ядром, но на B-rep не влияет.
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
//! Режим (`mode`) по умолчанию — `add`, координаты `at` — `[0, 0, 0]`,
//! `segments` — [`DEFAULT_SEGMENTS`].

use serde::{Deserialize, Serialize};

use cadrum::Solid;

use crate::boolean;
use crate::error::CadError;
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

/// Примитив детали в целевых координатах.
///
/// Позиционирование `at` — как у функций [`kernel`]: для `Box` — центр,
/// для `Cylinder`/`Cone` — центр основания (ось `Z`), для `Sphere` — центр.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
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
    ///   `Add` или параметры фичи некорректны (проверяет [`kernel`]);
    /// - [`CadError::BooleanFailed`] — булева операция не дала одно тело.
    pub fn evaluate(&self) -> Result<Solid, CadError> {
        let (first, rest) = self.features.split_first().ok_or_else(|| {
            CadError::InvalidParameter(
                "features: деталь должна содержать хотя бы одну фичу".to_string(),
            )
        })?;

        let (first_mode, mut solid) = build_feature(first)?;
        if first_mode != Mode::Add {
            return Err(CadError::InvalidParameter(format!(
                "features[0]: первая фича должна быть режима add (сейчас {}), иначе деталь не из чего строить",
                mode_name(first_mode)
            )));
        }

        for feature in rest {
            let (mode, tool) = build_feature(feature)?;
            solid = match mode {
                Mode::Add => boolean::union(&solid, &tool, BOOLEAN_TOL)?,
                Mode::Cut => boolean::difference(&solid, &tool, BOOLEAN_TOL)?,
                Mode::Intersect => boolean::intersection(&solid, &tool, BOOLEAN_TOL)?,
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

/// Строит примитив фичи и возвращает его режим применения.
fn build_feature(feature: &Feature) -> Result<(Mode, Solid), CadError> {
    let (mode, solid) = match *feature {
        Feature::Box { size, at, mode } => (mode, kernel::make_box(size, at)?),
        Feature::Cylinder {
            radius,
            height,
            segments,
            at,
            mode,
        } => (mode, kernel::make_cylinder(radius, height, segments, at)?),
        Feature::Sphere {
            radius,
            segments,
            at,
            mode,
        } => (mode, kernel::make_sphere(radius, segments, at)?),
        Feature::Cone {
            radius,
            height,
            segments,
            at,
            mode,
        } => (mode, kernel::make_cone(radius, height, segments, at)?),
    };
    Ok((mode, solid))
}

/// Имя режима для сообщений об ошибках (совпадает с JSON).
fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Add => "add",
        Mode::Cut => "cut",
        Mode::Intersect => "intersect",
    }
}

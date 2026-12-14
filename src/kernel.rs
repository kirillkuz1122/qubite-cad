//! Примитивы ядра Qubite CAD: параллелепипед, цилиндр, сфера, конус.
//!
//! Все функции строят точный B-rep (`cadrum` 0.9 / статически слинкованный
//! headless OpenCASCADE 8.0.2) сразу в целевых координатах: примитив создаётся
//! в начале координат и смещается жёсткой трансформацией `translate`, поэтому
//! топология не пересобирается вручную.
//!
//! Соглашения по позиционированию (`at`):
//! - [`make_box`] — центр габаритной области;
//! - [`make_cylinder`] и [`make_cone`] — центр основания, ось `Z`,
//!   тело растёт в сторону `+Z`;
//! - [`make_sphere`] — центр сферы.
//!
//! Параметр `segments` валидируется (`>= 3`) и **игнорируется**: в
//! OpenCASCADE круг, сфера и конус — точные поверхности вращения, число
//! сегментов на B-rep не влияет. Параметр сохранён ради стабильности API и
//! зарезервирован под настройку тесселяции при экспорте в сетку (STL).

use cadrum::{DVec3, Solid};

use crate::error::CadError;

/// Проверяет, что значение — положительное конечное число.
fn positive(name: &str, value: f64) -> Result<f64, CadError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "{name}: ожидается положительное конечное число, получено {value}"
        )));
    }
    Ok(value)
}

/// Проверяет, что число сегментов достаточно для замкнутого профиля.
///
/// В `cadrum` сегменты не используются (поверхности точные), но значение
/// проверяется, чтобы вызывающий код не полагался на молчаливое игнорирование
/// заведомо некорректного параметра.
fn check_segments(segments: u32) -> Result<(), CadError> {
    if segments < 3 {
        return Err(CadError::InvalidParameter(format!(
            "segments: ожидается не меньше 3, получено {segments}"
        )));
    }
    Ok(())
}

/// Проверяет координаты точки позиционирования и переводит их в [`DVec3`].
pub(crate) fn point(at: [f64; 3]) -> Result<DVec3, CadError> {
    for (axis, value) in ["x", "y", "z"].iter().zip(at.iter()) {
        if !value.is_finite() {
            return Err(CadError::InvalidParameter(format!(
                "at.{axis}: координата должна быть конечным числом, получено {value}"
            )));
        }
    }
    Ok(DVec3::new(at[0], at[1], at[2]))
}

/// Параллелепипед с размерами `size` (`X`, `Y`, `Z`) и центром в `at`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если какой-то размер не положителен или
/// координата `at` не является конечным числом.
pub fn make_box(size: [f64; 3], at: [f64; 3]) -> Result<Solid, CadError> {
    let sx = positive("size.x", size[0])?;
    let sy = positive("size.y", size[1])?;
    let sz = positive("size.z", size[2])?;
    let center = point(at)?;

    // `Solid::cube` принимает два противоположных угла, а не центр и размеры.
    let half = DVec3::new(sx / 2.0, sy / 2.0, sz / 2.0);
    Ok(Solid::cube(center - half, center + half))
}

/// Цилиндр радиуса `radius` и высоты `height`; ось `Z`, центр основания в `at`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если `radius`/`height` не положительны,
/// `segments < 3` или координата `at` не конечна.
pub fn make_cylinder(
    radius: f64,
    height: f64,
    segments: u32,
    at: [f64; 3],
) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    let height = positive("height", height)?;
    check_segments(segments)?;
    let base = point(at)?;

    // Ось и высота задаются одним вектором: начало — в центре основания.
    Ok(Solid::cylinder(radius, DVec3::Z * height).translate(base))
}

/// Сфера радиуса `radius` с центром в `at`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если `radius` не положителен,
/// `segments < 3` или координата `at` не конечна.
pub fn make_sphere(radius: f64, segments: u32, at: [f64; 3]) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    check_segments(segments)?;
    let center = point(at)?;

    Ok(Solid::sphere(radius).translate(center))
}

/// Конус радиуса `radius` и высоты `height`; ось `Z`, центр основания в `at`,
/// вершина в `at + (0, 0, height)`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если `radius`/`height` не положительны,
/// `segments < 3` или координата `at` не конечна.
pub fn make_cone(radius: f64, height: f64, segments: u32, at: [f64; 3]) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    let height = positive("height", height)?;
    check_segments(segments)?;
    let base = point(at)?;

    // `cone(r1, r2, height)`: r2 = 0 — вершина, а не усечённый конус.
    Ok(Solid::cone(radius, 0.0, DVec3::Z * height).translate(base))
}

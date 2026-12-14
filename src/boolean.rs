//! Булевы операции над [`Solid`] (объединение, разность, пересечение).
//!
//! Реализация — тонкая обёртка над `truck-shapeops`:
//! - [`union`] → [`truck_shapeops::or`];
//! - [`intersection`] → [`truck_shapeops::and`];
//! - [`difference`] → `A ∧ ¬B`, то есть [`truck_shapeops::and`] с инвертированной копией `b`.
//!
//! # Ограничения `truck-shapeops` 0.4
//!
//! - Поддерживаются только **трансверсальные** пересечения граней. Если грани касаются
//!   (общая плоскость, ребро или вершина без пересечения тел по объёму), операция может
//!   вернуть `None` или геометрически неверный результат — это ограничение движка, а не
//!   обёртки.
//! - Производительность: пересечения ищутся прямым перебором пар граней с триангуляцией
//!   (`truck_meshalgo`) без BSP/octree, поэтому время растёт как `O(n·m)` по числу граней.
//!   На десятках граней это доли секунды, на сотнях — уже секунды.
//! - Допуск `tol` должен быть не меньше `truck::TOLERANCE` (1e-6): сам движок паникует на
//!   меньших значениях (`nonpositive_tolerance!`), поэтому такие значения отсекаются здесь
//!   как [`CadError::InvalidParameter`].
//! - Результат — новое тело; входные `Solid` не изменяются.

use truck_modeling::Solid;
use truck_shapeops::{and, or};

use crate::error::CadError;

/// Минимальный допуск, который принимает `truck-shapeops`
/// (`truck_base::tolerance::TOLERANCE`, реэкспортируется как `truck_modeling::base::TOLERANCE`).
///
/// Меньшие значения приводят к `assert!` внутри `truck-shapeops`, поэтому отсекаются до вызова.
const MIN_TOL: f64 = truck_modeling::base::TOLERANCE;

/// Проверяет допуск булевой операции.
///
/// Требования: конечное число, строго больше нуля и не меньше [`MIN_TOL`].
fn validate_tol(tol: f64) -> Result<(), CadError> {
    if !tol.is_finite() || tol <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "tolerance must be a positive finite number, got {tol}"
        )));
    }
    if tol < MIN_TOL {
        return Err(CadError::InvalidParameter(format!(
            "tolerance {tol} is below truck minimum tolerance {MIN_TOL}"
        )));
    }
    Ok(())
}

/// Количество граней во всех оболочках тела.
fn face_count(solid: &Solid) -> usize {
    solid.boundaries().iter().map(|shell| shell.face_iter().count()).sum()
}

/// Проверяет, что тело пригодно как вход булевой операции.
///
/// `truck-shapeops` разыменовывает первую оболочку без проверки, поэтому пустое тело
/// (без оболочек или с пустыми оболочками) отсекается заранее.
fn validate_solid(solid: &Solid) -> Result<(), CadError> {
    if solid.boundaries().is_empty() || face_count(solid) == 0 {
        return Err(CadError::BooleanFailed);
    }
    Ok(())
}

/// Превращает результат `truck-shapeops` в `Result`, отбраковывая пустую геометрию.
///
/// `truck-shapeops` возвращает `None` при неудаче пересечения и `Some`, но с пустым телом,
/// когда пересечение оказалось пустым (например, `AND` двух непересекающихся тел).
/// Оба случая для вызывающего кода одинаковы — [`CadError::BooleanFailed`].
fn finish(result: Option<Solid>) -> Result<Solid, CadError> {
    let solid = result.ok_or(CadError::BooleanFailed)?;
    if solid.boundaries().is_empty() || face_count(&solid) == 0 {
        return Err(CadError::BooleanFailed);
    }
    Ok(solid)
}

/// Объединение двух тел: `a ∪ b`.
///
/// # Errors
///
/// - [`CadError::InvalidParameter`] — `tol` не положителен, не конечен или меньше 1e-6;
/// - [`CadError::BooleanFailed`] — движок не смог построить результат (вырожденная
///   геометрия, касательные грани) или результат пуст.
pub fn union(a: &Solid, b: &Solid, tol: f64) -> Result<Solid, CadError> {
    validate_tol(tol)?;
    validate_solid(a)?;
    validate_solid(b)?;
    finish(or(a, b, tol))
}

/// Разность двух тел: `a ∖ b` = `a ∧ ¬b`.
///
/// # Errors
///
/// См. [`union`].
pub fn difference(a: &Solid, b: &Solid, tol: f64) -> Result<Solid, CadError> {
    validate_tol(tol)?;
    validate_solid(a)?;
    validate_solid(b)?;
    // `not` инвертирует ориентацию граней у копии: входное тело `b` остаётся нетронутым.
    let mut inverted_b = b.clone();
    inverted_b.not();
    finish(and(a, &inverted_b, tol))
}

/// Пересечение двух тел: `a ∩ b`.
///
/// # Errors
///
/// См. [`union`]. Пустое пересечение (тела не соприкасаются) — это
/// [`CadError::BooleanFailed`].
pub fn intersection(a: &Solid, b: &Solid, tol: f64) -> Result<Solid, CadError> {
    validate_tol(tol)?;
    validate_solid(a)?;
    validate_solid(b)?;
    finish(and(a, b, tol))
}

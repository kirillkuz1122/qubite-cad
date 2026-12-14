//! Булевы операции над [`Solid`] (объединение, разность, пересечение).
//!
//! Реализация — тонкая обёртка над `cadrum` (`Boolean` = ленивое дерево
//! выражений, вычисляемое одним проходом `BOPAlgo_CellsBuilder` из
//! OpenCASCADE 8.0.2):
//! - [`union`] → `a + b`;
//! - [`difference`] → `a - b`;
//! - [`intersection`] → `a * b`.
//!
//! # Ограничения и отличия от `truck-shapeops`
//!
//! - OpenCASCADE корректно обрабатывает **касательные** грани, рёбра и вершины
//!   (общая плоскость, касание по линии), на которых старый движок падал или
//!   возвращал `None`.
//! - Допуск `tol` сохранён в сигнатуре ради совместимости API, валидируется
//!   (`> 0`, конечное число) и **не используется**: точность булевых операций
//!   задаётся внутренними допусками OCCT (`Precision::Confusion`, 1e-7) и не
//!   настраивается через `cadrum`.
//! - `cadrum` возвращает `Vec<Solid>`: результат может распасться на несколько
//!   тел (например, объединение непересекающихся тел или разность, разрезающая
//!   тело на части). Наш API возвращает одно тело, поэтому такой результат —
//!   [`CadError::BooleanFailed`]. Пустой результат (непересекающиеся тела в
//!   `intersection`) — тоже [`CadError::BooleanFailed`].
//! - Результат — новое тело; входные `Solid` не изменяются.

use cadrum::Solid;

use crate::error::CadError;

/// Проверяет допуск булевой операции.
///
/// Требования: конечное число, строго больше нуля. Верхняя граница не
/// проверяется: `tol` в `cadrum` не передаётся.
fn validate_tol(tol: f64) -> Result<(), CadError> {
    if !tol.is_finite() || tol <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "tolerance must be a positive finite number, got {tol}"
        )));
    }
    Ok(())
}

/// Приводит результат вычисления `cadrum` к одному телу.
///
/// Ошибки движка (в том числе `NotOne(n)` — результат распался на несколько
/// тел или пуст) и пустой список тел означают одно и то же для вызывающего
/// кода: [`CadError::BooleanFailed`].
fn finish(result: Result<Vec<Solid>, cadrum::Error>) -> Result<Solid, CadError> {
    match result {
        Ok(mut solids) if solids.len() == 1 => Ok(solids.pop().expect("len == 1")),
        Ok(_) => Err(CadError::BooleanFailed),
        Err(_) => Err(CadError::BooleanFailed),
    }
}

/// Объединение двух тел: `a ∪ b`.
///
/// # Errors
///
/// - [`CadError::InvalidParameter`] — `tol` не положителен или не конечен;
/// - [`CadError::BooleanFailed`] — движок не смог построить результат или
///   результат распался на несколько несвязных тел.
pub fn union(a: &Solid, b: &Solid, tol: f64) -> Result<Solid, CadError> {
    validate_tol(tol)?;
    finish((a + b).build_vec())
}

/// Разность двух тел: `a ∖ b`.
///
/// # Errors
///
/// См. [`union`].
pub fn difference(a: &Solid, b: &Solid, tol: f64) -> Result<Solid, CadError> {
    validate_tol(tol)?;
    // Оператор `-` не меняет входные тела: `Boolean` хранит ссылки на них.
    finish((a - b).build_vec())
}

/// Пересечение двух тел: `a ∩ b`.
///
/// # Errors
///
/// См. [`union`]. Пустое пересечение (тела не соприкасаются) — это
/// [`CadError::BooleanFailed`].
pub fn intersection(a: &Solid, b: &Solid, tol: f64) -> Result<Solid, CadError> {
    validate_tol(tol)?;
    finish((a * b).build_vec())
}

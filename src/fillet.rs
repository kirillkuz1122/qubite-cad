//! Скругления (fillet) и фаски (chamfer) рёбер [`Solid`].
//!
//! Реализация — тонкая обёртка над нативными операциями `cadrum`
//! (OpenCASCADE 8.0.2):
//! - [`fillet_all_edges`] → `Solid::fillet_edges(radius, iter_edge())`;
//! - [`chamfer_all_edges`] → `Solid::chamfer_edges(distance, iter_edge())`;
//! - `*_top_edges` — те же операции, но только по рёбрам, оба конца которых
//!   лежат на заданной высоте `z` (порог 1e-6, как в примерах `cadrum`).
//!
//! # Ограничения
//!
//! - `radius`/`distance` должны быть положительными конечными числами,
//!   иначе [`CadError::InvalidParameter`]; верхняя граница не проверяется —
//!   если геометрия не вмещает радиус, `cadrum` возвращает ошибку.
//! - При слишком большом радиусе/расстоянии (например, больше половины
//!   стороны куба) операция не паникнет, а вернёт [`CadError::BooleanFailed`].
//! - Входной `Solid` не изменяется: каждая операция строит новое тело.

use cadrum::{Edge, Solid};

use crate::error::CadError;

/// Проверяет, что параметр операции — положительное конечное число.
fn positive(name: &str, value: f64) -> Result<f64, CadError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "{name}: ожидается положительное конечное число, получено {value}"
        )));
    }
    Ok(value)
}

/// Скругляет все рёбра тела радиусом `radius`.
///
/// # Errors
/// - [`CadError::InvalidParameter`] — `radius` не положителен или не конечен;
/// - [`CadError::BooleanFailed`] — `cadrum` не смог построить скругление
///   (радиус не вмещается в геометрию, вырожденные рёбра).
pub fn fillet_all_edges(solid: &Solid, radius: f64) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    run(|| solid.fillet_edges(radius, solid.iter_edge()))
}

/// Снимает фаску со всех рёбер тела на расстоянии `distance`.
///
/// # Errors
/// См. [`fillet_all_edges`].
pub fn chamfer_all_edges(solid: &Solid, distance: f64) -> Result<Solid, CadError> {
    let distance = positive("distance", distance)?;
    run(|| solid.chamfer_edges(distance, solid.iter_edge()))
}

/// Скругляет рёбра, оба конца которых лежат на высоте `z`.
///
/// Порог сравнения высоты — `1e-6`. Для параллелепипеда из [`make_box`]
/// высота верхней грани равна `at.z + size.z / 2.0`.
///
/// # Errors
/// См. [`fillet_all_edges`].
pub fn fillet_top_edges(solid: &Solid, radius: f64, z: f64) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    let edges = edges_at_z(solid, z);
    run(|| solid.fillet_edges(radius, edges))
}

/// Снимает фаску с рёбер, оба конца которых лежат на высоте `z`.
///
/// # Errors
/// См. [`fillet_all_edges`].
pub fn chamfer_top_edges(solid: &Solid, distance: f64, z: f64) -> Result<Solid, CadError> {
    let distance = positive("distance", distance)?;
    let edges = edges_at_z(solid, z);
    run(|| solid.chamfer_edges(distance, edges))
}

/// Рёбра, у которых обе точки-конца близки к высоте `z` (порог 1e-6).
fn edges_at_z(solid: &Solid, z: f64) -> impl Iterator<Item = &Edge> {
    let tol = 1e-6;
    solid.iter_edge().filter(move |e| {
        [e.start_point(), e.end_point()]
            .iter()
            .all(|p| (p.z - z).abs() < tol)
    })
}

/// Прогоняет нативную операцию `cadrum`, сводя ошибку к [`CadError::BooleanFailed`].
fn run(op: impl FnOnce() -> Result<Solid, cadrum::Error>) -> Result<Solid, CadError> {
    // Ошибки движка (слишком большой радиус/расстояние, невмещающаяся
    // геометрия) для вызывающего кода эквивалентны невозможности построить
    // результат булевой операции.
    op().map_err(|_| CadError::BooleanFailed)
}

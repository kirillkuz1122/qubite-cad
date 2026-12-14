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

use cadrum::{DVec3, Edge, Solid};

use crate::error::CadError;
use crate::part::EdgeSelector;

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

/// Разрешает [`EdgeSelector`] против текущего тела в список его рёбер.
///
/// - `Indices` — 0-based позиции в порядке `Solid::iter_edge()` (повторы
///   отбрасываются, выход за диапазон — [`CadError::InvalidParameter`]);
/// - `At` — рёбра, у которых середина **или** обе вершины не дальше `tol` от
///   точки;
/// - `Dir` — рёбра, направление которых параллельно `dir` (синус угла
///   `|d̂ × dir̂| <= tol`, противоположное направление тоже подходит).
///
/// Пустой результат — [`CadError::InvalidParameter`] (явно выбранный, но
/// ничего не выбравший селектор не должен молча превращаться в no-op).
///
/// # Errors
/// [`CadError::InvalidParameter`] — битые параметры селектора, индекс ребра
/// вне диапазона или селектор не выбрал ни одного ребра.
pub fn resolve_edges<'a>(
    solid: &'a Solid,
    selector: &EdgeSelector,
) -> Result<Vec<&'a Edge>, CadError> {
    let edges: Vec<&Edge> = match selector {
        EdgeSelector::Indices { indices } => {
            if indices.is_empty() {
                return Err(CadError::InvalidParameter(
                    "edges.indices: список индексов рёбер не должен быть пустым".to_string(),
                ));
            }
            let all: Vec<&Edge> = solid.iter_edge().collect();
            let mut picked: Vec<&Edge> = Vec::new();
            for &index in indices {
                let Some(edge) = all.get(index) else {
                    return Err(CadError::InvalidParameter(format!(
                        "edges.indices: ребро #{index} не существует (в теле {} рёбер)",
                        all.len()
                    )));
                };
                if !picked.iter().any(|existing| existing.id() == edge.id()) {
                    picked.push(edge);
                }
            }
            picked
        }
        EdgeSelector::At { at, tol } => {
            for (axis, value) in ["x", "y", "z"].iter().zip(at.iter()) {
                if !value.is_finite() {
                    return Err(CadError::InvalidParameter(format!(
                        "edges.at.{axis}: координата должна быть конечным числом, получено {value}"
                    )));
                }
            }
            let tol = positive("edges.tol", *tol)?;
            let point = DVec3::new(at[0], at[1], at[2]);
            solid
                .iter_edge()
                .filter(|edge| {
                    let start = edge.start_point();
                    let end = edge.end_point();
                    let middle = (start + end) / 2.0;
                    let near_middle = middle.distance(point) <= tol;
                    let near_ends = start.distance(point) <= tol && end.distance(point) <= tol;
                    near_middle || near_ends
                })
                .collect()
        }
        EdgeSelector::Dir { dir, tol } => {
            let tol = positive("edges.tol", *tol)?;
            let raw = DVec3::new(dir[0], dir[1], dir[2]);
            if dir.iter().any(|value| !value.is_finite()) || raw.length() <= 1.0e-12 {
                return Err(CadError::InvalidParameter(
                    "edges.dir: ожидается ненулевой конечный вектор направления".to_string(),
                ));
            }
            let axis = raw.normalize();
            solid
                .iter_edge()
                .filter(|edge| {
                    let direction = edge.end_point() - edge.start_point();
                    let length = direction.length();
                    length > 1.0e-9 && direction.normalize().cross(axis).length() <= tol
                })
                .collect()
        }
    };
    if edges.is_empty() {
        return Err(CadError::InvalidParameter(format!(
            "edges: селектор не выбрал ни одного ребра ({selector:?})"
        )));
    }
    Ok(edges)
}

/// Скругляет рёбра, выбранные селектором `selector`, радиусом `radius`.
///
/// # Errors
/// См. [`fillet_all_edges`] и [`resolve_edges`].
pub fn fillet_selected_edges(
    solid: &Solid,
    radius: f64,
    selector: &EdgeSelector,
) -> Result<Solid, CadError> {
    let radius = positive("radius", radius)?;
    let edges = resolve_edges(solid, selector)?;
    run(|| solid.fillet_edges(radius, edges))
}

/// Снимает фаску на рёбрах, выбранных селектором `selector`, расстоянием `distance`.
///
/// # Errors
/// См. [`fillet_all_edges`] и [`resolve_edges`].
pub fn chamfer_selected_edges(
    solid: &Solid,
    distance: f64,
    selector: &EdgeSelector,
) -> Result<Solid, CadError> {
    let distance = positive("distance", distance)?;
    let edges = resolve_edges(solid, selector)?;
    run(|| solid.chamfer_edges(distance, edges))
}

/// Прогоняет нативную операцию `cadrum`, сводя ошибку к [`CadError::BooleanFailed`].
fn run(op: impl FnOnce() -> Result<Solid, cadrum::Error>) -> Result<Solid, CadError> {
    // Ошибки движка (слишком большой радиус/расстояние, невмещающаяся
    // геометрия) для вызывающего кода эквивалентны невозможности построить
    // результат булевой операции.
    op().map_err(|_| CadError::BooleanFailed)
}

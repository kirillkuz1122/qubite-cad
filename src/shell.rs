//! Оболочка (shell) тела: тонкостенная полость с открытой гранью.
//!
//! Реализация — тонкая обёртка над `cadrum::Solid::shell(thickness, open_faces)`
//! (OpenCASCADE `BRepOffsetAPI_MakeThickSolid`):
//! - отрицательная толщина растит стенку **внутрь** тела (как в Fusion), поэтому
//!   наружный габарит не меняется;
//! - `open_top = true` — снимается верхняя грань с внешней нормалью `+Z`
//!   (оболочка открытая сверху, как корпус/стакан);
//! - `open_top = false` — открытых граней нет, получается замкнутая полость
//!   внутри тела (валидный, но неожиданный кейс).

use cadrum::Solid;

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

/// Строит тонкостенную оболочку тела толщиной `thickness` внутрь.
///
/// При `open_top = true` открывается верхняя грань (внешняя нормаль `+Z`);
/// если такой грани нет — [`CadError::InvalidParameter`]. Геометрический отказ
/// OCCT (слишком толстая стенка, самопересечение) — [`CadError::BooleanFailed`].
///
/// # Errors
/// - [`CadError::InvalidParameter`] — толщина не положительна или не конечна,
///   либо при `open_top = true` в теле не нашлось верхней грани;
/// - [`CadError::BooleanFailed`] — `cadrum`/OCCT не смог построить оболочку.
pub fn shell_solid(solid: &Solid, thickness: f64, open_top: bool) -> Result<Solid, CadError> {
    let thickness = positive("thickness", thickness)?;
    let result = if open_top {
        let open: Vec<_> = solid
            .iter_face()
            .filter(|face| {
                let center = face.center();
                let (_, normal) = face.project(center);
                normal.length() > 0.0 && normal.normalize().z > 0.999
            })
            .collect();
        if open.is_empty() {
            return Err(CadError::InvalidParameter(
                "shell: в теле не найдена верхняя грань (внешняя нормаль +Z) для открытия"
                    .to_string(),
            ));
        }
        solid.shell(-thickness, open)
    } else {
        solid.shell(-thickness, Vec::new())
    };
    result.map_err(|_| CadError::BooleanFailed)
}

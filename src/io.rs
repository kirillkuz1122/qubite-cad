//! Экспорт твёрдого тела (`Solid`) в STEP и бинарный STL.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use truck_meshalgo::prelude::*;
use truck_modeling::Solid;
use truck_polymesh::stl::{self, StlType};
use truck_stepio::out::{self, CompleteStepDisplay, StepHeaderDescriptor};

use crate::error::CadError;

/// Экспортирует тело в STEP (AP203/AP214-подобный обменный файл ISO-10303-21).
///
/// Тело сжимается в [`CompressedSolid`](truck_topology::compress::CompressedSolid),
/// раскладывается в STEP-текст и перед записью проверяется обратным разбором
/// (`ruststep::parser::parse`). Ошибка разбора возвращается как
/// [`CadError::StepValidation`] — невалидный файл на диск не попадает.
pub fn export_step(solid: &Solid, path: &Path) -> Result<(), CadError> {
    let compressed = solid.compress();
    let display = CompleteStepDisplay::new(
        out::StepModel::from(&compressed),
        StepHeaderDescriptor {
            file_name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            organization_system: "Qubite-CAD".to_string(),
            ..Default::default()
        },
    );
    let step_string = display.to_string();

    ruststep::parser::parse(&step_string)
        .map_err(|err| CadError::StepValidation(err.to_string()))?;

    ensure_parent_dir(path)?;
    write_bytes(path, step_string.as_bytes())
}

/// Экспортирует тело в бинарный STL, триангулируя каждую оболочку `solid`.
///
/// Допуск `tolerance` задаёт точность отклонения триангуляции от поверхности
/// (в единицах модели) и обязан быть положительным конечным числом, иначе
/// возвращается [`CadError::InvalidParameter`]. Меши всех оболочек
/// сливаются в один [`PolygonMesh`](truck_polymesh::PolygonMesh).
///
/// Если ни одна грань не дала треугольников, возвращается
/// [`CadError::BooleanFailed`] (вырожденная геометрия) — пустой файл не пишется.
pub fn export_stl(solid: &Solid, path: &Path, tolerance: f64) -> Result<(), CadError> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "stl tolerance must be a positive finite number, got {tolerance}"
        )));
    }

    let mut mesh = PolygonMesh::default();
    for shell in solid.boundaries() {
        // robust_triangulation — вариант триангуляции, который подгоняет
        // параметры граничных кривых под поверхность (см. truck-meshalgo).
        let meshed = shell.robust_triangulation(tolerance);
        let poly = meshed.to_polygon();
        mesh.merge(poly);
    }

    if mesh.faces().triangle_iter().next().is_none() {
        return Err(CadError::BooleanFailed);
    }

    ensure_parent_dir(path)?;
    let mut file = create_file(path)?;
    stl::write(&mesh, &mut file, StlType::Binary).map_err(|err| match err {
        truck_polymesh::errors::Error::FromIO(source) => CadError::Io {
            path: path.to_path_buf(),
            source,
        },
        other => CadError::Io {
            path: path.to_path_buf(),
            source: io::Error::other(other.to_string()),
        },
    })?;
    file.flush().map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Создаёт родительские директории для `path`, если их ещё нет.
fn ensure_parent_dir(path: &Path) -> Result<(), CadError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| CadError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
    }
    Ok(())
}

/// Создаёт (перезаписывает) файл, маппя ошибки в [`CadError::Io`].
fn create_file(path: &Path) -> Result<fs::File, CadError> {
    fs::File::create(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Пишет байты в файл целиком, маппя ошибки в [`CadError::Io`].
fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), CadError> {
    let mut file = create_file(path)?;
    file.write_all(bytes).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    file.flush().map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

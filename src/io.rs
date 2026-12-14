//! Экспорт твёрдого тела (`Solid`) в STEP и бинарный STL.
//!
//! Форматы пишет `cadrum` (OpenCASCADE 8.0.2):
//! - STEP — `Solid::write_step`, с обратным разбором `Solid::read_step`;
//! - STL — `Solid::mesh` (тесселяция с допуском) + `Mesh::write_stl`.

use std::fs;
use std::io::Write;
use std::path::Path;

use cadrum::{Solid, Step, Tessellation};

use crate::error::CadError;

/// Экспортирует тело в STEP (ISO-10303-21).
///
/// Файл пишется через `Solid::write_step`, после чего **читается обратно**
/// (`Solid::read_step`): если разбор не удался или не дал ни одного тела,
/// возвращается [`CadError::StepValidation`]. Родительские директории
/// создаются автоматически.
///
/// # Errors
/// - [`CadError::Io`] — ошибка файловой системы;
/// - [`CadError::StepValidation`] — записанный STEP не прошёл обратный разбор.
pub fn export_step(solid: &Solid, path: &Path) -> Result<(), CadError> {
    ensure_parent_dir(path)?;

    {
        let mut file = create_file(path)?;
        Solid::write_step(std::slice::from_ref(solid), &mut file, Step::default())
            .map_err(|err| map_write_error(err, path))?;
        file.flush().map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }

    // Валидация: файл должен читаться обратно как STEP и содержать тело.
    let mut reader = fs::File::open(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let solids = Solid::read_step(&mut reader, Step::default())
        .map_err(|err| CadError::StepValidation(err.to_string()))?;
    if solids.is_empty() {
        return Err(CadError::StepValidation(
            "записанный STEP не содержит ни одного тела".to_string(),
        ));
    }

    Ok(())
}

/// Экспортирует тело в бинарный STL, триангулируя его с допуском `tolerance`.
///
/// Допуск `tolerance` — максимальное отклонение грани от точной поверхности в
/// единицах модели (абсолютное, не относительное); обязан быть положительным
/// конечным числом, иначе [`CadError::InvalidParameter`]. Создаёт родительские
/// директории автоматически.
///
/// # Errors
/// - [`CadError::InvalidParameter`] — `tolerance` не положителен или не конечен;
/// - [`CadError::BooleanFailed`] — тесселяция не дала ни одного треугольника;
/// - [`CadError::Io`] — ошибка файловой системы.
pub fn export_stl(solid: &Solid, path: &Path, tolerance: f64) -> Result<(), CadError> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "stl tolerance must be a positive finite number, got {tolerance}"
        )));
    }

    let tessellation = Tessellation {
        deflection_linear: tolerance,
        relative_linear: false,
        ..Tessellation::default()
    };
    let mesh = Solid::mesh(std::slice::from_ref(solid), tessellation)
        .map_err(|_| CadError::BooleanFailed)?;
    if mesh.indices.len() < 3 {
        return Err(CadError::BooleanFailed);
    }

    ensure_parent_dir(path)?;
    let mut file = create_file(path)?;
    mesh.write_stl(&mut file).map_err(|err| match err {
        cadrum::Error::Io(source) => CadError::Io {
            path: path.to_path_buf(),
            source,
        },
        // Для STL незаписываемых данных нет: всё, что не I/O, — сбой тесселяции.
        _ => CadError::BooleanFailed,
    })?;
    file.flush().map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Маппит ошибку записи `cadrum` в [`CadError`]: I/O — в [`CadError::Io`],
/// остальное — в [`CadError::StepValidation`].
fn map_write_error(err: cadrum::Error, path: &Path) -> CadError {
    match err {
        cadrum::Error::Io(source) => CadError::Io {
            path: path.to_path_buf(),
            source,
        },
        other => CadError::StepValidation(other.to_string()),
    }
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

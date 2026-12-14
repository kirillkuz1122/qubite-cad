//! Экспорт твёрдого тела (`Solid`) в STEP, бинарный/ASCII STL и 3MF.
//!
//! Форматы пишет `cadrum` (OpenCASCADE 8.0.2):
//! - STEP — `Solid::write_step`, с обратным разбором `Solid::read_step`;
//! - STL — `Solid::mesh` (тесселяция с допуском) + `Mesh::write_stl`;
//! - STL ASCII и 3MF — по треугольной сетке [`tessellate_mesh`].

use std::fs;
use std::io::Write;
use std::path::Path;

use cadrum::{Solid, Step, Tessellation};

use crate::atomic;
use crate::error::CadError;

/// Треугольная сетка в мм: позиции вершин и индексы (по три на треугольник).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TriMesh {
    /// Координаты вершин `[x, y, z]`, мм.
    pub positions: Vec<[f64; 3]>,
    /// Индексы вершин, по три на треугольник (против часовой стрелки снаружи).
    pub indices: Vec<u32>,
}

impl TriMesh {
    /// Число треугольников.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Тесселирует тело тем же путём, что уходит в STL.
    ///
    /// # Errors
    /// - [`CadError::InvalidParameter`] — `tolerance` не положителен или не конечен;
    /// - [`CadError::BooleanFailed`] — тесселяция не дала корректной сетки.
    pub fn from_solid(solid: &Solid, tolerance: f64) -> Result<TriMesh, CadError> {
        tessellate_mesh(solid, tolerance)
    }
}

/// Экспортирует тело в STEP (ISO-10303-21).
///
/// Файл пишется через `Solid::write_step`, после чего **читается обратно**
/// (`Solid::read_step`): если разбор не удался или не дал ни одного тела,
/// возвращается [`CadError::StepValidation`]. Родительские директории
/// создаются автоматически. Запись атомарная: всё пишется во временный
/// файл рядом с целью и публикуется `rename` — при ошибке целевой файл не
/// остаётся частичным, temp удаляется.
///
/// # Errors
/// - [`CadError::Io`] — ошибка файловой системы;
/// - [`CadError::StepValidation`] — записанный STEP не прошёл обратный разбор.
pub fn export_step(solid: &Solid, path: &Path) -> Result<(), CadError> {
    ensure_parent_dir(path)?;
    let mut temp = atomic::TempFile::create(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Solid::write_step(std::slice::from_ref(solid), &mut temp, Step::default())
        .map_err(|err| map_write_error(err, path))?;
    temp.flush().map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    // Валидация: temp должен читаться обратно как STEP и содержать тело.
    let mut reader = fs::File::open(temp.path()).map_err(|source| CadError::Io {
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

    temp.commit(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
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
    export_stl_named(solid, "", path, tolerance)
}

/// Бинарный STL с именем детали в 80-байтном заголовке.
///
/// Имя обрезается до 80 байт (без NUL), остаток заголовка заполняется нулями.
/// Пустое имя даёт полностью нулевой заголовок — как у [`export_stl`].
///
/// # Errors
/// см. [`export_stl`].
pub fn export_stl_named(
    solid: &Solid,
    name: &str,
    path: &Path,
    tolerance: f64,
) -> Result<(), CadError> {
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

    let mut buffer: Vec<u8> = Vec::new();
    mesh.write_stl(&mut buffer).map_err(|err| match err {
        cadrum::Error::Io(source) => CadError::Io {
            path: path.to_path_buf(),
            source,
        },
        // Для STL незаписываемых данных нет: всё, что не I/O, — сбой тесселяции.
        _ => CadError::BooleanFailed,
    })?;

    // 80-байтный заголовок: имя детали (без NUL), остальное — нули.
    if !name.is_empty() && buffer.len() >= 80 {
        buffer[..80].fill(0);
        let bytes = name.as_bytes();
        let len = bytes.len().min(80);
        buffer[..len].copy_from_slice(&bytes[..len]);
    }

    ensure_parent_dir(path)?;
    atomic::write_bytes(path, &buffer).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Экспортирует тело в текстовый (ASCII) STL.
///
/// Формат: `solid <name>` / `facet normal … outer loop … endloop endfacet` /
/// `endsolid <name>`; нормали вычисляются по вершинам треугольника.
///
/// # Errors
/// см. [`export_stl`].
pub fn export_stl_ascii(
    solid: &Solid,
    name: &str,
    path: &Path,
    tolerance: f64,
) -> Result<(), CadError> {
    let mesh = tessellate_mesh(solid, tolerance)?;

    ensure_parent_dir(path)?;
    let mut temp = atomic::TempFile::create(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    writeln!(temp, "solid {}", sanitize_solid_name(name)).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    for triangle in mesh.indices.as_chunks::<3>().0 {
        let v0 = mesh.positions[triangle[0] as usize];
        let v1 = mesh.positions[triangle[1] as usize];
        let v2 = mesh.positions[triangle[2] as usize];
        let normal = triangle_normal(v0, v1, v2);
        writeln!(
            temp,
            "  facet normal {:.6} {:.6} {:.6}",
            normal[0], normal[1], normal[2]
        )
        .map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        writeln!(temp, "    outer loop").map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        for v in [v0, v1, v2] {
            writeln!(temp, "      vertex {:.6} {:.6} {:.6}", v[0], v[1], v[2]).map_err(
                |source| CadError::Io {
                    path: path.to_path_buf(),
                    source,
                },
            )?;
        }
        writeln!(temp, "    endloop").map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        writeln!(temp, "  endfacet").map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }
    writeln!(temp, "endsolid {}", sanitize_solid_name(name)).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    temp.commit(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Тесселирует тело в [`TriMesh`] тем же допуском, что и экспорт STL.
///
/// # Errors
/// - [`CadError::InvalidParameter`] — `tolerance` не положителен или не конечен;
/// - [`CadError::BooleanFailed`] — тесселяция не дала корректной сетки.
pub fn tessellate_mesh(solid: &Solid, tolerance: f64) -> Result<TriMesh, CadError> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "tessellation tolerance must be a positive finite number, got {tolerance}"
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
    if mesh.indices.len() % 3 != 0 {
        return Err(CadError::BooleanFailed);
    }

    let positions: Vec<[f64; 3]> = mesh.vertices.iter().map(|v| [v.x, v.y, v.z]).collect();
    let mut indices = Vec::with_capacity(mesh.indices.len());
    for &index in &mesh.indices {
        let index = u32::try_from(index).map_err(|_| CadError::BooleanFailed)?;
        if index as usize >= positions.len() {
            return Err(CadError::BooleanFailed);
        }
        indices.push(index);
    }

    Ok(TriMesh { positions, indices })
}

/// Убирает переводы строк из имени для `solid <name>` в ASCII STL.
fn sanitize_solid_name(name: &str) -> String {
    name.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

/// Нормаль треугольника (не нормирована при вырожденном треугольнике).
fn triangle_normal(v0: [f64; 3], v1: [f64; 3], v2: [f64; 3]) -> [f64; 3] {
    let a = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
    let b = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
    let n = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > 0.0 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 0.0, 0.0]
    }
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
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|source| CadError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    Ok(())
}

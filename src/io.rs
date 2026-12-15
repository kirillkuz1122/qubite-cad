//! Экспорт твёрдого тела (`Solid`) в STEP, бинарный/ASCII STL и 3MF.
//!
//! Форматы пишет `cadrum` (OpenCASCADE 8.0.2):
//! - STEP — `Solid::write_step`, с обратным разбором `Solid::read_step`;
//! - STL — [`tessellate_mesh`] (тесселяция с допуском и нормализацией) + своя
//!   запись бинарного STL;
//! - STL ASCII и 3MF — по треугольной сетке [`tessellate_mesh`].

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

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

// В OCCT 8.0.2 STEPControl использует глобальные настройки и реестры.
// Одновременная инициализация трансляторов из разных потоков приводила
// к падению процесса. Защищаем только вызовы STEP, а не построение тела,
// тесселяцию, fsync или всю выдачу файлов в разных форматах.
fn step_guard() -> MutexGuard<'static, ()> {
    static STEP: Mutex<()> = Mutex::new(());
    STEP.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Читает одно или несколько тел STEP с единицами по умолчанию (мм).
/// Разделяет блокировку OCCT с [`export_step`] и импортом фич `step`.
///
/// # Errors
/// Ошибка разбора или чтения потока STEP в `cadrum`.
pub fn read_step(reader: &mut fs::File) -> Result<Vec<Solid>, cadrum::Error> {
    let _guard = step_guard();
    Solid::read_step(reader, Step::default())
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
    {
        let _guard = step_guard();
        Solid::write_step(std::slice::from_ref(solid), &mut temp, Step::default())
            .map_err(|err| map_write_error(err, path))?;
    }
    temp.flush().map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    // Валидация: temp должен читаться обратно как STEP и содержать тело.
    let mut reader = fs::File::open(temp.path()).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let solids = read_step(&mut reader).map_err(|err| CadError::StepValidation(err.to_string()))?;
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

/// Угловой допуск тесселяции, рад. Вместе с линейным допуском задаёт точность
/// сетки: без него OCCT по умолчанию берёт 0.5 рад (~29°), и объём сетки
/// криволинейных деталей (пружина, труба) расходится с B-rep на проценты.
const TESSELLATION_ANGULAR: f64 = 0.15;

/// Экспортирует тело в бинарный STL, триангулируя его с допуском `tolerance`.
///
/// Допуск `tolerance` — максимальное отклонение грани от точной поверхности в
/// единицах модели (абсолютное, не относительное); обязан быть положительным
/// конечным числом, иначе [`CadError::InvalidParameter`]. Сетка нормализуется
/// ([`normalize_mesh`]), поэтому STL всегда замкнутый и манифолдный. Создаёт
/// родительские директории автоматически.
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

    let mesh = tessellate_mesh(solid, tolerance)?;
    let triangles = u32::try_from(mesh.triangle_count()).map_err(|_| CadError::BooleanFailed)?;
    let mut buffer: Vec<u8> = Vec::with_capacity(84 + 50 * triangles as usize);
    // 80-байтный заголовок: имя детали (без NUL), остальное — нули.
    let mut header = [0u8; 80];
    if !name.is_empty() {
        let bytes = name.as_bytes();
        let len = bytes.len().min(80);
        header[..len].copy_from_slice(&bytes[..len]);
    }
    buffer.extend_from_slice(&header);
    buffer.extend_from_slice(&triangles.to_le_bytes());
    for triangle in mesh.indices.as_chunks::<3>().0 {
        let v0 = mesh.positions[triangle[0] as usize];
        let v1 = mesh.positions[triangle[1] as usize];
        let v2 = mesh.positions[triangle[2] as usize];
        let normal = triangle_normal(v0, v1, v2);
        for value in normal {
            buffer.extend_from_slice(&(value as f32).to_le_bytes());
        }
        for vertex in [v0, v1, v2] {
            for value in vertex {
                buffer.extend_from_slice(&(value as f32).to_le_bytes());
            }
        }
        buffer.extend_from_slice(&0u16.to_le_bytes());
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
/// Угловой допуск фиксирован ([`TESSELLATION_ANGULAR`]), линейный задаёт
/// `tolerance`. Результат проходит [`normalize_mesh`]: вершины сварены,
/// вырожденные и дублирующиеся треугольники удалены, обход согласован.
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
        deflection_angular: TESSELLATION_ANGULAR,
        relative_linear: false,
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

    let normalized = normalize_mesh(&positions, &indices);
    if normalized.indices.is_empty() {
        return Err(CadError::BooleanFailed);
    }
    Ok(normalized)
}

/// Нормализует треугольную сетку для 3D-печати.
///
/// 1. Сваривает вершины по координатам с квантованием `1e-6` от габарита
///    (минимум `1e-9` мм); представитель — первая встреченная вершина.
/// 2. Удаляет вырожденные треугольники (совпавшие вершины или площадь
///    `< 1e-12` мм²).
/// 3. Удаляет дубликаты треугольников с тем же набором вершин (с одинаковым
///    или противоположным обходом остаётся один).
/// 4. Согласует ориентацию по общим рёбрам и разворачивает замкнутую сетку
///    наружу, если знаковый объём отрицателен.
/// 5. Уплотняет вершины, оставляя только используемые.
///
/// Функция не паникует на битых индексах: такие треугольники отбрасываются.
pub fn normalize_mesh(positions: &[[f64; 3]], indices: &[u32]) -> TriMesh {
    if positions.is_empty() || indices.len() < 3 {
        return TriMesh::default();
    }

    // Квант сварки — 1e-6 от габарита (относительно, чтобы не зависеть от
    // масштаба детали); ключ считается от минимума габарита.
    let mut min = positions[0];
    let mut max = positions[0];
    for p in &positions[1..] {
        for axis in 0..3 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    let extent = (max[0] - min[0])
        .max(max[1] - min[1])
        .max(max[2] - min[2])
        .max(0.0);
    let quantum = (extent * 1e-6).max(1e-9);
    let quantize = |p: [f64; 3]| -> (i64, i64, i64) {
        (
            ((p[0] - min[0]) / quantum).round() as i64,
            ((p[1] - min[1]) / quantum).round() as i64,
            ((p[2] - min[2]) / quantum).round() as i64,
        )
    };

    let mut weld: HashMap<(i64, i64, i64), u32> = HashMap::new();
    let mut welded_positions: Vec<[f64; 3]> = Vec::new();
    let mut remap = Vec::with_capacity(positions.len());
    for p in positions {
        let key = quantize(*p);
        let id = if let Some(&id) = weld.get(&key) {
            id
        } else {
            let id = welded_positions.len() as u32;
            welded_positions.push(*p);
            weld.insert(key, id);
            id
        };
        remap.push(id);
    }

    // Кандидаты после сварки: без вырожденных, по одному треугольнику на
    // набор вершин. Дубликат с тем же обходом или противоположным — это один
    // и тот же треугольник (на швах OCCT), оставляем первый встреченный.
    let mut groups: Vec<[u32; 3]> = Vec::new();
    let mut by_set: HashMap<[u32; 3], usize> = HashMap::new();
    for raw in indices.as_chunks::<3>().0 {
        if raw.iter().any(|&i| i as usize >= positions.len()) {
            continue;
        }
        let tri = [
            remap[raw[0] as usize],
            remap[raw[1] as usize],
            remap[raw[2] as usize],
        ];
        if tri[0] == tri[1] || tri[1] == tri[2] || tri[2] == tri[0] {
            continue;
        }
        let p0 = welded_positions[tri[0] as usize];
        let p1 = welded_positions[tri[1] as usize];
        let p2 = welded_positions[tri[2] as usize];
        let a = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let b = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let cross = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        // Тот же порог, что у check_mesh: площадь < ~1e-12 мм².
        let cross2 = cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2];
        if cross2 < 2e-24 {
            continue;
        }

        let mut sorted = tri;
        sorted.sort_unstable();
        if let std::collections::hash_map::Entry::Vacant(entry) = by_set.entry(sorted) {
            entry.insert(groups.len());
            groups.push(tri);
        }
    }

    let mut triangles: Vec<[u32; 3]> = groups;
    if triangles.is_empty() {
        return TriMesh::default();
    }

    // Рёбра: (min,max) → (треугольник, направление ±1).
    let mut edges: HashMap<(u32, u32), Vec<(usize, i8)>> = HashMap::new();
    for (tri_index, tri) in triangles.iter().enumerate() {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let key = if a < b { (a, b) } else { (b, a) };
            let dir = if a < b { 1 } else { -1 };
            edges.entry(key).or_default().push((tri_index, dir));
        }
    }

    // Согласование обхода: соседи по ребру должны идти навстречу друг другу.
    let mut flip: Vec<Option<bool>> = vec![None; triangles.len()];
    for start in 0..triangles.len() {
        if flip[start].is_some() {
            continue;
        }
        flip[start] = Some(false);
        let mut stack = vec![start];
        while let Some(current) = stack.pop() {
            let current_flip = flip[current].unwrap_or(false);
            let tri = triangles[current];
            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                let key = if a < b { (a, b) } else { (b, a) };
                let dir = if a < b { 1 } else { -1 };
                let Some(incident) = edges.get(&key) else {
                    continue;
                };
                if incident.len() != 2 {
                    continue;
                }
                for &(other, other_dir) in incident {
                    if other == current {
                        continue;
                    }
                    let expected = current_flip ^ (dir == other_dir);
                    match flip[other] {
                        None => {
                            flip[other] = Some(expected);
                            stack.push(other);
                        }
                        Some(existing) if existing != expected => {}
                        Some(_) => {}
                    }
                }
            }
        }
    }
    for (tri, &should_flip) in triangles.iter_mut().zip(flip.iter()) {
        if should_flip == Some(true) {
            tri.swap(1, 2);
        }
    }

    // Знаковый объём: если сетка вывернута внутрь — разворачиваем целиком.
    let mut signed_volume = 0.0;
    for tri in &triangles {
        let p0 = welded_positions[tri[0] as usize];
        let p1 = welded_positions[tri[1] as usize];
        let p2 = welded_positions[tri[2] as usize];
        signed_volume += (p0[0] * (p1[1] * p2[2] - p1[2] * p2[1])
            - p0[1] * (p1[0] * p2[2] - p1[2] * p2[0])
            + p0[2] * (p1[0] * p2[1] - p1[1] * p2[0]))
            / 6.0;
    }
    if signed_volume < -1e-12 {
        for tri in &mut triangles {
            tri.swap(1, 2);
        }
    }

    // Уплотняем вершины: только используемые, в порядке первого появления.
    let mut used: HashMap<u32, u32> = HashMap::new();
    let mut positions_out: Vec<[f64; 3]> = Vec::new();
    let mut indices_out: Vec<u32> = Vec::with_capacity(triangles.len() * 3);
    for tri in triangles {
        for id in tri {
            let new_id = if let Some(&mapped) = used.get(&id) {
                mapped
            } else {
                let mapped = positions_out.len() as u32;
                positions_out.push(welded_positions[id as usize]);
                used.insert(id, mapped);
                mapped
            };
            indices_out.push(new_id);
        }
    }
    TriMesh {
        positions: positions_out,
        indices: indices_out,
    }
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

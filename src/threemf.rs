//! Экспорт детали в 3MF (3D Manufacturing Format).
//!
//! 3MF — OPC-архив (ZIP, stored без сжатия) из трёх обязательных файлов
//! спецификации ядра 2015/02, поэтому библиотека не нужна: свой минимальный
//! ZIP-writer (заголовки + Central Directory + CRC32) и ручной XML.
//!
//! Структура пакета:
//! ```text
//! [Content_Types].xml    — типы контента
//! _rels/.rels            — связи пакета → 3D/3dmodel.model
//! 3D/3dmodel.model       — модель: единицы, объекты с мешами, build и item
//! ```
//!
//! Тесселяция — тем же путём, что STL ([`crate::io::tessellate_mesh`]).
//! Если знаковый объём сетки отрицателен (обход по часовой стрелке), обход
//! каждого треугольника разворачивается, чтобы нормаль смотрела наружу.

use std::fs;
use std::path::Path;

use cadrum::Solid;

use crate::atomic;
use crate::error::CadError;
use crate::io::tessellate_mesh;

/// Максимум копий детали в одном 3MF (`export_3mf_parts`).
pub const MAX_3MF_PARTS: usize = 500;

/// Статистика записанного 3MF-файла.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreeMfStats {
    /// Число объектов `<object>` в пакете (часть — копии `--parts`).
    pub objects: usize,
    /// Суммарное число треугольников по всем объектам.
    pub triangles: usize,
    /// Суммарное число вершин по всем объектам.
    pub vertices: usize,
    /// Размер файла, байт.
    pub bytes: u64,
}

/// Экспортирует одну деталь в 3MF.
///
/// # Errors
/// - [`CadError::InvalidParameter`] — `tolerance` не положителен или не конечен;
/// - [`CadError::BooleanFailed`] — тесселяция не дала сетки;
/// - [`CadError::Io`] — ошибка файловой системы.
pub fn export_3mf(
    solid: &Solid,
    name: &str,
    path: &Path,
    tolerance: f64,
) -> Result<ThreeMfStats, CadError> {
    export_3mf_parts(solid, name, path, tolerance, 1, 5.0, false)
}

/// Экспортирует в 3MF с `parts` копиями детали.
///
/// Копии раскладываются по сетке `cols = ceil(sqrt(parts))` по осям X/Y с
/// зазором `spacing` мм; каждая копия — свой `<object>`/`<item>` с transform.
/// Имена объектов: `name`, `name_2`, `name_3`, …
///
/// При `place_on_bed` копии дополнительно сдвигаются по Z так, что минимум
/// оказывается на `z = 0`.
///
/// # Errors
/// см. [`export_3mf`].
pub fn export_3mf_parts(
    solid: &Solid,
    name: &str,
    path: &Path,
    tolerance: f64,
    parts: usize,
    spacing: f64,
    place_on_bed: bool,
) -> Result<ThreeMfStats, CadError> {
    export_3mf_parts_with_meta(
        solid,
        name,
        path,
        tolerance,
        parts,
        spacing,
        place_on_bed,
        &[],
    )
}

/// Экспортирует в 3MF с `parts` копиями детали и дополнительными метаданными
/// модели.
///
/// `meta` — пары `(имя, значение)` для `<metadata name="...">...</metadata>`
/// в корне модели: например `("Material", "petg")`, `("Density", "1.27")`.
/// Имена и значения экранируются для XML. Пустой список даёт файл, побайтно
/// идентичный [`export_3mf_parts`].
///
/// # Errors
/// см. [`export_3mf`].
// Сигнатура повторяет `export_3mf_parts` + метаданные, чтобы не ломать API.
#[allow(clippy::too_many_arguments)]
pub fn export_3mf_parts_with_meta(
    solid: &Solid,
    name: &str,
    path: &Path,
    tolerance: f64,
    parts: usize,
    spacing: f64,
    place_on_bed: bool,
    meta: &[(&str, &str)],
) -> Result<ThreeMfStats, CadError> {
    if parts == 0 {
        return Err(CadError::InvalidParameter(format!(
            "parts must be positive, got {parts}"
        )));
    }
    if parts > MAX_3MF_PARTS {
        return Err(CadError::InvalidParameter(format!(
            "parts: допустимо 1..={MAX_3MF_PARTS}, получено {parts}"
        )));
    }
    if !spacing.is_finite() || spacing < 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "spacing must be finite and >= 0, got {spacing}"
        )));
    }

    let mesh = tessellate_mesh(solid, tolerance)?;
    if mesh.triangle_count() == 0 {
        return Err(CadError::BooleanFailed);
    }

    // Знаковый объём сетки: если отрицателен — обход, со стороны норм — наружу.
    let signed_volume = signed_mesh_volume(&mesh.positions, &mesh.indices);
    let (positions, indices) = if signed_volume < 0.0 {
        flip_winding(&mesh.positions, &mesh.indices)
    } else {
        (mesh.positions, mesh.indices)
    };

    let model = build_model_xml(
        name,
        &positions,
        &indices,
        parts,
        spacing,
        place_on_bed,
        meta,
    )?;

    let entries: [(&str, &[u8]); 3] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", RELS_XML.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ];
    let archive = build_zip(&entries);

    ensure_parent_dir(path)?;
    atomic::write_bytes(path, &archive).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let bytes = fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    Ok(ThreeMfStats {
        objects: parts,
        triangles: indices.len() / 3 * parts,
        vertices: positions.len() * parts,
        bytes,
    })
}

/// Размещение одной печатной детали на столе после раскладки.
#[derive(Debug, Clone, PartialEq)]
pub struct PlatePlacement {
    /// Имя объекта в 3MF.
    pub name: String,
    /// Левый нижний угол габарита на столе, мм.
    pub x: f64,
    /// Нижний угол по Y, мм.
    pub y: f64,
    /// Сдвиг по Z, применённый к детали, мм.
    pub z_shift: f64,
    /// Габарит детали `[X, Y, Z]`, мм.
    pub size: [f64; 3],
    /// Объём тела детали, мм³.
    pub volume_mm3: f64,
}

/// Итог [`export_3mf_meshes`]: объекты, раскладка и проверка стола.
#[derive(Debug, Clone, PartialEq)]
pub struct PlateStats {
    /// Число объектов `<object>` в 3MF.
    pub objects: usize,
    /// Суммарное число треугольников.
    pub triangles: usize,
    /// Суммарное число вершин.
    pub vertices: usize,
    /// Размер записанного файла, байт (0, если файл не записан).
    pub bytes: u64,
    /// Все детали помещаются в стол `bed`.
    pub fits_bed: bool,
    /// Файл записан.
    pub written: bool,
    /// Минимальный угол общего габарита на столе.
    pub bbox_min: [f64; 3],
    /// Максимальный угол общего габарита на столе.
    pub bbox_max: [f64; 3],
    /// Суммарный объём тел, мм³.
    pub volume_mm3: f64,
    /// Раскладка по объектам (в порядке объектов).
    pub placements: Vec<PlatePlacement>,
}

/// Экспортирует несколько РАЗНЫХ деталей в один 3MF (раскладка на столе).
///
/// Каждый элемент `items` — `(имя, тело)`. Детали тесселируются, ставятся
/// `min_z = 0` при `place_on_bed`, раскладываются полками (сортировка по
/// глубине Y, зазор `spacing`) и пишутся отдельными `<object>` с именами
/// `name` (копии: `name_2`, `name_3`, …). Координаты вершин уже итоговые, без
/// `transform` у `<item>`.
///
/// Если хотя бы одна деталь или весь стол не помещаются в `bed`, файл **не
/// пишется**, а возвращается `fits_bed = false, written = false` — вызывающий
/// код сам решает, какой код возврата отдать (у `qc plate` это exit 5).
///
/// # Errors
/// - [`CadError::InvalidParameter`] — пустой список, `copies == 0`, плохие
///   `tolerance`/`spacing`/`bed`;
/// - [`CadError::BooleanFailed`] — тесселяция не дала сетки;
/// - [`CadError::Io`] — ошибка файловой системы.
pub fn export_3mf_meshes(
    items: &[(&str, &Solid)],
    path: &Path,
    tolerance: f64,
    spacing: f64,
    place_on_bed: bool,
    bed: Option<[f64; 3]>,
    copies: usize,
) -> Result<PlateStats, CadError> {
    if items.is_empty() {
        return Err(CadError::InvalidParameter(
            "plate: нужна хотя бы одна деталь".to_string(),
        ));
    }
    if copies == 0 {
        return Err(CadError::InvalidParameter(format!(
            "copies must be positive, got {copies}"
        )));
    }
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "tessellation tolerance must be a positive finite number, got {tolerance}"
        )));
    }
    if !spacing.is_finite() || spacing < 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "spacing must be finite and >= 0, got {spacing}"
        )));
    }
    if let Some(bed) = bed {
        for (axis, value) in ["x", "y", "z"].iter().zip(bed.iter()) {
            if !value.is_finite() || *value <= 0.0 {
                return Err(CadError::InvalidParameter(format!(
                    "bed.{axis}: размер стола должен быть положительным конечным числом, получено {value}"
                )));
            }
        }
    }

    // Тесселяция каждой детали один раз.
    struct Mesh {
        name: String,
        positions: Vec<[f64; 3]>,
        indices: Vec<u32>,
        min: [f64; 3],
        size: [f64; 3],
        volume: f64,
    }
    let mut meshes = Vec::with_capacity(items.len());
    for (name, solid) in items {
        let mesh = tessellate_mesh(solid, tolerance)?;
        if mesh.triangle_count() == 0 {
            return Err(CadError::BooleanFailed);
        }
        let signed = signed_mesh_volume(&mesh.positions, &mesh.indices);
        let (positions, indices) = if signed < 0.0 {
            flip_winding(&mesh.positions, &mesh.indices)
        } else {
            (mesh.positions, mesh.indices)
        };
        let (min, size) = mesh_bounds(&positions);
        meshes.push(Mesh {
            name: (*name).to_string(),
            positions,
            indices,
            min,
            size,
            volume: solid.volume(),
        });
    }

    // Экземпляры: копии × детали.
    let mut instances: Vec<(usize, usize)> = Vec::with_capacity(items.len() * copies);
    for copy in 0..copies {
        for (index, _) in items.iter().enumerate() {
            instances.push((copy, index));
        }
    }

    // Полочная раскладка: сортировка по глубине Y (и площади), затем по X.
    let mut order: Vec<usize> = (0..instances.len()).collect();
    order.sort_by(|&a, &b| {
        let ma = &meshes[instances[a].1];
        let mb = &meshes[instances[b].1];
        mb.size[1]
            .partial_cmp(&ma.size[1])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                mb.size[0]
                    .partial_cmp(&ma.size[0])
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.cmp(&b))
    });

    let (bed_x, bed_y, bed_z) = match bed {
        Some(bed) => (bed[0], bed[1], bed[2]),
        None => (f64::INFINITY, f64::INFINITY, f64::INFINITY),
    };

    let mut xy = vec![(0.0_f64, 0.0_f64); instances.len()];
    let (mut cursor_x, mut cursor_y, mut row_depth) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut overflow = false;
    for &slot in &order {
        let size = meshes[instances[slot].1].size;
        if cursor_x > 1e-9 && cursor_x + size[0] > bed_x + 1e-6 {
            cursor_y += row_depth + spacing;
            cursor_x = 0.0;
            row_depth = 0.0;
        }
        if size[0] > bed_x + 1e-6 {
            overflow = true;
        }
        xy[slot] = (cursor_x, cursor_y);
        cursor_x += size[0] + spacing;
        row_depth = row_depth.max(size[1]);
    }
    let total_y = if instances.is_empty() {
        0.0
    } else {
        cursor_y + row_depth
    };
    if total_y > bed_y + 1e-6 {
        overflow = true;
    }

    // Сдвиг по Z и проверка стола.
    let mut z_shifts = vec![0.0_f64; meshes.len()];
    for (index, mesh) in meshes.iter().enumerate() {
        z_shifts[index] = if place_on_bed { -mesh.min[2] } else { 0.0 };
    }
    let mut fits_bed = !overflow;
    for (slot, (copy, mesh_index)) in instances.iter().enumerate() {
        let mesh = &meshes[*mesh_index];
        let (x, y) = xy[slot];
        let z0 = mesh.min[2] + z_shifts[*mesh_index];
        let z1 = z0 + mesh.size[2];
        let _ = copy;
        if x < -1e-6 || y < -1e-6 || x + mesh.size[0] > bed_x + 1e-6 {
            fits_bed = false;
        }
        if y + mesh.size[1] > bed_y + 1e-6 {
            fits_bed = false;
        }
        if z0 < -1e-6 || z1 > bed_z + 1e-6 {
            fits_bed = false;
        }
    }

    // Итоговые габариты и раскладка для отчёта.
    let mut bbox_min = [f64::INFINITY; 3];
    let mut bbox_max = [f64::NEG_INFINITY; 3];
    let mut placements = Vec::with_capacity(instances.len());
    let mut total_volume = 0.0;
    for (slot, (copy, mesh_index)) in instances.iter().enumerate() {
        let mesh = &meshes[*mesh_index];
        let (x, y) = xy[slot];
        let z0 = mesh.min[2] + z_shifts[*mesh_index];
        let z1 = z0 + mesh.size[2];
        bbox_min[0] = bbox_min[0].min(x);
        bbox_min[1] = bbox_min[1].min(y);
        bbox_min[2] = bbox_min[2].min(z0);
        bbox_max[0] = bbox_max[0].max(x + mesh.size[0]);
        bbox_max[1] = bbox_max[1].max(y + mesh.size[1]);
        bbox_max[2] = bbox_max[2].max(z1);
        total_volume += mesh.volume;
        placements.push(PlatePlacement {
            name: copy_name(&mesh.name, *copy),
            x,
            y,
            z_shift: z_shifts[*mesh_index],
            size: mesh.size,
            volume_mm3: mesh.volume,
        });
    }

    let objects = instances.len();
    let triangles: usize = instances
        .iter()
        .map(|(_, index)| meshes[*index].indices.len() / 3)
        .sum();
    let vertices: usize = instances
        .iter()
        .map(|(_, index)| meshes[*index].positions.len())
        .sum();

    if !fits_bed {
        return Ok(PlateStats {
            objects,
            triangles,
            vertices,
            bytes: 0,
            fits_bed: false,
            written: false,
            bbox_min,
            bbox_max,
            volume_mm3: total_volume,
            placements,
        });
    }

    // XML модели: каждый экземпляр — отдельный объект с готовыми координатами.
    let mut xml = String::with_capacity(256 + vertices * 56 + triangles * 32);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<model unit=\"millimeter\" xml:lang=\"en-US\" ");
    xml.push_str("xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n");
    xml.push_str("  <metadata name=\"Application\">Qubite CAD</metadata>\n");
    xml.push_str("  <resources>\n");
    for (slot, (copy, mesh_index)) in instances.iter().enumerate() {
        let mesh = &meshes[*mesh_index];
        let (x, y) = xy[slot];
        let tx = x - mesh.min[0];
        let ty = y - mesh.min[1];
        let tz = z_shifts[*mesh_index];
        let name = copy_name(&mesh.name, *copy);
        xml.push_str(&format!(
            "    <object id=\"{}\" type=\"model\" name=\"{}\">\n",
            slot + 1,
            xml_escape(&name)
        ));
        xml.push_str("      <mesh>\n        <vertices>\n");
        for v in &mesh.positions {
            xml.push_str(&format!(
                "          <vertex x=\"{}\" y=\"{}\" z=\"{}\"/>\n",
                fmt_num(v[0] + tx),
                fmt_num(v[1] + ty),
                fmt_num(v[2] + tz)
            ));
        }
        xml.push_str("        </vertices>\n        <triangles>\n");
        for triangle in mesh.indices.as_chunks::<3>().0 {
            xml.push_str(&format!(
                "          <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>\n",
                triangle[0], triangle[1], triangle[2]
            ));
        }
        xml.push_str("        </triangles>\n      </mesh>\n    </object>\n");
    }
    xml.push_str("  </resources>\n  <build>\n");
    for slot in 0..instances.len() {
        xml.push_str(&format!("    <item objectid=\"{}\"/>\n", slot + 1));
    }
    xml.push_str("  </build>\n</model>\n");

    let entries: [(&str, &[u8]); 3] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", RELS_XML.as_bytes()),
        ("3D/3dmodel.model", xml.as_bytes()),
    ];
    let archive = build_zip(&entries);

    ensure_parent_dir(path)?;
    atomic::write_bytes(path, &archive).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let bytes = fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    Ok(PlateStats {
        objects,
        triangles,
        vertices,
        bytes,
        fits_bed: true,
        written: true,
        bbox_min,
        bbox_max,
        volume_mm3: total_volume,
        placements,
    })
}

/// Экспортирует несколько разных деталей в один 3MF по готовой раскладке.
///
/// В отличие от [`export_3mf_meshes`] раскладка не пересчитывается: `offsets`
/// (параллельно `items`) задают левый нижний угол габарита на столе и флаг
/// поворота на 90° вокруг Z (обычно это результат [`crate::pack::pack_plate`]).
/// Проверка стола `bed = [X, Y, Z]` идёт по этим позициям; если деталь не
/// влезает, файл не пишется и возвращается `fits_bed = false`.
///
/// # Errors
/// см. [`export_3mf_meshes`]; дополнительно [`CadError::InvalidParameter`] при
/// несовпадении длин `items`/`offsets` или неконечных координатах позиций.
pub fn export_3mf_meshes_placed(
    items: &[(&str, &Solid)],
    offsets: &[crate::pack::Placement],
    path: &Path,
    tolerance: f64,
    place_on_bed: bool,
    bed: Option<[f64; 3]>,
) -> Result<PlateStats, CadError> {
    if items.is_empty() {
        return Err(CadError::InvalidParameter(
            "plate: нужна хотя бы одна деталь".to_string(),
        ));
    }
    if items.len() != offsets.len() {
        return Err(CadError::InvalidParameter(format!(
            "plate: число деталей {} не совпадает с числом позиций {}",
            items.len(),
            offsets.len()
        )));
    }
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(CadError::InvalidParameter(format!(
            "tessellation tolerance must be a positive finite number, got {tolerance}"
        )));
    }
    if let Some(bed) = bed {
        for (axis, value) in ["x", "y", "z"].iter().zip(bed.iter()) {
            if !value.is_finite() || *value <= 0.0 {
                return Err(CadError::InvalidParameter(format!(
                    "bed.{axis}: размер стола должен быть положительным конечным числом, получено {value}"
                )));
            }
        }
    }
    for p in offsets {
        if !p.x.is_finite() || !p.y.is_finite() {
            return Err(CadError::InvalidParameter(format!(
                "plate: позиция детали должна быть конечной, получено ({}, {})",
                p.x, p.y
            )));
        }
    }

    struct Mesh {
        name: String,
        positions: Vec<[f64; 3]>,
        indices: Vec<u32>,
        min: [f64; 3],
        size: [f64; 3],
        volume: f64,
    }
    let mut meshes = Vec::with_capacity(items.len());
    for (name, solid) in items {
        let mesh = tessellate_mesh(solid, tolerance)?;
        if mesh.triangle_count() == 0 {
            return Err(CadError::BooleanFailed);
        }
        let signed = signed_mesh_volume(&mesh.positions, &mesh.indices);
        let (positions, indices) = if signed < 0.0 {
            flip_winding(&mesh.positions, &mesh.indices)
        } else {
            (mesh.positions, mesh.indices)
        };
        let (min, size) = mesh_bounds(&positions);
        meshes.push(Mesh {
            name: (*name).to_string(),
            positions,
            indices,
            min,
            size,
            volume: solid.volume(),
        });
    }

    let (bed_x, bed_y, bed_z) = match bed {
        Some(bed) => (bed[0], bed[1], bed[2]),
        None => (f64::INFINITY, f64::INFINITY, f64::INFINITY),
    };

    let mut bbox_min = [f64::INFINITY; 3];
    let mut bbox_max = [f64::NEG_INFINITY; 3];
    let mut placements = Vec::with_capacity(meshes.len());
    let mut total_volume = 0.0;
    let mut triangles = 0usize;
    let mut vertices = 0usize;
    let mut fits_bed = true;
    for (mesh, offset) in meshes.iter().zip(offsets) {
        let (placed_w, placed_d) = if offset.rotated {
            (mesh.size[1], mesh.size[0])
        } else {
            (mesh.size[0], mesh.size[1])
        };
        let z_shift = if place_on_bed { -mesh.min[2] } else { 0.0 };
        let z0 = mesh.min[2] + z_shift;
        let z1 = z0 + mesh.size[2];
        if offset.x < -1e-6
            || offset.y < -1e-6
            || offset.x + placed_w > bed_x + 1e-6
            || offset.y + placed_d > bed_y + 1e-6
            || z0 < -1e-6
            || z1 > bed_z + 1e-6
        {
            fits_bed = false;
        }
        bbox_min[0] = bbox_min[0].min(offset.x);
        bbox_min[1] = bbox_min[1].min(offset.y);
        bbox_min[2] = bbox_min[2].min(z0);
        bbox_max[0] = bbox_max[0].max(offset.x + placed_w);
        bbox_max[1] = bbox_max[1].max(offset.y + placed_d);
        bbox_max[2] = bbox_max[2].max(z1);
        total_volume += mesh.volume;
        triangles += mesh.indices.len() / 3;
        vertices += mesh.positions.len();
        placements.push(PlatePlacement {
            name: mesh.name.clone(),
            x: offset.x,
            y: offset.y,
            z_shift,
            size: [placed_w, placed_d, mesh.size[2]],
            volume_mm3: mesh.volume,
        });
    }

    let objects = meshes.len();
    if !fits_bed {
        return Ok(PlateStats {
            objects,
            triangles,
            vertices,
            bytes: 0,
            fits_bed: false,
            written: false,
            bbox_min,
            bbox_max,
            volume_mm3: total_volume,
            placements,
        });
    }

    let mut xml = String::with_capacity(256 + vertices * 56 + triangles * 32);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<model unit=\"millimeter\" xml:lang=\"en-US\" ");
    xml.push_str("xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n");
    xml.push_str("  <metadata name=\"Application\">Qubite CAD</metadata>\n");
    xml.push_str("  <resources>\n");
    for (slot, (mesh, offset)) in meshes.iter().zip(offsets).enumerate() {
        let z_shift = if place_on_bed { -mesh.min[2] } else { 0.0 };
        // Поворот на 90° вокруг Z: (x, y) → (-y, x). Сдвиг ставит левый
        // нижний угол повёрнутого габарита в (offset.x, offset.y).
        let (tx, ty) = if offset.rotated {
            (
                offset.x + mesh.min[1] + mesh.size[1],
                offset.y - mesh.min[0],
            )
        } else {
            (offset.x - mesh.min[0], offset.y - mesh.min[1])
        };
        xml.push_str(&format!(
            "    <object id=\"{}\" type=\"model\" name=\"{}\">\n",
            slot + 1,
            xml_escape(&mesh.name)
        ));
        xml.push_str("      <mesh>\n        <vertices>\n");
        for v in &mesh.positions {
            let (x, y) = if offset.rotated {
                (-v[1] + tx, v[0] + ty)
            } else {
                (v[0] + tx, v[1] + ty)
            };
            xml.push_str(&format!(
                "          <vertex x=\"{}\" y=\"{}\" z=\"{}\"/>\n",
                fmt_num(x),
                fmt_num(y),
                fmt_num(v[2] + z_shift)
            ));
        }
        xml.push_str("        </vertices>\n        <triangles>\n");
        for triangle in mesh.indices.as_chunks::<3>().0 {
            xml.push_str(&format!(
                "          <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>\n",
                triangle[0], triangle[1], triangle[2]
            ));
        }
        xml.push_str("        </triangles>\n      </mesh>\n    </object>\n");
    }
    xml.push_str("  </resources>\n  <build>\n");
    for slot in 1..=objects {
        xml.push_str(&format!("    <item objectid=\"{slot}\"/>\n"));
    }
    xml.push_str("  </build>\n</model>\n");

    let entries: [(&str, &[u8]); 3] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", RELS_XML.as_bytes()),
        ("3D/3dmodel.model", xml.as_bytes()),
    ];
    let archive = build_zip(&entries);

    ensure_parent_dir(path)?;
    atomic::write_bytes(path, &archive).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let bytes = fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    Ok(PlateStats {
        objects,
        triangles,
        vertices,
        bytes,
        fits_bed: true,
        written: true,
        bbox_min,
        bbox_max,
        volume_mm3: total_volume,
        placements,
    })
}

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
</Types>
"#;

const RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>
"#;

/// Собирает XML модели: ресурсы с N объектами (одна геометрия) и build.
fn build_model_xml(
    name: &str,
    positions: &[[f64; 3]],
    indices: &[u32],
    parts: usize,
    spacing: f64,
    place_on_bed: bool,
    meta: &[(&str, &str)],
) -> Result<String, CadError> {
    let mut out = String::with_capacity(64 + positions.len() * 48 + indices.len() * 24);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<model unit=\"millimeter\" xml:lang=\"en-US\" ");
    out.push_str("xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n");
    out.push_str("  <metadata name=\"Application\">Qubite CAD</metadata>\n");
    for (key, value) in meta {
        out.push_str(&format!(
            "  <metadata name=\"{}\">{}</metadata>\n",
            xml_escape(key),
            xml_escape(value)
        ));
    }
    out.push_str("  <resources>\n");

    // Габариты и минимальный z для размещения копий.
    let (min, size) = mesh_bounds(positions);
    let z_offset = if place_on_bed { -min[2] } else { 0.0 };
    let cols = (parts as f64).sqrt().ceil() as usize;
    let (pitch_x, pitch_y) = (size[0] + spacing, size[1] + spacing);

    for part in 0..parts {
        let id = part + 1;
        let part_name = copy_name(name, part);
        out.push_str(&format!(
            "    <object id=\"{id}\" type=\"model\" name=\"{}\">\n",
            xml_escape(&part_name)
        ));
        out.push_str("      <mesh>\n        <vertices>\n");
        for v in positions {
            out.push_str(&format!(
                "          <vertex x=\"{}\" y=\"{}\" z=\"{}\"/>\n",
                fmt_num(v[0]),
                fmt_num(v[1]),
                fmt_num(v[2] + z_offset)
            ));
        }
        out.push_str("        </vertices>\n        <triangles>\n");
        for triangle in indices.as_chunks::<3>().0 {
            out.push_str(&format!(
                "          <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>\n",
                triangle[0], triangle[1], triangle[2]
            ));
        }
        out.push_str("        </triangles>\n      </mesh>\n    </object>\n");
    }

    out.push_str("  </resources>\n  <build>\n");
    for part in 0..parts {
        let id = part + 1;
        if parts == 1 {
            out.push_str(&format!("    <item objectid=\"{id}\"/>\n"));
        } else {
            let col = part % cols;
            let row = part / cols;
            let (tx, ty) = (col as f64 * pitch_x, row as f64 * pitch_y);
            out.push_str(&format!(
                "    <item objectid=\"{id}\" transform=\"1 0 0 0 1 0 0 0 1 {tx} {ty} 0\"/>\n"
            ));
        }
    }
    out.push_str("  </build>\n</model>\n");

    Ok(out)
}

/// Имя копии: `name` для первой, `name_2`, `name_3` — для остальных.
fn copy_name(name: &str, part: usize) -> String {
    if part == 0 {
        name.to_string()
    } else {
        format!("{name}_{}", part + 1)
    }
}

/// Габариты сетки: `(min, size)` по X/Y/Z. Для пустого списка — нули.
fn mesh_bounds(positions: &[[f64; 3]]) -> ([f64; 3], [f64; 3]) {
    let Some(first) = positions.first() else {
        return ([0.0; 3], [0.0; 3]);
    };
    let mut min = *first;
    let mut max = *first;
    for v in positions.iter().skip(1) {
        for axis in 0..3 {
            min[axis] = min[axis].min(v[axis]);
            max[axis] = max[axis].max(v[axis]);
        }
    }
    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    (min, size)
}

/// Знаковый объём сетки: `Σ v0·(v1×v2) / 6` по всем треугольникам.
fn signed_mesh_volume(positions: &[[f64; 3]], indices: &[u32]) -> f64 {
    let mut volume = 0.0;
    for triangle in indices.as_chunks::<3>().0 {
        let a = positions[triangle[0] as usize];
        let b = positions[triangle[1] as usize];
        let c = positions[triangle[2] as usize];
        volume += (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
    }
    volume
}

/// Разворачивает обход каждого треугольника (меняет знак объёма/нормали).
fn flip_winding(positions: &[[f64; 3]], indices: &[u32]) -> (Vec<[f64; 3]>, Vec<u32>) {
    let mut flipped = Vec::with_capacity(indices.len());
    for triangle in indices.as_chunks::<3>().0 {
        flipped.push(triangle[0]);
        flipped.push(triangle[2]);
        flipped.push(triangle[1]);
    }
    (positions.to_vec(), flipped)
}

/// Число в XML: `0` вместо `-0`, остальное — как есть (точность f64).
fn fmt_num(v: f64) -> String {
    if v == 0.0 {
        "0".to_string()
    } else {
        format!("{v}")
    }
}

/// Экранирует имя для XML-атрибута.
fn xml_escape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

// ==================== Минимальный ZIP (stored, CRC32) ====================

/// Индексы в записи Central Directory: имя и данные.
fn local_header(name: &str, data: &[u8], crc: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(30 + name.len());
    // Заголовок локального файла (30 байт).
    h.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    h.extend_from_slice(&20u16.to_le_bytes()); // version needed
    h.extend_from_slice(&0u16.to_le_bytes()); // flags
    h.extend_from_slice(&0u16.to_le_bytes()); // method: stored
    h.extend_from_slice(&0u16.to_le_bytes()); // mod time
    h.extend_from_slice(&0u16.to_le_bytes()); // mod date
    h.extend_from_slice(&crc.to_le_bytes());
    h.extend_from_slice(&(data.len() as u32).to_le_bytes()); // compressed
    h.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncompressed
    h.extend_from_slice(&(name.len() as u16).to_le_bytes());
    h.extend_from_slice(&0u16.to_le_bytes()); // extra len
    h.extend_from_slice(name.as_bytes());
    h
}

/// Запись Central Directory (46 байт + имя).
fn central_entry(name: &str, data: &[u8], crc: u32, offset: u32) -> Vec<u8> {
    let mut e = Vec::with_capacity(46 + name.len());
    e.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    e.extend_from_slice(&20u16.to_le_bytes()); // version made by
    e.extend_from_slice(&20u16.to_le_bytes()); // version needed
    e.extend_from_slice(&0u16.to_le_bytes()); // flags
    e.extend_from_slice(&0u16.to_le_bytes()); // method: stored
    e.extend_from_slice(&0u16.to_le_bytes()); // mod time
    e.extend_from_slice(&0u16.to_le_bytes()); // mod date
    e.extend_from_slice(&crc.to_le_bytes());
    e.extend_from_slice(&(data.len() as u32).to_le_bytes()); // compressed
    e.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncompressed
    e.extend_from_slice(&(name.len() as u16).to_le_bytes());
    e.extend_from_slice(&0u16.to_le_bytes()); // extra len
    e.extend_from_slice(&0u16.to_le_bytes()); // comment len
    e.extend_from_slice(&0u16.to_le_bytes()); // disk start
    e.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    e.extend_from_slice(&0u32.to_le_bytes()); // external attrs
    e.extend_from_slice(&offset.to_le_bytes()); // local header offset
    e.extend_from_slice(name.as_bytes());
    e
}

/// Собирает ZIP-архив (метод stored, без сжатия) из упорядоченных записей.
fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = Vec::new();
    let mut central = Vec::new();
    let mut crc_table = [0u32; 256];
    crc_table_init(&mut crc_table);

    for (name, data) in entries {
        let offset = archive.len() as u32;
        let crc = crc32(&crc_table, data);
        archive.extend_from_slice(&local_header(name, data, crc));
        archive.extend_from_slice(data);
        central.extend_from_slice(&central_entry(name, data, crc, offset));
    }

    let cd_offset = archive.len() as u32;
    archive.extend_from_slice(&central);

    // End of Central Directory (22 байта).
    let cd_size = central.len() as u32;
    archive.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes()); // disk number
    archive.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes()); // entries here
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes()); // total entries
    archive.extend_from_slice(&cd_size.to_le_bytes());
    archive.extend_from_slice(&cd_offset.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes()); // comment len

    archive
}

/// Стандартная CRC-32 таблица (IEEE 802.3, полином 0xEDB88320).
fn crc_table_init(table: &mut [u32; 256]) {
    for (i, entry) in table.iter_mut().enumerate() {
        let mut crc = i as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
        *entry = crc;
    }
}

/// CRC-32 данных по готовой таблице.
fn crc32(table: &[u32; 256], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc = table[((crc ^ byte as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_volume_of_open_cube_triangles() {
        // Пара «незамкнутого» треугольника: одна грань единичного куба.
        let positions = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let indices = vec![0u32, 2, 1, 0, 3, 2];
        // Площадь грани 1, объём знаковый маленький — важнее знак.
        let volume = signed_mesh_volume(&positions, &indices);
        assert!(volume.abs() < 1e-6);
    }

    #[test]
    fn crc32_known_vector() {
        // CRC-32("123456789") == 0xCBF43926.
        let mut table = [0u32; 256];
        crc_table_init(&mut table);
        assert_eq!(crc32(&table, b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn fmt_num_drops_negative_zero() {
        assert_eq!(fmt_num(0.0), "0");
        assert_eq!(fmt_num(-0.0), "0");
        assert_eq!(fmt_num(12.5), "12.5");
    }

    #[test]
    fn zip_has_pk_signature_and_headers() {
        let data = b"hello 3mf";
        let archive = build_zip(&[
            ("[Content_Types].xml", b"x"),
            ("_rels/.rels", b"y"),
            ("3D/3dmodel.model", data),
        ]);
        assert!(archive.starts_with(b"PK\x03\x04"), "не PK\\x03\\x04");
        // Имена файлов в Central Directory (EOCD в самом конце).
        let tail = String::from_utf8_lossy(&archive);
        assert!(tail.contains("3D/3dmodel.model"));
        assert!(tail.contains("[Content_Types].xml"));
        assert!(tail.contains("_rels/.rels"));
    }
}

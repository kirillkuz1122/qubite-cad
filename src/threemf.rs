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
use std::io::Write;
use std::path::Path;

use cadrum::Solid;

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

    let model = build_model_xml(name, &positions, &indices, parts, spacing, place_on_bed)?;

    let entries: [(&str, &[u8]); 3] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", RELS_XML.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ];
    let archive = build_zip(&entries);

    ensure_parent_dir(path)?;
    let tmp = tmp_path(path)?;
    {
        let mut file = fs::File::create(&tmp).map_err(|source| CadError::Io {
            path: tmp.clone(),
            source,
        })?;
        file.write_all(&archive).map_err(|source| CadError::Io {
            path: tmp.clone(),
            source,
        })?;
        file.flush().map_err(|source| CadError::Io {
            path: tmp.clone(),
            source,
        })?;
    }
    fs::rename(&tmp, path).map_err(|source| CadError::Io {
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
) -> Result<String, CadError> {
    let mut out = String::with_capacity(64 + positions.len() * 48 + indices.len() * 24);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<model unit=\"millimeter\" xml:lang=\"en-US\" ");
    out.push_str("xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n");
    out.push_str("  <metadata name=\"Application\">Qubite CAD</metadata>\n");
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

/// Путь временного файла `<filename>.tmp` рядом с `path` для атомарной записи.
fn tmp_path(path: &Path) -> Result<std::path::PathBuf, CadError> {
    let file_name = path
        .file_name()
        .ok_or_else(|| CadError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name"),
        })?
        .to_string_lossy()
        .into_owned();
    Ok(path.with_file_name(format!("{file_name}.tmp")))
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

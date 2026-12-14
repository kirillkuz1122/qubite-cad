//! Потоковый разбор G-code без внешних зависимостей.
//!
//! Парсер читает файл построчно ([`BufRead`]) и считает то, что нужно для
//! сводки после нарезки: число слоёв, высоту слоя, время печати, расход
//! пластика по экструзии (`E`) или по заголовку Orca, массу и цену.
//!
//! # Что понимаем
//! - метки слоёв Prusa/Orca: `;LAYER_CHANGE`, `;Z:0.2`, `;HEIGHT:0.2`,
//!   Bambu/Orca: `; CHANGE_LAYER`, `; Z_HEIGHT: 0.2`, а также смену `Z` в
//!   `G0/G1`, если комментариев слоёв в файле нет;
//! - типы фич: `;TYPE:External perimeter`, `; FEATURE:Outer wall`;
//! - время: `;TIME:123`, `; estimated printing time (normal mode) = 1h 2m 3s`,
//!   `; model printing time: …`; если времени в заголовке нет — оценка по
//!   скоростям `F` (помечается `time_source = "estimated"`);
//! - пластик: заголовки `; filament used [mm] = …`, `[cm3]`, `[g]`,
//!   `; filament_density`, `; filament_diameter`, `; filament_cost`,
//!   `; total filament cost`, а также суммарный `E` экструзионных ходов.
//!
//! Плотность и цена по умолчанию: 1.24 г/см³ и 1500 ₽/кг (как в
//! `slicer.json`), их можно переопределить через [`GcodeOptions`].

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

/// Плотность PLA по умолчанию, г/см³.
pub const DEFAULT_DENSITY_G_CM3: f64 = 1.24;
/// Диаметр прутка по умолчанию, мм.
pub const DEFAULT_DIAMETER_MM: f64 = 1.75;
/// Цена пластика по умолчанию, ₽/кг.
pub const DEFAULT_PRICE_PER_KG: f64 = 1500.0;

/// Переопределения параметров пластика для расчёта массы и цены.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GcodeOptions {
    /// Плотность, г/см³; `None` — из заголовка или [`DEFAULT_DENSITY_G_CM3`].
    pub density_g_cm3: Option<f64>,
    /// Цена, ₽/кг; `None` — из заголовка или [`DEFAULT_PRICE_PER_KG`].
    pub price_per_kg: Option<f64>,
    /// Диаметр прутка, мм; `None` — из заголовка или [`DEFAULT_DIAMETER_MM`].
    pub diameter_mm: Option<f64>,
}

/// Сводка по G-code.
#[derive(Debug, Clone, PartialEq)]
pub struct GcodeInfo {
    /// Число слоёв.
    pub layers: usize,
    /// Высота слоя, мм (из заголовка или разницы `Z` соседних слоёв).
    pub layer_height_mm: Option<f64>,
    /// Время печати, с (из заголовка или оценка по `F`).
    pub print_time_s: Option<f64>,
    /// Источник времени: `"gcode_header"`, `"estimated"` или `None`.
    pub time_source: Option<String>,
    /// Длина пластика, мм.
    pub filament_mm: f64,
    /// Объём пластика, см³.
    pub filament_cm3: f64,
    /// Масса пластика, г.
    pub filament_g: f64,
    /// Стоимость пластика, ₽.
    pub cost: f64,
    /// Использованная плотность, г/см³.
    pub density_g_cm3: f64,
    /// Использованный диаметр прутка, мм.
    pub diameter_mm: f64,
    /// Использованная цена, ₽/кг.
    pub price_per_kg: f64,
    /// Число прочитанных строк файла.
    pub lines: usize,
    /// Длина экструзии по типам фич (`;TYPE:`/`; FEATURE:`), мм.
    pub features: BTreeMap<String, f64>,
}

/// Разбирает G-code из строки с параметрами по умолчанию.
pub fn gcode_info(text: &str) -> GcodeInfo {
    gcode_info_with(text, GcodeOptions::default())
}

/// Разбирает G-code из строки с переопределениями пластика.
pub fn gcode_info_with(text: &str, options: GcodeOptions) -> GcodeInfo {
    // Текст уже в памяти: читаем через Cursor и игнорируем ошибку I/O.
    let mut cursor = io::Cursor::new(text.as_bytes());
    gcode_info_reader_with(&mut cursor, options).unwrap_or_else(|_| empty_info(options))
}

/// Разбирает G-code из файла потоково, с параметрами по умолчанию.
pub fn gcode_info_file(path: &Path) -> io::Result<GcodeInfo> {
    gcode_info_file_with(path, GcodeOptions::default())
}

/// Разбирает G-code из файла потоково, с переопределениями пластика.
pub fn gcode_info_file_with(path: &Path, options: GcodeOptions) -> io::Result<GcodeInfo> {
    let file = File::open(path)?;
    gcode_info_reader_with(BufReader::new(file), options)
}

/// Разбирает G-code из любого [`BufRead`] потоково, с параметрами по умолчанию.
pub fn gcode_info_reader<R: BufRead>(reader: R) -> io::Result<GcodeInfo> {
    gcode_info_reader_with(reader, GcodeOptions::default())
}

/// Разбирает G-code из любого [`BufRead`] потоково.
pub fn gcode_info_reader_with<R: BufRead>(
    mut reader: R,
    options: GcodeOptions,
) -> io::Result<GcodeInfo> {
    let mut lines = 0usize;
    let mut layers = 0usize;
    let mut layer_z: Option<f64> = None;
    let mut pending_layer_change = false;
    let mut saw_z_comment = false;
    let mut layer_height_mm: Option<f64> = None;
    let mut total_layer_number: Option<usize> = None;

    let mut header_time_s: Option<f64> = None;
    let mut estimated_time_s = 0.0f64;
    let mut feed_mm_min: Option<f64> = None;

    let mut header_filament_mm: Option<f64> = None;
    let mut header_filament_cm3: Option<f64> = None;
    let mut header_filament_g: Option<f64> = None;
    let mut header_density: Option<f64> = None;
    let mut header_diameter: Option<f64> = None;
    let mut header_price: Option<f64> = None;
    let mut header_total_cost: Option<f64> = None;

    let mut extruded_mm = 0.0f64;
    let mut features: BTreeMap<String, f64> = BTreeMap::new();
    let mut current_feature = "other".to_string();

    let mut e_absolute = true;
    let mut last_e = 0.0f64;
    let mut pos = [0.0f64; 3];

    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = reader.read_until(b'\n', &mut buf)?;
        if read == 0 {
            break;
        }
        lines += 1;
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(comment) = line.strip_prefix(';') {
            let comment = comment.trim();
            if comment.is_empty() {
                continue;
            }
            let upper = comment.to_ascii_uppercase();

            if upper.starts_with("LAYER_CHANGE") || upper.starts_with("CHANGE_LAYER") {
                pending_layer_change = true;
                continue;
            }
            if let Some(z) =
                parse_prefixed_number(comment, &["Z:", "Z_HEIGHT:", "Z_HEIGHT=", "Z_HEIGHT "])
            {
                saw_z_comment = true;
                note_layer_z(&mut layers, &mut layer_z, &mut layer_height_mm, z);
                pending_layer_change = false;
                continue;
            }
            if let Some(height) = parse_prefixed_number(
                comment,
                &["HEIGHT:", "LAYER_HEIGHT:", "LAYER_HEIGHT=", "LAYER_HEIGHT "],
            ) {
                layer_height_mm = Some(height);
                continue;
            }
            if let Some(feature) = prefixed_text(comment, &["TYPE:", "FEATURE:"]) {
                if !feature.is_empty() {
                    current_feature = feature.to_string();
                }
                continue;
            }
            if let Some(value) = parse_prefixed_number(comment, &["TIME:", "TIME=", "TIME "]) {
                if value.is_finite() && value >= 0.0 {
                    header_time_s = Some(value);
                }
                continue;
            }
            if let Some(value) = parse_estimated_time(comment) {
                header_time_s = Some(value);
                continue;
            }
            if let Some(value) =
                parse_optional_usize(comment, &["TOTAL LAYER NUMBER:", "TOTAL LAYER NUMBER="])
            {
                total_layer_number = Some(value);
                continue;
            }
            if let Some(value) = parse_prefixed_number(
                comment,
                &[
                    "LAYER_HEIGHT:",
                    "LAYER_HEIGHT=",
                    "LAYER HEIGHT:",
                    "LAYER HEIGHT=",
                ],
            ) {
                layer_height_mm = Some(value);
                continue;
            }
            if let Some(value) = parse_optional_number(
                comment,
                &[
                    "FILAMENT_USED [MM]",
                    "FILAMENT USED [MM]",
                    "TOTAL FILAMENT USED [MM]",
                ],
            ) {
                header_filament_mm = Some(value);
                continue;
            }
            if let Some(value) = parse_optional_number(
                comment,
                &["FILAMENT USED [CM3]", "TOTAL FILAMENT USED [CM3]"],
            ) {
                header_filament_cm3 = Some(value);
                continue;
            }
            if let Some(value) =
                parse_optional_number(comment, &["FILAMENT USED [G]", "TOTAL FILAMENT USED [G]"])
            {
                header_filament_g = Some(value);
                continue;
            }
            if let Some(value) =
                parse_optional_number(comment, &["FILAMENT_DENSITY", "FILAMENT DENSITY"])
            {
                if value > 0.0 {
                    header_density = Some(value);
                }
                continue;
            }
            if let Some(value) =
                parse_optional_number(comment, &["FILAMENT_DIAMETER", "FILAMENT DIAMETER"])
            {
                if value > 0.0 {
                    header_diameter = Some(value);
                }
                continue;
            }
            if let Some(value) = parse_optional_number(comment, &["FILAMENT_COST", "FILAMENT COST"])
            {
                if value >= 0.0 {
                    header_price = Some(value);
                }
                continue;
            }
            if let Some(value) = parse_optional_number(comment, &["TOTAL FILAMENT COST"]) {
                if value >= 0.0 {
                    header_total_cost = Some(value);
                }
                continue;
            }
            continue;
        }

        // Команда: отрезаем инлайн-комментарий.
        let code = line.split(';').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        let mut tokens = code.split_whitespace();
        let Some(cmd_token) = tokens.next() else {
            continue;
        };
        let Some((letter, number)) = split_command(cmd_token) else {
            continue;
        };

        if letter == 'M' {
            match number {
                82 => e_absolute = true,
                83 => e_absolute = false,
                _ => {}
            }
            continue;
        }
        if letter != 'G' {
            continue;
        }
        if number == 92 {
            let mut new_pos = pos;
            let mut saw_axis = false;
            let mut new_e = last_e;
            let mut saw_e = false;
            for token in tokens {
                let Some((axis, value)) = parse_axis_token(token) else {
                    continue;
                };
                saw_axis = true;
                match axis {
                    'X' => new_pos[0] = value,
                    'Y' => new_pos[1] = value,
                    'Z' => new_pos[2] = value,
                    'E' => {
                        new_e = value;
                        saw_e = true;
                    }
                    _ => {}
                }
            }
            pos = if saw_axis { new_pos } else { [0.0; 3] };
            last_e = if saw_e || !saw_axis { new_e } else { last_e };
            continue;
        }
        if !matches!(number, 0..=3) {
            continue;
        }

        let mut new_pos = pos;
        let mut e_param: Option<f64> = None;
        for token in tokens {
            let Some((axis, value)) = parse_axis_token(token) else {
                continue;
            };
            match axis {
                'X' => {
                    new_pos[0] = value;
                }
                'Y' => {
                    new_pos[1] = value;
                }
                'Z' => new_pos[2] = value,
                'E' => e_param = Some(value),
                'F' if value > 0.0 => feed_mm_min = Some(value),
                'F' => {}
                _ => {}
            }
        }

        // Слои по Z-ходу: только если комментариев Z не было или это первый
        // ход после ;LAYER_CHANGE без ;Z:.
        if let Some(z) = tokens_z(code) {
            if pending_layer_change || (!saw_z_comment && layer_z.is_none()) {
                note_layer_z(&mut layers, &mut layer_z, &mut layer_height_mm, z);
                pending_layer_change = false;
            } else if !saw_z_comment {
                let prev = layer_z.unwrap_or(f64::NEG_INFINITY);
                if z > prev + 1.0e-4 {
                    note_layer_z(&mut layers, &mut layer_z, &mut layer_height_mm, z);
                }
            }
        }

        let dx = new_pos[0] - pos[0];
        let dy = new_pos[1] - pos[1];
        let dz = new_pos[2] - pos[2];
        let distance = (dx * dx + dy * dy + dz * dz).sqrt();
        if distance > 0.0
            && let Some(feed) = feed_mm_min
        {
            estimated_time_s += distance / (feed / 60.0);
        }

        if let Some(e) = e_param {
            let delta = if e_absolute {
                let delta = e - last_e;
                last_e = e;
                delta
            } else {
                e
            };
            if delta != 0.0 {
                extruded_mm += delta;
                *features.entry(current_feature.clone()).or_insert(0.0) += delta;
            }
        }
        pos = new_pos;
    }

    let density = options
        .density_g_cm3
        .filter(|v| v.is_finite() && *v > 0.0)
        .or(header_density)
        .unwrap_or(DEFAULT_DENSITY_G_CM3);
    let diameter = options
        .diameter_mm
        .filter(|v| v.is_finite() && *v > 0.0)
        .or(header_diameter)
        .unwrap_or(DEFAULT_DIAMETER_MM);
    let price = options
        .price_per_kg
        .filter(|v| v.is_finite() && *v >= 0.0)
        .or(header_price)
        .unwrap_or(DEFAULT_PRICE_PER_KG);

    let mut filament_mm = header_filament_mm.unwrap_or(extruded_mm.max(0.0));
    if !filament_mm.is_finite() {
        filament_mm = 0.0;
    }
    let area_mm2 = std::f64::consts::PI * (diameter / 2.0).powi(2);
    let computed_cm3 = filament_mm * area_mm2 / 1000.0;
    let filament_cm3 = if filament_mm > 0.0 {
        computed_cm3
    } else {
        header_filament_cm3.unwrap_or(0.0)
    };
    let filament_g = if filament_mm > 0.0 || filament_cm3 > 0.0 {
        filament_cm3 * density
    } else {
        header_filament_g.unwrap_or(0.0)
    };
    let cost = if options.price_per_kg.is_some() {
        filament_g / 1000.0 * price
    } else {
        header_total_cost.unwrap_or(filament_g / 1000.0 * price)
    };

    for value in features.values_mut() {
        if *value < 0.0 {
            *value = 0.0;
        }
    }

    let layers = if layers > 0 {
        layers
    } else {
        total_layer_number.unwrap_or(0)
    };
    let (print_time_s, time_source) = match header_time_s {
        Some(value) if value.is_finite() && value >= 0.0 => {
            (Some(value), Some("gcode_header".to_string()))
        }
        _ if estimated_time_s > 0.0 => (Some(estimated_time_s), Some("estimated".to_string())),
        _ => (None, None),
    };

    Ok(GcodeInfo {
        layers,
        layer_height_mm,
        print_time_s,
        time_source,
        filament_mm,
        filament_cm3,
        filament_g,
        cost,
        density_g_cm3: density,
        diameter_mm: diameter,
        price_per_kg: price,
        lines,
        features,
    })
}

fn empty_info(options: GcodeOptions) -> GcodeInfo {
    GcodeInfo {
        layers: 0,
        layer_height_mm: None,
        print_time_s: None,
        time_source: None,
        filament_mm: 0.0,
        filament_cm3: 0.0,
        filament_g: 0.0,
        cost: 0.0,
        density_g_cm3: options.density_g_cm3.unwrap_or(DEFAULT_DENSITY_G_CM3),
        diameter_mm: options.diameter_mm.unwrap_or(DEFAULT_DIAMETER_MM),
        price_per_kg: options.price_per_kg.unwrap_or(DEFAULT_PRICE_PER_KG),
        lines: 0,
        features: BTreeMap::new(),
    }
}

/// Учитывает новую высоту слоя `z`: первый слой или строго больший `Z`.
fn note_layer_z(
    layers: &mut usize,
    layer_z: &mut Option<f64>,
    layer_height_mm: &mut Option<f64>,
    z: f64,
) {
    if !z.is_finite() {
        return;
    }
    match *layer_z {
        None => {
            *layers += 1;
            *layer_z = Some(z);
        }
        Some(previous) if z > previous + 1.0e-4 => {
            let delta = z - previous;
            if delta.is_finite() && delta > 0.0 {
                *layer_height_mm = Some(delta);
            }
            *layers += 1;
            *layer_z = Some(z);
        }
        Some(_) => {}
    }
}

/// `G1`/`G01` → `('G', 1)`, `M83` → `('M', 83)`.
fn split_command(token: &str) -> Option<(char, u32)> {
    let mut chars = token.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    if !letter.is_ascii_alphabetic() {
        return None;
    }
    let number: String = chars.collect();
    if number.is_empty() {
        return None;
    }
    let number = number.parse().ok()?;
    Some((letter, number))
}

/// `X10.5` → `('X', 10.5)`, `F1200` → `('F', 1200.0)`.
fn parse_axis_token(token: &str) -> Option<(char, f64)> {
    let mut chars = token.chars();
    let axis = chars.next()?.to_ascii_uppercase();
    if !matches!(axis, 'X' | 'Y' | 'Z' | 'E' | 'F') {
        return None;
    }
    let value: f64 = chars.collect::<String>().parse().ok()?;
    if value.is_finite() {
        Some((axis, value))
    } else {
        None
    }
}

/// Достаёт `Z` из команды G0/G1/G2/G3 (без повторного разбора всех токенов).
fn tokens_z(code: &str) -> Option<f64> {
    code.split_whitespace().skip(1).find_map(|token| {
        let (axis, value) = parse_axis_token(token)?;
        (axis == 'Z').then_some(value)
    })
}

/// Число после одного из префиксов (без учёта регистра и лишних пробелов).
fn parse_prefixed_number(comment: &str, prefixes: &[&str]) -> Option<f64> {
    parse_optional_number(comment, prefixes)
}

fn parse_optional_usize(comment: &str, prefixes: &[&str]) -> Option<usize> {
    let (_, rest) = split_prefix(comment, prefixes)?;
    let token = rest.trim().trim_start_matches([':', '=']).trim();
    let digits: String = token.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn parse_optional_number(comment: &str, prefixes: &[&str]) -> Option<f64> {
    let (_, rest) = split_prefix(comment, prefixes)?;
    let rest = rest.trim();
    let rest = rest.trim_start_matches([':', '=']).trim();
    if rest.is_empty() {
        return None;
    }
    // Orca может писать несколько значений через запятую — суммируем.
    let mut total = 0.0;
    let mut found = false;
    for piece in rest.replace(',', " ").split_whitespace() {
        let cleaned = piece.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        if let Ok(value) = cleaned.parse::<f64>()
            && value.is_finite()
        {
            total += value;
            found = true;
        }
    }
    found.then_some(total)
}

fn split_prefix<'a>(text: &'a str, prefixes: &[&str]) -> Option<(&'a str, &'a str)> {
    let upper = text.to_ascii_uppercase();
    for prefix in prefixes {
        let prefix_upper = prefix.to_ascii_uppercase();
        if upper.starts_with(&prefix_upper) {
            return Some((&text[..prefix.len()], &text[prefix.len()..]));
        }
    }
    None
}

fn prefixed_text<'a>(comment: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let upper = comment.to_ascii_uppercase();
    for prefix in prefixes {
        let prefix_upper = prefix.to_ascii_uppercase();
        if upper.starts_with(&prefix_upper) {
            let rest = &comment[prefix.len().min(comment.len())..];
            return Some(rest.trim());
        }
    }
    None
}

/// Разбирает `estimated printing time ... = 1h 2m 3s` / `model printing time: ...`.
fn parse_estimated_time(comment: &str) -> Option<f64> {
    let upper = comment.to_ascii_uppercase();
    if !upper.contains("PRINTING TIME") && !upper.contains("ESTIMATED TIME") {
        return None;
    }
    // Для Bambu-строки «model printing time: …; total estimated time: …»
    // берём часть после последнего «total», если она есть.
    let relevant = upper
        .rfind("TOTAL ESTIMATED TIME")
        .or_else(|| upper.rfind("ESTIMATED PRINTING TIME"))
        .or_else(|| upper.rfind("MODEL PRINTING TIME"))
        .or_else(|| upper.rfind("PRINTING TIME"))?;
    let rest = &comment[relevant..];
    let value_part = rest.split_once(['=', ':']).map(|(_, v)| v).unwrap_or(rest);
    let end = value_part.find(';').unwrap_or(value_part.len());
    parse_duration(value_part[..end].trim())
}

/// `1h 2m 3s`, `2d3h15m`, `45s`, `1m05s` → секунды.
pub fn parse_duration(text: &str) -> Option<f64> {
    let mut total = 0.0f64;
    let mut number = String::new();
    let mut found = false;
    let mut any_unit = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            number.push(ch);
            continue;
        }
        let unit = ch.to_ascii_lowercase();
        if matches!(unit, 'd' | 'h' | 'm' | 's') && !number.is_empty() {
            let value: f64 = number.parse().ok()?;
            total += match unit {
                'd' => value * 86400.0,
                'h' => value * 3600.0,
                'm' => value * 60.0,
                's' => value,
                _ => 0.0,
            };
            number.clear();
            found = true;
            any_unit = true;
        } else if ch.is_whitespace() {
            // Пробел между числом и единицей или между парами.
            if !number.is_empty() && any_unit {
                number.clear();
            }
        } else if !number.is_empty() {
            number.clear();
        }
    }
    if found {
        return Some(total);
    }
    // Просто число — считаем секундами.
    if let Ok(seconds) = text.trim().parse::<f64>()
        && seconds.is_finite()
        && seconds >= 0.0
    {
        return Some(seconds);
    }
    None
}

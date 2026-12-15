//! Preflight перед нарезкой: сетка, стол принтера и профили.
//!
//! Общий модуль для `qc slice`, `qc print` и кнопки «Нарезать» в GUI:
//! до запуска OrcaSlicer проверяем, что деталь вообще можно печатать:
//! - `check_mesh` — замкнутость, манифолд, вырожденные треугольники,
//!   ориентация наружу и сходимость объёма с B-rep;
//! - габариты против `bed` из `slicer.json` (если поле задано);
//! - существование файлов профилей printer/process/filament.
//!
//! Ошибки геометрии и ошибки конфигурации разделены: `qc slice` и GUI
//! считают ошибкой всё, а `qc print` при проблемах с OrcaSlicer/профилями
//! всё равно собирает пакет со статусом `no_slicer`.

use crate::Solid;
use crate::check::{check_mesh, mesh_bounds};
use crate::error::CadError;
use crate::io::{TriMesh, tessellate_mesh};
use crate::part::Part;
use crate::slicer::{self, SliceRequest, SlicerConfig};

/// Результат preflight: ошибки геометрии, ошибки конфигурации и предупреждения.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Preflight {
    /// Ошибки геометрии (сетка, габариты, стол) — печатать нельзя.
    pub geometry_errors: Vec<String>,
    /// Ошибки конфигурации нарезки (нет профиля/файла профиля).
    pub config_errors: Vec<String>,
    /// Некритичные замечания (стол не задан, деталь под столом, битый конфиг).
    pub warnings: Vec<String>,
}

impl Preflight {
    /// Все ошибки (геометрия + конфигурация) одним списком.
    pub fn errors(&self) -> Vec<String> {
        let mut all = self.geometry_errors.clone();
        all.extend(self.config_errors.iter().cloned());
        all
    }

    /// Нет ли ошибок (предупреждения допустимы).
    pub fn is_ok(&self) -> bool {
        self.geometry_errors.is_empty() && self.config_errors.is_empty()
    }
}

/// Описание одного профиля для проверки: путь из запроса/конфига и подписи.
struct ProfileSpec<'a> {
    given: Option<&'a std::path::Path>,
    from_config: Option<&'a std::path::Path>,
    flag: &'static str,
    field: &'static str,
    label: &'static str,
}

/// Профили из запроса с подстановкой значений из `slicer.json`.
fn request_profiles<'a>(
    request: &'a SliceRequest,
    config: &'a SlicerConfig,
) -> [ProfileSpec<'a>; 3] {
    [
        ProfileSpec {
            given: request.printer.as_deref(),
            from_config: config.printer_profile.as_deref(),
            flag: "--printer",
            field: "printer_profile",
            label: "принтера",
        },
        ProfileSpec {
            given: request.process.as_deref(),
            from_config: config.process_profile.as_deref(),
            flag: "--process",
            field: "process_profile",
            label: "процесса",
        },
        ProfileSpec {
            given: request.filament.as_deref(),
            from_config: config.filament_profile.as_deref(),
            flag: "--filament",
            field: "filament_profile",
            label: "филамента",
        },
    ]
}

/// Проверка профилей без геометрии (для готовых `.3mf`/`.stl` и `qc print`).
pub fn preflight_profiles(request: &SliceRequest) -> Preflight {
    let (config, warning) = slicer::load_config_with_warning();
    let mut result = Preflight::default();
    if let Some(warning) = warning {
        result
            .warnings
            .push(format!("slicer.json повреждён: {warning}"));
    }
    profiles_into(&mut result, request, &config);
    result
}

fn profiles_into(result: &mut Preflight, request: &SliceRequest, config: &SlicerConfig) {
    for spec in request_profiles(request, config) {
        let Some(path) = spec.given.or(spec.from_config) else {
            result.config_errors.push(format!(
                "не задан профиль {} ({} или {} в {}). Укажите --printer/--process/--filament или поля в slicer.json",
                spec.label,
                spec.flag,
                spec.field,
                slicer::config_path().display()
            ));
            continue;
        };
        if !path.is_file() {
            result.config_errors.push(format!(
                "файл профиля {} не найден: {}",
                spec.label,
                path.display()
            ));
        }
    }
}

/// Проверка геометрии перед нарезкой: сетка, габариты и стол из `slicer.json`.
pub fn preflight_geometry(
    part: &Part,
    solid: &Solid,
    request: &SliceRequest,
) -> Result<Preflight, CadError> {
    let (config, warning) = slicer::load_config_with_warning();
    let mut result = Preflight::default();
    if let Some(warning) = warning {
        result
            .warnings
            .push(format!("slicer.json повреждён: {warning}"));
    }
    geometry_into(&mut result, part, solid, request.tolerance, &config)?;
    Ok(result)
}

/// Полный preflight: геометрия + профили. Используется `qc slice` и GUI.
pub fn preflight(
    part: &Part,
    solid: &Solid,
    request: &SliceRequest,
) -> Result<Preflight, CadError> {
    let (config, warning) = slicer::load_config_with_warning();
    let mut result = Preflight::default();
    if let Some(warning) = warning {
        result
            .warnings
            .push(format!("slicer.json повреждён: {warning}"));
    }
    profiles_into(&mut result, request, &config);
    geometry_into(&mut result, part, solid, request.tolerance, &config)?;
    Ok(result)
}

fn geometry_into(
    result: &mut Preflight,
    part: &Part,
    solid: &Solid,
    tolerance: f64,
    config: &SlicerConfig,
) -> Result<(), CadError> {
    let tolerance = if tolerance.is_finite() && tolerance > 0.0 {
        tolerance
    } else {
        slicer::DEFAULT_TOLERANCE
    };
    let mesh = match tessellate_mesh(solid, tolerance) {
        Ok(mesh) => mesh,
        // Пустая/битая тесселяция — провал проверки, а не сбой ядра.
        Err(CadError::BooleanFailed) => TriMesh::default(),
        Err(err) => return Err(err),
    };
    let report = check_mesh(&mesh.positions, &mesh.indices, Some(solid.volume()));
    result.geometry_errors.extend(report.problems());

    let (min, max) = if mesh.positions.is_empty() {
        ([0.0; 3], [0.0; 3])
    } else {
        mesh_bounds(&mesh.positions)
    };
    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];

    match config
        .bed
        .as_deref()
        .map(str::trim)
        .filter(|bed| !bed.is_empty())
    {
        Some(bed_text) => match parse_bed(bed_text) {
            Ok(bed) => {
                let fits = size[0] <= bed[0] + 1e-6
                    && size[1] <= bed[1] + 1e-6
                    && size[2] <= bed[2] + 1e-6;
                if !fits {
                    result.geometry_errors.push(format!(
                        "деталь «{}» не помещается в стол {}×{}×{} мм: габарит {:.1}×{:.1}×{:.1} мм",
                        part.name, bed[0], bed[1], bed[2], size[0], size[1], size[2]
                    ));
                }
            }
            Err(reason) => result
                .geometry_errors
                .push(format!("bed в slicer.json: {reason}")),
        },
        None => result.warnings.push(
            "стол не задан в slicer.json (поле bed) — проверка габаритов пропущена".to_string(),
        ),
    }
    if !mesh.positions.is_empty() && min[2] < -1e-6 {
        result.warnings.push(format!(
            "min_z = {:.3}: деталь под столом (ниже на {:.3} мм)",
            min[2], -min[2]
        ));
    }
    Ok(())
}

/// Разбирает размер стола `XxYxZ` в миллиметры.
fn parse_bed(text: &str) -> Result<[f64; 3], String> {
    let parts: Vec<&str> = text.split(['x', 'X', '*']).map(str::trim).collect();
    if parts.len() != 3 {
        return Err(format!(
            "ожидается XxYxZ (например 250x210x210), получено \"{text}\""
        ));
    }
    let mut bed = [0.0; 3];
    for (index, part) in parts.iter().enumerate() {
        let value: f64 = part
            .parse()
            .map_err(|_| format!("не число \"{part}\" в \"{text}\" (ожидается XxYxZ)"))?;
        if !value.is_finite() || value <= 0.0 {
            return Err(format!(
                "размеры стола должны быть положительными, получено {value}"
            ));
        }
        bed[index] = value;
    }
    Ok(bed)
}

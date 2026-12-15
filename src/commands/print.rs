//! `qc print`: печатный пакет одной командой.
//!
//! Цепочка: проверка модели → preflight (сетка, стол, профили) → 3MF →
//! нарезка через OrcaSlicer → `gcode-info` → `report.json` в каталог пакета.
//! Если OrcaSlicer не найден или `slicer.json` не настроен, пакет всё равно
//! собирается (3MF + report.json) со статусом `no_slicer` и кодом 0
//! (или 5 при `--strict`). Ошибки геометрии/валидации — код 5, файлы не
//! пишутся. Ошибка самого слайсера после создания 3MF — статус `error` в
//! отчёте и код 6.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::error::CadError;
use qubite_cad::gcode;
use qubite_cad::materials;
use qubite_cad::preflight;
use qubite_cad::slicer::{self, SliceRequest, SlicerConfig};
use qubite_cad::template::sha256_hex;
use qubite_cad::threemf::export_3mf_parts_with_meta;

use super::measure::{GeometryMetrics, evaluate_through};
use super::{
    DEFAULT_STL_TOLERANCE, EXIT_PRINT_CHECK, EXIT_SLICER, format_seconds, print_json,
    read_part_with_material,
};
use crate::cli::Cli;

/// Параметры `qc print`.
#[derive(Debug, Args)]
pub struct PrintArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Каталог печатного пакета (по умолчанию `<stem>_print/` рядом с part.json).
    #[arg(short, long, value_name = "DIR")]
    pub out: Option<PathBuf>,

    /// Материал для метаданных 3MF и цены (id из `qc materials`, например pla/petg).
    #[arg(long, value_name = "ID")]
    pub material: Option<String>,

    /// Имя пакета и файлов (по умолчанию — stem part.json).
    #[arg(long, value_name = "ИМЯ")]
    pub name: Option<String>,

    /// Последняя активная фича (0-based включительно); без флага — по rollback.
    #[arg(long, value_name = "N")]
    pub through: Option<usize>,

    /// Собрать только 3MF и report.json, без нарезки.
    #[arg(long)]
    pub no_slice: bool,

    /// Считать отсутствие слайсера ошибкой (код 5 при status no_slicer).
    #[arg(long)]
    pub strict: bool,
}

/// Итог нарезки внутри пакета.
enum SliceOutcome {
    /// Слайсер недоступен или не настроены профили — пакет без G-code.
    NoSlicer(Vec<String>),
    /// Нарезка выполнена: путь к G-code, версия и путь слайсера.
    Sliced {
        gcode_path: PathBuf,
        slicer_path: PathBuf,
        slicer_version: Option<String>,
    },
    /// Слайсер найден, но нарезка не удалась.
    Failed(String),
}

/// `qc print`: печатный пакет (3MF + G-code + report.json) одной командой.
pub fn run(cli: &Cli, args: &PrintArgs) -> Result<ExitCode, CadError> {
    let stem = args
        .part
        .file_stem()
        .filter(|stem| !stem.is_empty())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "part".to_string());
    let name = args.name.clone().unwrap_or_else(|| stem.clone());
    let dir = args.out.clone().unwrap_or_else(|| {
        let parent = args
            .part
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        parent.join(format!("{stem}_print"))
    });

    // 1. Чтение и валидация: любые ошибки — код 5 и ничего не пишем.
    let (part, material_value, bytes) = match read_part_with_material(&args.part) {
        Ok(value) => value,
        Err(err) => {
            report_print_error(cli, &err.to_string(), EXIT_PRINT_CHECK);
            return Ok(ExitCode::from(EXIT_PRINT_CHECK));
        }
    };
    // Проверяем весь пакет до создания каталога, в том числе фиксированное
    // имя отчёта: проект тоже может называться report.json.
    if name.trim().is_empty() || Path::new(&name).file_name() != Some(name.as_ref()) {
        report_print_error(
            cli,
            "имя пакета должно быть именем файла без пути",
            EXIT_PRINT_CHECK,
        );
        return Ok(ExitCode::from(EXIT_PRINT_CHECK));
    }
    let three_mf_path = dir.join(format!("{name}.3mf"));
    let report_path = dir.join("report.json");
    let output = dir.join(format!("{name}.gcode"));
    for path in [&three_mf_path, &report_path]
        .into_iter()
        .chain((!args.no_slice).then_some(&output))
    {
        if let Err(err) = part.check_output_path(Some(&args.part), path) {
            report_print_error(cli, &err.to_string(), EXIT_PRINT_CHECK);
            return Ok(ExitCode::from(EXIT_PRINT_CHECK));
        }
    }
    let solid = match evaluate_through(&part, args.through) {
        Ok(solid) => solid,
        Err(err) => {
            report_print_error(cli, &err.to_string(), EXIT_PRINT_CHECK);
            return Ok(ExitCode::from(EXIT_PRINT_CHECK));
        }
    };
    let resolved = match materials::resolve(material_value.as_ref(), args.material.as_deref(), None)
    {
        Ok(resolved) => resolved,
        Err(err) => {
            report_print_error(cli, &err.to_string(), EXIT_PRINT_CHECK);
            return Ok(ExitCode::from(EXIT_PRINT_CHECK));
        }
    };
    let meta_pairs =
        match materials::export_metadata(material_value.as_ref(), args.material.as_deref()) {
            Ok(pairs) => pairs,
            Err(err) => {
                report_print_error(cli, &err.to_string(), EXIT_PRINT_CHECK);
                return Ok(ExitCode::from(EXIT_PRINT_CHECK));
            }
        };
    let material_id = args.material.clone().or_else(|| {
        material_value
            .as_ref()
            .and_then(|value| value.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });

    // 2. Preflight геометрии: та же проверка, что перед `qc slice`.
    let request = SliceRequest::default();
    let geometry = match preflight::preflight_geometry(&part, &solid, &request) {
        Ok(report) => report,
        Err(err) => {
            report_print_error(cli, &err.to_string(), EXIT_PRINT_CHECK);
            return Ok(ExitCode::from(EXIT_PRINT_CHECK));
        }
    };
    if !geometry.geometry_errors.is_empty() {
        report_preflight_error(cli, &geometry);
        return Ok(ExitCode::from(EXIT_PRINT_CHECK));
    }
    let mut warnings = geometry.warnings;

    // 3. Каталог и 3MF.
    fs::create_dir_all(&dir).map_err(|source| CadError::Io {
        path: dir.clone(),
        source,
    })?;
    let meta_refs: Vec<(&str, &str)> = meta_pairs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let stats = export_3mf_parts_with_meta(
        &solid,
        &name,
        &three_mf_path,
        DEFAULT_STL_TOLERANCE,
        1,
        5.0,
        true,
        &meta_refs,
    )?;
    let bytes_3mf = fs::read(&three_mf_path).map_err(|source| CadError::Io {
        path: three_mf_path.clone(),
        source,
    })?;
    let sha256_3mf = sha256_hex(&bytes_3mf);

    // 4–5. Нарезка и gcode-info.
    let config = slicer::load_config();
    let mut slicer_path: Option<String> = None;
    let mut slicer_version: Option<String> = None;
    let mut gcode_path: Option<PathBuf> = None;
    let mut gcode_info: Option<gcode::GcodeInfo> = None;
    let mut errors: Vec<String> = Vec::new();
    let mut status = "ok";

    if args.no_slice {
        // Пакет без нарезки — статус ok.
    } else {
        let profile_preflight = preflight::preflight_profiles(&request);
        warnings.extend(profile_preflight.warnings);
        let outcome = if !profile_preflight.config_errors.is_empty() {
            SliceOutcome::NoSlicer(profile_preflight.config_errors)
        } else {
            match slicer::detect_slicer_with_config(None, &config) {
                Err(err) => SliceOutcome::NoSlicer(vec![err.to_string()]),
                Ok(detected) => {
                    slicer_path = Some(detected.path.display().to_string());
                    slicer_version = detected.version.clone();
                    let effective_part = match args.through {
                        Some(last) => {
                            let mut effective = part.clone();
                            effective.rollback = Some(last + 1);
                            effective
                        }
                        None => part.clone(),
                    };
                    match slicer::slice_part(&effective_part, &output, &request) {
                        Ok(result) => SliceOutcome::Sliced {
                            gcode_path: result.gcode_path,
                            slicer_path: result.slicer_path,
                            slicer_version: result.slicer_version,
                        },
                        Err(err) => SliceOutcome::Failed(err.to_string()),
                    }
                }
            }
        };
        match outcome {
            SliceOutcome::NoSlicer(reasons) => {
                status = "no_slicer";
                for reason in reasons {
                    warnings.push(format!("нарезка пропущена: {reason}"));
                }
            }
            SliceOutcome::Sliced {
                gcode_path: path,
                slicer_path: used_path,
                slicer_version: used_version,
            } => {
                slicer_path = Some(used_path.display().to_string());
                if used_version.is_some() {
                    slicer_version = used_version;
                }
                gcode_info = gcode::gcode_info_file(&path).ok();
                gcode_path = Some(path);
            }
            SliceOutcome::Failed(message) => {
                status = "error";
                errors.push(message);
            }
        }
    }

    // 6. report.json.
    let metrics = GeometryMetrics::from_solid(&solid);
    let mass_g = metrics.mass_g(resolved.density_g_cm3);
    let printed_grams = gcode_info
        .as_ref()
        .map(|info| info.filament_g)
        .unwrap_or(mass_g);
    let price_rub = printed_grams / 1000.0 * resolved.price_per_kg_rub;
    let gcode_json = match (&gcode_path, &gcode_info) {
        (Some(path), Some(info)) => json!({
            "file": path.display().to_string(),
            "minutes": info.print_time_s.map(|seconds| seconds / 60.0),
            "grams": info.filament_g,
            "layers": info.layers,
        }),
        (Some(path), None) => json!({
            "file": path.display().to_string(),
            "minutes": null,
            "grams": null,
            "layers": null,
        }),
        _ => Value::Null,
    };
    let report = json!({
        "name": name,
        "created_at": rfc3339_utc_now(),
        "part": args.part.display().to_string(),
        "sha256_part": sha256_hex(&bytes),
        "sha256_3mf": sha256_3mf,
        "material": material_id,
        "volume_mm3": metrics.volume_mm3,
        "mass_g": mass_g,
        "bbox_mm": {
            "min": metrics.bbox_min,
            "max": metrics.bbox_max,
        },
        "triangles": stats.triangles,
        "slicer": {
            "path": slicer_path,
            "version": slicer_version,
            "profiles": profiles_json(&config),
        },
        "gcode": gcode_json,
        "price_rub": price_rub,
        "status": status,
        "errors": errors,
        "warnings": warnings,
    });
    let report_text = serde_json::to_string_pretty(&report)?;
    qubite_cad::atomic::write_bytes(&report_path, report_text.as_bytes()).map_err(|source| {
        CadError::Io {
            path: report_path.clone(),
            source,
        }
    })?;

    // 7. Вывод.
    let mut files = vec![three_mf_path.display().to_string()];
    if let Some(path) = &gcode_path {
        files.push(path.display().to_string());
    }
    files.push(report_path.display().to_string());

    if cli.json {
        let mut value = report.clone();
        value["command"] = json!("print");
        value["dir"] = json!(dir.display().to_string());
        value["files"] = json!(files);
        print_json(&value)?;
    } else if !cli.quiet {
        println!("Печатный пакет «{name}»: {}", dir.display());
        println!(
            "Деталь: {} фич, объём {:.3} мм³, масса {:.2} г (материал {})",
            part.features.len(),
            metrics.volume_mm3,
            mass_g,
            resolved.id
        );
        println!("Файлы:");
        println!("  3MF: {} ({})", three_mf_path.display(), stats.bytes);
        if let Some(path) = &gcode_path {
            println!("  G-code: {}", path.display());
        }
        println!("  Отчёт: {}", report_path.display());
        match &gcode_info {
            Some(info) => println!(
                "Время: {}, пластик: {:.2} г, слои: {}, цена: {:.2} ₽",
                info.print_time_s
                    .map(format_seconds)
                    .unwrap_or_else(|| "—".to_string()),
                info.filament_g,
                info.layers,
                price_rub
            ),
            None if status == "no_slicer" => {
                println!("Нарезка пропущена: {status} (нет OrcaSlicer или профилей)");
            }
            None if status == "error" => {
                println!("Нарезка не удалась: {}", errors.join("; "));
            }
            None => {
                println!(
                    "Время: — (без нарезки), оценка массы: {:.2} г, цена: {:.2} ₽",
                    mass_g, price_rub
                );
            }
        }
    }

    if !cli.quiet {
        for warning in &warnings {
            eprintln!("qc: предупреждение: {warning}");
        }
    }

    let code = match status {
        "error" => EXIT_SLICER,
        "no_slicer" if args.strict => EXIT_PRINT_CHECK,
        _ => 0,
    };
    Ok(ExitCode::from(code))
}

/// Профили из `slicer.json` для отчёта.
fn profiles_json(config: &SlicerConfig) -> Value {
    let path = |value: &Option<PathBuf>| value.as_ref().map(|path| path.display().to_string());
    json!({
        "printer": path(&config.printer_profile),
        "process": path(&config.process_profile),
        "filament": path(&config.filament_profile),
    })
}

/// Печатает отказ preflight текстом или JSON в stderr и возвращает 5.
fn report_preflight_error(cli: &Cli, report: &preflight::Preflight) {
    let problems = report.errors();
    if cli.json {
        let value = json!({
            "error": {
                "kind": "preflight",
                "message": format!("preflight не пройден: {}", problems.join("; ")),
                "problems": problems,
            },
            "code": EXIT_PRINT_CHECK,
        });
        match serde_json::to_string(&value) {
            Ok(text) => eprintln!("{text}"),
            Err(_) => eprintln!("qc: preflight не пройден"),
        }
    } else {
        eprintln!("qc: preflight не пройден:");
        for problem in &problems {
            eprintln!("qc:   - {problem}");
        }
    }
}

/// Печатает ошибку пакета текстом или JSON в stderr.
fn report_print_error(cli: &Cli, message: &str, code: u8) {
    if cli.json {
        let value = json!({
            "error": { "kind": "print", "message": message },
            "code": code,
        });
        match serde_json::to_string(&value) {
            Ok(text) => eprintln!("{text}"),
            Err(_) => eprintln!("qc: {message}"),
        }
    } else {
        eprintln!("qc: {message}");
    }
}

/// Текущее время в формате RFC3339 UTC (`2026-12-15T12:34:56Z`).
fn rfc3339_utc_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (seconds / 86_400) as i64;
    let rem = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Дата из числа дней с 1970-01-01 (алгоритм Howard Hinnant).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (year + i64::from(month <= 2), month, day)
}

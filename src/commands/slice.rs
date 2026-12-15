//! `qc slice`: нарезка детали в G-code через OrcaSlicer CLI.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::Args;
use serde_json::json;

use qubite_cad::error::CadError;
use qubite_cad::gcode;
use qubite_cad::preflight::Preflight;
use qubite_cad::slicer::{self, SliceRequest, SlicerError};

use super::{
    EXIT_IO, EXIT_MODEL, EXIT_PRINT_CHECK, EXIT_SLICER, default_output, format_seconds, print_json,
    read_part,
};
use crate::cli::Cli;

/// Параметры `qc slice`.
#[derive(Debug, Args)]
pub struct SliceArgs {
    /// JSON-описание детали, готовый .3mf или .stl.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Куда писать G-code (по умолчанию — <имя>.gcode в текущем каталоге).
    #[arg(short, long, value_name = "OUT.gcode")]
    pub out: Option<PathBuf>,

    /// Профиль принтера (machine JSON).
    #[arg(long, value_name = "P.json")]
    pub printer: Option<PathBuf>,

    /// Профиль процесса (process JSON).
    #[arg(long, value_name = "P.json")]
    pub process: Option<PathBuf>,

    /// Профиль филамента (filament JSON).
    #[arg(long, value_name = "F.json")]
    pub filament: Option<PathBuf>,

    /// Путь к OrcaSlicer (приоритет выше env и конфига).
    #[arg(long, value_name = "PATH")]
    pub orca: Option<PathBuf>,

    /// Таймаут нарезки, секунды.
    #[arg(long, default_value_t = 300)]
    pub timeout: u64,

    /// Не проверять сетку/стол/профили перед запуском OrcaSlicer.
    #[arg(long)]
    pub skip_preflight: bool,
}

/// `qc slice`: нарезка детали в G-code через OrcaSlicer CLI.
///
/// Перед запуском OrcaSlicer выполняется preflight: `check_mesh`, габариты
/// против стола из `slicer.json` и наличие файлов профилей. Провал preflight
/// даёт код возврата 5, и OrcaSlicer не запускается (`--skip-preflight`
/// отключает проверку). Ошибки слайсера (OrcaSlicer не найден, ненулевой
/// код, таймаут) дают код 6; I/O — 4.
pub fn run(cli: &Cli, args: &SliceArgs) -> Result<ExitCode, CadError> {
    let started = Instant::now();
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| default_output(&args.part, "gcode"));
    let request = SliceRequest {
        printer: args.printer.clone(),
        process: args.process.clone(),
        filament: args.filament.clone(),
        orca: args.orca.clone(),
        timeout_s: Some(args.timeout),
        ..Default::default()
    };
    let mut warnings = Vec::new();
    if !args.skip_preflight {
        let report = if is_json_input(&args.part) {
            let part = read_part(&args.part)?;
            let solid = part.evaluate()?;
            qubite_cad::preflight::preflight(&part, &solid, &request)?
        } else {
            qubite_cad::preflight::preflight_profiles(&request)
        };
        if !report.is_ok() {
            report_preflight_failure(cli, &report);
            return Ok(ExitCode::from(EXIT_PRINT_CHECK));
        }
        warnings = report.warnings;
        if !cli.json && !cli.quiet {
            for warning in &warnings {
                eprintln!("qc: предупреждение: {warning}");
            }
        }
    }
    let result = match slicer::slice_path(&args.part, &out, &request) {
        Ok(result) => result,
        Err(err) => {
            let code = slicer_exit_code(&err);
            report_slicer_error(cli, &err, code);
            return Ok(ExitCode::from(code));
        }
    };
    let info = gcode::gcode_info_file(&result.gcode_path).ok();

    if cli.json {
        let mut value = json!({
            "command": "slice",
            "input": args.part.display().to_string(),
            "output": result.gcode_path.display().to_string(),
            "bytes": result.bytes,
            "lines": result.lines,
            "slicer": {
                "path": result.slicer_path.display().to_string(),
                "version": result.slicer_version,
            },
            "duration_ms": result.duration_ms,
            "stdout_tail": result.stdout_tail,
            "warnings": warnings,
        });
        if let Some(info) = &info {
            value["layers"] = json!(info.layers);
            value["print_time_s"] = json!(info.print_time_s);
            value["filament_mm"] = json!(info.filament_mm);
            value["filament_g"] = json!(info.filament_g);
            value["cost"] = json!(info.cost);
        }
        print_json(&value)?;
    } else if !cli.quiet {
        let mut slicer_label = result.slicer_path.display().to_string();
        if let Some(version) = &result.slicer_version {
            slicer_label.push_str(&format!(" ({version})"));
        }
        println!(
            "Нарезано OrcaSlicer: {} — {} строк, {} байт ({} мс)",
            result.gcode_path.display(),
            result.lines,
            result.bytes,
            started.elapsed().as_millis()
        );
        println!("Слайсер: {slicer_label}");
        if let Some(info) = &info {
            println!(
                "Слои: {}, время: {}, пластик: {:.2} г, цена: {:.2} ₽",
                info.layers,
                info.print_time_s
                    .map(format_seconds)
                    .unwrap_or_else(|| "—".to_string()),
                info.filament_g,
                info.cost
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// JSON-вход (нужен разбор детали и проверка сетки); .3mf/.stl проверяются
/// только по профилям.
fn is_json_input(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

/// Печатает отказ preflight текстом или JSON в stderr.
fn report_preflight_failure(cli: &Cli, report: &Preflight) {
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

/// Код возврата для ошибки слайсера.
fn slicer_exit_code(err: &SlicerError) -> u8 {
    match err {
        SlicerError::SlicerNotFound(_) | SlicerError::Timeout { .. } | SlicerError::Failed(_) => {
            EXIT_SLICER
        }
        SlicerError::BadInput(_) => EXIT_MODEL,
        SlicerError::Io { .. } => EXIT_IO,
    }
}

/// Печатает ошибку слайсера текстом или JSON при `--json`.
fn report_slicer_error(cli: &Cli, err: &SlicerError, code: u8) {
    if cli.json {
        let value = json!({
            "error": { "kind": "slicer", "message": err.to_string() },
            "code": code,
        });
        match serde_json::to_string(&value) {
            Ok(text) => eprintln!("{text}"),
            Err(_) => eprintln!("qc: {err}"),
        }
    } else {
        eprintln!("qc: {err}");
    }
}

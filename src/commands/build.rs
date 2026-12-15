//! `qc build`: деталь из JSON → STEP (и опционально STL).

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::error::CadError;
use qubite_cad::io::{export_step, export_stl};

use super::{
    DEFAULT_STL_TOLERANCE, default_output, file_json, file_len, merge_geometry, part_line,
    print_json, read_part,
};
use crate::cli::Cli;

/// Параметры сборки.
#[derive(Debug, Args)]
pub struct BuildArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Куда писать STEP (по умолчанию — <имя файла>.stp в текущем каталоге).
    #[arg(short, long, value_name = "OUT.stp")]
    pub out: Option<PathBuf>,

    /// Дополнительно записать STL.
    #[arg(long, value_name = "OUT.stl")]
    pub stl: Option<PathBuf>,

    /// Допуск триангуляции STL, мм.
    #[arg(long, default_value_t = DEFAULT_STL_TOLERANCE)]
    pub stl_tolerance: f64,
}

/// `qc build`: деталь из JSON → STEP (и опционально STL).
pub fn run(cli: &Cli, args: &BuildArgs) -> Result<ExitCode, CadError> {
    let part = read_part(&args.part)?;

    let step_path = args
        .out
        .clone()
        .unwrap_or_else(|| default_output(&args.part, "stp"));
    part.check_output_path(Some(&args.part), &step_path)?;
    if let Some(stl) = &args.stl {
        part.check_output_path(Some(&args.part), stl)?;
        if qubite_cad::atomic::same_path(&step_path, stl) {
            return Err(CadError::InvalidParameter(
                "для STEP и STL нужны разные выходные файлы".to_string(),
            ));
        }
        if !args.stl_tolerance.is_finite() || args.stl_tolerance <= 0.0 {
            return Err(CadError::InvalidParameter(
                "допуск STL должен быть положительным конечным числом".to_string(),
            ));
        }
    }
    let solid = part.evaluate()?;
    export_step(&solid, &step_path)?;
    let step_bytes = file_len(&step_path)?;

    let stl = match &args.stl {
        Some(path) => {
            export_stl(&solid, path, args.stl_tolerance)?;
            Some((path.clone(), file_len(path)?))
        }
        None => None,
    };

    if cli.json {
        let mut value = json!({
            "command": "build",
            "part": args.part.display().to_string(),
            "name": part.name,
            "features": part.features.len(),
            "step": file_json(&step_path, step_bytes),
        });
        if let Some((path, bytes)) = &stl {
            value["stl"] = file_json(path, *bytes);
        }
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!("{}", part_line(&part, &solid));
        println!("STEP: {} — {} байт", step_path.display(), step_bytes);
        if let Some((path, bytes)) = &stl {
            println!("STL:  {} — {} байт", path.display(), bytes);
        }
    }

    Ok(ExitCode::SUCCESS)
}

//! `qc validate`: разбор JSON и построение тела без записи файлов.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::error::CadError;

use super::{print_json, read_part};
use crate::cli::Cli;

/// Параметры проверки детали.
#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
}

/// `qc validate`: разбор JSON и построение тела без записи файлов.
pub fn run(cli: &Cli, args: &ValidateArgs) -> Result<ExitCode, CadError> {
    let part = read_part(&args.part)?;
    let solid = part.evaluate()?;
    let faces = solid.iter_face().count();

    if cli.json {
        print_json(&json!({
            "command": "validate",
            "valid": true,
            "name": part.name,
            "units": part.units,
            "features": part.features.len(),
            "faces": faces,
        }))?;
    } else if !cli.quiet {
        println!(
            "OK: {} — фич {}, граней {}",
            part.name,
            part.features.len(),
            faces
        );
    }

    Ok(ExitCode::SUCCESS)
}

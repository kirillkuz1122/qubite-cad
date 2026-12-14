//! `qc timeline`: история построения и статусы фич.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::error::CadError;

use super::{EXIT_KERNEL, print_json, read_part, timeline_json, timeline_text};
use crate::cli::Cli;

/// Параметры `qc timeline`.
#[derive(Debug, Args)]
pub struct TimelineArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
}

/// `qc timeline`: показать историю и статусы, ничего не меняя.
///
/// Код выхода: 0 без ошибок, 3 при геометрической ошибке.
pub fn run(cli: &Cli, args: &TimelineArgs) -> Result<ExitCode, CadError> {
    let part = read_part(&args.part)?;
    let report = part.evaluate_report();

    if cli.json {
        let mut value = timeline_json(&part, &report);
        value["command"] = json!("timeline");
        print_json(&value)?;
    } else if !cli.quiet {
        print!("{}", timeline_text(&part, &report));
    }

    Ok(if report.failed_at.is_some() {
        ExitCode::from(EXIT_KERNEL)
    } else {
        ExitCode::SUCCESS
    })
}

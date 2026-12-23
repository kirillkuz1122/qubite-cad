//! `qc rollback`: маркер конца истории.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;

use qubite_cad::error::CadError;
use qubite_cad::history::HistoryCommand;

use super::{acquire_part_lock, mutate_and_report_locked, read_part};
use crate::cli::Cli;

/// Параметры `qc rollback`.
#[derive(Debug, Args)]
pub struct RollbackArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Сколько первых фич строить (0..=len).
    #[arg(value_name = "N", conflicts_with = "end")]
    pub n: Option<usize>,

    /// Снять маркер — строить всю историю.
    #[arg(long = "end")]
    pub end: bool,
}

/// `qc rollback`: поставить/снять маркер конца истории.
pub fn run(cli: &Cli, args: &RollbackArgs) -> Result<ExitCode, CadError> {
    let _lock = acquire_part_lock(&args.part)?;
    let part = read_part(&args.part)?;
    let built = if args.end {
        part.features.len()
    } else {
        args.n.ok_or_else(|| {
            CadError::InvalidParameter("rollback: укажите N или --end".to_string())
        })?
    };
    mutate_and_report_locked(
        cli,
        &args.part,
        part,
        HistoryCommand::SetRollback { built },
        None,
        None,
        "rollback",
    )
}

//! `qc timeline`: история построения и статусы фич.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::{error::CadError, topology::located_prism::LocatedPrism};

use super::{EXIT_KERNEL, print_json, read_part, timeline_json, timeline_text};
use crate::cli::Cli;

/// Параметры `qc timeline`.
#[derive(Debug, Args)]
pub struct TimelineArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
    /// Показать проверенные опоры для эскиза на грани, с локальной рамкой в JSON.
    #[arg(long)]
    pub sketch_supports: bool,
}

/// `qc timeline`: показать историю и статусы, ничего не меняя.
///
/// Код выхода: 0 без ошибок, 3 при геометрической ошибке.
pub fn run(cli: &Cli, args: &TimelineArgs) -> Result<ExitCode, CadError> {
    let part = read_part(&args.part)?;
    let report = part.evaluate_report();

    let supports = args.sketch_supports.then(|| {
        LocatedPrism::from_part(&part)
            .map(|prism| prism.supports().collect::<Vec<_>>())
            .unwrap_or_default()
    });

    if cli.json {
        let mut value = timeline_json(&part, &report);
        value["command"] = json!("timeline");
        if let Some(supports) = &supports {
            value["sketch_supports"] = json!(supports);
        }
        print_json(&value)?;
    } else if !cli.quiet {
        print!("{}", timeline_text(&part, &report));
        if let Some(supports) = &supports {
            if supports.is_empty() {
                println!("Для текущей геометрии нет подтверждённых опор.");
            }
            for item in supports {
                println!(
                    "Грань #{} {}: начало {:?}, нормаль {:?}, U {:?}.",
                    item.support.source_feature_id,
                    item.support.side.label(),
                    item.frame.origin,
                    item.frame.normal,
                    item.frame.x_axis
                );
            }
        }
    }

    Ok(if report.failed_at.is_some() {
        ExitCode::from(EXIT_KERNEL)
    } else {
        ExitCode::SUCCESS
    })
}

//! `qc info`: метаданные детали, габариты и число граней.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::error::CadError;
use qubite_cad::part::FeatureKind;

use super::{bbox_line, merge_geometry, print_json, read_part};
use crate::cli::Cli;

/// Параметры справки о детали.
#[derive(Debug, Args)]
pub struct InfoArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
}

/// `qc info`: метаданные детали и, если геометрия строится, габариты и грани.
///
/// Ошибка построения тела не делает команду неуспешной: `info` показывает всё,
/// что удалось узнать, и сообщает, почему геометрия не построена.
pub fn run(cli: &Cli, args: &InfoArgs) -> Result<ExitCode, CadError> {
    let part = read_part(&args.part)?;
    let features = part.features.len();
    let has_step = part
        .features
        .iter()
        .any(|feature| matches!(feature.kind, FeatureKind::Step { .. }));
    let evaluation = part.evaluate();

    if cli.json {
        let mut value = json!({
            "command": "info",
            "name": part.name,
            "units": part.units,
            "schema_version": part.schema_version,
            "features": features,
            "evaluated": evaluation.is_ok(),
        });
        if has_step {
            value["step_import"] = json!(true);
        }
        match &evaluation {
            Ok(solid) => merge_geometry(&mut value, solid),
            Err(err) => value["error"] = json!(err.to_string()),
        }
        print_json(&value)?;
    } else if !cli.quiet {
        println!("Имя: {}", part.name);
        println!("Единицы: {}", part.units);
        println!("Фич: {features}");
        if has_step {
            println!("Тип: импорт STEP, без истории");
        }
        match &evaluation {
            Ok(solid) => {
                println!("{}", bbox_line(solid));
                println!("Граней: {}", solid.iter_face().count());
                println!("Объём: {:.3} мм³", solid.volume());
            }
            Err(err) => println!("Геометрия: не построена — {err}"),
        }
    }

    Ok(ExitCode::SUCCESS)
}

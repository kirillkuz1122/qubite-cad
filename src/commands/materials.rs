//! `qc materials`: справочная таблица материалов (плотность и цена).

use std::process::ExitCode;

use clap::Args;

use qubite_cad::error::CadError;
use qubite_cad::materials::{MATERIALS, PRICE_NOTE, list_json};

use super::print_json;
use crate::cli::Cli;

/// Параметры `qc materials` (флагов нет; `--json` глобальный).
#[derive(Debug, Args)]
pub struct MaterialsArgs {}

/// `qc materials [--json]`: имя, плотность и справочная цена за килограмм.
pub fn run(cli: &Cli, _args: &MaterialsArgs) -> Result<ExitCode, CadError> {
    if cli.json {
        print_json(&list_json())?;
    } else if !cli.quiet {
        println!(
            "{:<10} {:<14} {:>16} {:>14}",
            "id", "Материал", "Плотность, г/см³", "Цена, ₽/кг"
        );
        for material in MATERIALS {
            println!(
                "{:<10} {:<14} {:>16.2} {:>14.0}",
                material.id, material.name, material.density_g_cm3, material.price_per_kg_rub
            );
        }
        println!("{PRICE_NOTE}");
    }
    Ok(ExitCode::SUCCESS)
}

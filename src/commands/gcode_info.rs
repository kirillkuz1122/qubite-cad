//! `qc gcode-info`: сводка по G-code (слои, время, пластик, цена).

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::error::CadError;
use qubite_cad::gcode::{self, GcodeOptions};

use super::{format_seconds, print_json};
use crate::cli::Cli;

/// Параметры `qc gcode-info`.
#[derive(Debug, Args)]
pub struct GcodeInfoArgs {
    /// Файл G-code.
    #[arg(value_name = "FILE.gcode")]
    pub file: PathBuf,

    /// Плотность пластика, г/см³ (по умолчанию из заголовка или 1.24).
    #[arg(long, value_name = "G_CM3")]
    pub density: Option<f64>,

    /// Цена пластика, ₽/кг (по умолчанию из заголовка или 1500).
    #[arg(long, value_name = "RUB_KG")]
    pub price: Option<f64>,
}

/// `qc gcode-info`: сводка по G-code (слои, время, пластик, цена).
pub fn run(cli: &Cli, args: &GcodeInfoArgs) -> Result<ExitCode, CadError> {
    let options = GcodeOptions {
        density_g_cm3: args.density,
        price_per_kg: args.price,
        diameter_mm: None,
    };
    let info = gcode::gcode_info_file_with(&args.file, options).map_err(|source| CadError::Io {
        path: args.file.clone(),
        source,
    })?;

    if cli.json {
        print_json(&json!({
            "command": "gcode-info",
            "file": args.file.display().to_string(),
            "layers": info.layers,
            "layer_height_mm": info.layer_height_mm,
            "print_time_s": info.print_time_s,
            "time_source": info.time_source,
            "filament_mm": info.filament_mm,
            "filament_cm3": info.filament_cm3,
            "filament_g": info.filament_g,
            "cost": info.cost,
            "density_g_cm3": info.density_g_cm3,
            "diameter_mm": info.diameter_mm,
            "price_per_kg": info.price_per_kg,
            "lines": info.lines,
            "features": info.features,
        }))?;
    } else if !cli.quiet {
        println!("Файл: {} — {} строк", args.file.display(), info.lines);
        let height = info
            .layer_height_mm
            .map(|value| format!("{value:.2} мм"))
            .unwrap_or_else(|| "—".to_string());
        println!("Слои: {}, высота слоя: {height}", info.layers);
        let time = info
            .print_time_s
            .map(|value| {
                format!(
                    "{} ({:.0} с, {})",
                    format_seconds(value),
                    value,
                    info.time_source.clone().unwrap_or_else(|| "—".to_string())
                )
            })
            .unwrap_or_else(|| "—".to_string());
        println!("Время: {time}");
        println!(
            "Пластик: {:.1} мм, {:.3} см³, {:.2} г; цена: {:.2} ₽ ({:.0} ₽/кг)",
            info.filament_mm, info.filament_cm3, info.filament_g, info.cost, info.price_per_kg
        );
        if !info.features.is_empty() {
            let features: Vec<String> = info
                .features
                .iter()
                .map(|(name, mm)| format!("{name}: {mm:.2} мм"))
                .collect();
            println!("Фичи: {}", features.join(", "));
        }
    }
    Ok(ExitCode::SUCCESS)
}

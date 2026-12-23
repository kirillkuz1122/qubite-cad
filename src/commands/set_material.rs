//! `qc set-material`: материал детали как первоклассное поле `part.json`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::error::CadError;
use qubite_cad::materials::{self, PartMaterial, ResolvedMaterial};
use qubite_cad::part::Part;

use super::{acquire_part_lock, print_json, write_part_atomic};
use crate::cli::Cli;

/// Параметры `qc set-material`.
#[derive(Debug, Args)]
pub struct SetMaterialArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Материал из таблицы `qc materials` (`pla`, `petg`, …) или `none` для удаления.
    #[arg(
        value_name = "ID",
        required_unless_present = "clear",
        conflicts_with = "clear"
    )]
    pub material: Option<String>,

    /// Убрать блок `material` из part.json (масса снова считается как PLA).
    #[arg(long)]
    pub clear: bool,

    /// Плотность материала, г/см³ (переопределяет таблицу).
    #[arg(long, value_name = "G_CM3")]
    pub density: Option<f64>,

    /// Справочная цена материала, ₽/кг (переопределяет таблицу).
    #[arg(long, value_name = "RUB_KG")]
    pub price: Option<f64>,
}

/// `qc set-material <part.json> <ID|none> [--density] [--price] [--clear] [--json]`.
pub fn run(cli: &Cli, args: &SetMaterialArgs) -> Result<ExitCode, CadError> {
    let _lock = acquire_part_lock(&args.part)?;
    let mut part = Part::from_file(&args.part)?;

    let clear = args.clear
        || args
            .material
            .as_deref()
            .is_some_and(|id| id.trim().eq_ignore_ascii_case("none"));
    let resolved = if clear {
        if args.density.is_some() || args.price.is_some() {
            return Err(CadError::InvalidParameter(
                "--density/--price несовместимы с очисткой материала (--clear/none)".to_string(),
            ));
        }
        part.material = None;
        None
    } else {
        let raw_id = args.material.as_deref().unwrap_or_default().trim();
        let material =
            materials::find(raw_id).ok_or_else(|| materials::unknown_material_error(raw_id))?;
        let density = args
            .density
            .map(|value| materials::validate_positive(value, "--density"))
            .transpose()?;
        let price = args
            .price
            .map(|value| materials::validate_positive(value, "--price"))
            .transpose()?;

        // При смене материала старые переопределения не переносим; при
        // обновлении того же материала сохраняем неизвестные ключи блока.
        let same_material = part
            .material
            .as_ref()
            .and_then(|block| block.id.as_deref())
            .and_then(materials::find)
            .is_some_and(|current| current.id == material.id);
        let mut block: PartMaterial = if same_material {
            part.material.clone().unwrap_or_default()
        } else {
            PartMaterial::default()
        };
        block.id = Some(material.id.to_string());
        if density.is_some() {
            block.density_g_cm3 = density;
        }
        if price.is_some() {
            block.price_per_kg_rub = price;
        }
        part.material = Some(block);
        Some(materials::resolve_part_material(
            part.material.as_ref(),
            None,
            None,
        )?)
    };

    // Do not re-save a file with a broken live attachment as a valid edit.
    if super::active_face_boss(&part) {
        part.evaluate()?;
    }
    write_part_atomic(&args.part, &part)?;

    if cli.json {
        print_json(&json!({
            "command": "set-material",
            "name": part.name,
            "file": args.part.display().to_string(),
            "material": resolved.as_ref().map(ResolvedMaterial::to_json),
            "cleared": resolved.is_none(),
            "written": true,
        }))?;
    } else if !cli.quiet {
        match resolved {
            Some(material) => println!(
                "Материал «{}» ({}): плотность {:.2} г/см³, цена {:.0} ₽/кг (справочно) — записано в {}",
                material.id,
                material.name,
                material.density_g_cm3,
                material.price_per_kg_rub,
                args.part.display()
            ),
            None => println!(
                "Материал убран (по умолчанию PLA, 1.24 г/см³) — записано в {}",
                args.part.display()
            ),
        }
    }
    Ok(ExitCode::SUCCESS)
}

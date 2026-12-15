//! `qc export`: деталь из JSON → файл явно заданного формата.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, ValueEnum};
use serde_json::json;

use qubite_cad::error::CadError;
use qubite_cad::io::{export_step, export_stl_ascii, export_stl_named};
use qubite_cad::materials;
use qubite_cad::threemf::export_3mf_parts_with_meta;

use super::{
    DEFAULT_STL_TOLERANCE, file_json, file_len, merge_geometry, part_line, print_json,
    read_part_with_material,
};
use crate::cli::Cli;

/// Параметры экспорта.
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Формат выходного файла.
    #[arg(short = 'f', long, value_enum, value_name = "step|stl|3mf")]
    pub format: Format,

    /// Куда писать результат.
    #[arg(short, long, value_name = "OUT")]
    pub out: PathBuf,

    /// Допуск триангуляции STL/3MF, мм.
    #[arg(long, alias = "tolerance", default_value_t = DEFAULT_STL_TOLERANCE)]
    pub stl_tolerance: f64,

    /// Число копий в 3MF (раскладка сеткой по X/Y).
    #[arg(long, default_value_t = 1)]
    pub parts: usize,

    /// Зазор между копиями в 3MF, мм.
    #[arg(long, default_value_t = 5.0)]
    pub spacing: f64,

    /// Поставить копии на стол (min_z = 0).
    #[arg(long)]
    pub place_on_bed: bool,

    /// Писать STL в текстовом (ASCII) виде.
    #[arg(long = "stl-ascii", alias = "ascii")]
    pub stl_ascii: bool,

    /// Материал для метаданных 3MF (id из `qc materials`, например pla/petg).
    #[arg(long, value_name = "ID")]
    pub material: Option<String>,
}

/// Формат экспорта.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// STEP (ISO-10303-21).
    Step,
    /// Бинарный STL.
    Stl,
    /// 3MF (OPC/ZIP, ядро 2015/02).
    #[value(name = "3mf")]
    ThreeMf,
}

impl Format {
    /// Имя формата для машинного вывода.
    fn as_str(self) -> &'static str {
        match self {
            Format::Step => "step",
            Format::Stl => "stl",
            Format::ThreeMf => "3mf",
        }
    }
}

/// `qc export`: деталь из JSON → файл явно заданного формата.
pub fn run(cli: &Cli, args: &ExportArgs) -> Result<ExitCode, CadError> {
    let (part, material_value, _) = read_part_with_material(&args.part)?;
    part.check_output_path(Some(&args.part), &args.out)?;
    let solid = part.evaluate()?;

    let mut objects = 1usize;
    let mut place_on_bed = false;

    match args.format {
        Format::Step => {
            reject_parts(args, "STEP")?;
            export_step(&solid, &args.out)?;
        }
        Format::Stl => {
            reject_parts(args, "STL")?;
            if args.stl_ascii {
                export_stl_ascii(&solid, &part.name, &args.out, args.stl_tolerance)?;
            } else {
                export_stl_named(&solid, &part.name, &args.out, args.stl_tolerance)?;
            }
        }
        Format::ThreeMf => {
            let meta =
                materials::export_metadata(material_value.as_ref(), args.material.as_deref())?;
            let meta_refs: Vec<(&str, &str)> = meta
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            let stats = export_3mf_parts_with_meta(
                &solid,
                &part.name,
                &args.out,
                args.stl_tolerance,
                args.parts,
                args.spacing,
                args.place_on_bed,
                &meta_refs,
            )?;
            objects = stats.objects;
            place_on_bed = args.place_on_bed;
        }
    }
    let bytes = file_len(&args.out)?;

    if cli.json {
        let mut value = json!({
            "command": "export",
            "part": args.part.display().to_string(),
            "name": part.name,
            "features": part.features.len(),
            "format": args.format.as_str(),
            "objects": objects,
            "place_on_bed": place_on_bed,
            "output": file_json(&args.out, bytes),
        });
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!("{}", part_line(&part, &solid));
        if objects > 1 {
            println!("Объектов: {objects}");
        }
        println!(
            "{}: {} — {} байт",
            args.format.as_str().to_uppercase(),
            args.out.display(),
            bytes
        );
    }

    Ok(ExitCode::SUCCESS)
}

/// `--parts` имеет смысл только для 3MF: остальные форматы — один объект.
fn reject_parts(args: &ExportArgs, format: &str) -> Result<(), CadError> {
    if args.parts > 1 {
        return Err(CadError::InvalidParameter(format!(
            "{format} — один объект, несколько копий поддерживает только 3MF (--parts)"
        )));
    }
    Ok(())
}

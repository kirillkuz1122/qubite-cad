//! `qc plate`: несколько деталей в один 3MF на столе.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::Solid;
use qubite_cad::error::CadError;
use qubite_cad::template;
use qubite_cad::threemf::{PlateStats, export_3mf_meshes};

use super::{DEFAULT_STL_TOLERANCE, EXIT_PRINT_CHECK, print_json, read_part};
use crate::cli::Cli;

/// Параметры `qc plate`: разные детали в один 3MF.
#[derive(Debug, Args)]
pub struct PlateArgs {
    /// JSON-описания деталей (каждая — одно тело).
    #[arg(value_name = "PART.json", required = true)]
    pub parts: Vec<PathBuf>,

    /// Куда писать 3MF.
    #[arg(short, long, value_name = "OUT.3mf")]
    pub out: PathBuf,

    /// Зазор между деталями на столе, мм.
    #[arg(long, alias = "gap", default_value_t = 5.0)]
    pub spacing: f64,

    /// Размер стола XxYxZ, мм.
    #[arg(long, value_name = "XxYxZ", default_value = "250x210x210")]
    pub bed: String,

    /// Число копий всего набора.
    #[arg(long, default_value_t = 1)]
    pub copies: usize,

    /// Допуск тесселяции, мм.
    #[arg(long, alias = "stl-tolerance", default_value_t = DEFAULT_STL_TOLERANCE)]
    pub tolerance: f64,

    /// Поставить детали на стол (min_z = 0).
    #[arg(long)]
    pub place_on_bed: bool,
}

/// `qc plate`: несколько разных деталей в один 3MF на столе.
///
/// Детали собираются, раскладываются полками с зазором `--spacing` и
/// проверяются по `--bed`. Если стол мал — exit 5, файл не пишется.
pub fn run(cli: &Cli, args: &PlateArgs) -> Result<ExitCode, CadError> {
    let bed = parse_plate_bed(&args.bed)?;

    let mut items: Vec<(String, Solid)> = Vec::with_capacity(args.parts.len());
    for path in &args.parts {
        let part = read_part(path)?;
        part.check_output_path(Some(path), &args.out)?;
        let solid = part.evaluate()?;
        let mut name = part.name.clone();
        let mut suffix = 2;
        while items.iter().any(|(existing, _)| existing == &name) {
            name = format!("{}_{}", part.name, suffix);
            suffix += 1;
        }
        items.push((name, solid));
    }

    let refs: Vec<(&str, &Solid)> = items
        .iter()
        .map(|(name, solid)| (name.as_str(), solid))
        .collect();
    let stats = export_3mf_meshes(
        &refs,
        &args.out,
        args.tolerance,
        args.spacing,
        args.place_on_bed,
        Some(bed),
        args.copies,
    )?;

    let mass_g = stats.volume_mm3 / 1000.0 * template::PLA_DENSITY;
    let time_min = template::estimate_time_min(stats.volume_mm3);

    if !stats.fits_bed {
        let size = [
            stats.bbox_max[0] - stats.bbox_min[0],
            stats.bbox_max[1] - stats.bbox_min[1],
            stats.bbox_max[2] - stats.bbox_min[2],
        ];
        let message = format!(
            "детали не помещаются в стол {}×{}×{} мм: габарит {:.1}×{:.1}×{:.1} мм ({} объектов, зазор {:.1})",
            bed[0], bed[1], bed[2], size[0], size[1], size[2], stats.objects, args.spacing
        );
        if cli.json {
            let value = json!({
                "error": { "kind": "bed", "message": message, "fits_bed": false },
                "code": EXIT_PRINT_CHECK,
            });
            eprintln!("{}", serde_json::to_string(&value)?);
        } else {
            eprintln!("qc: {message}");
        }
        return Ok(ExitCode::from(EXIT_PRINT_CHECK));
    }

    if cli.json {
        print_json(&plate_json(args, &stats, bed, mass_g, time_min))?;
    } else if !cli.quiet {
        let size = [
            stats.bbox_max[0] - stats.bbox_min[0],
            stats.bbox_max[1] - stats.bbox_min[1],
            stats.bbox_max[2] - stats.bbox_min[2],
        ];
        println!(
            "Стол: {} объектов, {:.1}×{:.1}×{:.1} мм, объём {:.2} см³, масса ≈{:.1} г, время ≈{:.0} мин",
            stats.objects,
            size[0],
            size[1],
            size[2],
            stats.volume_mm3 / 1000.0,
            mass_g,
            time_min
        );
        for placement in &stats.placements {
            println!(
                "  {:<20} x={:.1} y={:.1}  {:.1}×{:.1}×{:.1} мм",
                placement.name,
                placement.x,
                placement.y,
                placement.size[0],
                placement.size[1],
                placement.size[2]
            );
        }
        println!(
            "3MF: {} — {} байт ({} треугольников)",
            args.out.display(),
            stats.bytes,
            stats.triangles
        );
    }

    Ok(ExitCode::SUCCESS)
}

/// JSON-отчёт `qc plate`.
fn plate_json(
    args: &PlateArgs,
    stats: &PlateStats,
    bed: [f64; 3],
    mass_g: f64,
    time_min: f64,
) -> Value {
    let placements: Vec<Value> = stats
        .placements
        .iter()
        .map(|placement| {
            json!({
                "name": placement.name,
                "x": placement.x,
                "y": placement.y,
                "z_shift": placement.z_shift,
                "size_mm": placement.size,
                "volume_mm3": placement.volume_mm3,
            })
        })
        .collect();
    json!({
        "command": "plate",
        "output": {"path": args.out.display().to_string(), "bytes": stats.bytes},
        "objects": stats.objects,
        "copies": args.copies,
        "spacing": args.spacing,
        "bed_mm": bed,
        "fits_bed": stats.fits_bed,
        "written": stats.written,
        "triangles": stats.triangles,
        "vertices": stats.vertices,
        "volume_mm3": stats.volume_mm3,
        "mass_g": mass_g,
        "time_min": time_min,
        "bbox": {"min": stats.bbox_min, "max": stats.bbox_max},
        "placements": placements,
    })
}

/// Разбирает стол для `qc plate`: `XxY` (Z = 210) или `XxYxZ`.
fn parse_plate_bed(text: &str) -> Result<[f64; 3], CadError> {
    let parts: Vec<&str> = text.split(['x', 'X', '*']).map(str::trim).collect();
    if parts.len() != 2 && parts.len() != 3 {
        return Err(CadError::InvalidParameter(format!(
            "--bed: ожидается XxY или XxYxZ (например 250x210 или 250x210x210), получено \"{text}\""
        )));
    }
    let mut bed = [0.0; 3];
    for (index, part) in parts.iter().enumerate() {
        let value: f64 = part.parse().map_err(|_| {
            CadError::InvalidParameter(format!(
                "--bed: не число \"{part}\" в \"{text}\" (ожидается XxY или XxYxZ)"
            ))
        })?;
        if !value.is_finite() || value <= 0.0 {
            return Err(CadError::InvalidParameter(format!(
                "--bed: размеры стола должны быть положительными, получено {value}"
            )));
        }
        bed[index] = value;
    }
    if parts.len() == 2 {
        bed[2] = 210.0;
    }
    Ok(bed)
}

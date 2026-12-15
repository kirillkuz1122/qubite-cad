//! `qc check-print`: проверка сетки перед печатью.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::check::{DfmOptions, analyze_dfm, check_mesh, down_axis, mesh_bounds};
use qubite_cad::error::CadError;
use qubite_cad::io::{TriMesh, tessellate_mesh};

use super::{DEFAULT_STL_TOLERANCE, EXIT_PRINT_CHECK, print_json, read_part};
use crate::cli::Cli;

/// Параметры проверки перед печатью.
#[derive(Debug, Args)]
pub struct CheckPrintArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Допуск тесселяции, мм.
    #[arg(long, alias = "stl-tolerance", default_value_t = DEFAULT_STL_TOLERANCE)]
    pub tolerance: f64,

    /// Порог тонкой стенки, мм (по умолчанию 0.8; включает DFM).
    #[arg(long, value_name = "MM")]
    pub min_wall: Option<f64>,

    /// Анализ технологичности (DFM): нависания, ориентация, тонкие стенки.
    #[arg(long)]
    pub dfm: bool,

    /// Порог нависания, градусы (нормаль к −Z; по умолчанию 45).
    #[arg(long, value_name = "DEG", default_value_t = 45.0)]
    pub overhang_angle: f64,

    /// Считать предупреждения DFM ошибками (код 5).
    #[arg(long)]
    pub strict: bool,

    /// Размер стола XxYxZ, мм.
    #[arg(long, value_name = "XxYxZ", default_value = "250x210x210")]
    pub bed: String,

    /// Порог числа треугольников (предупреждение при превышении).
    #[arg(long, default_value_t = 2_000_000)]
    pub max_triangles: usize,
}

/// `qc check-print`: проверка сетки перед печатью без записи файлов.
///
/// Собирает тело, тесселирует тем же допуском, что экспорт, и проверяет
/// манифолд, габариты и объём. Вердикт `fail` (манифолд/не влезает в стол/
/// пустая сетка) даёт код возврата 5; ошибка модели — 2.
pub fn run(cli: &Cli, args: &CheckPrintArgs) -> Result<ExitCode, CadError> {
    if !args.overhang_angle.is_finite() || args.overhang_angle <= 0.0 || args.overhang_angle > 90.0
    {
        return Err(CadError::InvalidParameter(format!(
            "--overhang-angle: ожидается угол в диапазоне (0, 90], получено {}",
            args.overhang_angle
        )));
    }
    if let Some(min_wall) = args.min_wall
        && (!min_wall.is_finite() || min_wall <= 0.0)
    {
        return Err(CadError::InvalidParameter(format!(
            "--min-wall: ожидается положительное число мм, получено {min_wall}"
        )));
    }
    let part = read_part(&args.part)?;
    let solid = part.evaluate()?;

    let mesh = match tessellate_mesh(&solid, args.tolerance) {
        Ok(mesh) => mesh,
        // Пустая/битая тесселяция — это провал проверки (exit 5), не сбой ядра.
        Err(CadError::BooleanFailed) => TriMesh::default(),
        Err(err) => return Err(err),
    };
    let report = check_mesh(&mesh.positions, &mesh.indices, Some(solid.volume()));

    let dfm_enabled = args.dfm || args.min_wall.is_some();
    let min_wall = args.min_wall.unwrap_or(0.8);
    let dfm = dfm_enabled.then(|| {
        analyze_dfm(
            &mesh.positions,
            &mesh.indices,
            &DfmOptions {
                overhang_angle_deg: args.overhang_angle,
                min_wall_mm: min_wall,
                ..DfmOptions::default()
            },
        )
    });

    let (min, max) = if mesh.positions.is_empty() {
        ([0.0; 3], [0.0; 3])
    } else {
        mesh_bounds(&mesh.positions)
    };
    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    let size_in = [size[0] / 25.4, size[1] / 25.4, size[2] / 25.4];
    let bed = parse_bed(&args.bed)?;
    let fits_bed = size[0] <= bed[0] + 1e-6 && size[1] <= bed[1] + 1e-6 && size[2] <= bed[2] + 1e-6;
    let on_bed = min[2] >= -1e-6;
    let below_bed_mm = (-min[2]).max(0.0);

    let mut errors = report.problems();
    let mut warnings = Vec::new();
    if !fits_bed {
        errors.push(format!(
            "не помещается в стол {}×{}×{} мм: габарит {:.1}×{:.1}×{:.1} мм",
            bed[0], bed[1], bed[2], size[0], size[1], size[2]
        ));
    }
    if !on_bed {
        warnings.push(format!(
            "min_z = {:.3}: деталь под столом (ниже на {:.3} мм)",
            min[2], below_bed_mm
        ));
    }
    if report.triangles > args.max_triangles {
        warnings.push(format!(
            "треугольников {} больше порога {} — подготовка в слайсере будет медленной",
            report.triangles, args.max_triangles
        ));
    }
    if let Some(dfm) = &dfm {
        let dfm_warnings = dfm.warnings();
        if args.strict {
            errors.extend(dfm_warnings);
        } else {
            warnings.extend(dfm_warnings);
        }
    }

    let verdict = if !errors.is_empty() {
        "fail"
    } else if !warnings.is_empty() {
        "warning"
    } else {
        "ok"
    };
    let ok = verdict != "fail";

    if cli.json {
        let checks = json!({
            "mesh": report,
            "size": {
                "min_mm": [min[0], min[1], min[2]],
                "max_mm": [max[0], max[1], max[2]],
                "size_mm": [size[0], size[1], size[2]],
                "size_in": [size_in[0], size_in[1], size_in[2]],
                "bed_mm": [bed[0], bed[1], bed[2]],
                "fits_bed": fits_bed,
                "on_bed": on_bed,
                "below_bed_mm": below_bed_mm,
            },
        });
        let mut output = json!({
            "command": "check-print",
            "name": part.name,
            "verdict": verdict,
            "ok": ok,
            "units": "mm",
            "checks": checks,
            "warnings": warnings,
            "errors": errors,
        });
        if let Some(dfm) = &dfm {
            output["dfm"] = json!(dfm);
        }
        print_json(&output)?;
    } else if !cli.quiet {
        let title = match verdict {
            "ok" => "OK",
            "warning" => "OK (с замечаниями)",
            _ => "FAIL",
        };
        println!("{}: {title}", part.name);
        if report.ok {
            println!(
                "  сетка: {} треугольников, манифолд, объём {:.3} мм³ сходится ({:.2} %)",
                report.triangles,
                report.mesh_volume_mm3,
                report.volume_error_percent.unwrap_or(0.0)
            );
        } else {
            println!(
                "  сетка: {} треугольников, ПРОБЛЕМЫ (см. ниже)",
                report.triangles
            );
        }
        println!(
            "  габарит: {:.2} × {:.2} × {:.2} мм ({:.2} × {:.2} × {:.2}″), в стол {}×{}×{} {}",
            size[0],
            size[1],
            size[2],
            size_in[0],
            size_in[1],
            size_in[2],
            bed[0],
            bed[1],
            bed[2],
            if fits_bed {
                "помещается"
            } else {
                "НЕ помещается"
            }
        );
        if let Some(dfm) = &dfm {
            print_dfm(dfm);
        }
        for warning in &warnings {
            println!("  предупреждение: {warning}");
        }
        for error in &errors {
            println!("  ошибка: {error}");
        }
    }

    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_PRINT_CHECK)
    })
}

/// Печатает человекочитаемый блок «Технологичность (DFM)».
fn print_dfm(dfm: &qubite_cad::check::DfmReport) {
    println!("  Технологичность (DFM):");
    println!(
        "    нависания >{}°: {:.2} мм² ({:.1} % площади над столом)",
        dfm.overhang_angle_deg, dfm.overhang_area_mm2, dfm.overhang_percent
    );
    let orientation = &dfm.orientation;
    if orientation.best_axis == orientation.current_axis {
        println!(
            "    ориентация: лучшая — как есть (ось печати {}), нависаний {:.1} %",
            orientation.best_axis, orientation.best_overhang_percent
        );
    } else {
        println!(
            "    ориентация: сейчас {:.1} %, лучше ось печати {} ({:.1} %) — печатать гранью {} вниз",
            orientation.current_overhang_percent,
            orientation.best_axis,
            orientation.best_overhang_percent,
            down_axis(&orientation.best_axis)
        );
    }
    match dfm.thin_walls.min_thickness_mm {
        Some(min_thickness) => println!(
            "    тонкие стенки (оценка по срезам): мин. {:.2} мм при пороге {:.2} мм, замеров ниже порога {} из {}",
            min_thickness,
            dfm.thin_walls.min_wall_mm,
            dfm.thin_walls.segments_below_min,
            dfm.thin_walls.measured_segments
        ),
        None => println!("    тонкие стенки: замеров нет (оценка по срезам)"),
    }
    println!("    мелкие отверстия и детали < 2 мм: не анализируются");
}

/// Разбирает размер стола `250x210x210` в миллиметры.
fn parse_bed(text: &str) -> Result<[f64; 3], CadError> {
    let parts: Vec<&str> = text.split(['x', 'X', '*']).map(str::trim).collect();
    if parts.len() != 3 {
        return Err(CadError::InvalidParameter(format!(
            "--bed: ожидается XxYxZ (например 250x210x210), получено \"{text}\""
        )));
    }
    let mut bed = [0.0; 3];
    for (index, part) in parts.iter().enumerate() {
        let value: f64 = part.parse().map_err(|_| {
            CadError::InvalidParameter(format!(
                "--bed: не число \"{part}\" в \"{text}\" (ожидается XxYxZ)"
            ))
        })?;
        if !value.is_finite() || value <= 0.0 {
            return Err(CadError::InvalidParameter(format!(
                "--bed: размеры стола должны быть положительными, получено {value}"
            )));
        }
        bed[index] = value;
    }
    Ok(bed)
}

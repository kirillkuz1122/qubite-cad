//! `qc demo`: куб со сквозным отверстием → STEP/STL.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::Args;
use serde_json::json;

use qubite_cad::boolean::difference;
use qubite_cad::error::CadError;
use qubite_cad::io::{export_step, export_stl};
use qubite_cad::kernel::{make_box, make_cylinder};

use super::{DEFAULT_STL_TOLERANCE, bbox_line, file_json, file_len, merge_geometry, print_json};
use crate::cli::Cli;

/// Допуск булевой операции демо (валидируется, но OpenCASCADE его не использует).
const BOOLEAN_TOL: f64 = 1.0e-6;

/// Параметры демо.
#[derive(Debug, Clone, Args)]
pub struct DemoArgs {
    /// Каталог для demo.stp и demo.stl.
    #[arg(long, value_name = "DIR", default_value = "examples_output")]
    pub out_dir: PathBuf,

    /// Ребро куба, мм.
    #[arg(long, default_value_t = 20.0)]
    pub size: f64,

    /// Радиус сквозного отверстия, мм.
    #[arg(long, default_value_t = 5.0)]
    pub hole_radius: f64,

    /// Допуск триангуляции STL (отклонение от поверхности), мм.
    #[arg(long, default_value_t = DEFAULT_STL_TOLERANCE)]
    pub stl_tolerance: f64,
}

impl Default for DemoArgs {
    fn default() -> Self {
        Self {
            out_dir: PathBuf::from("examples_output"),
            size: 20.0,
            hole_radius: 5.0,
            stl_tolerance: DEFAULT_STL_TOLERANCE,
        }
    }
}

/// `qc demo`: куб со сквозным отверстием и экспорт в STEP/STL.
pub fn run(cli: &Cli, args: &DemoArgs) -> Result<ExitCode, CadError> {
    let total = Instant::now();

    if !cli.quiet && !cli.json {
        println!(
            "Qubite CAD: куб {s}×{s}×{s} мм, сквозное отверстие r={r} мм",
            s = args.size,
            r = args.hole_radius
        );
    }

    // 1. Куб по центру в начале координат.
    let t = Instant::now();
    let cube = make_box([args.size; 3], [0.0; 3])?;
    let cube_time = t.elapsed();

    // 2. Цилиндр-вычитатель: выше куба на 2×margin, чтобы отверстие было сквозным.
    let t = Instant::now();
    let margin = args.size.max(1.0) * 0.25;
    let cutter = make_cylinder(
        args.hole_radius,
        args.size + 2.0 * margin,
        64,
        [0.0, 0.0, -args.size / 2.0 - margin],
    )?;
    let cutter_time = t.elapsed();

    // 3. Булева разность: куб минус цилиндр.
    let t = Instant::now();
    let solid = difference(&cube, &cutter, BOOLEAN_TOL)?;
    let boolean_time = t.elapsed();

    // 4. Экспорт STEP и STL.
    let step_path = args.out_dir.join("demo.stp");
    let stl_path = args.out_dir.join("demo.stl");

    let t = Instant::now();
    export_step(&solid, &step_path)?;
    let step_time = t.elapsed();

    let t = Instant::now();
    export_stl(&solid, &stl_path, args.stl_tolerance)?;
    let stl_time = t.elapsed();

    let step_bytes = file_len(&step_path)?;
    let stl_bytes = file_len(&stl_path)?;

    if cli.json {
        let mut value = json!({
            "command": "demo",
            "out_dir": args.out_dir.display().to_string(),
            "size": args.size,
            "hole_radius": args.hole_radius,
            "step": file_json(&step_path, step_bytes),
            "stl": file_json(&stl_path, stl_bytes),
        });
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!(
            "Геометрия: куб {cube_time:?}, цилиндр {cutter_time:?}, разность {boolean_time:?}"
        );
        println!("Объём детали: {:.3} мм³", solid.volume());
        println!("{}", bbox_line(&solid));
        println!(
            "STEP: {} — {} байт (запись + обратный разбор {:?})",
            step_path.display(),
            step_bytes,
            step_time
        );
        println!(
            "STL:  {} — {} байт (тесселяция + запись {:?})",
            stl_path.display(),
            stl_bytes,
            stl_time
        );
        println!("Готово за {:?}", total.elapsed());
    }

    Ok(ExitCode::SUCCESS)
}

//! Qubite CAD — CLI-демо: куб с настоящим сквозным цилиндрическим отверстием.
//!
//! Строит куб (по умолчанию 20×20×20), вычитает сквозной цилиндр радиуса 5
//! (булева разность силами OpenCASCADE из `cadrum`), пишет STEP и STL в
//! `examples_output/` и печатает размеры файлов и время по этапам.

use std::path::PathBuf;
use std::time::Instant;

use clap::Parser;
use qubite_cad::boolean::difference;
use qubite_cad::error::CadError;
use qubite_cad::io::{export_step, export_stl};
use qubite_cad::kernel::{make_box, make_cylinder};

/// Допуск булевой операции (валидируется, но OpenCASCADE его не использует).
const BOOLEAN_TOL: f64 = 1.0e-6;

/// Строит куб с сквозным цилиндрическим отверстием и экспортирует demo.stp/demo.stl.
#[derive(Debug, Parser)]
#[command(
    name = "qubite-cad",
    version,
    about = "Qubite CAD: демо ядра CAD (cadrum / OpenCASCADE)"
)]
struct Cli {
    /// Ребро куба, мм.
    #[arg(long, default_value_t = 20.0)]
    size: f64,

    /// Радиус сквозного отверстия, мм.
    #[arg(long, default_value_t = 5.0)]
    hole_radius: f64,

    /// Допуск триангуляции STL (отклонение от поверхности), мм.
    #[arg(long, default_value_t = 0.05)]
    stl_tolerance: f64,

    /// Каталог для demo.stp и demo.stl.
    #[arg(long, default_value = "examples_output")]
    out_dir: PathBuf,
}

fn main() -> Result<(), CadError> {
    let cli = Cli::parse();
    let total = Instant::now();

    println!(
        "Qubite CAD: куб {s}×{s}×{s} мм, сквозное отверстие r={r} мм",
        s = cli.size,
        r = cli.hole_radius
    );

    // 1. Куб по центру в начале координат.
    let t = Instant::now();
    let cube = make_box([cli.size; 3], [0.0; 3])?;
    let cube_time = t.elapsed();

    // 2. Цилиндр-вычитатель: выше куба на 2×margin, чтобы отверстие было сквозным.
    let t = Instant::now();
    let margin = cli.size.max(1.0) * 0.25;
    let cutter = make_cylinder(
        cli.hole_radius,
        cli.size + 2.0 * margin,
        64,
        [0.0, 0.0, -cli.size / 2.0 - margin],
    )?;
    let cutter_time = t.elapsed();

    // 3. Булева разность: куб минус цилиндр.
    let t = Instant::now();
    let part = difference(&cube, &cutter, BOOLEAN_TOL)?;
    let boolean_time = t.elapsed();

    println!(
        "Геометрия: куб {:?}, цилиндр {:?}, разность {:?}",
        cube_time, cutter_time, boolean_time
    );

    // 4. Экспорт STEP и STL.
    let step_path = cli.out_dir.join("demo.stp");
    let stl_path = cli.out_dir.join("demo.stl");

    let t = Instant::now();
    export_step(&part, &step_path)?;
    let step_time = t.elapsed();

    let t = Instant::now();
    export_stl(&part, &stl_path, cli.stl_tolerance)?;
    let stl_time = t.elapsed();

    let step_size = file_len(&step_path)?;
    let stl_size = file_len(&stl_path)?;

    let [min, max] = part.bounding_box();
    println!("Объём детали: {:.3} мм³", part.volume());
    println!(
        "Габариты: [{:.2}, {:.2}, {:.2}] … [{:.2}, {:.2}, {:.2}] мм",
        min.x, min.y, min.z, max.x, max.y, max.z
    );
    println!(
        "STEP: {} — {} байт (запись + обратный разбор {:?})",
        step_path.display(),
        step_size,
        step_time
    );
    println!(
        "STL:  {} — {} байт (тесселяция + запись {:?})",
        stl_path.display(),
        stl_size,
        stl_time
    );
    println!("Готово за {:?}", total.elapsed());

    Ok(())
}

/// Размер файла с маппингом ошибки ввода-вывода в [`CadError::Io`].
fn file_len(path: &std::path::Path) -> Result<u64, CadError> {
    std::fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })
}

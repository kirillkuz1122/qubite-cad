//! Бенчмарк-корпус Qubite CAD: точные тайминги чтения и `evaluate` всех
//! `examples/parts/*.json`.
//!
//! Запуск: `cargo run --release --example bench`.
//! Для быстрой проверки в debug-режиме есть тест `tests/bench.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use qubite_cad::part::Part;

/// Число измерений после прогрева.
const RUNS: usize = 5;

fn corpus() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parts");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) => {
            eprintln!("{}: {err}", dir.display());
            std::process::exit(1);
        }
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

/// Один прогон: чтение JSON + `evaluate`; возвращает (мс, объём, мм³).
fn measure(path: &Path) -> Result<(f64, f64), String> {
    let started = Instant::now();
    let part = Part::from_file(path).map_err(|err| err.to_string())?;
    let solid = part.evaluate().map_err(|err| err.to_string())?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok((ms, solid.volume()))
}

fn main() {
    let files = corpus();
    if files.is_empty() {
        eprintln!("в examples/parts нет json-деталей");
        std::process::exit(1);
    }

    let wall_start = Instant::now();
    println!(
        "Бенчмарк-корпус Qubite CAD: {} деталей, {RUNS} прогонов после прогрева",
        files.len()
    );
    println!(
        "{:<20} | {:>11} | {:>10} | {:>14}",
        "файл", "медиана, мс", "макс, мс", "объём, мм³"
    );
    println!("{}", "-".repeat(63));

    let mut sum_median = 0.0;
    let mut worst = (String::new(), 0.0_f64);
    for path in &files {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (_, mut volume) = match measure(path) {
            Ok(result) => result,
            Err(err) => {
                eprintln!("{name}: {err}");
                std::process::exit(1);
            }
        };
        let mut times = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            match measure(path) {
                Ok((ms, vol)) => {
                    times.push(ms);
                    volume = vol;
                }
                Err(err) => {
                    eprintln!("{name}: {err}");
                    std::process::exit(1);
                }
            }
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = times[times.len() / 2];
        let max = *times.last().unwrap_or(&median);
        println!("{name:<20} | {median:>11.2} | {max:>10.2} | {volume:>14.1}");
        sum_median += median;
        if median > worst.1 {
            worst = (name, median);
        }
    }

    println!("{}", "-".repeat(63));
    println!(
        "Сводка: сумма медиан {sum_median:.2} мс; максимум по файлам {:.2} мс ({}); всего {:.2} с",
        worst.1,
        worst.0,
        wall_start.elapsed().as_secs_f64()
    );
}

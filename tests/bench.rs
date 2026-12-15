//! T-106: бенчмарк-корпус — время чтения и `evaluate` всех
//! `examples/parts/*.json`.
//!
//! Пороги заведомо свободные: тест идёт в debug-сборке и не должен флакать
//! в CI. Для точных цифр — `cargo run --release --example bench`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use qubite_cad::part::Part;

/// Потолок одной детали в debug-сборке, мс.
const MAX_PART_MS: f64 = 3000.0;
/// Потолок всего корпуса в debug-сборке, мс.
const MAX_TOTAL_MS: f64 = 30_000.0;
/// Минимальный размер корпуса: все `examples/parts` должны присутствовать.
const MIN_PARTS: usize = 14;

fn corpus() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parts");
    let entries = fs::read_dir(&dir).unwrap_or_else(|err| panic!("{}: {err}", dir.display()));
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

#[test]
fn bench_corpus_report() {
    let files = corpus();
    assert!(
        files.len() >= MIN_PARTS,
        "в корпусе {} деталей, ожидалось не меньше {MIN_PARTS}",
        files.len()
    );

    println!("{:<20} | {:>8} | {:>14}", "файл", "мс", "объём, мм³");
    println!("{}", "-".repeat(48));

    let mut total = Duration::ZERO;
    for path in &files {
        let started = Instant::now();
        let part = Part::from_file(path)
            .unwrap_or_else(|err| panic!("{}: чтение JSON: {err}", path.display()));
        let solid = part
            .evaluate()
            .unwrap_or_else(|err| panic!("{}: evaluate: {err}", path.display()));
        let elapsed = started.elapsed();
        total += elapsed;

        let ms = elapsed.as_secs_f64() * 1000.0;
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        println!("{name:<20} | {ms:>8.1} | {:>14.1}", solid.volume());
        assert!(
            ms <= MAX_PART_MS,
            "{name}: {ms:.1} мс больше debug-потолка {MAX_PART_MS} мс"
        );
    }

    let total_ms = total.as_secs_f64() * 1000.0;
    println!("{:<20} | {total_ms:>8.1} | {:>14}", "ИТОГО", "");
    assert!(
        total_ms <= MAX_TOTAL_MS,
        "корпус целиком: {total_ms:.1} мс больше debug-потолка {MAX_TOTAL_MS} мс"
    );
}

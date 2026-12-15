//! Бенчмарк инкрементального кэша префиксов (`EvalCache`, QP-107).
//!
//! Запуск: `cargo run --release --example bench_cache [-- файл.json ...]`.
//! Для каждой детали корпуса печатает:
//! - `cold` — холодная сборка `Part::evaluate` (как раньше, каждый раз с нуля);
//! - `warm` — повторный `EvalCache::evaluate` без правок (полное попадание);
//! - `edit` — правка последней фичи и повторный `EvalCache::evaluate`
//!   (пересчёт только суффикса от ближайшего чекпоинта) + число
//!   пересчитанных/переиспользованных фич.
//!
//! Объёмы cold/warm/edit сверяются с точностью `1e-6` (должны совпадать).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use qubite_cad::cache::EvalCache;
use qubite_cad::part::Part;

/// Кандидаты числовых параметров для правки последней фичи (в порядке
/// приоритета). Ключи совпадают с `Feature::set_param`.
const EDIT_KEYS: &[&str] = &[
    "height",
    "radius",
    "length",
    "thickness",
    "distance",
    "wire_radius",
    "pitch",
    "turns",
    "factor",
    "offset",
    "depth",
    "angle_deg",
    "dx",
    "dy",
    "dz",
];

fn corpus() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parts");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("{}: {err}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

/// Подбирает безопасную правку последней фичи: берёт первое числовое поле из
/// `EDIT_KEYS` и меняет его на 5 %. Возвращает `Some(())`, если деталь
/// успешно собралась после правки.
fn edit_last_feature(part: &mut Part) -> bool {
    let Some(index) = part.features.len().checked_sub(1) else {
        return false;
    };
    let value = serde_json::to_value(&part.features[index].kind).unwrap_or_default();
    let Some(obj) = value.as_object() else {
        return false;
    };
    let candidates: Vec<(String, f64)> = EDIT_KEYS
        .iter()
        .filter_map(|key| {
            let number = obj.get(*key)?.as_f64()?;
            if number.is_finite() && number > 0.0 {
                Some(((*key).to_string(), number * 1.05))
            } else {
                None
            }
        })
        .collect();
    for (key, new_value) in candidates {
        let mut candidate = part.clone();
        if candidate.features[index]
            .set_param(&key, new_value)
            .is_err()
        {
            continue;
        }
        if candidate.evaluate().is_ok() {
            *part = candidate;
            return true;
        }
    }
    false
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values[values.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let files: Vec<PathBuf> = if args.is_empty() {
        corpus()
    } else {
        args.iter().map(PathBuf::from).collect()
    };
    if files.is_empty() {
        eprintln!("нет входных деталей");
        std::process::exit(1);
    }

    println!(
        "{:<18} | {:>8} | {:>8} | {:>8} | {:>9} | {:>11} | {:>8}",
        "файл", "cold, мс", "warm, мс", "edit, мс", "ускор.", "фич (built/reused)", "объём"
    );
    println!("{}", "-".repeat(90));

    for path in &files {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let part = match Part::from_file(path) {
            Ok(part) => part,
            Err(err) => {
                eprintln!("{name}: {err}");
                continue;
            }
        };

        // Холодная сборка: медиана 3 прогонов.
        let mut cold_times = Vec::new();
        let mut cold_volume = 0.0;
        let mut cold_ok = true;
        for _ in 0..3 {
            let started = Instant::now();
            match part.evaluate() {
                Ok(solid) => {
                    cold_times.push(started.elapsed().as_secs_f64() * 1000.0);
                    cold_volume = solid.volume();
                }
                Err(err) => {
                    eprintln!("{name}: cold evaluate: {err}");
                    cold_ok = false;
                    break;
                }
            }
        }
        if !cold_ok {
            continue;
        }
        let cold_ms = median(cold_times);

        // Кэш: первая сборка заполняет чекпоинты, далее меряем попадание.
        let mut cache = EvalCache::new();
        let warm_solid = match cache.evaluate(&part) {
            Ok(solid) => solid,
            Err(err) => {
                eprintln!("{name}: cached evaluate: {err}");
                continue;
            }
        };
        let mut warm_times = Vec::new();
        let mut warm_failed = false;
        for _ in 0..3 {
            let started = Instant::now();
            match cache.evaluate(&part) {
                Ok(_) => warm_times.push(started.elapsed().as_secs_f64() * 1000.0),
                Err(err) => {
                    eprintln!("{name}: warm evaluate: {err}");
                    warm_failed = true;
                    break;
                }
            }
        }
        if warm_failed {
            continue;
        }
        let warm_ms = median(warm_times);
        let warm_stats = cache.stats();

        // Правка последней фичи и пересчёт через кэш.
        let mut edited = part.clone();
        let edit_ok = edit_last_feature(&mut edited);
        let (edit_ms, edit_built, edit_reused) = if edit_ok {
            let cold_edit = match edited.evaluate() {
                Ok(solid) => solid,
                Err(err) => {
                    eprintln!("{name}: cold edit: {err}");
                    continue;
                }
            };
            let started = Instant::now();
            let solid = match cache.evaluate(&edited) {
                Ok(solid) => solid,
                Err(err) => {
                    eprintln!("{name}: cached edit: {err}");
                    continue;
                }
            };
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let cold_edit_volume = cold_edit.volume();
            let tol = cold_edit_volume.abs() * 1e-6;
            if (solid.volume() - cold_edit_volume).abs() > tol.max(1e-9) {
                eprintln!(
                    "{name}: ОБЪЁМ разошёлся после правки: {} vs {cold_edit_volume}",
                    solid.volume()
                );
            }
            let stats = cache.stats();
            (Some(ms), stats.features_built, stats.features_reused)
        } else {
            (None, 0, 0)
        };

        // Сверка объёма cold vs warm.
        let warm_ok = (warm_solid.volume() - cold_volume).abs() <= cold_volume.abs() * 1e-6 + 1e-9;
        if !warm_ok {
            eprintln!("{name}: ОБЪЁМ разошёлся warm vs cold");
        }

        let speedup = edit_ms.map(|ms| cold_ms / ms.max(1e-6));
        let edit_col = match edit_ms {
            Some(ms) => format!("{ms:>8.2}"),
            None => format!("{:>8}", "—"),
        };
        let speed_col = match speedup {
            Some(x) => format!("{x:>8.1}x"),
            None => format!("{:>9}", "—"),
        };
        let counts = match edit_ms {
            Some(_) => format!("{edit_built}/{edit_reused}"),
            None => format!("—/{}", warm_stats.features_reused),
        };
        println!(
            "{name:<18} | {cold_ms:>8.2} | {warm_ms:>8.2} | {edit_col} | {speed_col} | {counts:>11} | {:>8}",
            if warm_ok { "ok" } else { "DIFF" }
        );
    }
}

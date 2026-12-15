//! Замер накладных расходов при обращении к готовому результату длинной истории.
//! cargo run --release --example bench_history
use std::hint::black_box;
use std::time::Instant;

use qubite_cad::{cache::EvalCache, part::Part};
use serde_json::json;

fn main() {
    // Только одна фича строит геометрию: длинный хвост подавлен.
    // Это намеренно отделяет стоимость проверки истории от операций OCCT.
    const SAMPLES: usize = 2_000;
    println!("features | warm p50 (us) | warm p95 (us) | builds");
    for feature_count in [100, 1_000, 5_000] {
        let features = (1..=feature_count)
            .map(|id| {
                json!({
                    "id": id, "type": "cylinder", "height": 10.0, "radius": 4.0,
                    "enabled": id == 1, "at": [0.0, 0.0, 0.0], "mode": "add",
                })
            })
            .collect::<Vec<_>>();
        let source = json!({
            "schema_version": 2, "name": "bench history", "units": "mm", "features": features,
        });
        let part = Part::from_json(&source.to_string()).expect("fixture");
        let mut cache = EvalCache::new();
        let initial = cache.evaluate(&part).expect("cold");
        let mut us = Vec::with_capacity(SAMPLES);
        let mut builds = 0;
        for _ in 0..SAMPLES {
            let at = Instant::now();
            let solid = black_box(cache.evaluate(black_box(&part)).expect("warm"));
            us.push(at.elapsed().as_secs_f64() * 1_000_000.0);
            builds += cache.stats().features_built;
            drop(solid);
        }
        let current = cache.evaluate(&part).expect("last");
        assert!((initial.volume() - current.volume()).abs() < 1e-8);
        assert_eq!(builds, 0);
        us.sort_by(f64::total_cmp);
        println!(
            "{feature_count:>8} | {:>13.2} | {:>13.2} | {builds}",
            us[SAMPLES / 2],
            us[SAMPLES * 95 / 100],
        );
    }
}

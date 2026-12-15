//! Тесты инкрементального кэша префиксов (`EvalCache`, QP-107).
//!
//! Главное: кэш даёт тот же объём/габариты, что и холодный `Part::evaluate`,
//! и пересчитывает только изменившийся суффикс, а не всю историю.

use std::collections::BTreeMap;
use std::time::Instant;

use qubite_cad::cache::{CacheStats, EvalCache};
use qubite_cad::part::{ParamValue, Part};

/// Деталь из 4 цилиндров: база + сквозное отверстие + два болта.
const FOUR: &str = r#"{
    "schema_version": 2,
    "name": "four",
    "units": "mm",
    "features": [
        { "id": 1, "type": "cylinder", "radius": 20.0, "height": 10.0, "at": [0.0, 0.0, 0.0], "mode": "add" },
        { "id": 2, "type": "cylinder", "radius": 8.0,  "height": 12.0, "at": [0.0, 0.0, -1.0], "mode": "cut" },
        { "id": 3, "type": "cylinder", "radius": 3.0,  "height": 12.0, "at": [12.0, 0.0, -1.0], "mode": "cut" },
        { "id": 4, "type": "cylinder", "radius": 3.0,  "height": 12.0, "at": [0.0, 12.0, -1.0], "mode": "cut" }
    ]
}"#;

fn assert_same_body(a: &qubite_cad::Solid, b: &qubite_cad::Solid, ctx: &str) {
    let rel = 1e-6;
    let va = a.volume();
    let vb = b.volume();
    let tol = va.abs() * rel;
    assert!(
        (va - vb).abs() <= tol.max(1e-9),
        "{ctx}: объёмы разошлись: {va} vs {vb}"
    );
    let [amin, amax] = a.bounding_box();
    let [bmin, bmax] = b.bounding_box();
    for i in 0..3 {
        let t = |v: f64| v.abs() * rel;
        assert!(
            (amin[i] - bmin[i]).abs() <= t(amin[i]).max(1e-9),
            "{ctx}: bbox min[{i}]"
        );
        assert!(
            (amax[i] - bmax[i]).abs() <= t(amax[i]).max(1e-9),
            "{ctx}: bbox max[{i}]"
        );
    }
}

fn stats(cache: &EvalCache) -> CacheStats {
    cache.stats()
}

#[test]
fn cached_evaluate_matches_cold_part_evaluate() {
    let part = Part::from_json(FOUR).expect("part");
    let cold = part.evaluate().expect("cold evaluate");

    let mut cache = EvalCache::new();
    let cached = cache.evaluate(&part).expect("cached evaluate");

    assert_same_body(&cold, &cached, "cached vs cold");
    // После полной сборки в кэше 4 чекпоинта.
    assert_eq!(stats(&cache).features_built, 4, "первый вызов строит всё");
    assert_eq!(stats(&cache).features_reused, 0);
    assert_eq!(stats(&cache).misses, 1);
    assert_eq!(stats(&cache).entries, 4);
}

#[test]
fn repeated_evaluate_is_served_from_cache() {
    let part = Part::from_json(FOUR).expect("part");
    let cold = part.evaluate().expect("cold");

    let mut cache = EvalCache::new();
    let first = cache.evaluate(&part).expect("1st");
    let second = cache.evaluate(&part).expect("2nd");

    assert_same_body(&cold, &second, "2nd vs cold");
    assert_same_body(&first, &second, "2nd vs 1st");

    let s = stats(&cache);
    assert_eq!(s.features_built, 0, "повторный вызов ничего не строит");
    assert_eq!(s.features_reused, 4, "целиком из кэша");
    assert_eq!(s.hits, 1);
    assert_eq!(s.misses, 1);
    assert_eq!(s.entries, 4);
}

#[test]
fn editing_last_feature_rebuilds_only_suffix() {
    let mut part = Part::from_json(FOUR).expect("part");
    let mut cache = EvalCache::new();
    cache.evaluate(&part).expect("cold fill");

    // Меняем последнюю фичу (болт #4): радиус 3 → 4.
    part.features[3]
        .set_param("radius", 4.0)
        .expect("set_param");
    let cold = part.evaluate().expect("cold edited");

    let cached = cache.evaluate(&part).expect("cached edited");
    assert_same_body(&cold, &cached, "edit-last vs cold");

    let s = stats(&cache);
    assert_eq!(s.features_reused, 3, "префикс из 3 фич взят из кэша");
    assert_eq!(s.features_built, 1, "пересчитана только последняя фича");
}

#[test]
fn editing_middle_feature_rebuilds_from_checkpoint() {
    let mut part = Part::from_json(FOUR).expect("part");
    let mut cache = EvalCache::new();
    cache.evaluate(&part).expect("cold fill");

    // Отверстие (индекс 1) расширяется: префикс в 1 фичу кэшируется,
    // фичи 2..3 пересчитываются с него.
    part.features[1]
        .set_param("radius", 10.0)
        .expect("set_param");
    let cold = part.evaluate().expect("cold edited");

    let cached = cache.evaluate(&part).expect("cached edited");
    assert_same_body(&cold, &cached, "edit-mid vs cold");

    let s = stats(&cache);
    assert_eq!(s.features_reused, 1, "первая фича — общий префикс");
    assert_eq!(s.features_built, 3, "суффикс 2..4 пересчитан");
}

#[test]
fn changing_parameter_invalidates_cache() {
    let json = r#"{
        "schema_version": 2,
        "name": "param",
        "units": "mm",
        "parameters": { "waist": "8", "h": "12" },
        "features": [
            { "id": 1, "type": "cylinder", "radius": "waist",   "height": "h",    "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "id": 2, "type": "cylinder", "radius": "waist/2", "height": "h+4",  "at": [0.0, 0.0, -2.0], "mode": "cut" }
        ]
    }"#;
    let mut part = Part::from_json(json).expect("part");

    let mut cache = EvalCache::new();
    let before = cache.evaluate(&part).expect("waist=8");

    // Меняем параметр через `set_parameters` (пересчитывает выражения фич).
    let mut params = BTreeMap::new();
    params.insert("waist".to_string(), ParamValue::Text("12".to_string()));
    params.insert("h".to_string(), ParamValue::Text("12".to_string()));
    part.set_parameters(params).expect("set_parameters");

    let cold_after = part.evaluate().expect("cold after");
    let cached_after = cache.evaluate(&part).expect("cached after");
    assert_same_body(&cold_after, &cached_after, "after vs cold-after");

    // Объём реально изменился и не подсунут устаревший кэш.
    assert!(
        (before.volume() - cached_after.volume()).abs() > 1e-3,
        "объём должен измениться после смены параметра: {} vs {}",
        before.volume(),
        cached_after.volume()
    );
    // Семя ключа включает параметры: если бы кэш не учитывал их — подсунул бы
    // устаревшее тело (features_built == 0). Здесь он обязан пересобрать.
    assert!(
        stats(&cache).features_built > 0,
        "смена параметра обязана пересчитать"
    );
}

#[test]
fn evaluate_prefix_uses_and_reuses_checkpoints() {
    let mut part = Part::from_json(FOUR).expect("part");
    let mut cache = EvalCache::new();
    cache.evaluate(&part).expect("cold full");

    // Префикс из 3 фич уже в кэше — полное попадание.
    let p3 = cache.evaluate_prefix(&part, 3).expect("prefix 3");
    let cold_p3 = part.evaluate_prefix(3).expect("cold prefix 3");
    assert_same_body(&cold_p3, &p3, "prefix3 vs cold");
    let s = stats(&cache);
    assert_eq!(s.features_reused, 3);
    assert_eq!(s.features_built, 0);

    // Правка 4-й фичи не влияет на кэшированный префикс из 3.
    part.features[3]
        .set_param("radius", 5.0)
        .expect("set_param");
    let p3_after = cache.evaluate_prefix(&part, 3).expect("prefix 3 after");
    let cold_p3_after = part.evaluate_prefix(3).expect("cold prefix 3 after");
    assert_same_body(&cold_p3_after, &p3_after, "prefix3 after edit");
}

#[test]
fn cache_eviction_is_bounded() {
    let part = Part::from_json(FOUR).expect("part");
    let mut cache = EvalCache::with_capacity(2);
    cache.evaluate(&part).expect("fill 4 prefixes into cap=2");
    assert!(
        stats(&cache).entries <= 2,
        "entries {}",
        stats(&cache).entries
    );

    // Лимит не ломает корректность: повторный вызов по-прежнему верен.
    let again = cache.evaluate(&part).expect("repeat under eviction");
    let cold = part.evaluate().expect("cold");
    assert_same_body(&cold, &again, "cached under eviction vs cold");
}

#[test]
fn failed_part_follows_uncached_error() {
    // Первая фича — cut: деталь не из чего строить. Ошибка та же, что у Part.
    let json = r#"{
        "schema_version": 2,
        "name": "bad",
        "units": "mm",
        "features": [
            { "id": 1, "type": "cylinder", "radius": 5.0, "height": 5.0, "at": [0.0, 0.0, 0.0], "mode": "cut" }
        ]
    }"#;
    let part = Part::from_json(json).expect("part");

    let cold = part.evaluate().err().map(|e| e.to_string());
    let mut cache = EvalCache::new();
    let cached1 = cache.evaluate(&part).err().map(|e| e.to_string());
    let cached2 = cache.evaluate(&part).err().map(|e| e.to_string());

    assert!(cached1.is_some(), "первый вызов должен ошибиться");
    assert_eq!(
        cached1.as_deref(),
        cold.as_deref(),
        "та же ошибка, что у Part"
    );
    assert_eq!(cached1, cached2, "повторный вызов даёт ту же ошибку");
    assert_eq!(stats(&cache).entries, 0, "сломанная фича не кэшируется");
}

#[test]
fn repeated_evaluate_is_not_slower_than_cold() {
    // Реалистичный сценарий: cold далее повторные вызовы. Правый тест на
    // счётчиках уже дан выше; здесь только проверка, что кэш не «тормозит»
    // повторный вызов (без строгих цифр, порогов нет).
    let json = r#"{
        "schema_version": 2,
        "name": "flange10",
        "units": "mm",
        "features": [
            { "id": 1,  "type": "cylinder", "radius": 20.0, "height": 8.0, "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "id": 2,  "type": "cylinder", "radius": 8.0,  "height": 10.0, "at": [0.0, 0.0, -1.0], "mode": "cut" },
            { "id": 3,  "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [15.0, 0.0, -1.0], "mode": "cut" },
            { "id": 4,  "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [10.6, 10.6, -1.0], "mode": "cut" },
            { "id": 5,  "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [0.0, 15.0, -1.0], "mode": "cut" },
            { "id": 6,  "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [-10.6, 10.6, -1.0], "mode": "cut" },
            { "id": 7,  "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [-15.0, 0.0, -1.0], "mode": "cut" },
            { "id": 8,  "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [-10.6, -10.6, -1.0], "mode": "cut" },
            { "id": 9,  "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [0.0, -15.0, -1.0], "mode": "cut" },
            { "id": 10, "type": "cylinder", "radius": 3.0,  "height": 10.0, "at": [10.6, -10.6, -1.0], "mode": "cut" }
        ]
    }"#;
    let part = Part::from_json(json).expect("part");

    let mut cache = EvalCache::new();
    let t0 = Instant::now();
    let first = cache.evaluate(&part).expect("cold");
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut times = Vec::new();
    let mut last = first;
    for _ in 0..5 {
        let t = Instant::now();
        last = cache.evaluate(&part).expect("warm");
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    println!(
        "flange10: cold {cold_ms:.1} мс, warm {:?}",
        times.iter().map(|t| format!("{t:.1}")).collect::<Vec<_>>()
    );

    // Объём стабилен между повторными вызовами.
    let cold = part.evaluate().expect("cold ref");
    assert_same_body(&cold, &last, "warm vs cold");

    // Порог не строгий: если cold реально что-то строил (>3 мс), а warm — нет,
    // warm должен быть не медленнее с запасом.
    let warm_min = times.iter().cloned().fold(f64::INFINITY, f64::min);
    if cold_ms > 3.0 {
        assert!(
            warm_min < cold_ms,
            "повторный вызов не должен быть медленнее cold: warm {warm_min:.1} >= cold {cold_ms:.1}"
        );
    }
    assert_eq!(stats(&cache).features_built, 0, "warm ничего не строит");
}

fn assert_report_parity(part: &Part, cache: &mut EvalCache) {
    let cold = part.evaluate_report();
    let cached = cache.evaluate_report(part);
    assert_eq!(cold.statuses, cached.statuses);
    assert_eq!(cold.failed_at, cached.failed_at);
    assert_eq!(cold.last_applied, cached.last_applied);
    match (cold.solid, cached.solid) {
        (Some(cold), Some(cached)) => assert_same_body(&cold, &cached, "report body"),
        (None, None) => {}
        _ => panic!("cached and uncached reports disagreed about the presence of a body"),
    }
}

fn fail_cylinder(part: &mut Part, index: usize) {
    let qubite_cad::part::FeatureKind::Cylinder { radius, .. } = &mut part.features[index].kind
    else {
        unreachable!();
    };
    *radius = -1.0;
}

#[test]
fn report_preserves_failure_after_valid_prefix_on_cold_and_warm_paths() {
    use qubite_cad::part::FeatureStatus;

    let mut valid = Part::from_json(FOUR).expect("fixture");
    valid.features[1].enabled = false;
    valid.features[2].name = Some("broken hole".to_string());
    valid.features[3].enabled = false;
    let mut broken = valid.clone();
    fail_cylinder(&mut broken, 2);

    for warm in [false, true] {
        let mut cache = EvalCache::new();
        if warm {
            cache.evaluate(&valid).expect("preload complete cache");
        }
        assert_report_parity(&broken, &mut cache);
        assert_eq!(cache.stats().features_reused, usize::from(warm));
        let report = cache.evaluate_report(&broken);
        assert_eq!(report.failed_at, Some(2));
        assert_eq!(report.last_applied, Some(0));
        assert_eq!(report.statuses[0], FeatureStatus::Ok);
        assert_eq!(report.statuses[1], FeatureStatus::Disabled);
        assert!(
            matches!(&report.statuses[2], FeatureStatus::Error { message } if message.contains("broken hole"))
        );
        assert_eq!(
            report.statuses[3],
            FeatureStatus::Blocked,
            "blocked even if disabled"
        );
        assert_same_body(
            &broken.evaluate_prefix(2).expect("last good body"),
            report.solid.as_ref().expect("preview"),
            "partial body usable for preview, not complete",
        );
        assert_eq!(
            broken.evaluate().expect_err("cold strict").to_string(),
            cache
                .evaluate(&broken)
                .expect_err("cached strict")
                .to_string(),
        );
        assert_same_body(
            &broken.evaluate_prefix(4).expect("cold partial"),
            &cache.evaluate_prefix(&broken, 4).expect("cached partial"),
            "explicit prefix retains partial semantics",
        );
    }
}

#[test]
fn intentional_rollback_excludes_a_future_failure_and_explicit_prefix_can_pass_it() {
    use qubite_cad::part::FeatureStatus;

    let mut part = Part::from_json(FOUR).expect("fixture");
    let mut warm = EvalCache::new();
    warm.evaluate(&part).expect("full cache before broken edit");
    fail_cylinder(&mut part, 3);
    part.rollback = Some(2);

    for mut cache in [EvalCache::new(), warm] {
        assert_report_parity(&part, &mut cache);
        let report = cache.evaluate_report(&part);
        assert_eq!(report.failed_at, None);
        assert_eq!(report.last_applied, Some(1));
        assert_eq!(
            report.statuses,
            [
                FeatureStatus::Ok,
                FeatureStatus::Ok,
                FeatureStatus::AfterRollback,
                FeatureStatus::AfterRollback
            ]
        );
        assert_same_body(
            &part.evaluate().expect("cold rollback"),
            &cache.evaluate(&part).expect("cached rollback"),
            "strict evaluate must stop at intentional rollback",
        );
        assert_same_body(
            &part
                .evaluate_prefix(4)
                .expect("cold partial beyond rollback"),
            &cache
                .evaluate_prefix(&part, 4)
                .expect("cached partial beyond rollback"),
            "explicit prefix beyond rollback",
        );

        part.rollback = Some(0);
        assert_report_parity(&part, &mut cache);
        assert_eq!(
            part.evaluate()
                .expect_err("cold empty rollback")
                .to_string(),
            cache
                .evaluate(&part)
                .expect_err("cached empty rollback")
                .to_string(),
        );
        part.rollback = Some(2);
    }
}

#[test]
fn first_feature_failure_cannot_create_a_body_or_complete_flag() {
    let mut part = Part::from_json(FOUR).expect("fixture");
    let mut cache = EvalCache::new();
    cache.evaluate(&part).expect("existing valid checkpoints");
    fail_cylinder(&mut part, 0);
    assert_report_parity(&part, &mut cache);
    let report = cache.evaluate_report(&part);
    assert_eq!(report.failed_at, Some(0));
    assert_eq!(report.last_applied, None);
    assert!(report.solid.is_none());
    assert_eq!(
        part.evaluate().expect_err("cold strict").to_string(),
        cache
            .evaluate(&part)
            .expect_err("cache did not reuse wrong body")
            .to_string(),
    );
}

#[test]
fn changed_step_rebuilds_dependent_suffix_even_when_used_via_suppressed_tool() {
    use qubite_cad::{Solid, cadrum::DVec3, io::export_step};
    use std::fs;

    let dir = std::env::temp_dir().join(format!("qc-cache-step-{}", std::process::id()));
    fs::create_dir(&dir).expect("unique temp dir");
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let path = dir.join("external.step");
    let export = |side: f64| {
        let cube = Solid::cube(DVec3::new(1.0, 1.0, -1.0), DVec3::new(side, side, 11.0));
        export_step(&cube, &path).expect("STEP");
    };
    export(4.0);
    let doc = |step_active: bool| {
        let mut features = vec![
            serde_json::json!({"id": 1, "type": "cylinder", "height": 10, "radius": 20, "mode": "add"}),
            serde_json::json!({"id": 2, "type": "step", "mode": "cut", "enabled": step_active, "path": "external.step"}),
        ];
        if !step_active {
            features.push(serde_json::json!({"id": 3, "type": "mirror", "of": 1, "plane": "yz"}));
        }
        let mut part = Part::from_json(
            &serde_json::json!({"schema_version": 2, "name": "step refresh", "features": features})
                .to_string(),
        )
        .expect("part");
        part.base_dir = Some(dir.clone());
        part
    };
    let direct = doc(true);
    let mirror = doc(false);
    let mut direct_cache = EvalCache::new();
    let mut mirror_cache = EvalCache::new();
    let direct_before = direct_cache.evaluate(&direct).expect("direct before");
    let mirror_before = mirror_cache.evaluate(&mirror).expect("mirror before");
    export(6.0);
    for (part, cache, before) in [
        (&direct, &mut direct_cache, direct_before),
        (&mirror, &mut mirror_cache, mirror_before),
    ] {
        let after = cache.evaluate(part).expect("replacement");
        assert_same_body(
            &part.evaluate().expect("cold replacement"),
            &after,
            "replacement",
        );
        assert!((before.volume() - after.volume()).abs() > 1.0);
        assert_eq!(cache.stats().features_reused, 1);
        assert_eq!(cache.stats().features_built, 1);
    }
    fs::remove_file(path).expect("remove STEP");
    assert_report_parity(&direct, &mut direct_cache);
    assert_report_parity(&mirror, &mut mirror_cache);
    assert_eq!(direct_cache.evaluate_report(&direct).failed_at, Some(1));
    assert_eq!(mirror_cache.evaluate_report(&mirror).failed_at, Some(2));
    assert!(direct_cache.evaluate(&direct).is_err());
    assert!(mirror_cache.evaluate(&mirror).is_err());
    assert_same_body(
        &direct.evaluate_prefix(1).expect("pure prefix"),
        &direct_cache
            .evaluate_prefix(&direct, 2)
            .expect("last good body"),
        "STEP disappeared",
    );
}

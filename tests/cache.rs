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

#[test]
fn cached_edit_honors_rollback_but_explicit_prefix_can_go_beyond_it() {
    let mut part = Part::from_json(FOUR).expect("part");
    let mut cache = EvalCache::new();
    cache.evaluate(&part).expect("fill entire timeline");
    part.rollback = Some(2);
    assert_same_body(
        &part.evaluate().expect("rollback body"),
        &cache.evaluate(&part).expect("cached rollback body"),
        "rollback",
    );
    assert_eq!(stats(&cache).features_reused, 2);
    assert_same_body(
        &part.evaluate_prefix(4).expect("explicit prefix"),
        &cache
            .evaluate_prefix(&part, 4)
            .expect("cached explicit prefix"),
        "explicit prefix",
    );
    part.rollback = Some(0);
    assert_eq!(
        part.evaluate().unwrap_err().to_string(),
        cache.evaluate(&part).unwrap_err().to_string(),
    );
}

#[test]
fn strict_cache_reports_suffix_failure_but_prefix_returns_last_valid_body() {
    let mut part = Part::from_json(FOUR).expect("part");
    let mut cache = EvalCache::new();
    cache.evaluate(&part).expect("fill cache");
    use qubite_cad::part::FeatureKind;
    let FeatureKind::Cylinder { radius, .. } = &mut part.features[3].kind else {
        unreachable!();
    };
    *radius = -1.0;
    assert_eq!(
        part.evaluate().unwrap_err().to_string(),
        cache.evaluate(&part).unwrap_err().to_string(),
    );
    assert_same_body(
        &part.evaluate_prefix(4).expect("uncached partial"),
        &cache.evaluate_prefix(&part, 4).expect("cached partial"),
        "failed suffix",
    );
}

#[test]
fn suppressed_features_do_not_count_toward_reuse() {
    let mut part = Part::from_json(FOUR).expect("part");
    part.features[1].enabled = false;
    let mut cache = EvalCache::new();
    cache.evaluate(&part).expect("fill cache");
    cache.evaluate(&part).expect("reuse cache");
    assert_eq!(cache.stats().features_reused, 3);
    assert_eq!(cache.stats().features_built, 0);
}

#[test]
fn step_replacement_and_removal_invalidate_only_dependent_suffix() {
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
            // Mirror still reads its disabled source as a tool.
            features.push(serde_json::json!({"id": 3, "type": "mirror", "of": 1, "plane": "yz"}));
        }
        let mut p = Part::from_json(
            &serde_json::json!({"schema_version": 2, "name": "step refresh", "units": "mm", "features": features})
                .to_string(),
        )
        .expect("part");
        p.base_dir = Some(dir.clone());
        p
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
            &part.evaluate().expect("uncached replacement"),
            &after,
            "replacement",
        );
        assert!((before.volume() - after.volume()).abs() > 1.0);
        assert_eq!(cache.stats().features_reused, 1);
        assert_eq!(cache.stats().features_built, 1);
    }
    fs::remove_file(path).expect("remove STEP");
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

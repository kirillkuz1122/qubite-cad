//! Тесты трансформаций тела: scale, split по плоскости, offset.
//!
//! Проверяются аналитические объёмы и габариты, валидация ошибок,
//! STEP round-trip половины после split и JSON round-trip.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use qubite_cad::Solid;
use qubite_cad::cadrum::Step;
use qubite_cad::error::CadError;
use qubite_cad::io::export_step;
use qubite_cad::part::Part;

static STEP_LOCK: Mutex<()> = Mutex::new(());

fn step_lock() -> MutexGuard<'static, ()> {
    STEP_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-transform-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("не удалось создать каталог");
    dir
}

fn part_json(features: &str) -> String {
    format!(
        r#"{{"schema_version": 1, "name": "transform", "units": "mm", "features": [{features}]}}"#
    )
}

fn evaluate(json: &str) -> Solid {
    let part = Part::from_json(json).expect("part JSON должен разбираться");
    part.evaluate().expect("деталь должна строиться")
}

fn assert_volume(solid: &Solid, expected: f64, rel_tol: f64) {
    let actual = solid.volume();
    let error = (actual - expected).abs();
    assert!(
        error <= expected.abs() * rel_tol + 1e-6,
        "объём {actual:.6} != ожидаемый {expected:.6} (разница {error:.6}, допуск {}%)",
        rel_tol * 100.0
    );
}

fn assert_bbox(solid: &Solid, min: [f64; 3], max: [f64; 3], tol: f64) {
    let [lo, hi] = solid.bounding_box();
    let lo = [lo.x, lo.y, lo.z];
    let hi = [hi.x, hi.y, hi.z];
    for axis in 0..3 {
        assert!(
            (lo[axis] - min[axis]).abs() <= tol,
            "bbox min[{axis}]: {} != {} (±{tol})",
            lo[axis],
            min[axis]
        );
        assert!(
            (hi[axis] - max[axis]).abs() <= tol,
            "bbox max[{axis}]: {} != {} (±{tol})",
            hi[axis],
            max[axis]
        );
    }
}

fn assert_invalid(json: &str) {
    let part = Part::from_json(json).expect("part JSON должен разбираться");
    let err = part
        .evaluate()
        .expect_err("ожидалась ошибка InvalidParameter");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "ожидалась InvalidParameter, получено {err:?}"
    );
}

fn assert_step_roundtrip(solid: &Solid, expected: f64, rel_tol: f64, tag: &str) {
    let _guard = step_lock();
    let path = scratch_dir(tag).join("part.step");
    export_step(solid, &path).expect("экспорт STEP");
    let mut file = std::fs::File::open(&path).expect("открыть STEP");
    let solids = Solid::read_step(&mut file, Step::default()).expect("разобрать STEP");
    assert!(!solids.is_empty(), "STEP должен содержать тело");
    assert_volume(&solids[0], expected, rel_tol);
}

const CUBE_20: &str = r#"{"type":"box","mode":"add","size":[20,20,20],"at":[0,0,0]}"#;

// ==================== Scale ====================

#[test]
fn scale_double_cube() {
    let json = part_json(&format!(r#"{CUBE_20}, {{"type":"scale","factor":2.0}}"#));
    let solid = evaluate(&json);
    println!("scale ×2: объём {}", solid.volume());
    assert_volume(&solid, 64_000.0, 1e-6);
    assert_bbox(&solid, [-20.0, -20.0, -20.0], [20.0, 20.0, 20.0], 1e-6);
}

#[test]
fn scale_half_cube() {
    let json = part_json(&format!(r#"{CUBE_20}, {{"type":"scale","factor":0.5}}"#));
    let solid = evaluate(&json);
    println!("scale ×0.5: объём {}", solid.volume());
    assert_volume(&solid, 1_000.0, 1e-6);
    assert_bbox(&solid, [-5.0, -5.0, -5.0], [5.0, 5.0, 5.0], 1e-6);
}

#[test]
fn scale_with_explicit_center() {
    // Центр [10, 0, 0]: x ∈ [-10, 10] → 2·(x − 10) + 10 = [-30, 10].
    let json = part_json(&format!(
        r#"{CUBE_20}, {{"type":"scale","factor":2.0,"center":[10,0,0]}}"#
    ));
    let solid = evaluate(&json);
    assert_volume(&solid, 64_000.0, 1e-6);
    assert_bbox(&solid, [-30.0, -20.0, -20.0], [10.0, 20.0, 20.0], 1e-6);
}

#[test]
fn scale_rejects_bad_factor_and_missing_body() {
    let zero = part_json(&format!(r#"{CUBE_20}, {{"type":"scale","factor":0.0}}"#));
    assert_invalid(&zero);

    let negative = part_json(&format!(r#"{CUBE_20}, {{"type":"scale","factor":-2.0}}"#));
    assert_invalid(&negative);

    let alone = part_json(r#"{"type":"scale","factor":2.0}"#);
    assert_invalid(&alone);
}

// ==================== Split ====================

const CUBE_Z10: &str = r#"{"type":"box","mode":"add","size":[20,20,20],"at":[0,0,10]}"#;

#[test]
fn split_positive_keeps_upper_half() {
    let json = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","point":[0,0,10],"normal":[0,0,1],"keep":"positive"}}"#
    ));
    let solid = evaluate(&json);
    println!("split positive: объём {}", solid.volume());
    assert_volume(&solid, 4_000.0, 1e-6);
    assert_bbox(&solid, [-10.0, -10.0, 10.0], [10.0, 10.0, 20.0], 1e-6);
}

#[test]
fn split_negative_keeps_lower_half() {
    let json = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","point":[0,0,10],"normal":[0,0,1],"keep":"negative"}}"#
    ));
    let solid = evaluate(&json);
    println!("split negative: объём {}", solid.volume());
    assert_volume(&solid, 4_000.0, 1e-6);
    assert_bbox(&solid, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 1e-6);
}

#[test]
fn split_oblique_plane_halves_cube() {
    // Плоскость x + (z − 10) = 0 проходит через центр куба и делит его пополам.
    let json = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","point":[0,0,10],"normal":[1,0,1],"keep":"positive"}}"#
    ));
    let solid = evaluate(&json);
    assert_volume(&solid, 4_000.0, 1e-6);
}

#[test]
fn split_plane_missing_or_coinciding_face_is_rejected() {
    let json = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","point":[0,0,30],"normal":[0,0,1],"keep":"positive"}}"#
    ));
    assert_invalid(&json);

    let json = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","point":[0,0,30],"normal":[0,0,1],"keep":"negative"}}"#
    ));
    assert_invalid(&json);

    // Плоскость совпадает с верхней гранью.
    let json = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","point":[0,0,20],"normal":[0,0,1],"keep":"positive"}}"#
    ));
    assert_invalid(&json);
}

#[test]
fn split_rejects_zero_normal_and_missing_body() {
    let zero = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","point":[0,0,10],"normal":[0,0,0],"keep":"positive"}}"#
    ));
    assert_invalid(&zero);

    let alone = part_json(r#"{"type":"split","point":[0,0,0],"normal":[0,0,1],"keep":"positive"}"#);
    assert_invalid(&alone);
}

#[test]
fn split_step_roundtrip_and_json_roundtrip() {
    let json = part_json(&format!(
        r#"{CUBE_Z10}, {{"type":"split","name":"half","point":[0,0,10],"normal":[0,0,1],"keep":"positive"}}"#
    ));
    let solid = evaluate(&json);
    assert_step_roundtrip(&solid, 4_000.0, 1e-6, "split-positive");

    let part = Part::from_json(&json).expect("разобрать split");
    let encoded = part.to_json().expect("сериализовать split");
    assert!(encoded.contains(r#""type":"split""#), "{encoded}");
    assert!(encoded.contains(r#""keep":"positive""#), "{encoded}");
    let decoded = Part::from_json(&encoded).expect("перечитать split");
    assert_eq!(part, decoded);
    assert_volume(&decoded.evaluate().expect("построить split"), 4_000.0, 1e-6);
}

#[test]
fn scale_json_roundtrip() {
    let json = part_json(&format!(
        r#"{CUBE_20}, {{"type":"scale","name":"double","factor":2.0,"center":[1,2,3]}}"#
    ));
    let part = Part::from_json(&json).expect("разобрать scale");
    let encoded = part.to_json().expect("сериализовать scale");
    assert!(encoded.contains(r#""type":"scale""#), "{encoded}");
    assert!(encoded.contains(r#""factor":2.0"#), "{encoded}");
    let decoded = Part::from_json(&encoded).expect("перечитать scale");
    assert_eq!(part, decoded);
}

// ==================== Offset ====================

#[test]
fn offset_outward_and_inward_cube() {
    let outward = part_json(&format!(r#"{CUBE_20}, {{"type":"offset","distance":1.0}}"#));
    let solid = evaluate(&outward);
    println!(
        "offset +1: объём {}, bbox {:?}",
        solid.volume(),
        solid.bounding_box()
    );
    assert!(
        solid.volume() > 8_000.0,
        "объём должен вырасти: {}",
        solid.volume()
    );
    assert_bbox(&solid, [-11.0, -11.0, -11.0], [11.0, 11.0, 11.0], 1e-4);

    let inward = part_json(&format!(
        r#"{CUBE_20}, {{"type":"offset","distance":-1.0}}"#
    ));
    let solid = evaluate(&inward);
    println!(
        "offset -1: объём {}, bbox {:?}",
        solid.volume(),
        solid.bounding_box()
    );
    assert!(solid.volume() < 8_000.0 && solid.volume() > 0.0);
    assert_bbox(&solid, [-9.0, -9.0, -9.0], [9.0, 9.0, 9.0], 1e-4);
}

#[test]
fn offset_rejects_zero_distance_and_missing_body() {
    let zero = part_json(&format!(r#"{CUBE_20}, {{"type":"offset","distance":0.0}}"#));
    assert_invalid(&zero);

    let alone = part_json(r#"{"type":"offset","distance":1.0}"#);
    assert_invalid(&alone);
}

#[test]
fn offset_inward_beyond_half_thickness_fails() {
    let json = part_json(&format!(
        r#"{CUBE_20}, {{"type":"offset","distance":-11.0}}"#
    ));
    let part = Part::from_json(&json).expect("part JSON должен разбираться");
    let err = part
        .evaluate()
        .expect_err("внутренний отступ больше полутолщины должен падать");
    assert!(
        matches!(err, CadError::BooleanFailed | CadError::InvalidParameter(_)),
        "ожидалась BooleanFailed/InvalidParameter, получено {err:?}"
    );
}

#[test]
fn offset_json_roundtrip() {
    let json = part_json(&format!(
        r#"{CUBE_20}, {{"type":"offset","name":"shell_plus","distance":1.0}}"#
    ));
    let part = Part::from_json(&json).expect("разобрать offset");
    let encoded = part.to_json().expect("сериализовать offset");
    assert!(encoded.contains(r#""type":"offset""#), "{encoded}");
    assert!(encoded.contains(r#""distance":1.0"#), "{encoded}");
    let decoded = Part::from_json(&encoded).expect("перечитать offset");
    assert_eq!(part, decoded);
}

// ==================== Примеры ====================

#[test]
fn examples_scale_and_split_build() {
    let split = evaluate(include_str!("../examples/parts/split_half.json"));
    assert_volume(&split, 4_000.0, 1e-6);
    assert_bbox(&split, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 1e-6);

    let scaled = evaluate(include_str!("../examples/parts/scale_double.json"));
    assert_volume(&scaled, 64_000.0, 1e-6);
    assert_bbox(&scaled, [-20.0, -20.0, -20.0], [20.0, 20.0, 20.0], 1e-6);
}

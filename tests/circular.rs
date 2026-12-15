//! Тесты фичи `circular_pattern` (круговой массив).
//!
//! Проверяются аналитический объём (4 копии по 90°, 2 копии на 180°),
//! смысл `angle_deg < 360` (шаг `angle_deg / (count - 1)`), ошибки
//! валидации, пример `circular_flange.json`, JSON и STEP round-trip.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use qubite_cad::Solid;
use qubite_cad::cadrum::Step;
use qubite_cad::error::CadError;
use qubite_cad::io::export_step;
use qubite_cad::part::{Axis, FeatureKind, MAX_PATTERN_COUNT, Part, validate_kind};

static STEP_LOCK: Mutex<()> = Mutex::new(());

fn step_lock() -> MutexGuard<'static, ()> {
    STEP_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-circular-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("не удалось создать каталог");
    dir
}

fn evaluate(json: &str) -> Solid {
    let part = Part::from_json(json).expect("part JSON must parse");
    part.evaluate().expect("part must build")
}

fn assert_volume(solid: &Solid, expected: f64, rel_tol: f64) {
    let actual = solid.volume();
    let error = (actual - expected).abs();
    assert!(
        error <= expected.abs() * rel_tol + 1e-9,
        "volume {actual:.6} != expected {expected:.6} (diff {error:.6}, tol {}%)",
        rel_tol * 100.0
    );
}

fn assert_bbox(solid: &Solid, min: [f64; 3], max: [f64; 3]) {
    let [lo, hi] = solid.bounding_box();
    let lo_a = [lo.x, lo.y, lo.z];
    let hi_a = [hi.x, hi.y, hi.z];
    for i in 0..3 {
        let axis = ["x", "y", "z"][i];
        assert!(
            (lo_a[i] - min[i]).abs() <= 1e-6,
            "bbox min.{axis}: {} != {}",
            lo_a[i],
            min[i]
        );
        assert!(
            (hi_a[i] - max[i]).abs() <= 1e-6,
            "bbox max.{axis}: {} != {}",
            hi_a[i],
            max[i]
        );
    }
}

fn part_json(features: &str) -> String {
    format!(
        r#"{{"schema_version": 1, "name": "circular", "units": "mm", "features": [{features}]}}"#
    )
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

// ==================== Объём и размещение ====================

#[test]
fn circular_pattern_four_copies_90_deg_volume_4x() {
    // Бокс 10×10×4 в квадранте [0,10]×[0,10]; 4 копии через 90° вокруг Z
    // складываются в квадрат 20×20×4 = 4·400 = 1600 (грани копий совпадают).
    let json = part_json(
        r#"{"type":"box","size":[10.0,10.0,4.0],"at":[5.0,5.0,0.0],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":4,"axis":"z","at":[0,0,0],"angle_deg":360}"#,
    );
    let solid = evaluate(&json);
    assert_volume(&solid, 4.0 * 10.0 * 10.0 * 4.0, 1e-6);
    assert_bbox(&solid, [-10.0, -10.0, -2.0], [10.0, 10.0, 2.0]);
}

#[test]
fn circular_pattern_two_copies_180_deg() {
    // Бокс 10×10×4 в x∈[0,10], y∈[-5,5]; 2 копии через 180° — 20×10×4 = 800.
    let json = part_json(
        r#"{"type":"box","size":[10.0,10.0,4.0],"at":[5.0,0.0,0.0],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2,"axis":"z","at":[0,0,0],"angle_deg":360}"#,
    );
    let solid = evaluate(&json);
    assert_volume(&solid, 2.0 * 10.0 * 10.0 * 4.0, 1e-6);
    assert_bbox(&solid, [-10.0, -5.0, -2.0], [10.0, 5.0, 2.0]);
}

#[test]
fn circular_pattern_partial_angle_uses_count_minus_one_step() {
    // Втулка-ступица r=3 h=10 + луч 30×4×4 (x∈[-1,29], y∈[-2,2], z∈[-2,2]).
    // count=3, angle_deg=180 → шаг 180/(3-1)=90°: копии на 0°, 90°, 180°.
    // Габарит: x∈[-29,29], y∈[-2,29] (а не ±14.5 и т.п. при шаге 60°).
    let json = part_json(
        r#"{"type":"cylinder","radius":3.0,"height":10.0,"at":[0,0,0],"mode":"add"},
           {"type":"box","size":[30.0,4.0,4.0],"at":[14.0,0.0,0.0],"mode":"add"},
           {"type":"circular_pattern","of":1,"count":3,"axis":"z","at":[0,0,0],"angle_deg":180}"#,
    );
    let solid = evaluate(&json);
    let [min, max] = solid.bounding_box();
    assert!((min.x + 29.0).abs() < 1e-4, "min.x={}", min.x);
    assert!((max.x - 29.0).abs() < 1e-4, "max.x={}", max.x);
    assert!((min.y + 3.0).abs() < 1e-4, "min.y={}", min.y);
    assert!((max.y - 29.0).abs() < 1e-4, "max.y={}", max.y);
    // Объём строго больше объёма одной ступицы и луча и меньше 3 полных копий
    // (копии перекрываются в ступице) — проверяем положительность и разумность.
    assert!(solid.volume() > 0.0);
}

#[test]
fn circular_pattern_axis_x_and_y() {
    // Ось X: бокс 10×4×4 при x∈[0,4], y=z=0, 2 копии на 180° вокруг X
    // (центр вращения [0,0,0]) → z меняет знак: объём 2·160=320, bbox z ±... .
    let json_x = part_json(
        r#"{"type":"box","size":[10.0,4.0,4.0],"at":[5.0,0.0,2.0],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2,"axis":"x","at":[0,0,0],"angle_deg":360}"#,
    );
    let solid = evaluate(&json_x);
    assert_volume(&solid, 2.0 * 10.0 * 4.0 * 4.0, 1e-6);
    assert_bbox(&solid, [0.0, -2.0, -4.0], [10.0, 2.0, 4.0]);

    // Ось Y: поворот вокруг Y на 180° уводит z в минус, x остаётся.
    let json_y = part_json(
        r#"{"type":"box","size":[4.0,10.0,4.0],"at":[2.0,5.0,0.0],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2,"axis":"y","at":[0,0,0],"angle_deg":360}"#,
    );
    let solid = evaluate(&json_y);
    assert_volume(&solid, 2.0 * 4.0 * 10.0 * 4.0, 1e-6);
    assert_bbox(&solid, [-4.0, 0.0, -2.0], [4.0, 10.0, 2.0]);
}

#[test]
fn circular_pattern_cut_holes() {
    // Плита 100×100×10, одно отверстие r=2 в (20,0), 6 копий по кругу
    // (шаг 60°) → 100000 − 6·π·2²·10.
    let json = part_json(
        r#"{"type":"box","size":[100.0,100.0,10.0],"at":[0,0,0],"mode":"add"},
           {"type":"hole","radius":2.0,"at":[20.0,0.0,0.0]},
           {"type":"circular_pattern","of":1,"count":6,"axis":"z","at":[0,0,0],"angle_deg":360}"#,
    );
    let solid = evaluate(&json);
    assert_volume(&solid, 100000.0 - 6.0 * PI * 4.0 * 10.0, 1e-6);
}

// ==================== Валидация ====================

#[test]
fn circular_pattern_rejects_bad_parameters() {
    let cases = [
        // count < 2.
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":1}"#,
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":0}"#,
        // count больше лимита.
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":1001}"#,
        // Угол вне (0, 360].
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2,"angle_deg":0}"#,
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2,"angle_deg":-30}"#,
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2,"angle_deg":400}"#,
        // of — текущая или будущая фича.
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":1,"count":2}"#,
        // of — операция над телом.
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"shell","thickness":1.0},
           {"type":"circular_pattern","of":1,"count":2}"#,
        // Паттерн первой фичей (нужна ссылка of на предыдущую).
        r#"{"type":"circular_pattern","of":0,"count":2}"#,
    ];
    for features in cases {
        let json = part_json(features);
        let part = Part::from_json(&json).expect("structurally valid JSON must parse");
        let err = part
            .evaluate()
            .expect_err("invalid circular_pattern must fail");
        assert!(
            matches!(err, CadError::InvalidParameter(_)),
            "unexpected error for {features}: {err:?}"
        );
    }
}

#[test]
fn circular_pattern_rejects_bad_axis_at_parse() {
    let json = part_json(
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2,"axis":"w"}"#,
    );
    let err = Part::from_json(&json).expect_err("axis=w must fail to parse");
    assert!(
        matches!(err, CadError::Json(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn circular_pattern_validate_kind_rejects_non_finite_at() {
    let kind = FeatureKind::CircularPattern {
        of: 0,
        count: 2,
        axis: Axis::Z,
        at: [f64::NAN, 0.0, 0.0],
        angle_deg: 360.0,
    };
    let err = validate_kind(&kind).expect_err("NaN at must be rejected");
    assert!(matches!(err, CadError::InvalidParameter(_)), "{err:?}");

    let kind_ok = FeatureKind::CircularPattern {
        of: 0,
        count: MAX_PATTERN_COUNT,
        axis: Axis::Z,
        at: [0.0, 0.0, 0.0],
        angle_deg: 360.0,
    };
    validate_kind(&kind_ok).expect("count=MAX_PATTERN_COUNT допустим");
}

#[test]
fn circular_pattern_set_param() {
    let json = part_json(
        r#"{"type":"box","size":[10,10,10],"mode":"add"},
           {"type":"circular_pattern","of":0,"count":2}"#,
    );
    let mut part = Part::from_json(&json).expect("parse");
    part.features[1].set_param("count", 4.0).expect("count");
    part.features[1].set_param("angle", 180.0).expect("angle");
    part.features[1].set_param("at_x", 5.0).expect("at_x");
    let FeatureKind::CircularPattern {
        count,
        angle_deg,
        at,
        ..
    } = part.features[1].kind
    else {
        panic!("expected CircularPattern");
    };
    assert_eq!(count, 4);
    assert!((angle_deg - 180.0).abs() < 1e-9);
    assert!((at[0] - 5.0).abs() < 1e-9);
}

// ==================== Пример и round-trip ====================

#[test]
fn circular_flange_example_volume_and_json_roundtrip() {
    let json = include_str!("../examples/parts/circular_flange.json");
    let part = Part::from_json(json).expect("пример разбирается");
    assert_eq!(part.features[3].kind.type_name(), "circular_pattern");
    let encoded = part.to_json().expect("сериализация");
    assert!(
        encoded.contains("\"type\":\"circular_pattern\""),
        "{encoded}"
    );
    let decoded = Part::from_json(&encoded).expect("round-trip разбирается");
    assert_eq!(part, decoded);

    let solid = decoded.evaluate().expect("пример строится");
    let expected = PI * 40.0 * 40.0 * 10.0 - PI * 10.0 * 10.0 * 10.0 - 6.0 * PI * 3.0 * 3.0 * 10.0;
    println!("circular_flange.json: объём {}", solid.volume());
    assert_volume(&solid, expected, 1e-6);
    assert_step_roundtrip(&solid, expected, 0.002, "flange");
}

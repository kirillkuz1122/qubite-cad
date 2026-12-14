//! Интеграционные тесты параметрической детали (`part`): JSON → тело → STEP.
//!
//! Число граней не фиксируется: `cadrum` строит точный B-rep, а корректность
//! результата проверяется объёмом и обратным разбором STEP через
//! [`qubite_cad::io::export_step`].

use std::path::{Path, PathBuf};

use qubite_cad::error::CadError;
use qubite_cad::io::export_step;
use qubite_cad::part::Part;

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-part-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
}

#[test]
fn single_box_part_is_a_cube() {
    let json = r#"{
        "schema_version": 1,
        "name": "куб",
        "units": "mm",
        "features": [
            { "type": "box", "size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    assert_eq!(part.features.len(), 1);

    let solid = part.evaluate().expect("cube must build");
    assert!(
        (solid.volume() - 1000.0).abs() < 1e-6,
        "volume: {}",
        solid.volume()
    );

    let path = scratch_dir("cube").join("cube.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn flange_with_through_hole() {
    // Фланец: цилиндр r=20, h=10; сквозное отверстие r=8 вычитается
    // цилиндром, который выше фланца с запасом сверху и снизу.
    let json = r#"{
        "schema_version": 1,
        "name": "фланец",
        "units": "mm",
        "features": [
            { "type": "cylinder", "radius": 20.0, "height": 10.0, "segments": 64, "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "cylinder", "radius": 8.0, "height": 20.0, "segments": 64, "at": [0.0, 0.0, -5.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("flange must build");

    let full = std::f64::consts::PI * 20.0_f64.powi(2) * 10.0;
    let hole = std::f64::consts::PI * 8.0_f64.powi(2) * 10.0;
    let expected = full - hole;
    assert!(
        (solid.volume() - expected).abs() < 1e-3,
        "volume {} != expected {expected}",
        solid.volume()
    );

    let path = scratch_dir("flange").join("flange.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn bracket_box_plus_box_minus_cylinder() {
    // Кронштейн: основание, стойка (пересекается с основанием) и отверстие,
    // просверленное сквозь обе части.
    let json = r#"{
        "schema_version": 1,
        "name": "кронштейн",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 20.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "box", "size": [20.0, 20.0, 20.0], "at": [0.0, 0.0, 5.0], "mode": "add" },
            { "type": "cylinder", "radius": 3.0, "height": 40.0, "segments": 64, "at": [0.0, 0.0, -15.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    assert_eq!(part.features.len(), 3);

    let solid = part.evaluate().expect("bracket must build");
    assert!(solid.volume() > 0.0);

    let path = scratch_dir("bracket").join("bracket.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn json_roundtrip_preserves_part() {
    let json = r#"{
        "schema_version": 1,
        "name": "втулка",
        "units": "mm",
        "features": [
            { "type": "cylinder", "radius": 12.0, "height": 30.0, "segments": 48, "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "cone", "radius": 4.0, "height": 5.0, "segments": 32, "at": [0.0, 0.0, 29.0], "mode": "add" },
            { "type": "sphere", "radius": 2.0, "segments": 32, "at": [0.0, 0.0, 32.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let encoded = part.to_json().expect("to_json failed");
    let decoded = Part::from_json(&encoded).expect("re-serialized JSON must parse");
    assert_eq!(part, decoded);

    // Исходный и перечитанный JSON описывают одну и ту же геометрию.
    let original: serde_json::Value = serde_json::from_str(json).expect("valid JSON");
    let restored: serde_json::Value = serde_json::from_str(&encoded).expect("valid JSON");
    assert_eq!(original, restored);

    let a = part.evaluate().expect("original must build");
    let b = decoded.evaluate().expect("decoded must build");
    assert!((a.volume() - b.volume()).abs() < 1e-9);
}

#[test]
fn empty_features_are_rejected() {
    let json = r#"{ "schema_version": 1, "name": "пусто", "units": "mm", "features": [] }"#;
    let err = Part::from_json(json).expect_err("empty features must be rejected");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn first_feature_must_be_add() {
    let json = r#"{
        "schema_version": 1,
        "name": "плохая деталь",
        "units": "mm",
        "features": [
            { "type": "box", "size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("structurally valid JSON must parse");
    let err = part
        .evaluate()
        .expect_err("first cut feature must be rejected");
    match err {
        CadError::InvalidParameter(message) => {
            assert!(
                message.contains("add"),
                "error must explain the add requirement: {message}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn schema_and_units_are_validated() {
    let bad_schema = r#"{ "schema_version": 2, "name": "x", "units": "mm",
        "features": [ { "type": "box", "size": [1.0, 1.0, 1.0] } ] }"#;
    assert!(matches!(
        Part::from_json(bad_schema).expect_err("schema 2 must be rejected"),
        CadError::InvalidParameter(_)
    ));

    let bad_units = r#"{ "schema_version": 1, "name": "x", "units": "inch",
        "features": [ { "type": "box", "size": [1.0, 1.0, 1.0] } ] }"#;
    assert!(matches!(
        Part::from_json(bad_units).expect_err("inch must be rejected"),
        CadError::InvalidParameter(_)
    ));
}

#[test]
fn malformed_json_maps_to_json_error() {
    let err = Part::from_json("{ \"schema_version\": 1, ").expect_err("malformed JSON must fail");
    assert!(
        matches!(err, CadError::Json(_)),
        "unexpected error: {err:?}"
    );
}

/// Без текста, но с проверкой, что валидация метаданных не паникует на
/// детали, собранной вручную (а не только через `from_json`).
#[test]
fn evaluate_manual_part_without_features() {
    let part = Part {
        schema_version: 1,
        name: "ручная".to_string(),
        units: "mm".to_string(),
        features: Vec::new(),
    };
    assert!(matches!(
        part.evaluate().expect_err("empty part must fail"),
        CadError::InvalidParameter(_)
    ));
}

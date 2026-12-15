use std::f64::consts::PI;
use std::path::Path;
use std::process::Command;

use qubite_cad::{
    history::{self, HistoryCommand},
    part::Part,
};
use serde_json::{Value, json};

const FLANGE: &str = include_str!("../examples/parts/circular-flange.json");

fn volume(model: &Value) -> f64 {
    Part::from_json(&model.to_string())
        .unwrap()
        .evaluate()
        .unwrap()
        .volume()
}

fn flange() -> Value {
    serde_json::from_str(FLANGE).unwrap()
}

fn approx(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
}

#[test]
fn full_circle_does_not_duplicate_original_and_count_one_is_noop() {
    let mut model = flange();
    let base = PI * 24.0_f64.powi(2) * 5.0;
    let hole = PI * 2.2_f64.powi(2) * 5.0;
    approx(volume(&model), base - 4.0 * hole);
    model["features"][2]["count"] = json!(1);
    approx(volume(&model), base - hole);
}

#[test]
fn partial_arc_includes_end_and_negative_angle_reverses_direction() {
    let mut model = json!({
        "schema_version": 2, "name": "asymmetric plate", "units":"mm",
        "parameters": {"sweep": -90, "pivot_x": 2},
        "features": [
            {"id": 1, "type": "box", "size": [40,20,5], "at": [2,-8,0]},
            {"id": 2, "type": "hole", "radius": 1, "at": [14,0,0]},
            {"id": 3, "type": "circular_pattern", "source_id": 2, "count": 2,
             "angle_deg": "sweep", "at":["pivot_x",0,0]}
        ]
    });
    let base = 40.0 * 20.0 * 5.0;
    let hole = PI * 5.0;
    approx(volume(&model), base - 2.0 * hole);
    model["parameters"]["sweep"] = json!(90);
    // Opposite endpoint is outside the plate.
    approx(volume(&model), base - hole);
    let restored = Part::from_json(&model.to_string())
        .unwrap()
        .to_value()
        .unwrap();
    assert_eq!(restored["features"][2]["angle_deg"], "sweep");
    assert_eq!(restored["features"][2]["at"][0], "pivot_x");
}

#[test]
fn chooses_through_cutter_length_along_rotated_axis() {
    let model = json!({
        "schema_version": 2, "name": "cross drill", "units":"mm",
        "features": [
            {"id": 1, "type": "box", "size": [40,20,6]},
            {"id": 2, "type": "hole", "radius": 1, "at": [0,5,0]},
            {"id": 3, "type": "circular_pattern", "source_id": 2, "axis": "y",
             "angle_deg": 90, "count": 2, "at": [0,0,2]}
        ]
    });
    // Original hole spans 6 mm vertically; rotated copy spans 40 mm
    // horizontally and its axis is at z=2. The two cuts intersect near
    // the centre, so the additional removal is slightly below 40π.
    let v = volume(&model);
    let original_only = {
        let mut original = model.clone();
        original["features"].as_array_mut().unwrap().pop();
        volume(&original)
    };
    assert!(
        original_only - v > 100.0,
        "rotated cutter must span the 40 mm dimension"
    );
    // Its added difference is at most the full length × area.
    assert!(original_only - v <= 40.0 * PI + 1e-5);
}

#[test]
fn source_identity_survives_insertion_and_missing_source_is_reported() {
    let model = flange();
    let mut part = Part::from_json(&model.to_string()).unwrap();
    let before = part.evaluate().unwrap().volume();
    let disabled: Part = Part::from_json(
        r#"{"schema_version": 2,"name":"x","units":"mm",
        "features":[{"id":99,"enabled":false,"type":"box","size":[1,1,1]}]}"#,
    )
    .unwrap();
    part.features.insert(1, disabled.features[0].clone());
    approx(part.evaluate().unwrap().volume(), before);
    history::apply(&mut part, HistoryCommand::Delete { position: 2 }).unwrap();
    assert!(
        part.evaluate()
            .unwrap_err()
            .to_string()
            .contains("source_id")
    );
}

#[test]
fn additive_copies_join_existing_body() {
    let model = json!({
        "schema_version": 2, "name": "four raised pads", "units":"mm",
        "features": [
            {"id": 1, "type": "cylinder", "radius": 20, "height": 4},
            {"id": 2, "type": "cylinder", "radius": 1, "height": 3, "at": [12,0,3]},
            {"id": 3, "type": "circular_pattern", "source_id": 2, "count": 4}
        ]
    });
    // The first mm of each pad overlaps the base.
    approx(volume(&model), PI * 20.0_f64.powi(2) * 4.0 + 8.0 * PI);
}

#[test]
fn invalid_sources_angles_and_counts_do_not_evaluate() {
    for (field, value) in [
        ("source_id", json!(0)),
        ("source_id", json!(30)),
        ("source_id", json!(999)),
        ("count", json!(0)),
        ("count", json!(1001)),
        ("angle_deg", json!(0)),
        ("angle_deg", json!(-361)),
    ] {
        let mut model = flange();
        model["features"][2][field] = value;
        let err = Part::from_json(&model.to_string())
            .unwrap()
            .evaluate()
            .unwrap_err();
        assert!(err.to_string().contains(field), "{field}: {err}");
    }
    let mut model = flange();
    model["features"][1]["enabled"] = json!(false);
    let err = Part::from_json(&model.to_string())
        .unwrap()
        .evaluate()
        .unwrap_err();
    assert!(err.to_string().contains("source_id"));
}

#[test]
fn cli_validates_and_exports_real_flange() {
    let bin = env!("CARGO_BIN_EXE_qubite-cad");
    let input = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parts/circular-flange.json");
    let checked = Command::new(bin)
        .arg("--json")
        .arg("validate")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let report: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(report["ok"], true);
    let dir = std::env::temp_dir().join(format!("qc-circular-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("flange.stp");
    let result = Command::new(bin)
        .arg("build")
        .arg(input)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        std::fs::read_to_string(&out)
            .unwrap()
            .starts_with("ISO-10303-21;")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

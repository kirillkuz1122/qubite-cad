use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use qubite_cad::document::Document;
use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("qc-part-document-{}-{now}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, value: &Value) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, serde_json::to_string(value).unwrap()).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn project() -> Value {
    let mut part: Value = serde_json::from_str(include_str!(
        "../examples/parts/controller-cover-exact.json"
    ))
    .unwrap();
    part["features"][0]["id"] = json!(17);
    part["features"][0]["height"] = json!("2*wall");
    part["features"][0]["profile"]["sketch"]["plane"] =
        json!({"normal":[0.,0.,1.],"x_axis":[1.,0.,0.],"origin":[0.,0.,0.]});
    json!({
        "format":"qubite-cad-document", "schema_version":1,
        "name":"Exchange document title", "units":"mm", "root":7,
        "next_component_id":19, "next_instance_id":11,
        "parameters":{"project_note":"2+2"},
        "components":[{"id":7, "name":"Retained component title", "body":{"kind":"part","part":part}}]
    })
}

fn measure(path: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_qubite-cad"))
        .args(["--json", "measure"])
        .arg(path)
        .output()
        .unwrap()
}

fn measure_json(path: &Path) -> Value {
    let output = measure(path);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn assert_size(value: &Value, expected: [f64; 3]) {
    let actual = value.as_array().unwrap();
    assert_eq!(actual.len(), 3);
    for (a, e) in actual.iter().zip(expected) {
        assert!(
            (a.as_f64().unwrap() - e).abs() < 1e-5,
            "bbox value {a} differs from {e}"
        );
    }
}

#[cfg(feature = "gui")]
fn assert_native_size(value: Option<(f64, f64, f64)>, expected: [f64; 3]) {
    let (x, y, z) = value.expect("complete body and bounds");
    assert_size(&json!([x, y, z]), expected);
}

#[test]
fn cli_measures_root_part_document_and_rejects_assembly_or_legacy_disguise() {
    let fixture = Fixture::new();
    let project = project();
    let input = fixture.write("controller.qcad.json", &project);
    let bare = fixture.write(
        "controller.part.json",
        &project["components"][0]["body"]["part"],
    );
    let document = measure_json(&input);
    let plain = measure_json(&bare);
    assert_eq!(document["volume_mm3"], plain["volume_mm3"]);
    assert_eq!(document["bbox"], plain["bbox"]);
    assert_size(&document["size_mm"], [80.0, 48.0, 6.0]);
    let assembly: Value =
        serde_json::from_str(include_str!("../examples/documents/wall-shelf.qcad.json")).unwrap();
    assert_eq!(
        measure(&fixture.write("shelf.qcad.json", &assembly))
            .status
            .code(),
        Some(2)
    );
    let legacy = fixture.write(
        "legacy.qcad.json",
        &project["components"][0]["body"]["part"],
    );
    assert_eq!(measure(&legacy).status.code(), Some(2));
    assert!(Document::open_project(&legacy).is_err());
    let mut opaque = project.clone();
    opaque["components"][0]["body"]["part"]["unrecognized_metadata"] =
        json!({"must_preserve": true});
    let opaque = fixture.write("opaque.qcad.json", &opaque);
    assert!(Document::open_project(&opaque).is_err());
    let mut bound = project.clone();
    bound["components"][0]["body"]["parameter_bindings"] = json!({"wall":"project_note"});
    assert_eq!(
        measure(&fixture.write("bound.qcad.json", &bound))
            .status
            .code(),
        Some(2)
    );
}

#[cfg(feature = "gui")]
#[test]
fn native_exchange_keeps_document_metadata_formulas_sketch_ids_plane_and_copy_boundaries() {
    use qubite_cad::gui::QcApp;

    let fixture = Fixture::new();
    let original = project();
    let input = fixture.write("input.qcad.json", &original);
    let original_text = fs::read(&input).unwrap();
    let output = fixture.0.join("edited.qcad.json");
    let mut app = QcApp::new(Some(input.clone()));
    assert_eq!(app.part().unwrap().features[0].id, 17);
    assert_native_size(app.bbox_mm(), [80., 48., 6.]);
    assert!(app.set_parameter("wall", "4").is_ok());
    let volume = app.volume().unwrap();
    assert!(
        app.save_part(&fixture.0.join("destructive.part.json"))
            .is_err()
    );
    let existing = fixture.write("existing.qcad.json", &json!({"unrelated": true}));
    let existing_before = fs::read(&existing).unwrap();
    assert!(app.save_part(&existing).is_err());
    assert_eq!(fs::read(&existing).unwrap(), existing_before);
    assert!(app.has_unsaved_changes());
    app.save_part(&output).unwrap();
    assert_eq!(fs::read(&input).unwrap(), original_text);
    let saved: Value = serde_json::from_slice(&fs::read(&output).unwrap()).unwrap();
    for field in [
        "format",
        "schema_version",
        "name",
        "root",
        "units",
        "next_component_id",
        "next_instance_id",
        "parameters",
    ] {
        assert_eq!(saved[field], original[field], "{field}");
    }
    assert_eq!(
        saved["components"][0]["name"],
        original["components"][0]["name"]
    );
    assert_eq!(saved["components"][0]["id"], 7);
    let saved_feature = &saved["components"][0]["body"]["part"]["features"][0];
    let original_feature = &original["components"][0]["body"]["part"]["features"][0];
    assert_eq!(saved_feature["id"], 17);
    assert_eq!(saved_feature["height"], "2*wall");
    let stable = &saved_feature["profile"]["sketch"];
    let old = &original_feature["profile"]["sketch"];
    // The raw profile intentionally contains formulas, not resolved f64s.
    // Compare every key and value while ignoring only JSON numeric spelling.
    fn assert_same_source(actual: &Value, expected: &Value) {
        match (actual, expected) {
            (Value::Object(a), Value::Object(b)) => {
                assert_eq!(a.len(), b.len());
                for (key, value) in b {
                    assert_same_source(&a[key], value);
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                assert_eq!(a.len(), b.len());
                for (a, b) in a.iter().zip(b) {
                    assert_same_source(a, b);
                }
            }
            (Value::Number(a), Value::Number(b)) => assert_eq!(a.as_f64(), b.as_f64()),
            _ => assert_eq!(actual, expected),
        }
    }
    assert_same_source(stable, old);
    assert_eq!(stable["holes"][1]["curves"][0]["radius"], "mount_r");
    let mut reopened = QcApp::new(Some(output.clone()));
    assert_native_size(reopened.bbox_mm(), [80., 48., 8.]);
    assert!((reopened.volume().unwrap() - volume).abs() < 1e-8);
    assert!((measure_json(&output)["volume_mm3"].as_f64().unwrap() - volume).abs() < 1e-8);
    reopened.set_parameter("wall", "5").unwrap();
    reopened.save_part(&output).unwrap();
    assert_size(&measure_json(&output)["size_mm"], [80., 48., 10.]);
    reopened.set_parameter("wall", "6").unwrap();
    let external = b"{\"external_edit\":true}\n";
    fs::write(&output, external).unwrap();
    assert!(reopened.save_part(&output).is_err());
    assert_eq!(fs::read(&output).unwrap(), external);
    assert!(reopened.has_unsaved_changes());
    assert_native_size(reopened.bbox_mm(), [80., 48., 12.]);

    let mut bound = original.clone();
    bound["components"][0]["body"]["parameter_bindings"] = json!({"wall":"project_note"});
    let unsupported = fixture.write("unsupported.qcad.json", &bound);
    assert!(reopened.load_part(&unsupported).is_err());
    assert_native_size(reopened.bbox_mm(), [80., 48., 12.]);
}

#[test]
fn cli_measures_actual_browser_generated_rectangle_circle() {
    let fixture = Fixture::new();
    let path = fixture.0.join("browser.qcad.json");
    fs::write(
        &path,
        include_bytes!("fixtures/browser-circle-edit.qcad.json"),
    )
    .unwrap();
    let result = measure_json(&path);
    let area = 56.0 * 30.0 - std::f64::consts::PI * 6.0_f64.powi(2);
    assert!((result["volume_mm3"].as_f64().unwrap() - area * 5.0).abs() < 1e-6);
    assert_size(&result["size_mm"], [56.0, 30.0, 5.0]);
}

#[cfg(feature = "gui")]
#[test]
fn native_changes_extrusion_of_actual_browser_document_and_preserves_every_sketch_id() {
    use qubite_cad::gui::QcApp;

    let fixture = Fixture::new();
    let input = fixture.0.join("browser.qcad.json");
    let output = fixture.0.join("desktop-edit.qcad.json");
    let source = include_bytes!("fixtures/browser-circle-edit.qcad.json");
    fs::write(&input, source).unwrap();
    let mut app = QcApp::new(Some(input.clone()));
    assert_native_size(app.bbox_mm(), [56., 30., 5.]);
    app.set_feature_param(0, "height", 7.0).unwrap();
    assert!(app.has_unsaved_changes());
    app.save_part(&output).unwrap();
    let reopened = QcApp::new(Some(output.clone()));
    assert_native_size(reopened.bbox_mm(), [56., 30., 7.]);
    assert_eq!(reopened.part().unwrap().features[0].id, 1);
    let (saved, _) = Document::open_project(&output).unwrap();
    let root = saved.root();
    assert_eq!(root.0, 1);
    let before: Value = serde_json::from_slice(source).unwrap();
    let after: Value = serde_json::from_str(&saved.to_json().unwrap()).unwrap();
    let a = &before["components"][0]["body"]["part"];
    let b = &after["components"][0]["body"]["part"];
    assert_eq!(a["next_feature_id"], b["next_feature_id"]);
    assert_eq!(a["features"][0]["profile"], b["features"][0]["profile"]);
    assert_eq!(b["features"][0]["height"], 7.0);
    assert_eq!(fs::read(input).unwrap(), source);
    let expected_volume = (56.0 * 30.0 - std::f64::consts::PI * 36.0) * 7.0;
    assert!((reopened.volume().unwrap() - expected_volume).abs() < 1e-6);
    assert!((measure_json(&output)["volume_mm3"].as_f64().unwrap() - expected_volume).abs() < 1e-6);
}

const RELATION_FIXTURE: &str = include_str!("fixtures/persisted-linear-relations.qcad.json");
const RELATION_PART: &str = "/components/0/body/part";
const RELATION_SKETCH: &str = "/features/0/profile/sketch";

fn persisted_relation_part() -> Value {
    serde_json::from_str::<Value>(RELATION_FIXTURE)
        .unwrap()
        .pointer(RELATION_PART)
        .unwrap()
        .clone()
}

#[test]
fn persisted_relations_validate_without_moving_geometry_and_keep_ids_and_source() {
    use qubite_cad::{
        expr::ParamValue,
        history::{self, HistoryCommand},
        part::Part,
    };

    let raw = persisted_relation_part();
    let part = Part::from_json(&raw.to_string()).unwrap();
    let volume = part.evaluate().unwrap().volume();
    assert!((volume - (960.0 - 9.0 * std::f64::consts::PI) * 6.5).abs() < 1e-6);
    let normalized = part.to_value().unwrap();
    let rel = format!("{RELATION_SKETCH}/relations");
    assert_eq!(normalized.pointer(&rel), raw.pointer(&rel));
    assert_eq!(
        normalized["features"][0]["profile"],
        raw["features"][0]["profile"]
    );
    assert_eq!(normalized["features"][0]["height"], "thick");

    let doc = Document::from_json(RELATION_FIXTURE).unwrap();
    let reopened = Document::from_json(&doc.to_json().unwrap()).unwrap();
    let mut native_part = reopened.editable_root_part().unwrap();
    let unchanged = native_part.to_value().unwrap();
    let mut broken = native_part.parameters.clone();
    broken.insert("drift".into(), ParamValue::Number(1.0));
    let err = native_part.set_parameters(broken).unwrap_err().to_string();
    assert!(
        err.contains("saved relation #11") && err.contains("not horizontal"),
        "{err}"
    );
    assert_eq!(native_part.to_value().unwrap(), unchanged);
    assert!((native_part.evaluate().unwrap().volume() - volume).abs() < 1e-6);

    // This would have been a valid, visibly different wire without the
    // declared relationship. A silently projected or dropped link cannot pass.
    let mut unprotected = raw.clone();
    unprotected["parameters"]["drift"] = json!(1.0);
    unprotected
        .pointer_mut(RELATION_SKETCH)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("relations");
    assert!(
        Part::from_json(&unprotected.to_string())
            .unwrap()
            .evaluate()
            .is_ok()
    );

    // A generic feature edit may not silently replace the accepted set.
    let legacy_kind = Part::from_json(&unprotected.to_string())
        .unwrap()
        .features
        .remove(0)
        .kind;
    let err = history::apply(
        &mut native_part,
        HistoryCommand::Update {
            position: 0,
            kind: legacy_kind,
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("existing saved SketchV1 relations"), "{err}");
    assert_eq!(native_part.to_value().unwrap(), unchanged);

    // Reusing a bound curve ID for the other horizontal edge would still
    // satisfy the equation, but must not silently retarget the relation.
    let mut relabelled = raw.clone();
    let curves = relabelled
        .pointer_mut(&format!("{RELATION_SKETCH}/outer/curves"))
        .unwrap();
    curves[0]["id"] = json!(91);
    curves[2]["id"] = json!(71);
    let relabelled = Part::from_json(&relabelled.to_string()).unwrap();
    assert!(relabelled.evaluate().is_ok());
    let err = history::apply(
        &mut native_part,
        HistoryCommand::Update {
            position: 0,
            kind: relabelled.features[0].kind.clone(),
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("bound line #71 endpoints cannot be replaced"),
        "{err}"
    );
    assert_eq!(native_part.to_value().unwrap(), unchanged);

    let mut okay = native_part.parameters.clone();
    okay.insert("thick".into(), ParamValue::Number(7.0));
    native_part.set_parameters(okay).unwrap();
    let updated = native_part.to_value().unwrap();
    assert_eq!(
        updated["features"][0]["profile"],
        raw["features"][0]["profile"]
    );
    assert_eq!(updated["features"][0]["height"], "thick");
    assert!((native_part.evaluate().unwrap().volume() - volume * 7. / 6.5).abs() < 1e-6);
}

#[test]
fn persisted_relations_reject_unknown_fields_versions_and_invalid_references_on_read() {
    use qubite_cad::part::Part;

    let cases: &[(&str, Value, &str)] = &[
        (
            "/relations/version",
            json!(2),
            "unsupported SketchV1 relation version",
        ),
        (
            "/relations/items/0/type",
            json!("tangent"),
            "unknown variant",
        ),
        ("/relations/items/0/xy/0", json!("-20"), "invalid type"),
        (
            "/relations/items/0/point",
            json!(500),
            "point #500 does not exist",
        ),
        ("/relations/items/1/line", json!(171), "not a straight line"),
        ("/relations/items/1/id", json!(2), "duplicate"),
        (
            "/relations/next_relation_id",
            json!(19),
            "not below next_relation_id",
        ),
        (
            "/relations/items/0/xy/0",
            json!(-19.),
            "fixed point #11 requires",
        ),
        ("/points/2/xy/0", json!(21.), "not vertical"),
        ("/relations", Value::Null, "invalid type"),
    ];
    for (suffix, value, needle) in cases {
        let mut raw = persisted_relation_part();
        *raw.pointer_mut(&format!("{RELATION_SKETCH}{suffix}"))
            .unwrap() = value.clone();
        let err = Part::from_json(&raw.to_string()).unwrap_err().to_string();
        assert!(err.contains(needle), "{suffix}: {err}");
    }
    for suffix in ["/relations", "/relations/items/0"] {
        let mut raw = persisted_relation_part();
        raw.pointer_mut(&format!("{RELATION_SKETCH}{suffix}"))
            .unwrap()["unknown_future_data"] = json!({"payload": 37});
        let err = Part::from_json(&raw.to_string()).unwrap_err().to_string();
        assert!(err.contains("unknown field"), "{suffix}: {err}");
    }
    let mut disabled = persisted_relation_part();
    disabled["features"][0]["enabled"] = json!(false);
    disabled["rollback"] = json!(0);
    disabled["parameters"]["drift"] = json!(1.);
    let err = Part::from_json(&disabled.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("saved relation #11"), "{err}");
}

#[test]
fn cli_reopens_and_refuses_a_relation_breaking_parameter_write_without_geometry_flag() {
    let fixture = Fixture::new();
    let raw = persisted_relation_part();
    let path = fixture.write("saved.part.json", &raw);
    let bytes = fs::read(&path).unwrap();
    let change = |assignment| {
        Command::new(env!("CARGO_BIN_EXE_qubite-cad"))
            .args(["params", "set"])
            .arg(&path)
            .arg(assignment)
            .output()
            .unwrap()
    };
    let failed = change("drift=1");
    assert!(!failed.status.success(), "{failed:?}");
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("saved relation #11"),
        "{failed:?}"
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let okay = change("thick=7");
    assert!(okay.status.success(), "{okay:?}");
    let revised: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        revised["features"][0]["profile"],
        raw["features"][0]["profile"]
    );
    assert_eq!(revised["features"][0]["height"], "thick");
    let canonical = fixture.write(
        "saved.qcad.json",
        &serde_json::from_str::<Value>(RELATION_FIXTURE).unwrap(),
    );
    assert_size(&measure_json(&canonical)["size_mm"], [40., 24., 6.5]);
}

#[cfg(feature = "gui")]
#[test]
fn native_reopens_canonical_saved_relations_and_rejects_parameter_change_atomically() {
    use qubite_cad::gui::QcApp;

    let fixture = Fixture::new();
    let raw: Value = serde_json::from_str(RELATION_FIXTURE).unwrap();
    let source = fixture.write("source.qcad.json", &raw);
    let copy = fixture.0.join("native-copy.qcad.json");
    let mut original = QcApp::new(None);
    original.set_recent_path(fixture.0.join("recent.json"));
    original.load_part(&source).unwrap();
    original.save_part(&copy).unwrap();
    drop(original);

    let bytes = fs::read(&copy).unwrap();
    let mut reopened = QcApp::new(None);
    reopened.set_recent_path(fixture.0.join("reopened-recent.json"));
    reopened.load_part(&copy).unwrap();
    let part_before = reopened.part().unwrap().to_value().unwrap();
    let volume_before = reopened.volume().unwrap();
    assert!(!reopened.has_unsaved_changes());
    let err = reopened
        .set_parameter("drift", "1")
        .unwrap_err()
        .to_string();
    assert!(err.contains("saved relation #11"), "{err}");
    assert_eq!(reopened.part().unwrap().to_value().unwrap(), part_before);
    assert_eq!(reopened.volume().unwrap(), volume_before);
    assert!(!reopened.has_unsaved_changes());
    assert_eq!(fs::read(&copy).unwrap(), bytes);
    reopened.set_parameter("thick", "7").unwrap();
    assert!(reopened.has_unsaved_changes());
    assert!((reopened.volume().unwrap() - volume_before * 7. / 6.5).abs() < 1e-6);
    reopened.save_part(&copy).unwrap();
    let revised: Value = serde_json::from_slice(&fs::read(&copy).unwrap()).unwrap();
    assert_eq!(revised["root"], 7);
    assert_eq!(revised["next_component_id"], 19);
    assert_eq!(revised["next_instance_id"], 11);
    let part_after = revised.pointer(RELATION_PART).unwrap();
    assert_eq!(
        part_after["features"][0]["profile"],
        part_before["features"][0]["profile"]
    );
    assert_eq!(part_after["parameters"]["drift"], 0.0);
    assert_eq!(part_after["parameters"]["thick"], 7.0);
}

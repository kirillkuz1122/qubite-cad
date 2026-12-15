use std::f64::consts::PI;
use std::path::Path;
use std::process::Command;

use qubite_cad::exact_sketch::ExactCurve;
use qubite_cad::part::{FeatureKind, ParamValue, Part, Profile};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("../examples/parts/controller-cover-exact.json");

fn source() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn parse(value: &Value) -> Part {
    Part::from_json(&value.to_string()).unwrap()
}

fn sketch(part: &Part) -> &qubite_cad::exact_sketch::ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &part.features[0].kind
    else {
        panic!("lost sketch profile");
    };
    sketch
}

fn approx(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} ≠ {b} (tol {tol})");
}

fn area(width: f64, radius: f64) -> f64 {
    width * 48.0 - (4.0 - PI) * 25.0 - 48.0 * 25.0 - 2.0 * PI * radius * radius
}

#[test]
fn controller_profile_round_trips_named_anchors_and_builds_exact_area() {
    let mut part = Part::from_json(FIXTURE).unwrap();
    let resolved = sketch(&part).resolve().unwrap();
    assert_eq!(resolved.holes.len(), 3);
    assert_eq!(
        resolved
            .outer
            .curves
            .iter()
            .filter(|c| matches!(c.geometry, ExactCurve::Arc { .. }))
            .count(),
        4
    );
    approx(resolved.area_mm2, area(80.0, 2.5), 1e-8);
    approx(
        part.evaluate().unwrap().volume(),
        area(80.0, 2.5) * 3.0,
        1e-6,
    );
    let mut params = part.parameters.clone();
    params.insert("case_w".into(), ParamValue::Number(86.0));
    params.insert("mount_r".into(), ParamValue::Number(3.0));
    part.set_parameters(params).unwrap();
    let saved = part.to_value().unwrap();
    assert_eq!(
        saved["features"][0]["profile"]["sketch"]["points"][2]["id"],
        3
    );
    assert_eq!(
        saved["features"][0]["profile"]["sketch"]["points"][0]["xy"][0],
        "-case_w/2+corner_r"
    );
    assert_eq!(
        saved["features"][0]["profile"]["sketch"]["holes"][1]["curves"][0]["radius"],
        "mount_r"
    );
    let restored = parse(&saved);
    approx(
        restored.evaluate().unwrap().volume(),
        area(86.0, 3.0) * 3.0,
        1e-6,
    );
}

#[test]
fn oblique_frame_symmetric_placement_uses_profile_origin_then_feature_offset() {
    let mut value = source();
    let s = 1.0 / 2.0_f64.sqrt();
    value["features"][0]["profile"]["sketch"]["plane"] = json!({
        "origin":[3,4,5], "normal":[0,s,s], "x_axis":[1,0,0]
    });
    value["features"][0]["at"] = json!([10, 20, 30]);
    value["features"][0]["symmetric"] = json!(true);
    let solid = parse(&value).evaluate().unwrap();
    approx(solid.volume(), area(80.0, 2.5) * 3.0, 1e-6);
    let [min, max] = solid.bounding_box();
    approx((min.x + max.x) / 2.0, 13.0, 1e-6);
    approx((min.y + max.y) / 2.0, 24.0, 1e-6);
    approx((min.z + max.z) / 2.0, 35.0, 1e-6);
    approx(max.x - min.x, 80.0, 1e-6);
    value["features"][0]["on_plane"] = json!("xy");
    assert!(
        parse(&value)
            .evaluate()
            .unwrap_err()
            .to_string()
            .contains("conflicts")
    );
}

#[test]
fn degenerate_arcs_duplicate_ids_and_disconnected_ends_are_rejected() {
    let mut value = source();
    // Exactly the midpoint of the chord between bottom and right tangent points.
    value["features"][0]["profile"]["sketch"]["points"][2]["xy"] = json!([37.5, -21.5]);
    assert!(
        parse(&value)
            .evaluate()
            .unwrap_err()
            .to_string()
            .contains("degenerate")
    );
    let mut value = source();
    value["features"][0]["profile"]["sketch"]["holes"][2]["curves"][0]["id"] = json!(13);
    assert!(
        parse(&value)
            .evaluate()
            .unwrap_err()
            .to_string()
            .contains("duplicate curve ID")
    );
    let mut value = source();
    let clone_of_corner = json!({"id": 99, "xy": ["-case_w/2+corner_r", "-case_h/2"]});
    value["features"][0]["profile"]["sketch"]["points"]
        .as_array_mut()
        .unwrap()
        .push(clone_of_corner);
    value["features"][0]["profile"]["sketch"]["outer"]["curves"][7]["end"] = json!(99);
    assert!(
        parse(&value)
            .evaluate()
            .unwrap_err()
            .to_string()
            .contains("share anchor IDs")
    );
}

#[test]
fn named_edits_that_tangent_or_nest_holes_are_atomic() {
    let mut part = Part::from_json(FIXTURE).unwrap();
    let original = part.to_json().unwrap();
    let mut tangent = part.parameters.clone();
    tangent.insert(
        "mount_x".into(),
        ParamValue::Text("case_w/2-mount_r".into()),
    );
    assert!(
        part.set_parameters(tangent)
            .unwrap_err()
            .to_string()
            .contains("touch")
    );
    let mut nested = part.parameters.clone();
    nested.insert("mount_x".into(), ParamValue::Number(18.0));
    assert!(
        part.set_parameters(nested)
            .unwrap_err()
            .to_string()
            .contains("nested")
    );
    assert_eq!(part.to_json().unwrap(), original);
    let mut outside = part.parameters.clone();
    outside.insert("mount_x".into(), ParamValue::Number(90.0));
    assert!(
        part.set_parameters(outside)
            .unwrap_err()
            .to_string()
            .contains("strictly inside")
    );
    assert_eq!(part.to_json().unwrap(), original);
}

#[test]
fn two_complementary_arcs_can_form_one_exact_inner_wire() {
    let mut value = source();
    let sketch = &mut value["features"][0]["profile"]["sketch"];
    for (id, xy) in [
        (21, [6.0, 0.0]),
        (22, [0.0, 6.0]),
        (23, [-6.0, 0.0]),
        (24, [0.0, -6.0]),
    ] {
        sketch["points"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id,"xy":xy}));
    }
    sketch["holes"][0]["curves"] = json!([
        {"type":"arc","id":9,"start":21,"through":22,"end":23},
        {"type":"arc","id":10,"start":23,"through":24,"end":21}
    ]);
    let part = parse(&value);
    let expected = 80.0 * 48.0 - (4.0 - PI) * 25.0 - PI * 36.0 - 2.0 * PI * 6.25;
    approx(part.evaluate().unwrap().volume(), expected * 3.0, 1e-6);
}

#[test]
fn crossing_wire_is_rejected_before_kernel() {
    let mut value = source();
    // Bow tie instead of the inner screen rectangle.
    value["features"][0]["profile"]["sketch"]["holes"][0]["curves"] = json!([
        {"type":"line","id":9,"start":13,"end":15},
        {"type":"line","id":10,"start":15,"end":14},
        {"type":"line","id":11,"start":14,"end":16},
        {"type":"line","id":12,"start":16,"end":13}
    ]);
    let part = parse(&value);
    assert!(
        sketch(&part)
            .resolve()
            .unwrap_err()
            .to_string()
            .contains("crosses")
    );
}

#[test]
fn cli_validation_print_check_and_step_keep_cylindrical_surfaces() {
    let bin = env!("CARGO_BIN_EXE_qubite-cad");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parts/controller-cover-exact.json");
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("exact-cover-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for cmd in ["validate", "check-print"] {
        let run = Command::new(bin)
            .arg("--json")
            .arg(cmd)
            .arg(&fixture)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{cmd}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let result: Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(result["ok"], true, "{result}");
    }
    let output = dir.join("cover.stp");
    let run = Command::new(bin)
        .arg("build")
        .arg(fixture)
        .arg("--out")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let step = std::fs::read_to_string(output).unwrap();
    assert!(
        step.matches("CYLINDRICAL_SURFACE").count() >= 6,
        "STEP must preserve 4 outer arcs and 2 holes"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn three_point_major_arc_preserves_the_long_circular_segment() {
    let v = json!({
        "schema_version":2, "name":"Circular segment", "features":[
            {"id":1,"type":"extrude","height":2,"profile":{"type":"sketch_v1","sketch":{
                "points":[{"id":11,"xy":[1,0]},{"id":12,"xy":[0,-1]},{"id":13,"xy":[0,1]}],
                "outer":{"id":100,"curves":[
                    {"id":201,"type":"arc","start":11,"through":12,"end":13},
                    {"id":202,"type":"line","start":13,"end":11}
                ]}
            }}}
        ]
    });
    let part = parse(&v);
    let resolved = sketch(&part).resolve().unwrap();
    let ExactCurve::Arc { sweep_rad, .. } = resolved.outer.curves[0].geometry else {
        panic!("expected arc")
    };
    approx(sweep_rad, -1.5 * PI, 1e-12);
    approx(part.evaluate().unwrap().volume(), 1.5 * PI + 1.0, 1e-8);
}

#[test]
fn versioned_document_preserves_exact_profile_across_bindings_and_reload() {
    use qubite_cad::document::{Document, Pose};

    let mut doc = Document::new_assembly("Control panel").unwrap();
    let part = Part::from_json(FIXTURE).unwrap();
    let component = doc.add_part("Cover", part).unwrap();
    let instance = doc
        .add_instance(doc.root(), component, "Top cover", Pose::IDENTITY)
        .unwrap();
    doc.set_parameters(std::collections::BTreeMap::from([(
        "cover_width".into(),
        ParamValue::Number(86.0),
    )]))
    .unwrap();
    doc.bind_parameter(component, "case_w", "cover_width")
        .unwrap();
    let json = doc.to_json().unwrap();
    assert!(json.contains("sketch_v1"));
    assert!(json.contains("-case_w/2+corner_r"));
    let reopened = Document::from_json(&json).unwrap();
    let bodies = reopened.build_bodies().unwrap();
    assert_eq!(bodies[0].occurrence.path, vec![instance]);
    approx(bodies[0].solid.volume(), area(86.0, 2.5) * 3.0, 1e-6);
}

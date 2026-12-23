//! Stock-dependent bounds are resolved against the active prefix, never serialized.
use qubite_cad::part::Part;
use serde_json::{Value, json};
use std::f64::consts::PI;

fn project(cut: Value) -> Part {
    Part::from_json(&json!({"schema_version":2,"name":"Test","units":"mm","features":[{"id":1,"type":"box","size":[30,20,10],"at":[0,0,0]},cut]}).to_string()).unwrap()
}
fn cut(direction: &str) -> Value {
    json!({"id":2,"type":"through_all_cut","profile":{"type":"circle","radius":2},"direction":direction})
}
fn verify(p: &Part, vol: f64) {
    let s = p.evaluate().unwrap();
    assert!(
        (s.volume() - vol).abs() < 1e-5,
        "actual {}, expected {vol}",
        s.volume()
    );
}
#[test]
fn adaptive_spans_rebuild_save_and_suppress() {
    let mut p = project(cut("both"));
    verify(&p, 6000. - 40. * PI);
    p.features[0].set_param("size_z", 120.).unwrap();
    p.features[0].set_param("at_z", 350.).unwrap();
    verify(&p, 72000. - 480. * PI);
    let wire = p.to_value().unwrap();
    let f = &wire["features"][1];
    assert_eq!(f["type"], "through_all_cut");
    assert!(f.get("height").is_none());
    let mut reopened = Part::from_json(&wire.to_string()).unwrap();
    verify(&reopened, 72000. - 480. * PI);
    reopened.features[1].enabled = false;
    verify(&reopened, 72000.);
    reopened.features[1].enabled = true;
    verify(&reopened, 72000. - 480. * PI);
    assert!(reopened.features[1].set_param("height", 1.).is_err());
}
#[test]
fn one_side_preserves_material_behind_the_sketch_and_reverses() {
    for (dir, length) in [("forward", 3.), ("reverse", 7.), ("both", 10.)] {
        let mut f = cut(dir);
        f["at"] = json!([0, 0, 2]);
        verify(&project(f), 6000. - 4. * PI * length);
    }
    let mut f = cut("forward");
    f["at"] = json!([0, 0, 5]);
    assert!(project(f).evaluate().is_err(), "touch alone is not a cut");
    let mut f = cut("reverse");
    f["at"] = json!([0, 0, -100]);
    assert!(
        project(f).evaluate().is_err(),
        "do not cross a reverse-side empty half-space"
    );
    let mut f = cut("both");
    f["at"] = json!([50, 50, 0]);
    assert!(project(f).evaluate().is_err());
}
#[test]
fn tilted_frame_projects_every_corner_and_keeps_profile_origin() {
    let q = 0.5_f64.sqrt();
    let sketch = json!({"plane":{"origin":[1,1,0],"normal":[q,-q,0],"x_axis":[0,0,1]},
        "points":[{"id":1,"xy":[0,0]}],"outer":{"id":1,"curves":[{"type":"circle","id":1,"center":1,"radius":1}]}});
    let mut f = cut("both");
    f["profile"] = json!({"type":"sketch_v1","sketch":sketch});
    // Both cylinder ends exit the +/- Y faces of the box, whose separation is 20.
    verify(&project(f.clone()), 6000. - 20. * PI / q);
    f["on_plane"] = json!("xy");
    assert!(project(f).evaluate().is_err());
}
#[test]
fn rejects_ambiguous_formats_even_when_suppressed_and_pattern_refs() {
    let p = project(cut("both"));
    let mut v = p.to_value().unwrap();
    v["features"][1]["enabled"] = json!(false);
    for (field, value) in [
        ("height", json!(7)),
        ("mode", json!("add")),
        ("symmetric", json!(true)),
        ("direction", json!("typo")),
    ] {
        let mut bad = v.clone();
        bad["features"][1][field] = value;
        assert!(
            Part::from_json(&bad.to_string()).is_err(),
            "ignored invalid {field}"
        );
    }
    v["features"][1]["enabled"] = json!(true);
    v["features"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":3,"type":"linear_pattern","of":1,"dx":5,"dy":0,"dz":0,"count":2}));
    assert!(
        Part::from_json(&v.to_string()).unwrap().evaluate().is_err(),
        "transformed stock-dependent cutter must not be treated as a finite tool"
    );
}

#[test]
fn rejects_unrepresentable_placement_split_and_total_removal() {
    let mut bad = cut("both");
    bad["at"] = json!([0., 0., 1e100]);
    assert!(project(bad).evaluate().is_err());
    let mut split = cut("both");
    split["profile"] = json!({"type":"polygon","points":[[-1,-30],[1,-30],[1,30],[-1,30]]});
    assert!(
        project(split).evaluate().is_err(),
        "single-part history cannot keep two separate solids"
    );
    let mut all = cut("both");
    all["profile"] = json!({"type":"circle","radius":200});
    assert!(
        project(all).evaluate().is_err(),
        "cannot remove the entire part"
    );
}

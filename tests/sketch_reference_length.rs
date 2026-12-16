use qubite_cad::exact_sketch::constraints::Axis::{X, Y};
use qubite_cad::exact_sketch::relations::{RelationEdit as Edit, RelationId as R};
use qubite_cad::exact_sketch::{Curve, CurveId as C, ExactSketch};
use qubite_cad::history::{self, HistoryCommand, preview_relation_edits as preview};
use qubite_cad::part::{FeatureKind, ParamValue, Part, Profile};
use serde_json::{Value, json};

const RECT: &str = include_str!("fixtures/located-rectangular-extrusion.json");
const SKETCH: &str = "/features/0/profile/sketch";

fn sketch(part: &Part) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &part.features[0].kind
    else {
        panic!("expected exact sketch");
    };
    sketch
}

fn span(line: u32, axis: qubite_cad::exact_sketch::constraints::Axis, mm: f64) -> Edit {
    Edit::AddDimension {
        line: C(line),
        axis,
        mm,
    }
}

#[test]
fn measurement_never_enters_solver_and_updates_from_the_reopened_driver() {
    let source = Part::from_json(RECT).unwrap();
    assert_eq!(
        sketch(&source)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        8
    );
    let naked = preview(&source, 0, &[Edit::AddReferenceLength(C(3))]).unwrap();
    let naked_s = sketch(&naked);
    assert_eq!(naked_s.points, sketch(&source).points);
    assert!(naked_s.relations.as_ref().unwrap().items.is_empty());
    assert_eq!(naked_s.constraint_state(&[]).unwrap().degrees_of_freedom, 8);
    assert_eq!(naked_s.reference_length_mm(R(1)).unwrap(), 9.);

    let mut drivers = sketch(&source).suggest_axis_relations(true);
    drivers.extend([span(1, X, 42.5), span(2, Y, 16.25)]);
    let locked = preview(&source, 0, &drivers).unwrap();
    let locked_s = sketch(&locked);
    assert_eq!(
        locked_s.constraint_state(&[]).unwrap().degrees_of_freedom,
        0
    );
    assert!(
        preview(&locked, 0, &[span(3, X, 99.)]).is_err(),
        "never downgrade a driving edit"
    );
    assert!(
        preview(
            &locked,
            0,
            &[Edit::AddLength {
                line: C(3),
                mm: 99.
            }]
        )
        .is_err()
    );
    let added = preview(&locked, 0, &[Edit::AddReferenceLength(C(3))]).unwrap();
    let first = sketch(&added);
    assert_eq!(first.points, locked_s.points);
    assert_eq!(first.outer, locked_s.outer);
    assert_eq!(
        first.constraint_state(&[]).unwrap(),
        locked_s.constraint_state(&[]).unwrap()
    );
    assert_eq!(
        first.relations.as_ref().unwrap().items,
        locked_s.relations.as_ref().unwrap().items
    );
    assert_eq!(first.reference_length_mm(R(8)).unwrap(), 42.5);
    assert!(preview(&added, 0, &[Edit::SetDimension { id: R(8), mm: 99. }]).is_err());
    assert!(preview(&added, 0, &[Edit::AddReferenceLength(C(3))]).is_err());
    assert!(preview(&added, 0, &[Edit::AddReferenceLength(C(999))]).is_err());
    let v = added.to_value().unwrap();
    assert_eq!(
        v.pointer(SKETCH).unwrap()["relations"]["reference_lengths"],
        json!([{"id":8,"line":3}])
    );
    let text = added.to_json().unwrap();
    let opened = Part::from_json(&text).unwrap();
    assert_eq!(opened.to_value().unwrap(), v);
    let width = preview(&opened, 0, &[Edit::SetDimension { id: R(6), mm: 63. }]).unwrap();
    let next = sketch(&width);
    assert_eq!(next.reference_length_mm(R(8)).unwrap(), 63.);
    assert_eq!(next.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
    assert_eq!(next.outer, first.outer);
    assert_eq!(next.reference_lengths(), first.reference_lengths());
    assert_eq!(opened.to_json().unwrap(), text);
    let removed = preview(&width, 0, &[Edit::RemoveReferenceLength(R(8))]).unwrap();
    assert_eq!(sketch(&removed).points, next.points);
    assert_eq!(
        sketch(&removed).constraint_state(&[]).unwrap(),
        next.constraint_state(&[]).unwrap()
    );
    assert!(
        removed.to_value().unwrap().pointer(SKETCH).unwrap()["relations"]
            .get("reference_lengths")
            .is_none()
    );
    let new = preview(&removed, 0, &[Edit::AddReferenceLength(C(3))]).unwrap();
    assert_eq!(sketch(&new).reference_lengths()[0].id, R(9));
}

#[test]
fn malformed_references_are_rejected_without_retargeting_or_ignoring_metadata() {
    let bare = Part::from_json(RECT).unwrap();
    let with_ref = preview(&bare, 0, &[Edit::AddReferenceLength(C(1))]).unwrap();
    let baseline = with_ref.to_value().unwrap();
    for bad in [
        Value::Null,
        json!([{"id":0,"line":1}]),
        json!([{"id":2,"line":1}]),
        json!([{"id":1,"line":999}]),
        json!([{"id":1,"line":1,"mm":9.}]),
    ] {
        let mut raw = baseline.clone();
        raw["features"][0]["enabled"] = json!(false);
        raw.pointer_mut(SKETCH).unwrap()["relations"]["reference_lengths"] = bad.clone();
        assert!(Part::from_json(&raw.to_string()).is_err(), "{bad}");
    }
    for records in [
        json!([{"id":1,"line":1},{"id":2,"line":1}]),
        json!([{"id":1,"line":1},{"id":1,"line":3}]),
    ] {
        let mut raw = baseline.clone();
        let set = &mut raw.pointer_mut(SKETCH).unwrap()["relations"];
        set["next_relation_id"] = json!(3);
        set["reference_lengths"] = records;
        assert!(Part::from_json(&raw.to_string()).is_err());
    }
    let mut copy = with_ref.clone();
    let mut kind = with_ref.features[0].kind.clone();
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &mut kind
    else {
        panic!()
    };
    // Same watertight geometry, different ID-to-endpoint binding.
    for edge in &mut sketch.outer.curves {
        if let Curve::Line { id, .. } = edge {
            *id = match id.0 {
                1 => C(3),
                3 => C(1),
                _ => *id,
            };
        }
    }
    let err = history::apply(&mut copy, HistoryCommand::Update { position: 0, kind }).unwrap_err();
    assert!(
        err.to_string()
            .contains("bound segment cannot be retargeted"),
        "{err}"
    );
    assert_eq!(copy.to_value().unwrap(), baseline);
}

#[test]
fn reference_does_not_reinterpret_a_circle_or_generated_slot_side_as_a_regular_line() {
    let mut raw: Value = serde_json::from_str(RECT).unwrap();
    let s = raw.pointer_mut(SKETCH).unwrap();
    s["points"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":5,"xy":[3.,3.]}));
    s["holes"] = json!([{"id":2,"curves":[{"id":11,"type":"circle","center":5,"radius":1.}]}]);
    let circle = Part::from_json(&raw.to_string()).unwrap();
    assert!(preview(&circle, 0, &[Edit::AddReferenceLength(C(11))]).is_err());
    let bare = Part::from_json(RECT).unwrap();
    let slot = preview(
        &bare,
        0,
        &[Edit::AddStraightSlot {
            left_center: [2., 3.],
            width_mm: 1.,
            spacing_mm: 3.,
        }],
    )
    .unwrap();
    let side = sketch(&slot).straight_slot().unwrap().1.curves[0];
    assert!(preview(&slot, 0, &[Edit::AddReferenceLength(side)]).is_err());
}

#[test]
fn formulas_are_preserved_and_reevaluated_without_a_reference_driver() {
    let mut raw: Value = serde_json::from_str(RECT).unwrap();
    raw["parameters"] = json!({"lateral": 9.});
    let points = raw.pointer_mut(SKETCH).unwrap()["points"]
        .as_array_mut()
        .unwrap();
    for point in &mut points[1..3] {
        point["xy"][0] = json!("lateral");
    }
    let original = Part::from_json(&raw.to_string()).unwrap();
    let decorated = preview(&original, 0, &[Edit::AddReferenceLength(C(3))]).unwrap();
    let baseline = decorated.to_value().unwrap();
    assert_eq!(
        baseline.pointer(SKETCH).unwrap()["points"][1]["xy"][0],
        "lateral"
    );
    let s = sketch(&decorated);
    assert_eq!(s.points, sketch(&original).points);
    assert_eq!(s.reference_length_mm(R(1)).unwrap(), 9.);
    let mut changed = Part::from_json(&decorated.to_json().unwrap()).unwrap();
    let mut parameters = changed.parameters.clone();
    parameters.insert("lateral".into(), ParamValue::Number(12.));
    changed.set_parameters(parameters).unwrap();
    assert_eq!(sketch(&changed).reference_length_mm(R(1)).unwrap(), 12.);
    assert_eq!(
        changed.to_value().unwrap().pointer(SKETCH).unwrap()["points"][2]["xy"][0],
        "lateral"
    );
    assert!((changed.evaluate().unwrap().volume() - 144.).abs() < 1e-7);
    assert!(preview(&changed, 0, &[Edit::SetDimension { id: R(1), mm: 99. }]).is_err());
    assert_eq!(sketch(&changed).reference_length_mm(R(1)).unwrap(), 12.);
}

#[test]
fn reference_only_history_preserves_provisional_inference_without_reviving_removed_drivers() {
    let raw = Part::from_json(RECT).unwrap();
    let suggestions = sketch(&raw).suggest_axis_relations(true);
    assert_eq!(suggestions.len(), 5);
    let marked = preview(&raw, 0, &[Edit::AddReferenceLength(C(3))]).unwrap();
    let saved = Part::from_json(&marked.to_json().unwrap()).unwrap();
    assert!(
        sketch(&saved)
            .relations
            .as_ref()
            .unwrap()
            .reference_only_history
    );
    assert_eq!(sketch(&saved).suggest_axis_relations(true), suggestions);
    assert_eq!(
        sketch(&saved)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        8
    );
    let cleared = preview(&saved, 0, &[Edit::RemoveReferenceLength(R(1))]).unwrap();
    let reopened = Part::from_json(&cleared.to_json().unwrap()).unwrap();
    let set = sketch(&reopened).relations.as_ref().unwrap();
    assert!(set.reference_only_history && set.items.is_empty() && set.reference_lengths.is_empty());
    assert_eq!(set.next_relation_id, 2);
    assert_eq!(sketch(&reopened).suggest_axis_relations(true), suggestions);
    let had_driver = preview(&reopened, 0, &[Edit::AddHorizontal(C(1))]).unwrap();
    assert!(
        !sketch(&had_driver)
            .relations
            .as_ref()
            .unwrap()
            .reference_only_history
    );
    let mut forged = had_driver.to_value().unwrap();
    forged.pointer_mut(SKETCH).unwrap()["relations"]["reference_only_history"] = json!(true);
    assert!(Part::from_json(&forged.to_string()).is_err());
    let removed = preview(&had_driver, 0, &[Edit::Remove(R(2))]).unwrap();
    let reopened = Part::from_json(&removed.to_json().unwrap()).unwrap();
    assert!(
        sketch(&reopened)
            .relations
            .as_ref()
            .unwrap()
            .items
            .is_empty()
    );
    assert!(sketch(&reopened).suggest_axis_relations(true).is_empty());
}

#[test]
fn reference_wire_shape_is_map_only_and_keeps_strict_typed_keys() {
    use qubite_cad::exact_sketch::relations::ReferenceLength;
    for malformed in [
        "[1,3]",
        r#"{"id":1,"id":2,"line":3}"#,
        r#"{"id":1,"line":3,"line":4}"#,
        r#"{"id":1,"line":3,"value":9}"#,
    ] {
        assert!(
            serde_json::from_str::<ReferenceLength>(malformed).is_err(),
            "{malformed}"
        );
    }
    let base = Part::from_json(RECT).unwrap();
    let ref_part = preview(&base, 0, &[Edit::AddReferenceLength(C(3))])
        .unwrap()
        .to_value()
        .unwrap();
    for tuple_array in [json!([[1, 3]]), json!([{"id":1,"line":3},[1,3]])] {
        let mut malformed = ref_part.clone();
        malformed.pointer_mut(SKETCH).unwrap()["relations"]["reference_lengths"] = tuple_array;
        assert!(Part::from_json(&malformed.to_string()).is_err());
    }
    let mut malformed = ref_part.clone();
    malformed.pointer_mut(SKETCH).unwrap()["relations"] = json!([1,2,[],[{"id":1,"line":3}],true]);
    assert!(Part::from_json(&malformed.to_string()).is_err());
    for not_boolean in [Value::Null, json!(1), json!("true"), json!([])] {
        let mut malformed = ref_part.clone();
        malformed.pointer_mut(SKETCH).unwrap()["relations"]["reference_only_history"] = not_boolean;
        assert!(Part::from_json(&malformed.to_string()).is_err());
    }
}

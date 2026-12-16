use std::collections::BTreeSet;
use std::f64::consts::PI;

use qubite_cad::check::check_mesh;
use qubite_cad::document::Document;
use qubite_cad::exact_sketch::constraints::Axis::{X, Y};
use qubite_cad::exact_sketch::constraints::{Axis, AxisLock, Constraint, ConstraintError, solve};
use qubite_cad::exact_sketch::relations::{Relation, RelationEdit as Edit, RelationId as R};
use qubite_cad::exact_sketch::{CurveId as C, ExactSketch, PointId as P};
use qubite_cad::history::{self, HistoryCommand, preview_relation_edits as preview};
use qubite_cad::io::tessellate_mesh;
use qubite_cad::part::{FeatureKind, ParamValue, Part, Profile};
use serde_json::{Value, json};

const RECT: &str = include_str!("fixtures/located-rectangular-extrusion.json");
const PLATE: &str = include_str!("fixtures/persisted-linear-relations.qcad.json");

fn sketch(part: &Part) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &part.features[0].kind
    else {
        panic!("expected exact sketch")
    };
    sketch
}

fn span(line: u32, axis: Axis, mm: f64) -> Edit {
    Edit::AddDimension {
        line: C(line),
        axis,
        mm,
    }
}
fn offset(a: u32, b: u32, axis: Axis, mm: f64) -> Edit {
    Edit::AddPointDimension {
        start: P(a),
        end: P(b),
        axis,
        mm,
    }
}
fn change(id: u32, mm: f64) -> Edit {
    Edit::SetDimension { id: R(id), mm }
}
fn dof(s: &ExactSketch) -> usize {
    s.constraint_state(&[]).unwrap().degrees_of_freedom
}
fn near(x: f64, y: f64) {
    assert!((x - y).abs() < 1e-6, "{x} != {y}")
}

#[test]
fn anchored_rectangle_needs_two_dimensions_not_four_and_updates_in_place() {
    let source = Part::from_json(RECT).unwrap();
    let s = sketch(&source);
    assert_eq!(dof(s), 8); // Numeric equality alone is not a constraint.
    let infer = s.suggest_axis_relations(true);
    assert_eq!(infer.len(), 5);
    let aligned = s.solve_relation_edits(&infer, &[]).unwrap();
    assert_eq!(dof(&aligned), 2);
    // Top and left are directed backwards in the wire.
    let width = aligned.solve_relation_edit(span(3, X, 42.5), &[]).unwrap();
    let state = width.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 1);
    assert_eq!(state.locked_points, BTreeSet::from([P(1), P(2)]));
    assert_eq!(state.locked_curves, BTreeSet::from([C(1)]));
    assert!(!state.can_dimension(C(1), X));
    assert!(!state.can_dimension_points(P(4), P(2), X));
    assert!(state.can_dimension(C(2), Y));
    assert!(width.solve_relation_edit(span(1, X, 42.5), &[]).is_err());
    assert!(width.solve_relation_edit(span(1, X, 45.0), &[]).is_err());
    let mut edits = infer;
    edits.extend([span(3, X, 42.5), span(4, Y, 16.25)]);
    let part = preview(&source, 0, &edits).unwrap();
    let s = sketch(&part);
    assert_eq!(dof(s), 0);
    assert_eq!(s.constraint_state(&[]).unwrap().locked_curves.len(), 4);
    assert_eq!(s.points[2].xy, [42.5, 16.25]);
    assert_eq!(
        s.relations.as_ref().unwrap().items[5],
        Relation::Dimension {
            id: R(6),
            line: C(3),
            axis: X,
            delta_mm: -42.5
        }
    );
    let saved = part.to_json().unwrap();
    let part = Part::from_json(&saved).unwrap();
    let changed = preview(&part, 0, &[change(6, 50.)]).unwrap();
    assert_eq!(sketch(&changed).points[0].xy, [0., 0.]);
    assert_eq!(sketch(&changed).points[1].xy, [50., 0.]);
    assert_eq!(sketch(&changed).points[2].xy, [50., 16.25]);
    assert_eq!(sketch(&changed).points[3].xy, [0., 16.25]);
    near(changed.evaluate().unwrap().volume(), 50. * 16.25 * 2.);
    assert_eq!(part.to_json().unwrap(), saved);
    let freed = preview(&changed, 0, &[Edit::Remove(R(6))]).unwrap();
    assert_eq!(sketch(&freed).points, sketch(&changed).points);
    assert_eq!(dof(sketch(&freed)), 1);
    assert!(sketch(&freed).suggest_axis_relations(true).is_empty());
    let again = preview(&freed, 0, &[span(1, X, 51.)]).unwrap();
    let set = sketch(&again).relations.as_ref().unwrap();
    assert_eq!(set.items.last().unwrap().id(), R(8));
    assert_eq!(set.next_relation_id, 9);
}

#[test]
fn off_origin_keeps_translations_and_fix_uses_current_not_stale_coordinates() {
    let mut base = sketch(&Part::from_json(RECT).unwrap()).clone();
    for anchor in &mut base.points {
        anchor.xy[0] += 10.;
        anchor.xy[1] += 20.;
    }
    let mut edits = base.suggest_axis_relations(true);
    assert_eq!(edits.len(), 4);
    let aligned = base.solve_relation_edits(&edits, &[]).unwrap();
    assert_eq!(dof(&aligned), 4);
    let width = aligned.solve_relation_edit(span(1, X, 25.), &[]).unwrap();
    assert_eq!(dof(&width), 3);
    let sized = width.solve_relation_edit(span(2, Y, 12.), &[]).unwrap();
    assert_eq!(dof(&sized), 2);
    assert!(
        sized
            .constraint_state(&[])
            .unwrap()
            .locked_curves
            .is_empty()
    );
    assert_eq!(sized.points[0].xy, [2., 17.]); // preserve centroid, not a fake fixed point
    assert_eq!(sized.points[2].xy, [27., 29.]);
    edits.extend([
        span(1, X, 25.),
        span(2, Y, 12.),
        Edit::AddFixed(P(1)),
        change(5, 40.),
    ]);
    let result = base.solve_relation_edits(&edits, &[]).unwrap();
    assert_eq!(dof(&result), 0);
    assert_eq!(result.points[0].xy, [2., 17.]);
    assert_eq!(result.points[2].xy, [42., 29.]);
    assert_eq!(base.points[0].xy, [10., 20.]);
}

#[test]
fn point_offsets_locate_a_hole_and_diameter_is_a_real_independent_driver() {
    let mut raw: Value = serde_json::from_str(PLATE).unwrap();
    let feature = &mut raw["components"][0]["body"]["part"]["features"][0];
    feature["profile"]["sketch"]["plane"] =
        json!({"origin":[0,"-thick",0],"normal":[0,-1,0],"x_axis":[1,0,0]});
    let mut doc = Document::from_json(&raw.to_string()).unwrap();
    let source = doc.editable_root_part().unwrap();
    let outer = preview(
        &source,
        0,
        &[
            Edit::AddHorizontal(C(91)),
            Edit::AddVertical(C(108)),
            span(91, X, 52.),
            span(83, Y, 32.),
        ],
    )
    .unwrap();
    let state = sketch(&outer).constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 3); // centre x, y and radius
    assert_eq!(state.locked_curves.len(), 4);
    assert!(state.can_dimension_points(P(23), P(59), X));
    assert!(state.can_dimension_radius(C(171)));
    let positioned = preview(&outer, 0, &[offset(23, 59, X, 10.), offset(11, 59, Y, 14.)]).unwrap();
    let state = sketch(&positioned).constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 1);
    assert!(state.locked_points.contains(&P(59)));
    assert!(!state.locked_curves.contains(&C(171)));
    assert!(!state.can_dimension_points(P(11), P(59), X));
    assert!(preview(&positioned, 0, &[offset(11, 59, X, 42.)]).is_err());
    let complete = preview(
        &positioned,
        0,
        &[Edit::AddRadius {
            circle: C(171),
            mm: 2.5,
        }],
    )
    .unwrap();
    assert_eq!(dof(sketch(&complete)), 0);
    assert_eq!(sketch(&complete).points[4].xy, [22., 2.]);
    let solid = complete.evaluate().unwrap();
    near(solid.volume(), (52. * 32. - PI * 2.5 * 2.5) * 6.5);
    let [lo, hi] = solid.bounding_box();
    near(hi.x - lo.x, 52.);
    near(hi.y - lo.y, 6.5);
    near(hi.z - lo.z, 32.);
    let mesh = tessellate_mesh(&solid, 0.08).unwrap();
    let check = check_mesh(&mesh.positions, &mesh.indices, Some(solid.volume()));
    assert!(check.ok, "{check:?}");
    doc.replace_part(doc.root(), complete).unwrap();
    let restored = Document::from_json(&doc.to_json().unwrap())
        .unwrap()
        .editable_root_part()
        .unwrap();
    let frozen = restored.to_json().unwrap();
    let mut resized = preview(&restored, 0, &[change(29, 56.), change(33, 3.25)]).unwrap();
    // Rebuilding the width moves the hole by 4 mm: 10 mm inset remains.
    assert_eq!(sketch(&resized).points[4].xy, [26., 2.]);
    assert_eq!(dof(sketch(&resized)), 0);
    let mut params = resized.parameters.clone();
    params.insert("thick".to_string(), ParamValue::Number(8.));
    resized.set_parameters(params).unwrap();
    near(
        resized.evaluate().unwrap().volume(),
        (56. * 32. - PI * 3.25 * 3.25) * 8.,
    );
    let json = resized.to_value().unwrap();
    let f = &json["features"][0];
    assert_eq!(f["height"], "thick");
    assert_eq!(f["profile"]["sketch"]["plane"]["origin"][1], "-thick");
    assert_eq!(f["profile"]["sketch"]["points"][1]["xy"][1], "-12+drift");
    assert_eq!(f["profile"]["sketch"]["relations"]["next_relation_id"], 34);
    assert_eq!(f["id"], 52);
    for wrong in [
        change(33, 10.),
        change(31, 2.0),
        change(29, 9.0),
        change(32, 35.),
    ] {
        assert!(
            preview(&restored, 0, &[change(30, 33.), wrong]).is_err(),
            "{wrong:?}"
        );
        assert_eq!(restored.to_json().unwrap(), frozen);
    }
}

#[test]
fn protected_formula_fields_cannot_be_overridden_even_by_a_matching_radius() {
    let mut raw: Value = serde_json::from_str(PLATE).unwrap();
    let raw = &mut raw["components"][0]["body"]["part"];
    let s = &mut raw["features"][0]["profile"]["sketch"];
    s["points"][1]["xy"][0] = json!("4*thick-6");
    s["holes"][0]["curves"][0]["radius"] = json!("thick/2");
    let part = Part::from_json(&raw.to_string()).unwrap();
    let before = part.to_json().unwrap();
    let locks = [AxisLock {
        point: P(23),
        axis: X,
        mm: 20.,
    }];
    let state = sketch(&part)
        .constraint_state_with_radii(&locks, &[C(171)])
        .unwrap();
    assert!(!state.can_dimension_radius(C(171)));
    assert!(!state.can_dimension(C(71), X));
    assert!(preview(&part, 0, &[span(71, X, 40.)]).is_err());
    assert!(
        preview(
            &part,
            0,
            &[Edit::AddRadius {
                circle: C(171),
                mm: 3.25
            }]
        )
        .is_err()
    );
    let valid = preview(&part, 0, &[Edit::AddHorizontal(C(91)), span(83, Y, 28.)]).unwrap();
    let data = valid.to_value().unwrap();
    assert_eq!(
        data["features"][0]["profile"]["sketch"]["points"][1]["xy"][0],
        "4*thick-6"
    );
    assert_eq!(
        data["features"][0]["profile"]["sketch"]["holes"][0]["curves"][0]["radius"],
        "thick/2"
    );
    assert_eq!(part.to_json().unwrap(), before);
}

#[test]
fn rough_skew_outline_can_be_orthogonalized_and_dimensioned_but_never_guessed() {
    let mut base = sketch(&Part::from_json(RECT).unwrap()).clone();
    for (p, xy) in base
        .points
        .iter_mut()
        .zip([[0., 0.], [9., 0.1], [9.5, 6.], [0.4, 6.2]])
    {
        p.xy = xy;
    }
    assert_eq!(base.suggest_axis_relations(true), [Edit::AddFixed(P(1))]);
    let projected = base
        .solve_relation_edits(&[Edit::AddFixed(P(1)), span(1, X, 10.)], &[])
        .unwrap();
    assert_eq!(projected.points[1].xy, [10., 0.1]);
    assert_eq!(dof(&projected), 5);
    let edits = [
        Edit::AddFixed(P(1)),
        Edit::AddHorizontal(C(1)),
        Edit::AddVertical(C(2)),
        Edit::AddHorizontal(C(3)),
        Edit::AddVertical(C(4)),
        span(1, X, 56.),
        span(2, Y, 24.),
    ];
    let solved = base.solve_relation_edits(&edits, &[]).unwrap();
    assert_eq!(dof(&solved), 0);
    assert_eq!(solved.points[2].xy, [56., 24.]);
    assert_eq!(solved.resolve().unwrap().area_mm2, 56. * 24.);
}

#[test]
fn inconsistent_offset_cycles_and_collapsed_profiles_do_not_modify_source() {
    let base = sketch(&Part::from_json(RECT).unwrap()).clone();
    let before = base.clone();
    let edge = |a, b, delta_mm| Constraint::PointDimension {
        start: P(a),
        end: P(b),
        axis: X,
        delta_mm,
    };
    let equations = [edge(1, 2, 9.), edge(2, 3, 1.), edge(1, 3, 11.)];
    assert!(matches!(
        solve(&base, &equations),
        Err(ConstraintError::ContradictoryDimension { .. })
    ));
    let valid = [
        edge(1, 2, 9.),
        edge(2, 3, 1.),
        edge(1, 3, 10.),
        Constraint::Fixed {
            point: P(1),
            xy: [0., 0.],
        },
    ];
    let solved = solve(&base, &valid).unwrap();
    assert_eq!(solved.sketch.points[2].xy, [10., 6.]);
    let mut reversed = valid;
    reversed.reverse();
    assert_eq!(solve(&base, &reversed).unwrap(), solved);
    let mut fixed = valid.to_vec();
    fixed.push(Constraint::Fixed {
        point: P(3),
        xy: [13., 6.],
    });
    assert!(matches!(
        solve(&base, &fixed),
        Err(ConstraintError::ContradictoryDimension { .. })
    ));
    for mm in [0., -1., 1e-7, f64::NAN, f64::INFINITY, 2e6 + 1.] {
        assert!(base.solve_relation_edit(span(1, X, mm), &[]).is_err());
    }
    assert!(
        base.solve_relation_edits(&[Edit::AddVertical(C(1)), Edit::AddHorizontal(C(1))], &[])
            .is_err()
    );
    assert_eq!(base, before);
}

#[test]
fn signed_decimal_offsets_are_deterministic_and_idempotent_far_from_zero() {
    let mut base = sketch(&Part::from_json(RECT).unwrap()).clone();
    for p in &mut base.points {
        p.xy[0] += 987_654.125;
        p.xy[1] -= 501.105;
    }
    let mut edits = base.suggest_axis_relations(false);
    edits.extend([span(3, X, 28.45), span(4, Y, 7.55)]);
    let sized = base.solve_relation_edits(&edits, &[]).unwrap();
    assert_eq!(dof(&sized), 2);
    assert_eq!(
        sized.solve_relation_edit(change(5, 28.45), &[]).unwrap(),
        sized
    );
    let mut reversed = base.clone();
    reversed.points.reverse();
    let mut again = reversed.solve_relation_edits(&edits, &[]).unwrap();
    again.points.reverse();
    assert_eq!(again, sized);
    let restored: ExactSketch =
        serde_json::from_str(&serde_json::to_string(&sized).unwrap()).unwrap();
    restored.resolve().unwrap();
    let mut inconsistent = restored;
    for p in &mut inconsistent.points[1..=2] {
        p.xy[0] += 1e-7;
    }
    assert!(inconsistent.validate_relations().is_err());
}

#[test]
fn malformed_future_or_stale_drivers_fail_even_when_suppressed() {
    let source = Part::from_json(RECT).unwrap();
    let mut edits = sketch(&source).suggest_axis_relations(true);
    edits.extend([span(1, X, 12.), offset(2, 3, Y, 7.)]);
    let part = preview(&source, 0, &edits).unwrap();
    let original = part.to_json().unwrap();
    let mut raw = part.to_value().unwrap();
    raw["features"][0]["enabled"] = json!(false);
    raw["rollback"] = json!(0);
    for (row, key, value) in [
        (5, "delta_mm", json!(12.000001)),
        (5, "delta_mm", json!(-12.0)),
        (5, "delta_mm", json!("12")),
        (5, "axis", json!("z")),
        (5, "unknown_style", json!(42)),
        (5, "line", json!(0)),
        (6, "start", json!(1234)),
        (6, "id", json!(6)),
    ] {
        let mut invalid = raw.clone();
        invalid["features"][0]["profile"]["sketch"]["relations"]["items"][row][key] = value;
        assert!(
            Part::from_json(&invalid.to_string()).is_err(),
            "{row} {key}"
        );
    }
    let mut spoof = part.to_value().unwrap();
    let p = &mut spoof["features"][0]["profile"]["sketch"];
    p["points"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":17,"xy":[0.,0.]}));
    p["outer"]["curves"][0]["start"] = json!(17);
    p["outer"]["curves"][3]["end"] = json!(17);
    let replacement = Part::from_json(&spoof.to_string()).unwrap();
    let mut guarded = part.clone();
    assert!(
        history::apply(
            &mut guarded,
            HistoryCommand::Update {
                position: 0,
                kind: replacement.features[0].kind.clone()
            }
        )
        .is_err()
    );
    assert_eq!(guarded.to_json().unwrap(), original);
}

#[test]
fn downstream_cut_rebuilds_on_the_resized_exact_profile() {
    let mut raw: Value = serde_json::from_str(RECT).unwrap();
    raw["features"].as_array_mut().unwrap().push(json!({
        "type":"cylinder","id":81,"mode":"cut","radius":1.0,"height":4.0,"at":[4.,3.,-1.]
    }));
    let part = Part::from_json(&raw.to_string()).unwrap();
    let mut edits = sketch(&part).suggest_axis_relations(true);
    edits.extend([span(1, X, 60.), span(2, Y, 32.)]);
    let first = preview(&part, 0, &edits).unwrap();
    near(first.evaluate().unwrap().volume(), (60. * 32. - PI) * 2.);
    let reopened = Part::from_json(&first.to_json().unwrap()).unwrap();
    let changed = preview(&reopened, 0, &[change(6, 80.)]).unwrap();
    assert_eq!(changed.features[1].id, 81);
    near(changed.evaluate().unwrap().volume(), (80. * 32. - PI) * 2.);
    near(part.evaluate().unwrap().volume(), (9. * 6. - PI) * 2.);
}

#[test]
fn a_new_fix_cannot_silently_turn_an_existing_driver_into_a_redundant_constraint() {
    let source = Part::from_json(RECT).unwrap();
    let mut edits = sketch(&source).suggest_axis_relations(true);
    edits.push(span(1, X, 35.));
    let driven = preview(&source, 0, &edits).unwrap();
    let original = driven.to_json().unwrap();
    // This would over-constrain the width, even though coordinates agree.
    assert!(preview(&driven, 0, &[Edit::AddFixed(P(2))]).is_err());
    let mut raw = driven.to_value().unwrap();
    let set = &mut raw["features"][0]["profile"]["sketch"]["relations"];
    set["next_relation_id"] = json!(8);
    set["items"].as_array_mut().unwrap().insert(
        0,
        json!({
            "type":"dimension","id":7,"line":3,"axis":"x","delta_mm":-35.
        }),
    );
    let err = Part::from_json(&raw.to_string()).unwrap_err();
    assert!(err.to_string().contains("already determined"), "{err}");
    assert_eq!(driven.to_json().unwrap(), original);
    let stale = [AxisLock {
        point: P(3),
        axis: Y,
        mm: 77.,
    }];
    let s = sketch(&driven);
    assert!(s.constraint_state(&stale).is_err());
    assert!(s.solve_relation_edit(Edit::Remove(R(6)), &stale).is_err());
}

#[test]
fn invalid_circle_references_duplicate_radii_and_unknown_payload_are_not_lost() {
    let part = Document::from_json(PLATE)
        .unwrap()
        .editable_root_part()
        .unwrap();
    let driven = preview(
        &part,
        0,
        &[Edit::AddRadius {
            circle: C(171),
            mm: 3.3,
        }],
    )
    .unwrap();
    for (key, value) in [
        ("circle", json!(71)),
        ("mm", json!(3.4)),
        ("unknown", json!(42)),
    ] {
        let mut raw = driven.to_value().unwrap();
        raw["features"][0]["profile"]["sketch"]["relations"]["items"][3][key] = value;
        assert!(Part::from_json(&raw.to_string()).is_err());
    }
    let mut raw = driven.to_value().unwrap();
    let set = &mut raw["features"][0]["profile"]["sketch"]["relations"];
    set["next_relation_id"] = json!(29);
    set["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":28,"type":"radius","circle":171,"mm":3.3}));
    assert!(Part::from_json(&raw.to_string()).is_err());
    let mut replacement = driven.to_value().unwrap();
    let s = &mut replacement["features"][0]["profile"]["sketch"];
    s["points"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":60,"xy":[6.,0.]}));
    s["holes"][0]["curves"][0]["center"] = json!(60);
    let replacement = Part::from_json(&replacement.to_string()).unwrap();
    let mut original = driven.clone();
    assert!(
        history::apply(
            &mut original,
            HistoryCommand::Update {
                position: 0,
                kind: replacement.features[0].kind.clone()
            }
        )
        .is_err()
    );
    assert_eq!(original.to_json().unwrap(), driven.to_json().unwrap());
}

#[test]
fn shipped_plate_keeps_both_insets_after_width_change_and_refuses_colliding_bores() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/documents/dimensioned-plate.qcad.json");
    let (doc, source) = Document::open_project(&path).unwrap();
    let original = doc.editable_root_part().unwrap();
    let part = preview(&original, 0, &[change(6, 84.)]).unwrap();
    for (plate, width) in [(&original, 60.), (&part, 84.)] {
        let s = sketch(plate);
        assert_eq!(dof(s), 0);
        assert_eq!(s.constraint_state(&[]).unwrap().locked_curves.len(), 6);
        assert_eq!(s.points[4].xy, [8., 16.]);
        assert_eq!(s.points[5].xy, [width - 8., 16.]);
        let solid = plate.evaluate().unwrap();
        near(solid.volume(), (width * 32. - 2. * PI * 2.5 * 2.5) * 4.);
        let mesh = tessellate_mesh(&solid, 0.05).unwrap();
        let check = check_mesh(&mesh.positions, &mesh.indices, Some(solid.volume()));
        assert!(check.ok, "{check:?}");
    }
    assert!(preview(&original, 0, &[change(6, 20.)]).is_err()); // distance 4 < diameter 5
    assert_eq!(std::fs::read_to_string(path).unwrap(), source);
}

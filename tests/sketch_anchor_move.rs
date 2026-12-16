use qubite_cad::document::Document;
use qubite_cad::exact_sketch::{
    CurveId as C, ExactSketch, MAX_COORD_MM, PointId as P,
    constraints::{AnchorMove, AnchorMoveError, Axis, AxisLock},
    relations::{Relation, RelationEdit as E},
};
use qubite_cad::history::{
    SketchEditIntent as Intent, preview_relation_edits as relate, preview_sketch_edits as preview,
};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::{Value, json};

const HV: [E; 4] = [
    E::AddHorizontal(C(1)),
    E::AddVertical(C(2)),
    E::AddHorizontal(C(3)),
    E::AddVertical(C(4)),
];
const A: P = P(1);
const TOP: P = P(3);

fn rectangle(at: [f64; 2], width: f64, height: f64) -> [[f64; 2]; 4] {
    [
        at,
        [at[0] + width, at[1]],
        [at[0] + width, at[1] + height],
        [at[0], at[1] + height],
    ]
}

fn input(points: [[f64; 2]; 4]) -> Value {
    json!({
      "schema_version":2,"name":"Editable plate","units":"mm","parameters":{"thickness":5.0,"right_x":48.0},
      "features":[{"type":"extrude","id":8,"height":"thickness","profile":{"type":"sketch_v1","sketch":{
          "points":points.into_iter().enumerate().map(|(i,xy)|json!({"id":i+1,"xy":xy})).collect::<Vec<_>>(),
          "outer":{"id":1,"curves":[
            {"type":"line","id":1,"start":1,"end":2},{"type":"line","id":2,"start":2,"end":3},
            {"type":"line","id":3,"start":3,"end":4},{"type":"line","id":4,"start":4,"end":1}
          ]}
      }}}]
    })
}

fn parse(v: Value) -> Part {
    Part::from_json(&v.to_string()).unwrap()
}

fn sketch(part: &Part) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &part.features[0].kind
    else {
        panic!("expected an exact profile")
    };
    sketch
}

fn coords(s: &ExactSketch) -> Vec<[f64; 2]> {
    s.points.iter().map(|p| p.xy).collect()
}

fn dim(line: u32, axis: Axis, mm: f64) -> E {
    E::AddDimension {
        line: C(line),
        axis,
        mm,
    }
}
fn move_to(x: f64, y: f64) -> Intent {
    Intent::MoveAnchor(AnchorMove {
        point: TOP,
        target_xy: [x, y],
    })
}

fn pinned_width(part: &Part) -> Part {
    let mut edits = HV.to_vec();
    edits.extend([E::AddFixed(A), dim(3, Axis::X, 60.)]);
    relate(part, 0, &edits).unwrap()
}

#[test]
fn floating_sized_rectangle_translates_without_inventing_a_lock_or_using_a_moving_seed() {
    let part = parse(input(rectangle([12., 8.], 60., 30.)));
    let mut edits = HV.to_vec();
    edits.extend([dim(3, Axis::X, 60.), dim(2, Axis::Y, 30.)]);
    let prior = relate(&part, 0, &edits).unwrap();
    let base = sketch(&prior);
    assert_eq!(base.constraint_state(&[]).unwrap().degrees_of_freedom, 2);
    let plan = base.prepare_anchor_move(TOP, &[]).unwrap();
    assert_eq!(plan.origin(), [72., 38.]);
    assert_eq!(plan.free_axes(), [true, true]);
    assert_eq!(plan.preview_points([79., 61.]).unwrap()[0].xy, [19., 31.]);
    let moved = plan.apply([75., 50.]).unwrap();
    assert_eq!(coords(&moved), rectangle([15., 20.], 60., 30.));
    assert_eq!(moved.relations, base.relations);
    assert_eq!(moved.outer, base.outer);
    assert_eq!(moved.plane, base.plane);
    let state = moved.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 2);
    assert!(state.locked_points.is_empty());
    assert_eq!(coords(base), rectangle([12., 8.], 60., 30.));
}

#[test]
fn one_axis_pinned_reuses_signed_equalities_without_touching_a_different_component() {
    let base = pinned_width(&parse(input(rectangle([0., 0.], 60., 30.))));
    let before = sketch(&base);
    let saved = before.relations.as_ref().unwrap();
    assert!(
        matches!(saved.items.last().unwrap(),Relation::Dimension {delta_mm, ..} if *delta_mm == -60.)
    );
    let plan = before.prepare_anchor_move(TOP, &[]).unwrap();
    assert_eq!(plan.free_axes(), [false, true]);
    let only_moved_y = plan.apply([84., 47.]).unwrap();
    assert_eq!(coords(&only_moved_y), rectangle([0., 0.], 60., 47.));
    assert_eq!(only_moved_y.relations, before.relations);
    assert_eq!(
        only_moved_y
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        1
    );
    assert!(matches!(
        plan.apply([100., 30.]),
        Err(AnchorMoveError::NoMovement)
    ));
}

#[test]
fn unequal_skew_edges_retain_signed_offsets_and_existing_formula_anchors() {
    let mut raw = input([[0., 0.], [60., 0.], [48., 30.], [11., 30.]]);
    let set = [
        E::AddFixed(A),
        HV[0],
        HV[2],
        dim(1, Axis::X, 60.),
        dim(3, Axis::X, 37.),
    ];
    let numeric = relate(&parse(raw.clone()), 0, &set).unwrap();
    let move_both = preview(&numeric, 0, &[move_to(56., 42.)]).unwrap();
    assert_eq!(
        coords(sketch(&move_both)),
        [[0., 0.], [60., 0.], [56., 42.], [19., 42.]]
    );
    assert_eq!(sketch(&move_both).relations, sketch(&numeric).relations);

    raw["features"][0]["profile"]["sketch"]["points"][2]["xy"][0] = json!("right_x");
    let with_formula = relate(&parse(raw), 0, &set).unwrap();
    let protected = [AxisLock {
        point: TOP,
        axis: Axis::X,
        mm: 48.,
    }];
    assert_eq!(
        sketch(&with_formula)
            .prepare_anchor_move(TOP, &protected)
            .unwrap()
            .free_axes(),
        [false, true]
    );
    let moved = preview(&with_formula, 0, &[move_to(64., 42.)]).unwrap();
    assert_eq!(
        coords(sketch(&moved)),
        [[0., 0.], [60., 0.], [48., 42.], [11., 42.]]
    );
    let value = moved.to_value().unwrap();
    assert_eq!(value["features"][0]["height"], "thickness");
    assert_eq!(
        value["features"][0]["profile"]["sketch"]["points"][2]["xy"][0],
        "right_x"
    );
    assert_eq!(moved.features[0].id, 8);
    assert_eq!(coords(sketch(&parse(value))), coords(sketch(&moved)));
}

#[test]
fn canonical_chart_retains_a_decimal_span_when_dragging_from_far_away_to_zero() {
    let mut edits = HV.to_vec();
    edits.push(dim(3, Axis::X, 0.1));
    let part = relate(
        &parse(input(rectangle([100_000.3, 15.], 0.1, 2.))),
        0,
        &edits,
    )
    .unwrap();
    let base = sketch(&part);
    let candidate = base
        .prepare_anchor_move(TOP, &[])
        .unwrap()
        .apply([0., 17.])
        .unwrap();
    assert_eq!(candidate.points[3].xy[0], -0.1);
    assert_eq!(candidate.points[2].xy[0], 0.);
    assert_eq!(candidate.relations, base.relations);
    candidate.validate_relations().unwrap();
}

#[test]
fn no_motion_collapse_winding_reversal_and_unsupported_are_distinct() {
    let raw = parse(input(rectangle([0., 0.], 60., 30.)));
    let base = pinned_width(&raw);
    let start = sketch(&base);
    let full = relate(&base, 0, &[dim(2, Axis::Y, 30.)]).unwrap();
    assert!(matches!(
        sketch(&full).prepare_anchor_move(TOP, &[]),
        Err(AnchorMoveError::Locked(_))
    ));
    let plan = start.prepare_anchor_move(TOP, &[]).unwrap();
    assert!(matches!(
        plan.apply([60., 0.]),
        Err(AnchorMoveError::InvalidSketch(_))
    ));
    assert!(matches!(
        plan.apply([60., -2.]),
        Err(AnchorMoveError::ReversedContour)
    ));
    assert!(matches!(
        plan.apply([60., MAX_COORD_MM + 1.]),
        Err(AnchorMoveError::OutsideBounds)
    ));
    assert!(matches!(
        plan.apply([60., f64::NAN]),
        Err(AnchorMoveError::OutsideBounds)
    ));
    let no_curve_match = start.prepare_anchor_move(P(50), &[]);
    assert!(matches!(no_curve_match, Err(AnchorMoveError::NotVertex(_))));
    assert_eq!(coords(start), rectangle([0., 0.], 60., 30.));

    let nonlinear = relate(
        &raw,
        0,
        &[E::AddLength {
            line: C(1),
            mm: 60.,
        }],
    )
    .unwrap();
    assert!(matches!(
        sketch(&nonlinear).prepare_anchor_move(TOP, &[]),
        Err(AnchorMoveError::Unsupported)
    ));
    let curved =
        Part::from_json(include_str!("../web/test/fixtures/desktop-arc-part.json")).unwrap();
    assert!(matches!(
        sketch(&curved).prepare_anchor_move(P(11), &[]),
        Err(AnchorMoveError::Unsupported)
    ));
}

#[test]
fn native_history_replays_mixed_intents_atomically_without_serializing_the_pointer() {
    let part = pinned_width(&parse(input(rectangle([0., 0.], 60., 30.))));
    let before = part.to_json().unwrap();
    let n = sketch(&part).relations.as_ref().unwrap().next_relation_id;
    let done = preview(
        &part,
        0,
        &[move_to(90., 42.), Intent::Relation(dim(2, Axis::Y, 47.))],
    )
    .unwrap();
    let s = sketch(&done);
    assert_eq!(coords(s), rectangle([0., 0.], 60., 47.));
    assert_eq!(s.relations.as_ref().unwrap().next_relation_id, n + 1);
    assert_eq!(s.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
    assert!((done.evaluate().unwrap().volume() - 60. * 47. * 5.).abs() < 1e-7);
    let encoded = done.to_json().unwrap();
    assert!(!encoded.contains("target_xy") && !encoded.contains("move_anchor"));
    assert!(
        preview(
            &part,
            0,
            &[
                move_to(90., 42.),
                Intent::Relation(dim(2, Axis::Y, 47.)),
                move_to(60., 50.)
            ]
        )
        .is_err()
    );
    assert_eq!(part.to_json().unwrap(), before);
}

#[test]
fn failed_dependent_rebuild_cannot_change_the_saved_source() {
    let accepted = pinned_width(&parse(input(rectangle([0., 0.], 60., 30.))));
    let mut v = accepted.to_value().unwrap();
    v["features"].as_array_mut().unwrap().push(json!({
      "id":22,"type":"box","at":[20,28,2],"size":[2,1,2],"mode":"intersect"
    }));
    let part = parse(v);
    assert!((part.evaluate().unwrap().volume() - 4.).abs() < 1e-7);
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("anchor-drag-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("accepted.qcad.json");
    Document::import_part(part.clone())
        .unwrap()
        .save_new(&path)
        .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let candidate = preview(&part, 0, &[move_to(60., 23.)]).unwrap();
    assert!(candidate.evaluate().is_err());
    assert_eq!(candidate.evaluate_report().failed_at, Some(1));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(coords(sketch(&part)), rectangle([0., 0.], 60., 30.));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn empty_canvas_and_legacy_relation_edits_refuse_before_formula_replay() {
    // Legacy relation edits already reject an empty batch before entering
    // the solver. The typed canvas wrapper must retain that contract even
    // when the document has formula-bound geometry.
    let mut raw = input(rectangle([0.0, 0.0], 48.0, 20.0));
    raw["features"][0]["profile"]["sketch"]["points"][2]["xy"][0] = json!("right_x");
    let part = parse(raw);
    let original = part.to_json().unwrap();
    for result in [relate(&part, 0, &[]), preview(&part, 0, &[])] {
        assert!(matches!(
            result,
            Err(qubite_cad::error::CadError::InvalidParameter(message))
                if message == "sketch edits require an active feature and at least one operation"
        ));
    }
    assert_eq!(part.to_json().unwrap(), original);
}

use qubite_cad::document::Document;
use qubite_cad::exact_sketch::{
    CurveId as C, ExactSketch, PointId as P,
    constraints::{Axis, AxisLock, Constraint, ConstraintError, ConstraintStatus, solve},
    relations::{Relation, RelationEdit as E, RelationId as R},
};
use qubite_cad::history::{self, HistoryCommand, preview_relation_edits as preview};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::{Value, json};

fn triangle(at: [f64; 2]) -> Part {
    let points = [[0., 0.], [3., 0.], [3., 4.]].map(|[x, y]| [x + at[0], y + at[1]]);
    Part::from_json(
        &json!({
            "schema_version":2,"name":"Triangular spacer","units":"mm",
            "parameters":{"thickness":2.0},
            "features":[{"id":15,"name":"Base","type":"extrude","height":"thickness",
                "profile":{"type":"sketch_v1","sketch":{
                    "points":[
                        {"id":11,"xy":points[0]},{"id":29,"xy":points[1]},{"id":37,"xy":points[2]}
                    ],"outer":{"id":4,"curves":[
                        {"type":"line","id":41,"start":11,"end":29},
                        {"type":"line","id":47,"start":29,"end":37},
                        {"type":"line","id":53,"start":37,"end":11}
                    ]}
                }}
            }]
        })
        .to_string(),
    )
    .unwrap()
}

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

fn len(s: &ExactSketch, i: usize, j: usize) -> f64 {
    let [a, b] = [i, j].map(|k| s.points[k].xy);
    (b[0] - a[0]).hypot(b[1] - a[1])
}
fn dof(s: &ExactSketch) -> usize {
    s.constraint_state(&[]).unwrap().degrees_of_freedom
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-8, "{a} != {b}")
}
fn length(line: u32, mm: f64) -> E {
    E::AddLength { line: C(line), mm }
}
fn set(id: u32, mm: f64) -> E {
    E::SetDimension { id: R(id), mm }
}
fn bed() -> [E; 3] {
    [
        E::AddFixed(P(11)),
        E::AddHorizontal(C(41)),
        E::AddDimension {
            line: C(41),
            axis: Axis::X,
            mm: 3.,
        },
    ]
}

#[test]
fn true_length_on_a_fixed_3_4_5_triangle_couples_both_coordinates() {
    let part = triangle([0., 0.]);
    let anchored = preview(&part, 0, &bed()).unwrap();
    assert_eq!(dof(sketch(&anchored)), 2);
    let (line, other) = (C(53), C(47));
    let s = sketch(&anchored);
    assert!(!s.constraint_state(&[]).unwrap().can_dimension_length(C(41)));
    assert!(s.constraint_state(&[]).unwrap().can_dimension_length(line));
    let sloped = preview(&anchored, 0, &[length(53, 5.)]).unwrap();
    assert_eq!(dof(sketch(&sloped)), 1);
    assert_eq!(sketch(&sloped).points, s.points);
    let state = sketch(&sloped).constraint_state(&[]).unwrap();
    assert!(!state.can_dimension_length(line));
    assert!(state.can_dimension_length(other));
    assert_eq!(state.locked_curves.len(), 1);

    let exact = preview(&sloped, 0, &[length(47, 4.)]).unwrap();
    assert_eq!(dof(sketch(&exact)), 0);
    assert_eq!(
        sketch(&exact)
            .constraint_state(&[])
            .unwrap()
            .locked_curves
            .len(),
        3
    );
    let doc = Document::import_part(exact).unwrap();
    let restored = Document::from_json(&doc.to_json().unwrap())
        .unwrap()
        .editable_root_part()
        .unwrap();
    let resized = preview(&restored, 0, &[set(4, 6.)]).unwrap();
    let s = sketch(&resized);
    let x = 29. / 6.;
    let y = (36.0_f64 - x * x).sqrt();
    assert_eq!(s.points[0].xy, [0., 0.]);
    assert_eq!(s.points[1].xy, [3., 0.]);
    near(s.points[2].xy[0], x);
    near(s.points[2].xy[1], y);
    near(len(s, 0, 2), 6.);
    near(len(s, 1, 2), 4.);
    assert_eq!(dof(s), 0);
    near(resized.evaluate().unwrap().volume(), 3. * y);
    let value = resized.to_value().unwrap();
    assert_eq!(value["features"][0]["height"], "thickness");
    let saved = s.relations.as_ref().unwrap();
    assert_eq!(saved.next_relation_id, 6);
    assert_eq!(
        saved.items[3],
        Relation::Length {
            id: R(4),
            line,
            mm: 6.
        }
    );
    assert_eq!(sketch(&restored).points[2].xy, [3., 4.]);

    let removed = preview(&resized, 0, &[E::Remove(R(4))]).unwrap();
    assert_eq!(sketch(&removed).points, s.points);
    assert_eq!(dof(sketch(&removed)), 1);
    let readded = preview(&removed, 0, &[length(53, 6.25)]).unwrap();
    assert_eq!(
        sketch(&readded)
            .relations
            .as_ref()
            .unwrap()
            .items
            .last()
            .unwrap()
            .id(),
        R(6)
    );
}

#[test]
fn floating_triangle_keeps_two_translations_and_rotation_after_three_true_lengths() {
    let part = triangle([12., 31.]);
    let saved = preview(&part, 0, &[length(41, 3.), length(47, 4.), length(53, 5.)]).unwrap();
    let s = sketch(&saved);
    let state = s.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 3);
    assert!(state.locked_points.is_empty());
    assert!(state.locked_curves.is_empty());

    let resized = preview(&saved, 0, &[set(3, 4.8)]).unwrap();
    let moved = sketch(&resized);
    assert_eq!(dof(moved), 3);
    near(len(moved, 0, 1), 3.);
    near(len(moved, 1, 2), 4.);
    near(len(moved, 2, 0), 4.8);
    for axis in 0..2 {
        near(
            s.points.iter().map(|p| p.xy[axis]).sum(),
            moved.points.iter().map(|p| p.xy[axis]).sum(),
        );
    }
    assert_eq!(
        sketch(&Part::from_json(&resized.to_json().unwrap()).unwrap()),
        moved
    );
}

#[test]
fn verified_fixed_projection_and_a_numerical_failure_are_different() {
    let part = triangle([0., 0.]);
    let s = sketch(&part);
    let hard = [
        Constraint::Fixed {
            point: P(11),
            xy: [0., 0.],
        },
        Constraint::PointDimension {
            start: P(11),
            end: P(37),
            axis: Axis::X,
            delta_mm: 3.,
        },
    ];
    let mut rows = hard.to_vec();
    rows.push(Constraint::Length {
        line: C(53),
        mm: 2.,
    });
    assert!(matches!(
        solve(s, &rows),
        Err(ConstraintError::ImpossibleLength {
            lower_bound: 3.0,
            ..
        })
    ));
    *rows.last_mut().unwrap() = Constraint::Length {
        line: C(53),
        mm: 3.,
    };
    assert!(matches!(
        solve(s, &rows),
        Err(ConstraintError::SingularLength)
    ));
    *rows.last_mut().unwrap() = Constraint::Length {
        line: C(53),
        mm: 5.,
    };
    assert_eq!(
        solve(s, &rows).unwrap().status,
        ConstraintStatus::UnderConstrained {
            degrees_of_freedom: 2
        }
    );
    let hard = preview(&part, 0, &bed()).unwrap();
    for mm in [3., 4., 2.] {
        assert!(preview(&hard, 0, &[length(41, mm)]).is_err());
    }

    let triangle = preview(&part, 0, &[length(41, 3.), length(47, 4.), length(53, 5.)]).unwrap();
    let before = triangle.to_json().unwrap();
    for mm in [7., 7.1] {
        let error = preview(&triangle, 0, &[set(3, mm)]).unwrap_err();
        assert!(!error.to_string().contains("fixed projections"), "{error}");
        assert_eq!(triangle.to_json().unwrap(), before);
    }
}

#[test]
fn independent_x_y_projection_uses_the_length_tangent_space() {
    let part = triangle([0., 0.]);
    let s = preview(&part, 0, &[E::AddFixed(P(11)), length(53, 5.)]).unwrap();
    let state = sketch(&s).constraint_state(&[]).unwrap();
    assert!(state.can_dimension(C(53), Axis::X));
    assert!(state.can_dimension(C(53), Axis::Y));
    let s = preview(
        &s,
        0,
        &[E::AddPointDimension {
            start: P(11),
            end: P(37),
            axis: Axis::X,
            mm: 4.,
        }],
    )
    .unwrap();
    let sketch = sketch(&s);
    near(sketch.points[2].xy[0], 4.);
    near(sketch.points[2].xy[1], 3.);
    let state = sketch.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 2);
    assert!(state.locked_points.contains(&P(37)));
    assert!(state.locked_curves.contains(&C(53)));
    assert!(!state.can_dimension(C(53), Axis::Y)); // Implied by X + true length.
}

#[test]
fn formula_locks_remain_exact_and_unrelated_points_do_not_move() {
    let mut raw = triangle([0., 0.]).to_value().unwrap();
    raw["parameters"]["end_x"] = json!(3.);
    raw["features"][0]["profile"]["sketch"]["points"][2]["xy"][0] = json!("end_x");
    let part = Part::from_json(&raw.to_string()).unwrap();
    let candidate = preview(&part, 0, &[E::AddFixed(P(11)), length(53, 6.)]).unwrap();
    let s = sketch(&candidate);
    assert_eq!(s.points[2].xy[0], 3.);
    near(s.points[2].xy[1], 27.0_f64.sqrt());
    assert_eq!(s.points[1], sketch(&part).points[1]);
    assert!(
        s.constraint_state(&[AxisLock {
            point: P(37),
            axis: Axis::X,
            mm: 3.
        }])
        .is_ok()
    );
    let stored = candidate.to_value().unwrap();
    assert_eq!(
        stored["features"][0]["profile"]["sketch"]["points"][2]["xy"][0],
        "end_x"
    );
    let mut fresh = Part::from_json(&stored.to_string()).unwrap();
    let mut bad = fresh.parameters.clone();
    bad.insert("end_x".into(), qubite_cad::part::ParamValue::Number(4.0));
    assert!(fresh.set_parameters(bad).is_err());
    assert_eq!(fresh.to_value().unwrap(), stored);
}

#[test]
fn reader_rejects_stale_duplicate_unknown_and_retargeted_lengths_without_moving_geometry() {
    let part = preview(&triangle([0., 0.]), 0, &[length(53, 5.)]).unwrap();
    let orig = part.to_value().unwrap();
    let stored: Value = orig["features"][0]["profile"]["sketch"]["relations"]["items"][0].clone();
    assert_eq!(stored, json!({"type":"length","id":1,"line":53,"mm":5.}));
    for (key, value) in [
        ("mm", json!(5.00001)),
        ("mm", json!(-5.)),
        ("mm", json!("5")),
        ("metadata", json!(true)),
        ("line", json!(99)),
    ] {
        let mut raw = orig.clone();
        raw["features"][0]["enabled"] = json!(false);
        raw["rollback"] = json!(0);
        raw["features"][0]["profile"]["sketch"]["relations"]["items"][0][key] = value;
        assert!(Part::from_json(&raw.to_string()).is_err(), "{key}");
    }
    let mut raw = orig.clone();
    let rel = &mut raw["features"][0]["profile"]["sketch"]["relations"];
    rel["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"length","id":2,"line":53,"mm":5.}));
    rel["next_relation_id"] = json!(3);
    assert!(Part::from_json(&raw.to_string()).is_err());

    let mut raw = orig.clone();
    let s = &mut raw["features"][0]["profile"]["sketch"];
    s["points"][2]["id"] = json!(38);
    s["outer"]["curves"][1]["end"] = json!(38);
    s["outer"]["curves"][2]["start"] = json!(38);
    let changed = Part::from_json(&raw.to_string()).unwrap();
    let mut preserved = part;
    assert!(
        history::apply(
            &mut preserved,
            HistoryCommand::Update {
                position: 0,
                kind: changed.features[0].kind.clone()
            }
        )
        .is_err()
    );
    assert_eq!(preserved.to_value().unwrap(), orig);
}

#[test]
fn a_locally_stationary_projection_is_not_locked_or_guessed() {
    let point_on_x = E::AddPointDimension {
        start: P(11),
        end: P(29),
        axis: Axis::X,
        mm: 3.,
    };
    let part = preview(&triangle([0., 0.]), 0, &[E::AddFixed(P(11)), point_on_x]).unwrap();
    let s = sketch(&part);
    let state = s.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 3);
    assert!(!state.locked_points.contains(&P(29))); // Y can move, even though d(length)/dY is zero.
    assert!(!state.can_dimension_length(C(41)));
    let before = part.to_json().unwrap();
    let err = preview(&part, 0, &[length(41, 5.)]).unwrap_err();
    assert!(err.to_string().contains("singular"), "{err}");
    assert_eq!(part.to_json().unwrap(), before);
}

#[test]
fn reload_does_not_project_a_far_origin_profile_and_limits_are_bounded() {
    let part = triangle([999_000.125, 999_000.375]);
    let mut edits = bed().to_vec();
    edits.extend([length(47, 4.), length(53, 5.)]);
    let pinned = preview(&part, 0, &edits).unwrap();
    let moved = preview(&pinned, 0, &[set(5, 5.6)]).unwrap();
    let text = moved.to_json().unwrap();
    let raw: Value = serde_json::from_str(&text).unwrap();
    let restored = Part::from_json(&text).unwrap();
    let sketch = sketch(&restored);
    let input = raw["features"][0]["profile"]["sketch"]["points"]
        .as_array()
        .unwrap();
    for (saved, actual) in input.iter().zip(&sketch.points) {
        for i in 0..2 {
            assert_eq!(
                saved["xy"][i].as_f64().unwrap().to_bits(),
                actual.xy[i].to_bits()
            );
        }
    }
    assert_eq!(dof(sketch), 0);
    near(len(sketch, 0, 2), 5.6);
    near(len(sketch, 1, 2), 4.);
    assert!(matches!(
        solve(
            sketch,
            &[Constraint::Length {
                line: C(53),
                mm: 5.6
            }; 25]
        ),
        Err(ConstraintError::LengthLimit)
    ));
}

//! The second segment follows the first without a second numeric driver.
use qubite_cad::exact_sketch::{
    CurveId as C, ExactSketch, PointId as P,
    constraints::{Axis, AxisLock, Constraint, ConstraintError, solve},
    relations::{Relation, RelationEdit as E, RelationId as R},
};
use qubite_cad::history::{self, HistoryCommand, preview_relation_edits as preview};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::{Value, json};

fn profile(points: &[[f64; 2]]) -> Part {
    let ids = [11, 29, 37, 71, 113, 137];
    let n = points.len();
    let pts = points
        .iter()
        .enumerate()
        .map(|(i, xy)| json!({"id": ids[i], "xy": xy}))
        .collect::<Vec<_>>();
    let lines = (0..n)
        .map(|i| json!({"type":"line","id":41+i*6, "start":ids[i],"end":ids[(i+1)%n]}))
        .collect::<Vec<_>>();
    Part::from_json(&json!({
        "schema_version":2, "units":"mm", "name":"Linked sides", "parameters":{"thickness":5.0},
        "features":[{"id":15,"name":"Base","type":"extrude","height":"thickness",
           "profile":{"type":"sketch_v1","sketch":{"points":pts,"outer":{"id":4,"curves":lines}}}}]
    }).to_string()).unwrap()
}
fn plate() -> Part {
    profile(&[[0., 0.], [80., 0.], [80., 50.], [0., 50.]])
}
fn sketch(part: &Part) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &part.features[0].kind
    else {
        unreachable!()
    };
    sketch
}
fn len(sk: &ExactSketch, i: usize, j: usize) -> f64 {
    let [a, b] = [i, j].map(|k| sk.points[k].xy);
    (b[0] - a[0]).hypot(b[1] - a[1])
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-7, "{a} != {b}");
}
fn dof(s: &ExactSketch) -> usize {
    s.constraint_state(&[]).unwrap().degrees_of_freedom
}
fn same(a: u32, b: u32) -> E {
    E::AddEqualLength {
        first: C(a),
        second: C(b),
    }
}
fn width(mm: f64) -> E {
    E::AddDimension {
        line: C(41),
        axis: Axis::X,
        mm,
    }
}
fn change(id: u32, mm: f64) -> E {
    E::SetDimension { id: R(id), mm }
}
const BED: [E; 5] = [
    E::AddFixed(P(11)),
    E::AddHorizontal(C(41)),
    E::AddVertical(C(47)),
    E::AddHorizontal(C(53)),
    E::AddVertical(C(59)),
];

#[test]
fn one_dimension_drives_a_square_in_both_directions_across_reopen() {
    let anchored = preview(&plate(), 0, &BED).unwrap();
    let initial = preview(&anchored, 0, &[same(47, 41)]).unwrap();
    let s = sketch(&initial);
    assert_eq!(dof(s), 1);
    assert_eq!(
        s.constraint_state(&[])
            .unwrap()
            .locked_points
            .into_iter()
            .collect::<Vec<_>>(),
        [P(11)]
    );
    assert_eq!(
        s.relations.as_ref().unwrap().items[5],
        Relation::EqualLength {
            id: R(6),
            first: C(41),
            second: C(47)
        }
    );
    near(len(s, 0, 1), 65.);
    near(len(s, 1, 2), 65.);
    for driver in [
        width(70.),
        E::AddLength {
            line: C(47),
            mm: 70.,
        },
    ] {
        let sized = preview(&initial, 0, &[driver]).unwrap();
        let before = sized.to_value().unwrap();
        let fresh = Part::from_json(&sized.to_json().unwrap()).unwrap();
        let edited = preview(&fresh, 0, &[change(7, 42.5)]).unwrap();
        let sk = sketch(&edited);
        assert_eq!(sk.outer, s.outer);
        assert_eq!(sk.points[0].xy, [0., 0.]);
        let state = sk.constraint_state(&[]).unwrap();
        assert_eq!(state.degrees_of_freedom, 0);
        assert_eq!(state.locked_curves.len(), 4);
        assert!(!state.can_dimension(C(47), Axis::Y));
        assert!(!state.can_dimension_length(C(53)));
        near(len(sk, 0, 1), 42.5);
        near(len(sk, 1, 2), 42.5);
        near(edited.evaluate().unwrap().volume(), 42.5 * 42.5 * 5.);
        assert_eq!(
            edited.to_value().unwrap()["features"][0]["height"],
            "thickness"
        );
        assert_eq!(sized.to_value().unwrap(), before);
        assert!(preview(&edited, 0, &[change(6, 55.)]).is_err());
        assert!(preview(&edited, 0, &[same(41, 47)]).is_err());
        let detached = preview(&edited, 0, &[E::Remove(R(6))]).unwrap();
        assert_eq!(dof(sketch(&detached)), 1);
        assert_eq!(sketch(&detached).points, sk.points);
        let restored = preview(&detached, 0, &[same(47, 41)]).unwrap();
        assert_eq!(
            sketch(&restored)
                .relations
                .as_ref()
                .unwrap()
                .items
                .last()
                .unwrap()
                .id(),
            R(8)
        );
    }
}

#[test]
fn oblique_sides_share_a_vertex_and_an_angle_but_keep_independent_rank() {
    let seed = profile(&[[0., 0.], [40., 0.], [19., 32.]]);
    let aligned = preview(&seed, 0, &[BED[0], BED[1], width(40.), same(53, 47)]).unwrap();
    let s = sketch(&aligned);
    assert_eq!(dof(s), 1);
    near(s.points[2].xy[0], 20.);
    assert!(
        !s.constraint_state(&[])
            .unwrap()
            .can_dimension_points(P(11), P(37), Axis::X)
    );
    let triangle = preview(
        &aligned,
        0,
        &[E::AddAngle {
            first: C(47),
            second: C(53),
            deg: 60.,
        }],
    )
    .unwrap();
    let sk = sketch(&triangle);
    assert_eq!(dof(sk), 0);
    near(len(sk, 0, 2), 40.);
    near(len(sk, 1, 2), 40.);
    let next = preview(
        &triangle,
        0,
        &[E::SetAngle { id: R(5), deg: 90. }, change(3, 50.)],
    )
    .unwrap();
    let next = sketch(&next);
    assert_eq!(dof(next), 0);
    near(next.points[2].xy[0], 25.);
    near(next.points[2].xy[1], 25.);
    assert_eq!(next.points[0].xy, [0., 0.]);
    assert_eq!(next.points[1].xy, [50., 0.]);
}

#[test]
fn disjoint_edges_can_follow_and_floating_geometry_is_not_locked() {
    let base = profile(&[[1., 3.], [36., 6.], [39., 24.], [5., 22.]]);
    let linked = preview(
        &base,
        0,
        &[
            same(53, 41),
            E::AddLength {
                line: C(53),
                mm: 40.,
            },
        ],
    )
    .unwrap();
    let state = sketch(&linked).constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 6);
    assert!(state.locked_points.is_empty() && state.locked_curves.is_empty());
    assert!(!state.can_dimension_length(C(41)));
    assert!(state.can_dimension_length(C(47)));
    near(len(sketch(&linked), 0, 1), 40.);
    near(len(sketch(&linked), 2, 3), 40.);
    let moved = preview(&linked, 0, &[change(2, 41.)]).unwrap();
    near(len(sketch(&moved), 0, 1), 41.);
    near(len(sketch(&moved), 2, 3), 41.);
    let anchored = preview(&plate(), 0, &BED[1..]).unwrap();
    let floating = preview(&anchored, 0, &[same(41, 47), width(60.)]).unwrap();
    assert_eq!(dof(sketch(&floating)), 2);
    assert!(
        sketch(&floating)
            .constraint_state(&[])
            .unwrap()
            .locked_points
            .is_empty()
    );
}

#[test]
fn reject_fixed_dependent_or_singular_pairs_instead_of_counting_a_fake_lock() {
    let anchored = preview(&plate(), 0, &BED).unwrap();
    let input = sketch(&anchored);
    assert!(input.solve_relation_edit(same(41, 41), &[]).is_err());
    assert!(input.solve_relation_edit(same(41, 99), &[]).is_err());
    assert!(input.solve_relation_edit(same(41, 53), &[]).is_err());
    let pair = Constraint::EqualLength {
        first: C(41),
        second: C(47),
    };
    let span = |id, axis, delta_mm| Constraint::Dimension {
        line: C(id),
        axis,
        delta_mm,
    };
    let hard = [
        Constraint::Horizontal { line: C(41) },
        Constraint::Vertical { line: C(47) },
        span(41, Axis::X, 80.),
        span(47, Axis::Y, 50.),
        pair,
    ];
    assert!(matches!(
        solve(input, &hard),
        Err(ConstraintError::EqualLengthDidNotConverge { .. })
    ));
    let mut hard = hard;
    hard[3] = span(47, Axis::Y, 80.);
    assert!(matches!(
        solve(input, &hard),
        Err(ConstraintError::DependentEqualLength { .. })
    ));
    let square = preview(&anchored, 0, &[same(41, 47), width(80.)]).unwrap();
    assert!(
        preview(
            &square,
            0,
            &[E::AddLength {
                line: C(47),
                mm: 80.
            }]
        )
        .is_err()
    );
    assert!(
        preview(
            &square,
            0,
            &[E::AddDimension {
                line: C(47),
                axis: Axis::Y,
                mm: 45.
            }]
        )
        .is_err()
    );
    // A tangential root with zero first derivative must not fabricate rank.
    let seed = profile(&[[0., 0.], [40., 0.], [40., 40.]]);
    let hard = [
        Constraint::Fixed {
            point: P(11),
            xy: [0., 0.],
        },
        Constraint::Fixed {
            point: P(29),
            xy: [40., 0.],
        },
        span(47, Axis::Y, 40.),
        pair,
    ];
    assert!(matches!(
        solve(sketch(&seed), &hard),
        Err(ConstraintError::DependentEqualLength { .. })
    ));
}

#[test]
fn formula_axis_drives_only_the_allowed_motion_and_owned_slot_stays_protected() {
    let anchored = preview(&plate(), 0, &BED).unwrap();
    let lock = AxisLock {
        point: P(29),
        axis: Axis::X,
        mm: 80.,
    };
    let child = sketch(&anchored)
        .solve_relation_edit(same(41, 47), &[lock])
        .unwrap();
    assert_eq!(child.points[1].xy, [80., 0.]);
    near(len(&child, 1, 2), 80.);
    assert_eq!(
        child.constraint_state(&[lock]).unwrap().degrees_of_freedom,
        0
    );
    assert_eq!(dof(&child), 1);
    let cutout = preview(
        &anchored,
        0,
        &[E::AddStraightSlot {
            left_center: [20., 20.],
            width_mm: 10.,
            spacing_mm: 30.,
        }],
    )
    .unwrap();
    let original = cutout.to_value().unwrap();
    let (_, slot) = sketch(&cutout).straight_slot().unwrap();
    assert!(preview(&cutout, 0, &[same(41, slot.curves[0].0)]).is_err());
    assert!(preview(&cutout, 0, &[same(slot.curves[2].0, slot.curves[0].0)]).is_err());
    let linked = preview(&cutout, 0, &[same(41, 47), width(70.)]).unwrap();
    let sl = sketch(&linked);
    assert_eq!(sl.straight_slot(), sketch(&cutout).straight_slot());
    assert_eq!(dof(sl), 0);
    assert!(preview(&linked, 0, &[change(8, 55.)]).is_err()); // right cap touches x=55
    assert_eq!(original, cutout.to_value().unwrap());
}

#[test]
fn formula_source_survives_and_conflicting_parameter_edits_remain_atomic() {
    let mut raw = plate().to_value().unwrap();
    raw["parameters"]["stock"] = json!(80.);
    raw["features"][0]["profile"]["sketch"]["points"][1]["xy"][0] = json!("stock");
    let seeded = Part::from_json(&raw.to_string()).unwrap();
    let base = preview(&seeded, 0, &BED).unwrap();
    let mut driven = preview(&base, 0, &[same(41, 47)]).unwrap();
    let stored = driven.to_value().unwrap();
    assert_eq!(
        stored["features"][0]["profile"]["sketch"]["points"][1]["xy"][0],
        "stock"
    );
    near(len(sketch(&driven), 1, 2), 80.);
    assert!(preview(&driven, 0, &[width(70.)]).is_err());
    let mut bad = driven.parameters.clone();
    bad.insert("stock".into(), qubite_cad::part::ParamValue::Number(70.));
    assert!(driven.set_parameters(bad).is_err());
    assert_eq!(driven.to_value().unwrap(), stored);
}

#[test]
fn equality_chain_needs_no_closing_relation_or_extra_angle() {
    let seed = profile(&[[0., 0.], [40., 0.], [19., 36.]]);
    let chain = preview(&seed, 0, &[BED[0], BED[1], same(41, 47), same(53, 47)]).unwrap();
    assert_eq!(dof(sketch(&chain)), 1);
    assert!(preview(&chain, 0, &[same(53, 41)]).is_err());
    assert!(
        preview(
            &chain,
            0,
            &[E::AddAngle {
                first: C(41),
                second: C(47),
                deg: 60.
            }]
        )
        .is_err()
    );
    let driven = preview(&chain, 0, &[width(32.)]).unwrap();
    let s = sketch(&driven);
    assert_eq!(dof(s), 0);
    near(len(s, 0, 1), 32.);
    near(len(s, 1, 2), 32.);
    near(len(s, 2, 0), 32.);
    near(s.points[2].xy[1], 16. * 3f64.sqrt());
}

#[test]
fn saved_data_are_not_repaired_retargeted_or_accepted_with_stale_coordinates() {
    let mut model = preview(&plate(), 0, &[same(41, 47)]).unwrap();
    let original = model.to_value().unwrap();
    let stored = &original["features"][0]["profile"]["sketch"]["relations"]["items"][0];
    assert_eq!(
        stored,
        &json!({"type":"equal_length","id":1,"first":41,"second":47})
    );
    for (property, value) in [
        ("mm", json!(40.)),
        ("first", json!(47)),
        ("second", json!(99)),
        ("first", json!(53)),
    ] {
        let mut v = original.clone();
        v["features"][0]["enabled"] = json!(false);
        v["features"][0]["profile"]["sketch"]["relations"]["items"][0][property] = value;
        assert!(Part::from_json(&v.to_string()).is_err());
    }
    let mut stale = original.clone();
    let x = &mut stale["features"][0]["profile"]["sketch"]["points"][0]["xy"][0];
    *x = json!(x.as_f64().unwrap() + 1.0e-5);
    assert!(Part::from_json(&stale.to_string()).is_err());
    let mut duplicated = original.clone();
    let set = &mut duplicated["features"][0]["profile"]["sketch"]["relations"];
    set["next_relation_id"] = json!(3);
    set["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"equal_length","id":2,"first":41,"second":47}));
    assert!(Part::from_json(&duplicated.to_string()).is_err());
    for i in [0usize, 2] {
        let mut changed: Value = original.clone();
        let s = &mut changed["features"][0]["profile"]["sketch"];
        s["points"][i]["id"] = json!(999);
        s["outer"]["curves"][i]["start"] = json!(999);
        s["outer"]["curves"][(i + 3) % 4]["end"] = json!(999);
        let altered = Part::from_json(&changed.to_string()).unwrap();
        assert!(
            history::apply(
                &mut model,
                HistoryCommand::Update {
                    position: 0,
                    kind: altered.features[0].kind.clone()
                }
            )
            .is_err()
        );
        assert_eq!(model.to_value().unwrap(), original);
    }
}

#[test]
fn nonadjacent_equal_thickness_and_outer_legs_stay_independent_in_an_l_bracket() {
    let stock = profile(&[
        [0., 0.],
        [60., 0.],
        [60., 10.],
        [15., 10.],
        [15., 40.],
        [0., 40.],
    ]);
    let linked = preview(
        &stock,
        0,
        &[
            BED[0],
            BED[1],
            BED[2],
            BED[3],
            BED[4],
            E::AddHorizontal(C(65)),
            E::AddVertical(C(71)),
            same(47, 65),
            same(41, 71),
        ],
    )
    .unwrap();
    let s = sketch(&linked);
    assert_eq!(dof(s), 2);
    near(len(s, 0, 1), 50.);
    near(len(s, 1, 2), 12.5);
    let sized = preview(&linked, 0, &[width(60.)]).unwrap();
    let s = sketch(&sized);
    assert_eq!(dof(s), 1);
    let inside = s
        .prepare_anchor_move(P(71), &[])
        .unwrap()
        .apply([8., 12.])
        .unwrap();
    near(len(&inside, 1, 2), 10.);
    near(len(&inside, 4, 5), 10.);
    near(len(&inside, 0, 1), 60.);
    near(len(&inside, 5, 0), 60.);
    let driven = preview(
        &sized,
        0,
        &[E::AddDimension {
            line: C(65),
            axis: Axis::X,
            mm: 8.,
        }],
    )
    .unwrap();
    let changed = preview(&driven, 0, &[change(10, 90.), change(11, 12.)]).unwrap();
    let s = sketch(&changed);
    assert_eq!(dof(s), 0);
    assert_eq!(s.constraint_state(&[]).unwrap().locked_curves.len(), 6);
    near(len(s, 1, 2), 12.);
    near(len(s, 4, 5), 12.);
    near(len(s, 0, 1), 90.);
    near(len(s, 5, 0), 90.);
    near(
        changed.evaluate().unwrap().volume(),
        (2. * 90. - 12.) * 12. * 5.,
    );
}

#[test]
fn dragging_back_from_a_large_placement_keeps_the_canonical_decimal_span() {
    let seed = profile(&[
        [800000., 900000.],
        [800032.1, 900000.],
        [800032.1, 900032.1],
        [800000., 900032.1],
    ]);
    let floating = preview(&seed, 0, &BED[1..]).unwrap();
    let linked = preview(&floating, 0, &[same(41, 47), width(32.1)]).unwrap();
    let plan = sketch(&linked).prepare_anchor_move(P(37), &[]).unwrap();
    let moved = plan.apply([32.1, 32.1]).unwrap();
    assert_eq!(dof(&moved), 2);
    assert_eq!(moved.points[2].xy, [32.1, 32.1]);
    near(moved.points[0].xy[0], 0.);
    near(moved.points[0].xy[1], 0.);
    near(len(&moved, 0, 1), 32.1);
    near(len(&moved, 1, 2), 32.1);
}

#[test]
fn one_linear_freedom_gives_real_diagonal_drag_and_a_dimension_removes_it() {
    use qubite_cad::exact_sketch::constraints::AnchorMoveError;
    let anchored = preview(&plate(), 0, &BED).unwrap();
    let linked = preview(&anchored, 0, &[same(41, 47)]).unwrap();
    let sk = sketch(&linked);
    let plan = sk.prepare_anchor_move(P(37), &[]).unwrap();
    assert_eq!(plan.free_axes(), [true, true]);
    let [x, y] = plan.origin();
    assert!(matches!(
        plan.apply([x + 5., y - 5.]),
        Err(AnchorMoveError::NoMovement)
    ));
    // Both axes are free individually, but the nearest reachable point
    // lies on the diagonal (x+6, y+6).
    let ghost = plan.preview_points([x + 8., y + 4.]).unwrap();
    let moved = plan.apply([x + 8., y + 4.]).unwrap();
    assert_eq!(ghost, moved.points);
    assert_eq!(moved.relations, sk.relations);
    assert_eq!(moved.points[0].xy, [0., 0.]);
    near(len(&moved, 0, 1), 71.);
    near(len(&moved, 1, 2), 71.);
    assert_eq!(dof(&moved), 1);
    // Winding alone cannot catch this double sign flip.
    assert!(matches!(
        plan.apply([-10., -10.]),
        Err(AnchorMoveError::ReversedContour)
    ));
    let edge = moved.prepare_anchor_move(P(29), &[]).unwrap();
    assert_eq!(edge.free_axes(), [true, false]);
    let next = edge.apply([75., 60.]).unwrap();
    near(next.points[2].xy[1], 75.);
    let locked = next.solve_relation_edit(width(42.), &[]).unwrap();
    assert_eq!(dof(&locked), 0);
    for point in &locked.points {
        assert!(matches!(
            locked.prepare_anchor_move(point.id, &[]),
            Err(AnchorMoveError::Locked(_))
        ));
    }
}

#[test]
fn affine_drag_distinguishes_floating_translation_formula_and_unproved_orientation() {
    use qubite_cad::exact_sketch::constraints::AnchorMoveError;
    // A numeric coincidence is not a durable H/V equation.
    let coincidence = preview(
        &profile(&[[0., 0.], [40., 0.], [40., 40.], [0., 40.]]),
        0,
        &[same(41, 47)],
    )
    .unwrap();
    assert!(matches!(
        sketch(&coincidence).prepare_anchor_move(P(37), &[]),
        Err(AnchorMoveError::Unsupported)
    ));
    let floating = preview(&plate(), 0, &BED[1..]).unwrap();
    let linked = preview(&floating, 0, &[same(41, 47), width(50.)]).unwrap();
    let shifted = sketch(&linked)
        .prepare_anchor_move(P(37), &[])
        .unwrap()
        .apply([125., 93.])
        .unwrap();
    near(shifted.points[0].xy[0], 75.);
    near(shifted.points[0].xy[1], 43.);
    assert_eq!(dof(&shifted), 2);
    let fixed = AxisLock {
        point: P(11),
        axis: Axis::Y,
        mm: shifted.points[0].xy[1],
    };
    let plan = shifted.prepare_anchor_move(P(37), &[fixed]).unwrap();
    assert_eq!(plan.free_axes(), [true, false]);
    let moved = plan.apply([145., 105.]).unwrap();
    near(moved.points[2].xy[0], 145.);
    assert_eq!(moved.points[2].xy[1], shifted.points[2].xy[1]);
    assert_eq!(moved.points[0].xy[1], fixed.mm);
    near(len(&moved, 0, 1), 50.);
    near(len(&moved, 1, 2), 50.);
}

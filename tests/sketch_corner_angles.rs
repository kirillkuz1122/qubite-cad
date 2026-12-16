use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use qubite_cad::document::Document;
use qubite_cad::exact_sketch::{
    CurveId as C, ExactSketch, MAX_ANGLE_DEGREES, MIN_ANGLE_DEGREES, PointId as P,
    constraints::{Constraint, ConstraintError, solve},
    relations::{Relation, RelationEdit as E, RelationId as R},
};
use qubite_cad::history::{self, HistoryCommand, preview_relation_edits as preview};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::{Value, json};

fn profile(points: &[[f64; 2]]) -> Part {
    let points: Vec<_> = points
        .iter()
        .enumerate()
        .map(|(i, p)| json!({"id":11+i as u32*9,"xy":p}))
        .collect();
    let curves: Vec<_> = (0..points.len())
        .map(|i| {
            json!({
                "id":41+i as u32*6,
                "type":"line","start":points[i]["id"],"end":points[(i+1)%points.len()]["id"]
            })
        })
        .collect();
    Part::from_json(&json!({
        "schema_version":2,"name":"Triangular mount","units":"mm",
        "parameters":{"thickness":5.0},
        "features":[{"id":15,"name":"Base","type":"extrude","height":"thickness",
            "profile":{"type":"sketch_v1","sketch":{"points":points,"outer":{"id":4,"curves":curves}}}
        }]
    }).to_string()).unwrap()
}

fn triangle(at: [f64; 2], side: f64) -> Part {
    profile(&[[0., 0.], [40., 0.], [18., side * 24.]].map(|[x, y]| [x + at[0], y + at[1]]))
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

fn angle(deg: f64) -> E {
    E::AddAngle {
        first: C(41),
        second: C(53),
        deg,
    }
}
fn lengths() -> [E; 2] {
    [
        E::AddLength {
            line: C(41),
            mm: 40.,
        },
        E::AddLength {
            line: C(53),
            mm: 30.,
        },
    ]
}
fn pins() -> [E; 2] {
    [E::AddFixed(P(11)), E::AddHorizontal(C(41))]
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-7, "{a} != {b}")
}

fn assert_angle(s: &ExactSketch, wanted: f64) {
    let corner = s.straight_corner(C(41), C(53)).unwrap();
    near(s.corner_degrees(corner).unwrap(), wanted);
}

fn saved_angle(s: &ExactSketch) -> Relation {
    s.relations
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find(|r| matches!(r, Relation::Angle { .. }))
        .copied()
        .expect("a saved angle")
}

#[test]
fn signed_corner_edits_60_to_115_with_two_previously_accepted_lengths() {
    let part = triangle([0., 0.], 1.);
    let fixed = preview(&part, 0, &pins()).unwrap();
    let sized = preview(&fixed, 0, &lengths()).unwrap();
    let s = sketch(&sized);
    let corner = s.straight_corner(C(53), C(41)).unwrap();
    assert_eq!(corner.lines(), [C(41), C(53)]);
    assert_eq!(corner.points(), [P(20), P(11), P(29)]);
    assert_eq!(corner.vertex(), P(11));
    let state = s.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 1);
    assert!(state.can_dimension_angle(corner));
    let full = preview(&sized, 0, &[angle(60.)]).unwrap();
    let s = sketch(&full);
    assert_angle(s, 60.);
    let state = s.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 0);
    assert_eq!(state.locked_curves.len(), 3);
    assert!(!state.can_dimension_angle(corner));
    assert_eq!(s.points[0].xy, [0., 0.]);
    assert_eq!(s.points[1].xy, [40., 0.]);
    near(len(s, 0, 2), 30.);
    near(full.evaluate().unwrap().volume(), 2598.076211353316);
    assert_eq!(
        saved_angle(s),
        Relation::Angle {
            id: R(5),
            first: C(41),
            second: C(53),
            vertex: P(11),
            signed_deg: 60.
        }
    );

    let dir = Scratch::new();
    let path = dir.0.join("mount.qcad.json");
    let doc = Document::import_part(full).unwrap();
    doc.save_new(&path).unwrap();
    let (reopened, before) = Document::open_project(&path).unwrap();
    let read = reopened.editable_root_part().unwrap();
    assert_angle(sketch(&read), 60.);
    let edits = [E::SetAngle {
        id: R(5),
        deg: 115.,
    }];
    let changed = preview(&read, 0, &edits).unwrap();
    let s = sketch(&changed);
    assert_angle(s, 115.);
    near(len(s, 0, 1), 40.);
    near(len(s, 0, 2), 30.);
    near(s.points[2].xy[0], -12.67854785222098);
    near(s.points[2].xy[1], 27.189233611099503);
    near(changed.evaluate().unwrap().volume(), 2718.9233611099503);
    assert_eq!(saved_angle(s).id(), R(5));
    assert_eq!(
        changed.to_value().unwrap()["features"][0]["height"],
        "thickness"
    );
    assert_eq!(s.relations.as_ref().unwrap().next_relation_id, 6);
    assert_angle(sketch(&read), 60.);
    assert!(
        preview(
            &read,
            0,
            &[
                edits[0],
                E::SetAngle {
                    id: R(5),
                    deg: 180.
                }
            ]
        )
        .is_err()
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), before);
    let removed = preview(&changed, 0, &[E::Remove(R(5))]).unwrap();
    assert_eq!(sketch(&removed).points, s.points);
    assert_eq!(
        sketch(&removed)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        1
    );
}

#[test]
fn reversed_pick_order_and_contour_winding_choose_the_same_signed_corner() {
    let part = triangle([0., 0.], 1.);
    let mut raw = part.to_value().unwrap();
    let curves = raw["features"][0]["profile"]["sketch"]["outer"]["curves"]
        .as_array_mut()
        .unwrap();
    curves.reverse();
    for curve in curves {
        let start = curve["start"].clone();
        curve["start"] = curve["end"].clone();
        curve["end"] = start;
    }
    let reversed = Part::from_json(&raw.to_string()).unwrap();
    let first = preview(&part, 0, &[angle(62.5)]).unwrap();
    let other = preview(
        &reversed,
        0,
        &[E::AddAngle {
            first: C(53),
            second: C(41),
            deg: 62.5,
        }],
    )
    .unwrap();
    assert_eq!(saved_angle(sketch(&first)), saved_angle(sketch(&other)));
    assert_angle(sketch(&other), 62.5);
    let before = other.to_json().unwrap();
    assert!(preview(&other, 0, &[angle(65.)]).is_err());
    assert_eq!(other.to_json().unwrap(), before);
}

#[test]
fn mirrored_corners_keep_their_side_and_floating_corners_keep_rigid_motion() {
    for side in [-1., 1.] {
        let part = triangle([10., 8.], side);
        let draft = preview(&part, 0, &lengths()).unwrap();
        let angled = preview(&draft, 0, &[angle(60.)]).unwrap();
        let moved = preview(
            &angled,
            0,
            &[E::SetAngle {
                id: R(3),
                deg: 115.,
            }],
        )
        .unwrap();
        let s = sketch(&moved);
        assert_angle(s, side * 115.);
        let state = s.constraint_state(&[]).unwrap();
        assert_eq!(state.degrees_of_freedom, 3);
        assert!(state.locked_curves.is_empty());
        assert!(state.locked_points.is_empty());
        assert!(!state.can_dimension_length(C(47)));
        near(len(s, 0, 1), 40.);
        near(len(s, 0, 2), 30.);
        near(moved.evaluate().unwrap().volume(), 2718.9233611099503);
        for axis in 0..2 {
            near(
                s.points.iter().map(|p| p.xy[axis]).sum(),
                sketch(&part).points.iter().map(|p| p.xy[axis]).sum(),
            );
        }
        assert_eq!(
            saved_angle(s),
            Relation::Angle {
                id: R(3),
                first: C(41),
                second: C(53),
                vertex: P(11),
                signed_deg: side * 115.
            }
        );
    }
}

#[test]
fn implied_angles_are_not_new_drivers_and_fixed_contradictions_are_distinct() {
    let right = profile(&[[0., 0.], [40., 0.], [0., 30.]]);
    let hinged = preview(&right, 0, &[E::AddHorizontal(C(41)), E::AddVertical(C(53))]).unwrap();
    let s = sketch(&hinged);
    let corner = s.straight_corner(C(41), C(53)).unwrap();
    let state = s.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 4);
    assert!(!state.can_dimension_angle(corner));
    for deg in [89., 90.] {
        assert!(preview(&hinged, 0, &[angle(deg)]).is_err());
    }

    let raw = sketch(&right);
    let mut constraints = raw
        .points
        .iter()
        .map(|p| Constraint::Fixed {
            point: p.id,
            xy: p.xy,
        })
        .collect::<Vec<_>>();
    let equation = |signed_deg| Constraint::Angle {
        first: C(41),
        second: C(53),
        vertex: P(11),
        signed_deg,
    };
    constraints.push(equation(90.));
    assert!(matches!(
        solve(raw, &constraints),
        Err(ConstraintError::DependentAngle { .. })
    ));
    *constraints.last_mut().unwrap() = equation(87.);
    assert!(matches!(
        solve(raw, &constraints),
        Err(ConstraintError::FixedAngleConflict { .. })
    ));

    let part = triangle([0., 0.], 1.);
    let apparent = sketch(&part)
        .corner_degrees(sketch(&part).straight_corner(C(41), C(53)).unwrap())
        .unwrap();
    let mut dimensions = lengths().to_vec();
    dimensions.push(E::AddLength {
        line: C(47),
        mm: len(sketch(&part), 1, 2),
    });
    let exact = preview(&part, 0, &dimensions).unwrap();
    let s = sketch(&exact);
    assert_eq!(s.constraint_state(&[]).unwrap().degrees_of_freedom, 3);
    assert!(preview(&exact, 0, &[angle(apparent)]).is_err());
}

#[test]
fn angle_targets_require_a_regular_shared_vertex_and_legal_magnitude() {
    let quad = profile(&[[0., 0.], [40., 0.], [35., 20.], [0., 30.]]);
    let s = sketch(&quad);
    assert!(s.straight_corner(C(41), C(53)).is_err()); // not adjacent
    assert!(s.straight_corner(C(41), C(41)).is_err());
    assert!(s.straight_corner(C(41), C(999)).is_err());
    assert!(s.straight_corner(C(41), C(59)).is_ok()); // wrap between last and first
    let part = triangle([0., 0.], 1.);
    for invalid in [
        MIN_ANGLE_DEGREES / 2.,
        0.,
        MAX_ANGLE_DEGREES + 0.01,
        180.,
        -60.,
        f64::NAN,
        f64::INFINITY,
    ] {
        assert!(
            preview(&part, 0, &[angle(invalid)]).is_err(),
            "invalid angle {invalid}"
        );
    }
    let almost_flat = profile(&[[0., 0.], [40., 0.], [20., 0.001]]);
    let s = sketch(&almost_flat);
    let corner = s.straight_corner(C(41), C(53)).unwrap();
    assert!(s.corner_degrees(corner).is_err());
    assert!(!s.constraint_state(&[]).unwrap().can_dimension_angle(corner));
    assert!(preview(&almost_flat, 0, &[angle(45.)]).is_err());
    let almost_straight = profile(&[[0., 0.], [40., 0.], [-30., 0.001]]);
    assert!(preview(&almost_straight, 0, &[angle(135.)]).is_err());
}

#[test]
fn strict_reader_checks_side_vertex_value_and_bound_ids_even_when_disabled() {
    let part = triangle([0., 0.], -1.);
    let adjusted = preview(&part, 0, &[angle(61.)]).unwrap();
    let raw = adjusted.to_value().unwrap();
    let s = &raw["features"][0]["profile"]["sketch"];
    let encoded = &s["relations"]["items"][0];
    assert_eq!(
        *encoded,
        json!({"type":"angle","id":1,"first":41,"second":53,"vertex":11,"signed_deg":-61.0})
    );
    let text = adjusted.to_json().unwrap();
    let literal: Value = serde_json::from_str(&text).unwrap();
    let s = &literal["features"][0]["profile"]["sketch"];
    let restored = Part::from_json(&text).unwrap();
    for (saved, point) in s["points"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&sketch(&restored).points)
    {
        for axis in 0..2 {
            assert_eq!(
                saved["xy"][axis].as_f64().unwrap().to_bits(),
                point.xy[axis].to_bits()
            );
        }
    }
    for (key, value) in [
        ("vertex", json!(20)),
        ("signed_deg", json!(61.0)),
        ("signed_deg", json!(0.0)),
        ("signed_deg", json!(-62.0)),
        ("signed_deg", json!("-61")),
        ("second", json!(97)),
        ("unit", json!("deg")),
    ] {
        let mut wrong = raw.clone();
        wrong["features"][0]["enabled"] = json!(false);
        wrong["rollback"] = json!(0);
        wrong["features"][0]["profile"]["sketch"]["relations"]["items"][0][key] = value;
        assert!(
            Part::from_json(&wrong.to_string()).is_err(),
            "accepted wrong {key}"
        );
    }
    let mut wrong = raw.clone();
    let item = &mut wrong["features"][0]["profile"]["sketch"]["relations"]["items"][0];
    item["first"] = json!(53);
    item["second"] = json!(41);
    item["signed_deg"] = json!(61.);
    assert!(Part::from_json(&wrong.to_string()).is_err());
    let mut duplicate = raw.clone();
    let rel = &mut duplicate["features"][0]["profile"]["sketch"]["relations"];
    rel["next_relation_id"] = json!(3);
    let mut other = encoded.clone();
    other["id"] = json!(2);
    rel["items"].as_array_mut().unwrap().push(other);
    assert!(Part::from_json(&duplicate.to_string()).is_err());

    let mut changed = raw.clone();
    let s = &mut changed["features"][0]["profile"]["sketch"];
    s["points"][2]["id"] = json!(30);
    s["outer"]["curves"][1]["end"] = json!(30);
    s["outer"]["curves"][2]["start"] = json!(30);
    let replacement = Part::from_json(&changed.to_string()).unwrap();
    let mut guarded = adjusted;
    let refused = history::apply(
        &mut guarded,
        HistoryCommand::Update {
            position: 0,
            kind: replacement.features[0].kind.clone(),
        },
    )
    .unwrap_err();
    assert!(refused.to_string().contains("bound corner endpoints"));
    assert_eq!(guarded.to_value().unwrap(), raw);
}

#[test]
fn hard_linear_projection_must_not_jump_across_the_corner_branch() {
    let part = profile(&[[0., 0.], [40., 0.], [0., 30.]]);
    let s = sketch(&part);
    let rows = [
        Constraint::Fixed {
            point: P(11),
            xy: [0., 0.],
        },
        Constraint::Fixed {
            point: P(20),
            xy: [-40., 0.],
        },
        Constraint::Fixed {
            point: P(29),
            xy: [0., -30.],
        },
        Constraint::Angle {
            first: C(41),
            second: C(53),
            vertex: P(11),
            signed_deg: 90.0,
        },
    ];
    // The projected rays would still enclose +90° at the endpoint, but
    // the straight chart step crosses a singular corner half way.
    assert!(matches!(
        solve(s, &rows),
        Err(ConstraintError::AngleBranch { .. })
    ));
    assert_angle(s, 90.);
}

#[test]
fn a_stationary_angle_does_not_lock_a_point_that_can_move_to_either_side() {
    let part = profile(&[[0., 0.], [4., 0.], [2., 2.]]);
    let hard = preview(
        &part,
        0,
        &[
            E::AddFixed(P(11)),
            E::AddFixed(P(20)),
            E::AddPointDimension {
                start: P(11),
                end: P(29),
                axis: qubite_cad::exact_sketch::constraints::Axis::Y,
                mm: 2.,
            },
        ],
    )
    .unwrap();
    let s = sketch(&hard);
    let corner = s.straight_corner(C(47), C(53)).unwrap();
    let state = s.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 1);
    assert!(!state.locked_points.contains(&P(29)));
    assert!(!state.can_dimension_angle(corner));
    for deg in [80., 90.] {
        // A smaller angle is possible on either side, but there is no
        // justified side to choose from this stationary configuration.
        let err = preview(
            &hard,
            0,
            &[E::AddAngle {
                first: C(47),
                second: C(53),
                deg,
            }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("singular"), "{err}");
    }
    assert_eq!(s.points[2].xy, [2., 2.]);
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("qc-corner-angle-{}-{now}", std::process::id()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

//! Tangency constrains one direction, not the segment size or arc radius.
use qubite_cad::document::Document;
use qubite_cad::exact_sketch::{
    ArcSide, Curve, CurveId as C, ExactCurve, ExactSketch, PointId as P,
    constraints::{Axis, Constraint, ConstraintError, solve},
    relations::{Relation, RelationEdit as E, RelationId as R},
};
use qubite_cad::history::{self, HistoryCommand, preview_relation_edits as preview};
use qubite_cad::io::{export_step, read_step};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

const LINE: C = C(41);
const ARC: C = C(57);
const BED: [E; 3] = [
    E::AddFixed(P(17)),
    E::AddFixed(P(73)),
    E::AddPointDimension {
        start: P(17),
        end: P(28),
        axis: Axis::X,
        mm: 20.,
    },
];
const TAN: E = E::AddLineArcTangent {
    line: LINE,
    arc: ARC,
};

fn raw(through: [f64; 2]) -> Value {
    json!({
        "schema_version": 2, "name": "Tangent bracket", "units": "mm",
        "parameters": {"thickness": 5.},
        "features": [{"id": 15, "name": "Base", "type": "extrude", "height": "thickness",
            "profile": {"type": "sketch_v1", "sketch": {
                "points": [{"id": 9, "xy": [-22.,11.]}, {"id": 17, "xy": [0.,0.]},
                    {"id": 28, "xy": through}, {"id": 73, "xy": [40.,0.]}],
                "outer": {"id": 6, "curves": [
                    {"id": 41, "type": "line", "start": 9, "end": 17},
                    {"id": 57, "type": "arc", "start": 17, "through": 28, "end": 73},
                    {"id": 89, "type": "line", "start": 73, "end": 9}
                ]}
            }}
        }]
    })
}

fn part(v: &Value) -> Part {
    Part::from_json(&v.to_string()).unwrap()
}

fn source() -> Part {
    part(&raw([20., -8.]))
}

fn sketch(p: &Part) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &p.features[0].kind
    else {
        unreachable!()
    };
    sketch
}

fn point(s: &ExactSketch, id: P) -> [f64; 2] {
    s.points.iter().find(|p| p.id == id).unwrap().xy
}

fn relation(p: &Part) -> Relation {
    sketch(p)
        .relations
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find(|r| matches!(r, Relation::LineArcTangent { .. }))
        .copied()
        .unwrap()
}

fn len(mm: f64) -> E {
    E::AddLength { line: LINE, mm }
}
fn radius(mm: f64) -> E {
    E::AddArcRadius { arc: ARC, mm }
}
fn set(id: u32, mm: f64) -> E {
    E::SetDimension { id: R(id), mm }
}
fn near(n: f64, want: f64) {
    assert!((n - want).abs() < 1e-7, "{n} != {want}");
}

fn dof(p: &Part) -> usize {
    sketch(p).constraint_state(&[]).unwrap().degrees_of_freedom
}

fn witness(p: &Part, want_len: f64, want_r: f64) {
    let s = sketch(p);
    let [lx, ly] = point(s, P(9));
    let join = point(s, P(17));
    assert_eq!(join, [0., 0.]);
    assert_eq!(point(s, P(73)), [40., 0.]);
    assert_eq!(point(s, P(28))[0], 20.);
    near(lx.hypot(ly), want_len);
    near(s.arc_radius_mm(ARC).unwrap(), want_r);
    let resolved = s.resolve().unwrap();
    let arc = resolved.outer.curves.iter().find(|c| c.id == ARC).unwrap();
    let ExactCurve::Arc {
        center, sweep_rad, ..
    } = arc.geometry
    else {
        panic!()
    };
    near((center.x * lx + center.y * ly) / (want_r * want_len), 0.);
    assert!(sweep_rad > 0. && sweep_rad < std::f64::consts::PI);
    assert!(lx < 0. && ly > 0., "a same-facing cusp is not tangency");
}

fn driven() -> Part {
    let p = preview(&source(), 0, &BED).unwrap();
    preview(&p, 0, &[TAN, len(30.), radius(25.)]).unwrap()
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "qc-tangent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn tangent_length_then_radius_leave_exactly_two_one_then_zero_freedoms() {
    let original = source();
    let pinned = preview(&original, 0, &BED).unwrap();
    assert_eq!(dof(&pinned), 3);
    let smooth = preview(&pinned, 0, &[TAN]).unwrap();
    assert_eq!(dof(&smooth), 2);
    let same = Relation::LineArcTangent {
        id: R(4),
        line: LINE,
        arc: ARC,
        vertex: P(17),
        side: ArcSide::Right,
    };
    assert_eq!(relation(&smooth), same);
    assert_ne!(sketch(&smooth).points, sketch(&pinned).points);
    assert_eq!(sketch(&smooth).outer, sketch(&pinned).outer);
    let r = sketch(&smooth).arc_radius_mm(ARC).unwrap();
    let [x, y] = point(sketch(&smooth), P(9));
    witness(&smooth, x.hypot(y), r);
    let measured = preview(&smooth, 0, &[len(30.)]).unwrap();
    assert_eq!(dof(&measured), 1);
    let state = sketch(&measured).constraint_state(&[]).unwrap();
    assert!(!state.locked_curves.contains(&ARC));
    assert!(!state.locked_curves.contains(&LINE));
    assert!(state.can_dimension_arc_radius(ARC));
    let locked = preview(&measured, 0, &[radius(25.)]).unwrap();
    assert_eq!(dof(&locked), 0);
    assert_eq!(
        sketch(&locked)
            .constraint_state(&[])
            .unwrap()
            .locked_curves
            .len(),
        3
    );
    witness(&locked, 30., 25.);
    near(point(sketch(&locked), P(9))[0], -18.);
    near(point(sketch(&locked), P(9))[1], 24.);
    assert_eq!(relation(&locked), same);
    assert_eq!(
        locked.to_value().unwrap()["features"][0]["height"],
        "thickness"
    );
    assert_eq!(dof(&preview(&locked, 0, &[E::Remove(R(4))]).unwrap()), 1);
    assert_eq!(
        sketch(&preview(&locked, 0, &[E::Remove(R(4))]).unwrap()).points,
        sketch(&locked).points
    );
}

#[test]
fn unpinned_tangency_moves_with_a_driving_chord_projection_without_inventing_anchors() {
    let p = preview(
        &source(),
        0,
        &[
            TAN,
            E::AddPointDimension {
                start: P(17),
                end: P(73),
                axis: Axis::X,
                mm: 40.,
            },
        ],
    )
    .unwrap();
    let before = sketch(&p);
    let state = before.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 6);
    assert!(state.locked_points.is_empty() && state.locked_curves.is_empty());
    let moved = preview(&p, 0, &[set(2, 42.)]).unwrap();
    let after = sketch(&moved);
    assert_ne!(before.points, after.points);
    assert_eq!(dof(&moved), 6);
    assert_eq!(relation(&moved), relation(&p));
    assert_eq!(after.outer, before.outer);
    let a = qubite_cad::cadrum::DVec2::from_array(point(after, P(17)));
    let b = qubite_cad::cadrum::DVec2::from_array(point(after, P(73)));
    let l = qubite_cad::cadrum::DVec2::from_array(point(after, P(9)));
    near(b.x - a.x, 42.);
    let resolved = after.resolve().unwrap();
    let ExactCurve::Arc { center, .. } = resolved.outer.curves[1].geometry else {
        unreachable!()
    };
    near((l - a).normalize().dot((center - a).normalize()), 0.);
    assert!(moved.evaluate().unwrap().volume() > 0.);
}

#[test]
fn reversing_the_wire_preserves_the_tangent_binding_and_saved_arc_side() {
    let part = driven();
    let mut reversed = sketch(&part).clone();
    reversed.outer.curves.reverse();
    for curve in &mut reversed.outer.curves {
        match curve {
            Curve::Line { start, end, .. } | Curve::Arc { start, end, .. } => {
                std::mem::swap(start, end)
            }
            _ => unreachable!(),
        }
    }
    assert_eq!(reversed.relations, sketch(&part).relations);
    assert_eq!(
        reversed.constraint_state(&[]).unwrap().degrees_of_freedom,
        0
    );
    assert_eq!(
        reversed.line_arc_join(LINE, ARC).unwrap(),
        sketch(&part).line_arc_join(LINE, ARC).unwrap()
    );
}

#[test]
fn canonical_reopen_independent_redimensions_and_exact_step() {
    let locked = driven();
    let tmp = Scratch::new();
    let file = tmp.0.join("tangent.qcad.json");
    Document::import_part(locked.clone())
        .unwrap()
        .save_new(&file)
        .unwrap();
    let (doc, original) = Document::open_project(&file).unwrap();
    let open = doc.editable_root_part().unwrap();
    assert_eq!(open.to_value().unwrap(), locked.to_value().unwrap());
    let grew = preview(&open, 0, &[set(5, 36.)]).unwrap();
    witness(&grew, 36., 25.);
    let final_part = preview(&grew, 0, &[set(6, 29.)]).unwrap();
    witness(&final_part, 36., 29.);
    assert_eq!(relation(&final_part), relation(&locked));
    assert_eq!(sketch(&final_part).outer, sketch(&locked).outer);
    assert_eq!(dof(&final_part), 0);
    let solid = final_part.evaluate().unwrap();
    let step = tmp.0.join("tangent.step");
    export_step(&solid, &step).unwrap();
    let step_text = fs::read_to_string(&step).unwrap();
    assert!(step_text.contains("CYLINDRICAL_SURFACE"));
    assert!(
        step_text
            .lines()
            .any(|s| s.contains("CIRCLE") && s.contains("29."))
    );
    let solids = read_step(&mut fs::File::open(&step).unwrap()).unwrap();
    assert_eq!(solids.len(), 1);
    near(solids[0].volume(), solid.volume());
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
}

#[test]
fn reject_stale_side_wrong_anchor_and_suppressed_unsatisfied_relation_without_repair() {
    let locked = driven();
    let original = locked.to_value().unwrap();
    for (key, literal) in [
        ("vertex", json!(73)),
        ("side", json!("left")),
        ("line", json!(89)),
    ] {
        let mut stale = original.clone();
        stale["features"][0]["enabled"] = json!(false);
        stale["features"][0]["profile"]["sketch"]["relations"]["items"][3][key] = literal;
        assert!(Part::from_json(&stale.to_string()).is_err(), "{stale}");
    }
    let mut stale = original.clone();
    stale["features"][0]["enabled"] = json!(false);
    stale["features"][0]["profile"]["sketch"]["points"][0]["xy"] = json!([-24., 18.]);
    assert!(Part::from_json(&stale.to_string()).is_err());
    assert_eq!(locked.to_value().unwrap(), original);
}

#[test]
fn reject_cusp_major_and_degenerate_branch_hops_and_redundant_tangency() {
    let locked = driven();
    let before = locked.to_json().unwrap();
    assert!(preview(&locked, 0, &[TAN]).is_err());
    // The two pinned chord ends and one through-axis coordinate already
    // constrain the arc chart; an infeasible smaller radius cannot commit.
    assert!(preview(&locked, 0, &[set(6, 19.9)]).is_err());
    let r = |s: &ExactSketch| {
        s.relations
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|r| matches!(r, Relation::LineArcTangent { .. }))
            .unwrap()
            .equation()
    };
    let s = sketch(&locked);
    for (id, xy) in [
        (P(9), [18., -24.]),
        (P(9), [0., 0.]),
        (P(28), [20., 0.]),
        (P(28), [20., -20.]),
        (P(28), [20., 10.]),
    ] {
        let eqs = [r(s), Constraint::Fixed { point: id, xy }];
        assert!(
            matches!(solve(s, &eqs), Err(ConstraintError::TangentBranch { .. })),
            "{id:?} {xy:?}"
        );
    }
    let all_fixed = preview(
        &source(),
        0,
        &[
            E::AddFixed(P(9)),
            E::AddFixed(P(17)),
            E::AddFixed(P(28)),
            E::AddFixed(P(73)),
        ],
    )
    .unwrap();
    assert!(preview(&all_fixed, 0, &[TAN]).is_err());
    assert_eq!(before, locked.to_json().unwrap());
}

#[test]
fn generated_slot_keeps_its_edge_ownership_and_no_retarget_is_accepted() {
    let mut v = raw([20., -8.]);
    let s = &mut v["features"][0]["profile"]["sketch"];
    s["points"] = json!([{"id":9,"xy":[0,0]},{"id":17,"xy":[80,0]},{"id":28,"xy":[80,50]},{"id":73,"xy":[0,50]}]);
    s["outer"]["curves"] = json!([
        {"id":41,"type":"line","start":9,"end":17}, {"id":57,"type":"line","start":17,"end":28},
        {"id":89,"type":"line","start":28,"end":73}, {"id":93,"type":"line","start":73,"end":9}
    ]);
    let fixture = preview(
        &part(&v),
        0,
        &[E::AddStraightSlot {
            left_center: [20., 20.],
            width_mm: 10.,
            spacing_mm: 30.,
        }],
    )
    .unwrap();
    let slot = sketch(&fixture).straight_slot().unwrap().1;
    let mut generated = None;
    for patches in sketch(&fixture).holes[0].curves.windows(2) {
        if let [Curve::Line { id: line, .. }, Curve::Arc { id: arc, .. }] = patches {
            generated = Some((*line, *arc));
            break;
        }
    }
    let (line, arc) = generated.unwrap();
    assert!(slot.owns_curve(line) && slot.owns_curve(arc));
    let before = fixture.to_json().unwrap();
    assert!(preview(&fixture, 0, &[E::AddLineArcTangent { line, arc }]).is_err());
    assert_eq!(fixture.to_json().unwrap(), before);

    let mut locked = driven();
    let prior = locked.to_json().unwrap();
    let mut kind = locked.features[0].kind.clone();
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 {
            sketch: ref mut candidate,
        },
        ..
    } = kind
    else {
        unreachable!()
    };
    let through = *candidate.points.iter().find(|p| p.id == P(28)).unwrap();
    candidate.points.push(qubite_cad::exact_sketch::Anchor {
        id: P(51),
        ..through
    });
    let Curve::Arc { through, .. } = &mut candidate.outer.curves[1] else {
        unreachable!()
    };
    *through = P(51);
    let error =
        history::apply(&mut locked, HistoryCommand::Update { position: 0, kind }).unwrap_err();
    assert!(
        error.to_string().contains("bound tangent anchors"),
        "{error}"
    );
    assert_eq!(locked.to_json().unwrap(), prior);
}

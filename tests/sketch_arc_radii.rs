use std::fs::{self, File};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use qubite_cad::document::Document;
use qubite_cad::exact_sketch::{
    ArcSide, CurveId as C, ExactSketch, PointId as P,
    constraints::{Axis, AxisLock},
    relations::{Relation, RelationEdit as E, RelationId},
};
use qubite_cad::history::preview_relation_edits as preview;
use qubite_cad::io::{export_step, read_step};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::{Value, json};

const ARC: C = C(201);
const THROUGH: P = P(20);
const PINS: [E; 4] = [
    E::AddFixed(P(11)),
    E::AddFixed(P(29)),
    E::AddFixed(P(38)),
    E::AddFixed(P(47)),
];

fn raw_plate(t: [f64; 2]) -> Value {
    json!({
        "schema_version":2, "name":"Arched mounting plate", "units":"mm",
        "parameters":{"thickness":5.0,"bottom":-20.0,"apex":10.0},
        "features":[{"id":15,"name":"Base","type":"extrude","height":"thickness",
            "profile":{"type":"sketch_v1","sketch":{
                "points":[
                    {"id":11,"xy":[0,0]},{"id":20,"xy":t},{"id":29,"xy":[40,0]},
                    {"id":38,"xy":[40,"bottom"]},{"id":47,"xy":[0,-20]}
                ],
                "outer":{"id":4,"curves":[
                    {"id":201,"type":"arc","start":11,"through":20,"end":29},
                    {"id":202,"type":"line","start":29,"end":38},
                    {"id":203,"type":"line","start":38,"end":47},
                    {"id":204,"type":"line","start":47,"end":11}
                ]}
            }}
        }]
    })
}

fn parse(v: &Value) -> Part {
    Part::from_json(&v.to_string()).unwrap()
}

fn plate(t: [f64; 2]) -> Part {
    parse(&raw_plate(t))
}

fn sketch(part: &Part) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &part.features[0].kind
    else {
        panic!("expected exact extrusion")
    };
    sketch
}

fn near(got: f64, want: f64, tolerance: f64) {
    assert!(
        (got - want).abs() <= tolerance,
        "{got} != {want} (tol {tolerance})"
    );
}

fn radius(mm: f64) -> E {
    E::AddArcRadius { arc: ARC, mm }
}
fn change(id: u32, mm: f64) -> E {
    E::SetDimension {
        id: RelationId(id),
        mm,
    }
}

fn saved(part: &Part) -> Relation {
    sketch(part)
        .relations
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find(|r| matches!(r, Relation::ArcRadius { .. }))
        .copied()
        .unwrap()
}

fn pins_and_radius(part: &Part, r: f64) -> Part {
    let fixed = preview(part, 0, &PINS).unwrap();
    preview(&fixed, 0, &[radius(r)]).unwrap()
}

#[test]
fn real_radius_25_to_30_leaves_one_through_anchor_freedom_and_roundtrips_exact_step() {
    let source = plate([20., 10.]);
    let fixed = preview(&source, 0, &PINS).unwrap();
    let state = sketch(&fixed).constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 2);
    assert!(state.can_dimension_arc_radius(ARC));
    near(sketch(&source).arc_radius_mm(ARC).unwrap(), 25., 1e-10);

    let sized = preview(&fixed, 0, &[radius(25.)]).unwrap();
    let state = sketch(&sized).constraint_state(&[]).unwrap();
    assert!(!state.can_dimension_arc_radius(ARC));
    assert!(!state.locked_curves.contains(&ARC));
    assert!(!state.locked_points.contains(&THROUGH));
    assert_eq!(state.degrees_of_freedom, 1);
    assert_eq!(sketch(&sized).points, sketch(&source).points);
    assert_eq!(
        saved(&sized),
        Relation::ArcRadius {
            id: RelationId(5),
            arc: ARC,
            mm: 25.,
            side: ArcSide::Left,
        }
    );
    near(sized.evaluate().unwrap().volume(), 5397.797556255038, 1e-6);

    let larger = preview(&sized, 0, &[change(5, 30.)]).unwrap();
    let s = sketch(&larger);
    near(s.arc_radius_mm(ARC).unwrap(), 30., 1e-8);
    near(s.points[1].xy[0], 20., 1e-8);
    near(s.points[1].xy[1], 7.639320225002103, 1e-8);
    assert_eq!(s.points[0], sketch(&sized).points[0]);
    assert_eq!(s.points[2..], sketch(&sized).points[2..]);
    assert_eq!(s.outer, sketch(&sized).outer);
    assert_eq!(s.plane, sketch(&sized).plane);
    assert_eq!(saved(&larger).id(), saved(&sized).id());
    assert_eq!(s.relations.as_ref().unwrap().next_relation_id, 6);
    assert_eq!(s.constraint_state(&[]).unwrap().degrees_of_freedom, 1);
    let value = larger.to_value().unwrap();
    assert_eq!(value["features"][0]["height"], "thickness");
    assert_eq!(
        value["features"][0]["profile"]["sketch"]["points"][3]["xy"][1],
        "bottom"
    );
    let expected_volume = 5047.706475521559;
    let solid = larger.evaluate().unwrap();
    near(solid.volume(), expected_volume, 1e-6);

    let scratch = Scratch::new();
    let project = scratch.0.join("arched.qcad.json");
    let stored = Document::import_part(larger.clone()).unwrap();
    stored.save_new(&project).unwrap();
    let (loaded, bytes) = Document::open_project(&project).unwrap();
    let read = loaded.editable_root_part().unwrap();
    assert_eq!(read.to_value().unwrap(), value);
    assert_eq!(sketch(&read).points, s.points);
    assert_eq!(fs::read_to_string(&project).unwrap(), bytes);

    let output = scratch.0.join("arched.step");
    export_step(&solid, &output).unwrap();
    let step = fs::read_to_string(&output).unwrap();
    assert!(step.contains("CYLINDRICAL_SURFACE"), "{step}");
    assert!(
        step.lines()
            .any(|l| l.contains("CIRCLE") && l.contains("30.")),
        "{step}"
    );
    let bodies = read_step(&mut File::open(output).unwrap()).unwrap();
    assert_eq!(bodies.len(), 1);
    near(bodies[0].volume(), expected_volume, 1e-5);
}

#[test]
fn explicit_midpoint_projection_not_an_inferred_lock_and_remains_editable() {
    let fixed = preview(&plate([20., 10.]), 0, &PINS).unwrap();
    let with_x = preview(
        &fixed,
        0,
        &[E::AddPointDimension {
            start: P(11),
            end: THROUGH,
            axis: Axis::X,
            mm: 20.,
        }],
    )
    .unwrap();
    assert_eq!(
        sketch(&with_x)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        1
    );
    let sized = preview(&with_x, 0, &[radius(25.)]).unwrap();
    let solved = preview(&sized, 0, &[change(6, 30.)]).unwrap();
    let s = sketch(&solved);
    assert_eq!(s.points[1].xy[0], 20.);
    let state = s.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 0);
    assert!(state.locked_curves.contains(&ARC));
    assert!(state.locked_points.contains(&THROUGH));
    let removed = preview(&solved, 0, &[E::Remove(RelationId(6))]).unwrap();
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
fn skew_chord_from_hard_axis_spans_is_supported_without_two_pins() {
    let mut raw = raw_plate([13., 12.]); // transformed below
    let points = raw["features"][0]["profile"]["sketch"]["points"]
        .as_array_mut()
        .unwrap();
    for (point, [x, y]) in
        points
            .iter_mut()
            .zip([[0., 0.], [20., 10.], [40., 0.], [40., -20.], [0., -20.]])
    {
        point["xy"] = json!([0.6 * x - 0.8 * y, 0.8 * x + 0.6 * y]);
    }
    let part = parse(&raw);
    let anchored = preview(
        &part,
        0,
        &[
            E::AddFixed(P(11)),
            E::AddPointDimension {
                start: P(11),
                end: P(29),
                axis: Axis::X,
                mm: 24.,
            },
            E::AddPointDimension {
                start: P(11),
                end: P(29),
                axis: Axis::Y,
                mm: 32.,
            },
        ],
    )
    .unwrap();
    let before = sketch(&anchored).constraint_state(&[]).unwrap();
    assert!(before.can_dimension_arc_radius(ARC));
    let sized = preview(&anchored, 0, &[radius(30.)]).unwrap();
    let s = sketch(&sized);
    assert_eq!(s.points[2].xy, [24., 32.]);
    near(s.arc_radius_mm(ARC).unwrap(), 30., 1e-8);
    assert_eq!(
        s.constraint_state(&[]).unwrap().degrees_of_freedom,
        before.degrees_of_freedom - 1
    );
    let rejected = preview(&sized, 0, &[change(2, 25.)])
        .unwrap_err()
        .to_string();
    assert!(rejected.contains("moving the fixed chord"), "{rejected}");
}

#[test]
fn mirrors_and_reversed_winding_keep_the_arc_on_its_original_side() {
    for direction in [1., -1.] {
        let mut raw = raw_plate([15., 10. * direction]);
        let model = &mut raw["features"][0]["profile"]["sketch"];
        model["points"][3]["xy"][1] = json!(-20. * direction);
        model["points"][4]["xy"][1] = json!(-20. * direction);
        for reversed in [false, true] {
            let mut raw = raw.clone();
            let curves = raw["features"][0]["profile"]["sketch"]["outer"]["curves"]
                .as_array_mut()
                .unwrap();
            if reversed {
                curves.reverse();
                for c in curves {
                    let start = c["start"].clone();
                    c["start"] = c["end"].clone();
                    c["end"] = start;
                }
            }
            let part = parse(&raw);
            let sized = pins_and_radius(&part, 30.);
            let changed = preview(&sized, 0, &[change(5, 24.)]).unwrap();
            let s = sketch(&changed);
            near(s.arc_radius_mm(ARC).unwrap(), 24., 1e-8);
            assert!(s.points[1].xy[1] * direction > 0.);
            assert!(matches!(saved(&changed), Relation::ArcRadius { side, .. }
                if side == if direction > 0. { ArcSide::Left } else { ArcSide::Right }));
        }
    }
}

#[test]
fn existing_true_length_and_angle_have_independent_rank_and_do_not_move() {
    let mut raw = raw_plate([20., 10.]);
    // The other fixture has a fixed formula Y=-20. On that fixture the
    // vertical length of 20 at X=40 is an extremum, not an independent row.
    raw["features"][0]["profile"]["sketch"]["points"][3]["xy"][1] = json!(-20.);
    let source = parse(&raw);
    let linear = preview(&source, 0, &PINS[..2]).unwrap();
    let lengths = preview(
        &linear,
        0,
        &[E::AddLength {
            line: C(202),
            mm: 20.,
        }],
    )
    .unwrap();
    let angled = preview(
        &lengths,
        0,
        &[E::AddAngle {
            first: C(202),
            second: C(203),
            deg: 90.,
        }],
    )
    .unwrap();
    let p = sketch(&angled);
    let corner = p.straight_corner(C(202), C(203)).unwrap();
    let dof = p.constraint_state(&[]).unwrap().degrees_of_freedom;
    let combined = preview(&angled, 0, &[radius(30.)]).unwrap();
    let s = sketch(&combined);
    assert_eq!(s.points[2..], p.points[2..]);
    assert_eq!(s.points[0], p.points[0]);
    assert_eq!(
        s.relations.as_ref().unwrap().items[..4],
        p.relations.as_ref().unwrap().items
    );
    near(s.corner_degrees(corner).unwrap().abs(), 90., 1e-8);
    near(s.arc_radius_mm(ARC).unwrap(), 30., 1e-8);
    assert_eq!(s.constraint_state(&[]).unwrap().degrees_of_freedom, dof - 1);
    assert_eq!(
        sketch(&parse(&combined.to_value().unwrap())).points,
        s.points
    );
}

#[test]
fn unsupported_inputs_do_not_move_or_lock_the_draft() {
    let floating = plate([20., 10.]);
    let s = sketch(&floating);
    assert!(
        !s.constraint_state(&[])
            .unwrap()
            .can_dimension_arc_radius(ARC)
    );
    assert!(preview(&floating, 0, &[radius(25.)]).is_err());
    let forged_locks: Vec<_> = s
        .points
        .iter()
        .filter(|p| [P(11), P(29)].contains(&p.id))
        .flat_map(|p| {
            [
                AxisLock {
                    point: p.id,
                    axis: Axis::X,
                    mm: p.xy[0],
                },
                AxisLock {
                    point: p.id,
                    axis: Axis::Y,
                    mm: p.xy[1],
                },
            ]
        })
        .collect();
    assert!(
        !s.constraint_state(&forged_locks)
            .unwrap()
            .can_dimension_arc_radius(ARC)
    );
    assert!(s.solve_relation_edit(radius(25.), &forged_locks).is_err());

    let accepted = pins_and_radius(&floating, 25.);
    let before = accepted.to_json().unwrap();
    for mm in [f64::NAN, f64::INFINITY, -25., 19., 20., 20.000001, 1e6] {
        assert!(
            preview(&accepted, 0, &[change(5, mm)]).is_err(),
            "R{mm} was accepted"
        );
        assert_eq!(accepted.to_json().unwrap(), before);
    }
    assert!(preview(&accepted, 0, &[change(5, 30.), change(5, 19.)]).is_err());
    assert!(preview(&accepted, 0, &[radius(25.)]).is_err());
    assert!(preview(&accepted, 0, &[E::Remove(RelationId(1))]).is_err());
    assert!(preview(&accepted, 0, &[E::AddFixed(THROUGH)]).is_err());
    assert_eq!(accepted.to_json().unwrap(), before);

    let major = plate([20., 30.]);
    assert!(major.evaluate().is_ok());
    assert!(sketch(&major).arc_radius_mm(ARC).is_ok());
    assert!(preview(&major, 0, &[PINS[0], PINS[1], radius(25.)]).is_err());

    let off = plate([15., 9.]);
    let too_few = preview(
        &off,
        0,
        &[
            PINS[0],
            PINS[1],
            E::AddPointDimension {
                start: P(11),
                end: THROUGH,
                axis: Axis::X,
                mm: 15.,
            },
        ],
    )
    .unwrap();
    assert!(
        !sketch(&too_few)
            .constraint_state(&[])
            .unwrap()
            .can_dimension_arc_radius(ARC)
    );
    assert!(preview(&too_few, 0, &[radius(25.)]).is_err());
    let shared = preview(
        &off,
        0,
        &[
            PINS[0],
            PINS[1],
            E::AddPointDimension {
                start: P(38),
                end: THROUGH,
                axis: Axis::X,
                mm: 25.,
            },
        ],
    )
    .unwrap();
    assert!(
        !sketch(&shared)
            .constraint_state(&[])
            .unwrap()
            .can_dimension_arc_radius(ARC)
    );
    assert!(
        preview(&shared, 0, &[radius(25.)])
            .unwrap_err()
            .to_string()
            .contains("share any free")
    );
}

#[test]
fn stale_saved_metadata_and_formula_through_are_rejected_even_when_disabled() {
    let part = pins_and_radius(&plate([20., 10.]), 25.);
    let mut raw = part.to_value().unwrap();
    raw["features"][0]["enabled"] = json!(false);
    assert!(Part::from_json(&raw.to_string()).is_ok());
    let invalid = |modify: fn(&mut Value)| {
        let mut tampered = raw.clone();
        modify(&mut tampered["features"][0]["profile"]["sketch"]);
        assert!(
            Part::from_json(&tampered.to_string()).is_err(),
            "{tampered}"
        );
    };
    invalid(|s| s["relations"]["items"][4]["side"] = json!("right"));
    invalid(|s| s["relations"]["items"][4]["mm"] = json!(30.));
    invalid(|s| s["relations"]["items"][4]["arc"] = json!(202));
    invalid(|s| s["points"][1]["xy"][1] = json!("apex"));
    invalid(|s| {
        s["relations"]["items"].as_array_mut().unwrap().remove(0);
    });
    let mut rebound = part.to_value().unwrap();
    let s = &mut rebound["features"][0]["profile"]["sketch"];
    s["points"][1]["id"] = json!(71);
    s["outer"]["curves"][0]["through"] = json!(71);
    let replacement = parse(&rebound);
    assert!(
        part.features[0]
            .kind
            .preserve_saved_sketch_relations_on_update(&replacement.features[0].kind)
            .is_err()
    );

    let mut formula = raw_plate([20., 10.]);
    formula["features"][0]["profile"]["sketch"]["points"][1]["xy"][1] = json!("apex");
    let formula = parse(&formula);
    assert!(
        preview(&formula, 0, &[PINS[0], PINS[1], radius(25.)])
            .unwrap_err()
            .to_string()
            .contains("formula")
    );
}

#[test]
fn strict_rebuild_refuses_radius_that_breaks_later_intersection_and_preserves_files() {
    let plate = pins_and_radius(&plate([20., 10.]), 25.);
    let mut raw = plate.to_value().unwrap();
    raw["features"].as_array_mut().unwrap().push(json!({
        "id":22,"name":"Fit into pocket","type":"box","at":[20,9,2],
        "size":[2,0.4,2],"mode":"intersect"
    }));
    let source = parse(&raw);
    let scratch = Scratch::new();
    let project = scratch.0.join("accepted.qcad.json");
    let output = scratch.0.join("accepted.step");
    let exact = source.evaluate().unwrap();
    near(exact.volume(), 1.6, 1e-7);
    export_step(&exact, &output).unwrap();
    Document::import_part(source.clone())
        .unwrap()
        .save_new(&project)
        .unwrap();
    let old_project = fs::read(&project).unwrap();
    let old_step = fs::read(&output).unwrap();

    // Dimension staging succeeds geometrically, but committing a native
    // history candidate requires a full rebuild, not the successful prefix.
    let broken = preview(&source, 0, &[change(5, 30.)]).unwrap();
    near(sketch(&broken).arc_radius_mm(ARC).unwrap(), 30., 1e-8);
    assert!(broken.evaluate().is_err());
    assert_eq!(broken.evaluate_report().failed_at, Some(1));
    assert_eq!(fs::read(&project).unwrap(), old_project);
    assert_eq!(fs::read(&output).unwrap(), old_step);
    let (read, _) = Document::open_project(&project).unwrap();
    let read = read.editable_root_part().unwrap();
    near(sketch(&read).arc_radius_mm(ARC).unwrap(), 25., 1e-8);
    near(read.evaluate().unwrap().volume(), 1.6, 1e-7);
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("qc-arc-radius-{}-{now}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

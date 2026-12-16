use std::fs::{self, File};
use std::path::Path;

use cadrum::DVec2;
use qubite_cad::document::Document;
use qubite_cad::exact_sketch::{
    CurveId as C, ExactCurve, ExactSketch, PointId as P, SlotAngleEdit, SlotDimension,
    StraightSlot,
    constraints::{Axis, AxisLock},
    relations::{RelationEdit as E, RelationId as R},
};
use qubite_cad::history::{self, HistoryCommand, preview_relation_edits as preview};
use qubite_cad::io::{export_step, read_step};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::{Value, json};

const MID: [f64; 2] = [-25., 0.];

fn plate_json() -> Value {
    json!({
        "schema_version":2,"name":"Adjustable mounting plate","units":"mm",
        "parameters":{"thickness":5.,"outer_width":120.},
        "features":[{"id":15,"type":"extrude","height":"thickness","profile":{"type":"sketch_v1",
          "sketch":{"points":[
            {"id":11,"xy":[-60.,-30.]},{"id":21,"xy":[60.,-30.]},
            {"id":31,"xy":[60.,30.]},{"id":41,"xy":[-60.,30.]}
          ],"outer":{"id":10,"curves":[
            {"id":101,"type":"line","start":11,"end":21},{"id":103,"type":"line","start":21,"end":31},
            {"id":105,"type":"line","start":31,"end":41},{"id":107,"type":"line","start":41,"end":11}
          ]}}}}]
    })
}

fn parse(value: &Value) -> Part {
    Part::from_json(&value.to_string()).unwrap()
}

fn exact(kind: &FeatureKind) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = kind
    else {
        panic!("expected exact extrusion");
    };
    sketch
}

fn sketch(part: &Part) -> &ExactSketch {
    exact(&part.features[0].kind)
}

fn add() -> E {
    E::AddStraightSlot {
        left_center: MID,
        width_mm: 20.,
        spacing_mm: 50.,
    }
}
fn width(mm: f64) -> E {
    E::SetSlotDimension {
        id: R(1),
        dimension: SlotDimension::Width,
        mm,
    }
}
fn spacing(mm: f64) -> E {
    E::SetSlotDimension {
        id: R(1),
        dimension: SlotDimension::CenterSpacing,
        mm,
    }
}
fn placed() -> Part {
    preview(&parse(&plate_json()), 0, &[add()]).unwrap()
}

fn slot_of(part: &Part) -> StraightSlot {
    let (id, slot) = sketch(part).straight_slot().unwrap();
    assert_eq!(id, R(1));
    slot
}

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} != {expected}"
    );
}

fn volume(width: f64, spacing: f64) -> f64 {
    5.0 * (120. * 60. - (spacing * width + std::f64::consts::PI * (width * 0.5).powi(2)))
}

fn verify_signed_tangency(part: &Part, radius: f64) {
    let s = sketch(part);
    let slot = slot_of(part);
    let wire = s.resolve().unwrap().holes.remove(0);
    assert_eq!(wire.id, slot.hole);
    assert_eq!(
        wire.curves.iter().map(|c| c.id).collect::<Vec<_>>(),
        slot.curves
    );
    for &(i, wanted_center, through_x, first, last) in &[
        (
            1,
            slot.right_center(),
            slot.right_center()[0] + radius,
            DVec2::X,
            -DVec2::X,
        ),
        (
            3,
            slot.left_center,
            slot.left_center[0] - radius,
            -DVec2::X,
            DVec2::X,
        ),
    ] {
        let ExactCurve::Arc {
            start,
            through,
            end,
            center,
            radius: actual,
            sweep_rad,
        } = wire.curves[i].geometry
        else {
            panic!("expected circular arc")
        };
        assert_eq!(center.to_array(), wanted_center);
        assert_eq!(through.to_array(), [through_x, wanted_center[1]]);
        near(actual, radius, 1e-10);
        near(sweep_rad, -std::f64::consts::PI, 1e-12);
        // Following the stored winding: no reverse-point/cusp disguised by
        // a zero undirected dot product.
        let tangent = |p: DVec2| (p - center).normalize().perp() * sweep_rad.signum();
        assert!(tangent(start).distance(first) < 1e-12);
        assert!(tangent(end).distance(last) < 1e-12);
    }
}

#[test]
fn width_and_center_spacing_independently_drive_two_exact_caps_and_step() {
    let original = placed();
    let first = slot_of(&original);
    assert_eq!(first.curves, [C(108), C(109), C(110), C(111)]);
    assert_eq!(first.points, [P(42), P(43), P(44), P(45), P(46), P(47)]);
    assert_eq!(first.right_center(), [25., 0.]);
    verify_signed_tangency(&original, 10.);
    near(
        original.evaluate().unwrap().volume(),
        volume(20., 50.),
        1e-6,
    );

    let widened = preview(&original, 0, &[width(24.)]).unwrap();
    assert_eq!(slot_of(&widened).spacing_mm, 50.);
    assert_eq!(slot_of(&widened).right_center(), first.right_center());
    verify_signed_tangency(&widened, 12.);
    let lengthened = preview(&widened, 0, &[spacing(60.)]).unwrap();
    let last = slot_of(&lengthened);
    assert_eq!(last.left_center, MID);
    assert_eq!(last.right_center(), [35., 0.]);
    assert_eq!(last.width_mm, 24.);
    assert_eq!(last.hole, first.hole);
    assert_eq!(last.points, first.points);
    assert_eq!(last.curves, first.curves);
    assert_eq!(sketch(&lengthened).outer, sketch(&original).outer);
    assert_eq!(
        sketch(&lengthened).points[..4],
        sketch(&original).points[..4]
    );
    assert_eq!(
        sketch(&lengthened)
            .relations
            .as_ref()
            .unwrap()
            .next_relation_id,
        2
    );
    assert_eq!(
        lengthened.to_value().unwrap()["features"][0]["height"],
        "thickness"
    );
    verify_signed_tangency(&lengthened, 12.);
    near(
        lengthened.evaluate().unwrap().volume(),
        volume(24., 60.),
        1e-6,
    );

    let out = scratch("roundtrip");
    let json = out.join("slot.qcad.json");
    let step = out.join("slot.step");
    Document::import_part(lengthened.clone())
        .unwrap()
        .save_new(&json)
        .unwrap();
    let (opened, bytes) = Document::open_project(&json).unwrap();
    let reopened = opened.editable_root_part().unwrap();
    assert_eq!(reopened.to_value().unwrap(), lengthened.to_value().unwrap());
    assert_eq!(sketch(&reopened), sketch(&lengthened));
    assert_eq!(fs::read_to_string(&json).unwrap(), bytes);
    export_step(&reopened.evaluate().unwrap(), &step).unwrap();
    let data = fs::read_to_string(&step).unwrap();
    assert_eq!(
        data.lines()
            .filter(|l| l.contains("CYLINDRICAL_SURFACE") && l.contains("12."))
            .count(),
        2
    );
    let solids = read_step(&mut File::open(&step).unwrap()).unwrap();
    assert_eq!(solids.len(), 1);
    near(solids[0].volume(), volume(24., 60.), 1e-5);
    fs::remove_dir_all(out).unwrap();
}

#[test]
fn explicit_slot_center_has_its_own_edit_and_does_not_pin_the_outer_plate() {
    let raw = parse(&plate_json());
    let before = sketch(&raw).constraint_state(&[]).unwrap();
    let sized = placed();
    let s = sketch(&sized);
    let owned = slot_of(&sized);
    let after = s.constraint_state(&[]).unwrap();
    assert_eq!(after.degrees_of_freedom, before.degrees_of_freedom);
    assert_eq!(after.degrees_of_freedom, 8);
    assert_eq!(after.locked_points.len(), 6);
    assert_eq!(after.locked_curves.len(), 4);
    assert!(
        owned
            .points
            .into_iter()
            .all(|p| after.locked_points.contains(&p))
    );
    assert!(
        owned
            .curves
            .into_iter()
            .all(|c| after.locked_curves.contains(&c))
    );
    assert!(!after.can_dimension(owned.curves[0], Axis::X));
    assert!(!after.can_dimension_arc_radius(owned.curves[1]));

    let moved = preview(
        &sized,
        0,
        &[E::SetSlotCenter {
            id: R(1),
            left_center: [-21., 2.],
        }],
    )
    .unwrap();
    let next = slot_of(&moved);
    assert_eq!(next.left_center, [-21., 2.]);
    assert_eq!(next.right_center(), [29., 2.]);
    assert_eq!(next.width_mm, owned.width_mm);
    assert_eq!(next.spacing_mm, owned.spacing_mm);
    assert_eq!(next.points, owned.points);
    assert_eq!(sketch(&moved).points[..4], s.points[..4]);

    let fixed = preview(
        &moved,
        0,
        &[
            E::AddFixed(P(11)),
            E::AddFixed(P(21)),
            E::AddFixed(P(31)),
            E::AddFixed(P(41)),
        ],
    )
    .unwrap();
    assert_eq!(
        sketch(&fixed)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        0
    );
}

#[test]
fn generated_operands_cannot_be_individually_fixed_dimensioned_overwritten_or_detached() {
    let mut part = placed();
    let baseline = part.to_json().unwrap();
    let slot = slot_of(&part);
    for edit in [
        E::AddFixed(slot.points[0]),
        E::AddLength {
            line: slot.curves[0],
            mm: 50.,
        },
        E::AddHorizontal(slot.curves[0]),
        E::AddArcRadius {
            arc: slot.curves[1],
            mm: 10.,
        },
        E::AddPointDimension {
            start: P(11),
            end: slot.points[0],
            axis: Axis::X,
            mm: 35.,
        },
        E::SetDimension { id: R(1), mm: 30. },
        E::Remove(R(1)),
        add(),
    ] {
        assert!(preview(&part, 0, &[edit]).is_err(), "{edit:?}");
    }
    assert!(
        sketch(&part)
            .constraint_state(&[AxisLock {
                point: slot.points[0],
                axis: Axis::X,
                mm: -25.
            }])
            .is_err()
    );

    let mut forged_kind = part.features[0].kind.clone();
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &mut forged_kind
    else {
        panic!("expected exact profile");
    };
    sketch.points[4].xy[0] += 0.1;
    assert!(
        history::apply(
            &mut part,
            HistoryCommand::Update {
                position: 0,
                kind: forged_kind
            }
        )
        .is_err()
    );
    assert_eq!(part.to_json().unwrap(), baseline);
}

#[test]
fn named_outer_coordinates_and_thickness_are_preserved_but_slot_formulas_are_refused() {
    let mut v = plate_json();
    v["features"][0]["profile"]["sketch"]["points"][0]["xy"][0] = json!("-outer_width/2");
    let source = parse(&v);
    let sized = preview(&source, 0, &[add(), width(24.), spacing(60.)]).unwrap();
    let mut stored = sized.to_value().unwrap();
    assert_eq!(stored["features"][0]["height"], "thickness");
    assert_eq!(
        stored["features"][0]["profile"]["sketch"]["points"][0]["xy"][0],
        "-outer_width/2"
    );
    assert_eq!(parse(&stored).to_value().unwrap(), stored);

    // Formula evaluates to the exact original coordinate; rejection is
    // ownership, not accidental numerical drift.
    stored["features"][0]["profile"]["sketch"]["points"][4]["xy"][0] = json!("-25");
    assert!(
        Part::from_json(&stored.to_string())
            .unwrap_err()
            .to_string()
            .contains("formula")
    );
}

#[test]
fn strict_read_even_suppressed_rejects_bad_ids_metadata_and_wrong_sweep() {
    let part = placed();
    let mut encoded = part.to_value().unwrap();
    encoded["features"][0]["enabled"] = json!(false);
    assert_eq!(sketch(&parse(&encoded)), sketch(&part));
    let reject = |alter: fn(&mut Value)| {
        let mut value = encoded.clone();
        alter(&mut value["features"][0]["profile"]["sketch"]);
        assert!(Part::from_json(&value.to_string()).is_err(), "{value}");
    };
    reject(|v| v["relations"]["items"][0]["slot"]["width_mm"] = json!(21.));
    reject(|v| v["relations"]["items"][0]["slot"]["spacing_mm"] = json!(51.));
    reject(|v| v["relations"]["items"][0]["slot"]["unknown"] = json!(true));
    reject(|v| v["relations"]["items"][0]["slot"]["points"][0] = json!(999));
    reject(|v| v["relations"]["items"][0]["slot"]["curves"][1] = json!(103));
    reject(|v| v["relations"]["items"][0]["slot"]["hole"] = json!(2));
    // Move the left point across its chord while keeping ids and shape radii.
    reject(|v| v["points"][9]["xy"] = json!([-15., 0.]));
}

#[test]
fn invalid_placement_sizes_or_later_feature_never_replace_the_document() {
    let part = placed();
    let before = part.to_json().unwrap();
    for edit in [
        width(0.),
        width(f64::NAN),
        width(80.),
        spacing(0.1),
        spacing(120.),
        E::SetSlotCenter {
            id: R(1),
            left_center: [90., 0.],
        },
    ] {
        assert!(preview(&part, 0, &[edit]).is_err(), "{edit:?}");
        assert_eq!(part.to_json().unwrap(), before);
    }
    assert!(preview(&part, 0, &[width(24.), spacing(128.)]).is_err());
    let mut raw = part.to_value().unwrap();
    raw["features"].as_array_mut().unwrap().push(json!({
        "type":"box","id":22,"mode":"intersect","at":[0,11,2],"size":[2,1,2]
    }));
    let original = parse(&raw);
    near(original.evaluate().unwrap().volume(), 4., 1e-7);
    let dir = scratch("dependency");
    let path = dir.join("accepted.qcad.json");
    Document::import_part(original.clone())
        .unwrap()
        .save_new(&path)
        .unwrap();
    let bytes = fs::read(&path).unwrap();
    let proposed = preview(&original, 0, &[width(24.)]).unwrap();
    assert!(proposed.evaluate().is_err());
    assert_eq!(proposed.evaluate_report().failed_at, Some(1));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        original.to_value().unwrap(),
        parse(&raw).to_value().unwrap()
    );
    fs::remove_dir_all(dir).unwrap();

    let curved =
        Part::from_json(include_str!("../web/test/fixtures/desktop-arc-part.json")).unwrap();
    assert!(preview(&curved, 0, &[add()]).is_err());
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("straight-slot-{tag}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture_plate(coords: &[[f64; 2]]) -> Part {
    let mut doc = plate_json();
    let p = &mut doc["features"][0]["profile"]["sketch"];
    p["points"] = json!(
        coords
            .iter()
            .enumerate()
            .map(|(i, xy)| json!({"id": 1 + i, "xy":xy}))
            .collect::<Vec<_>>()
    );
    p["outer"]["curves"] = json!(
        (0..coords.len())
            .map(|i| json!({
                "id":1+i,"type":"line","start":1+i,"end":1+(i+1)%coords.len()
            }))
            .collect::<Vec<_>>()
    );
    parse(&doc)
}

const START: [f64; 2] = [20., 20.];

fn oriented(w: f64, s: f64, degrees: f64) -> E {
    E::AddOrientedSlot {
        first_center: START,
        width_mm: w,
        spacing_mm: s,
        degrees,
    }
}

fn pose(w: f64, s: f64, angle: SlotAngleEdit) -> E {
    E::UpdateSlot {
        id: R(1),
        first_center: START,
        width_mm: w,
        spacing_mm: s,
        angle,
    }
}

#[test]
fn free_pose_then_driving_angle_have_honest_dof_and_rebuild_exact_r7_caps() {
    let input = fixture_plate(&[[0., 0.], [80., 0.], [80., 50.], [0., 50.]]);
    let plate = preview(
        &input,
        0,
        &[
            E::AddFixed(P(1)),
            E::AddFixed(P(2)),
            E::AddFixed(P(3)),
            E::AddFixed(P(4)),
        ],
    )
    .unwrap();
    let free = preview(&plate, 0, &[oriented(10., 30., 4.)]).unwrap();
    let (_, original) = sketch(&free).straight_slot().unwrap();
    assert_eq!(original.hole.0, 11);
    assert_eq!(original.points, [P(5), P(6), P(7), P(8), P(9), P(10)]);
    assert_eq!(original.curves, [C(5), C(6), C(7), C(8)]);
    let state = sketch(&free).constraint_state(&[]).unwrap();
    assert!(state.slot_angle_free);
    assert_eq!(state.degrees_of_freedom, 1);
    assert!(
        original
            .points
            .iter()
            .all(|id| !state.locked_points.contains(id))
    );
    assert!(
        original
            .curves
            .iter()
            .all(|id| !state.locked_curves.contains(id))
    );
    for owned in original.curves {
        assert!(!state.can_dimension(owned, Axis::X));
        assert!(!state.can_dimension_arc_radius(owned));
    }
    let owned_id = sketch(&free).straight_slot().unwrap().0;
    assert_eq!(owned_id, R(5));
    let change = |w, s, angle| E::UpdateSlot {
        id: owned_id,
        first_center: START,
        width_mm: w,
        spacing_mm: s,
        angle,
    };
    let moved = preview(&free, 0, &[change(10., 30., SlotAngleEdit::Drag(17.))]).unwrap();
    let (_, m) = sketch(&moved).straight_slot().unwrap();
    assert!(m.angle_is_free());
    assert_eq!((m.angle_degrees(), m.left_center), (17., START));
    assert_ne!(original.right_center(), m.right_center());
    assert_eq!(
        sketch(&moved)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        1
    );
    let driven = preview(&moved, 0, &[change(10., 30., SlotAngleEdit::Drive(30.))]).unwrap();
    let state = sketch(&driven).constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 0);
    assert!(!state.slot_angle_free);
    assert!(
        original
            .curves
            .iter()
            .all(|id| state.locked_curves.contains(id))
    );
    assert!(preview(&driven, 0, &[change(10., 30., SlotAngleEdit::Drag(29.))]).is_err());

    let out = scratch("oriented-roundtrip");
    let path = out.join("slot.qcad.json");
    Document::import_part(driven.clone())
        .unwrap()
        .save_new(&path)
        .unwrap();
    let (opened, _) = Document::open_project(&path).unwrap();
    let reopened = opened.editable_root_part().unwrap();
    assert_eq!(reopened.to_value().unwrap(), driven.to_value().unwrap());
    let widened = preview(&reopened, 0, &[change(14., 30., SlotAngleEdit::Keep)]).unwrap();
    let (_, wider) = sketch(&widened).straight_slot().unwrap();
    assert_eq!(
        (wider.width_mm, wider.spacing_mm, wider.angle_degrees()),
        (14., 30., 30.)
    );
    let finished = preview(&widened, 0, &[change(14., 40., SlotAngleEdit::Keep)]).unwrap();
    let result = sketch(&finished);
    let (_, last) = result.straight_slot().unwrap();
    assert_eq!((last.left_center, last.angle_degrees()), (START, 30.));
    assert_eq!(
        (last.hole, last.points, last.curves),
        (original.hole, original.points, original.curves)
    );
    assert_eq!(last.spacing_mm + last.width_mm, 54.);
    assert_eq!(result.relations.as_ref().unwrap().next_relation_id, 6);
    let translated = preview(
        &finished,
        0,
        &[E::UpdateSlot {
            id: owned_id,
            first_center: [18., 20.],
            width_mm: 14.,
            spacing_mm: 40.,
            angle: SlotAngleEdit::Keep,
        }],
    )
    .unwrap();
    let (_, t) = sketch(&translated).straight_slot().unwrap();
    assert_eq!(
        (t.left_center, t.spacing_mm, t.width_mm, t.angle_degrees()),
        ([18., 20.], 40., 14., 30.)
    );
    assert_eq!(sketch(&translated).points[..4], result.points[..4]);
    let release = preview(&finished, 0, &[change(14., 40., SlotAngleEdit::Free)]).unwrap();
    assert_eq!(sketch(&release).points, result.points);
    assert_eq!(
        sketch(&release)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        1
    );

    let exact = result.resolve().unwrap();
    let along = DVec2::new((30_f64).to_radians().cos(), 0.5);
    let [top, r, bottom, l] = exact.holes[0].curves.as_slice() else {
        panic!()
    };
    for (edge, sign) in [(top, 1.), (bottom, -1.)] {
        let ExactCurve::Line { start, end } = edge.geometry else {
            panic!()
        };
        near(start.distance(end), 40., 1e-12);
        assert!((end - start).normalize().distance(along * sign) < 1e-12);
    }
    for (cap, expected_center, sign) in [(r, last.right_center(), 1.), (l, START, -1.)] {
        let ExactCurve::Arc {
            start,
            end,
            through,
            center,
            radius,
            sweep_rad,
        } = cap.geometry
        else {
            panic!()
        };
        assert!(center.distance(DVec2::from_array(expected_center)) < 1e-12);
        near(radius, 7., 1e-12);
        near(sweep_rad, -std::f64::consts::PI, 1e-12);
        assert!((through - center).normalize().distance(along * sign) < 1e-12);
        let tangent = |v: DVec2| (v - center).normalize().perp() * sweep_rad.signum();
        assert!(tangent(start).distance(along * sign) < 1e-12);
        assert!(tangent(end).distance(-along * sign) < 1e-12);
    }
    let before = finished.to_value().unwrap();
    let opened_bytes = fs::read(&path).unwrap();
    assert!(preview(&finished, 0, &[change(14., 45.9, SlotAngleEdit::Keep)]).is_ok());
    assert!(
        preview(&finished, 0, &[change(14., 46., SlotAngleEdit::Keep)]).is_err(),
        "tangent to Y=50 is invalid"
    );
    assert_eq!(finished.to_value().unwrap(), before);
    assert_eq!(fs::read(&path).unwrap(), opened_bytes);
    let solid = finished.evaluate().unwrap();
    near(solid.volume(), 16430.3097998705, 1e-7);
    let path = out.join("slot.step");
    export_step(&solid, &path).unwrap();
    let data = fs::read_to_string(&path).unwrap();
    let caps: Vec<_> = data
        .lines()
        .filter(|l| l.contains("CYLINDRICAL_SURFACE"))
        .collect();
    assert_eq!(caps.len(), 2, "{caps:?}");
    assert!(caps.iter().all(|l| l.ends_with(",7.);")), "{caps:?}");
    let solids = read_step(&mut File::open(&path).unwrap()).unwrap();
    assert_eq!(solids.len(), 1);
    near(solids[0].volume(), solid.volume(), 1e-7);
    fs::remove_dir_all(out).unwrap();
}

#[test]
fn a_free_drag_cannot_teleport_through_a_concave_outline() {
    let outline = fixture_plate(&[
        [0., 0.],
        [80., 0.],
        [80., 60.],
        [45., 60.],
        [45., 32.],
        [35., 32.],
        [35., 60.],
        [0., 60.],
    ]);
    let free = preview(&outline, 0, &[oriented(4., 34., 0.)]).unwrap();
    let saved = free.to_value().unwrap();
    let endpoint = preview(&free, 0, &[pose(4., 34., SlotAngleEdit::Drive(90.))]).unwrap();
    let [x, y] = slot_of(&endpoint).right_center();
    near(x, 20., 1e-12);
    near(y, 54., 1e-12);
    assert!(preview(&free, 0, &[pose(4., 34., SlotAngleEdit::Drive(45.))]).is_err());
    assert!(preview(&free, 0, &[pose(4., 34., SlotAngleEdit::Drag(90.))]).is_err());
    assert!(preview(&free, 0, &[pose(5., 34., SlotAngleEdit::Drag(1.))]).is_err());
    assert!(preview(&free, 0, &[pose(4., 34., SlotAngleEdit::Drag(-180.))]).is_err());
    assert_eq!(free.to_value().unwrap(), saved);
}

#[test]
fn legacy_horizontal_slot_omits_angle_and_can_release_without_moving() {
    let legacy = placed();
    let saved = legacy.to_value().unwrap();
    let row = &saved["features"][0]["profile"]["sketch"]["relations"]["items"][0];
    assert!(row.get("orientation").is_none() && row["slot"].get("orientation").is_none());
    assert_eq!(slot_of(&legacy).orientation, None);
    let free = preview(
        &legacy,
        0,
        &[E::UpdateSlot {
            id: R(1),
            first_center: MID,
            width_mm: 20.,
            spacing_mm: 50.,
            angle: SlotAngleEdit::Free,
        }],
    )
    .unwrap();
    assert_eq!(sketch(&free).points, sketch(&legacy).points);
    assert_eq!(sketch(&free).holes, sketch(&legacy).holes);
    assert!(slot_of(&free).angle_is_free());
    assert_eq!(
        sketch(&free)
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        9
    );
    let mut bad = free.to_value().unwrap();
    let row = &mut bad["features"][0]["profile"]["sketch"]["relations"]["items"][0];
    assert_eq!(
        row["slot"]["orientation"],
        json!({"mode":"free","degrees":0.})
    );
    row["slot"]["orientation"] = Value::Null;
    assert!(Part::from_json(&bad.to_string()).is_err());
    assert_eq!(parse(&saved).to_value().unwrap(), saved);
}

#[test]
fn free_angle_requires_room_even_in_a_suppressed_saved_feature() {
    let plate = fixture_plate(&[[0., 0.], [80., 0.], [80., 50.], [0., 50.]]);
    let free = preview(&plate, 0, &[oriented(10., 30., 0.)]).unwrap();
    let close = |angle| E::UpdateSlot {
        id: R(1),
        first_center: [20., 50. - 5. - 1.5e-6],
        width_mm: 10.,
        spacing_mm: 30.,
        angle,
    };
    // A driven pose can use this clearance, below the explicit margin
    // needed for a numerically certified free rotation.
    let driven = preview(&free, 0, &[close(SlotAngleEdit::Drive(0.))]).unwrap();
    assert!(driven.evaluate().is_ok());
    assert!(preview(&driven, 0, &[close(SlotAngleEdit::Free)]).is_err());
    let mut malformed = driven.to_value().unwrap();
    malformed["features"][0]["enabled"] = json!(false);
    let row = &mut malformed["features"][0]["profile"]["sketch"]["relations"]["items"][0];
    row["slot"]["orientation"]["mode"] = json!("free");
    let err = Part::from_json(&malformed.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("free slot needs clearance"), "{err}");
}

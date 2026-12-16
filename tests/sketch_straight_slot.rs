use std::fs::{self, File};
use std::path::Path;

use cadrum::DVec2;
use qubite_cad::document::Document;
use qubite_cad::exact_sketch::{
    CurveId as C, ExactCurve, ExactSketch, PointId as P, SlotDimension, StraightSlot,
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

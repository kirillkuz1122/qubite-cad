use std::f64::consts::PI;

use qubite_cad::exact_sketch::constraints::{
    Axis, Constraint, ConstraintError, ConstraintStatus, solve,
};
use qubite_cad::exact_sketch::{Anchor, Contour, Curve, CurveId, ExactSketch, LoopId, PointId};
use qubite_cad::part::{FeatureKind, Part, Profile};
use serde_json::json;

fn rectangle() -> ExactSketch {
    let ids = [PointId(30), PointId(4), PointId(99), PointId(47)];
    let points = ids
        .into_iter()
        .zip([[0.0, 0.0], [10.0, 2.0], [11.0, 8.0], [1.0, 6.0]]);
    ExactSketch {
        plane: None,
        points: points.map(|(id, xy)| Anchor { id, xy }).collect(),
        outer: Contour {
            id: LoopId(9),
            curves: (0..4)
                .map(|i| Curve::Line {
                    id: CurveId(20 + i as u32),
                    start: ids[i],
                    end: ids[(i + 1) % 4],
                })
                .collect(),
        },
        holes: vec![],
        relations: None,
    }
}

fn rect_constraints(base: u32) -> [Constraint; 4] {
    [
        Constraint::Horizontal {
            line: CurveId(base),
        },
        Constraint::Vertical {
            line: CurveId(base + 1),
        },
        Constraint::Horizontal {
            line: CurveId(base + 2),
        },
        Constraint::Vertical {
            line: CurveId(base + 3),
        },
    ]
}

#[test]
fn free_components_keep_least_movement_and_report_exact_rank() {
    let sketch = rectangle();
    let mut equations = rect_constraints(20).to_vec();
    equations.extend(rect_constraints(20)); // Redundancy must not reduce the reported rank twice.
    let solved = solve(&sketch, &equations).unwrap();
    assert_eq!(
        solved.status,
        ConstraintStatus::UnderConstrained {
            degrees_of_freedom: 4
        }
    );
    let xy: Vec<_> = solved
        .sketch
        .points
        .iter()
        .map(|anchor| anchor.xy)
        .collect();
    assert_eq!(xy, [[0.5, 1.0], [10.5, 1.0], [10.5, 7.0], [0.5, 7.0]]);
    let mut reordered = sketch.clone();
    reordered.points.reverse();
    equations.reverse();
    let mut again = solve(&reordered, &equations).unwrap();
    again.sketch.points.reverse();
    assert_eq!(again, solved);
    assert_eq!(solve(&solved.sketch, &equations).unwrap(), solved);
}

#[test]
fn two_fixed_opposite_corners_fully_constrain_a_rectangle() {
    let sketch = rectangle();
    let mut equations = rect_constraints(20).to_vec();
    equations.extend([
        Constraint::Fixed {
            point: PointId(30),
            xy: [2.0, 3.0],
        },
        Constraint::Fixed {
            point: PointId(99),
            xy: [14.0, 10.0],
        },
    ]);
    let solved = solve(&sketch, &equations).unwrap();
    assert_eq!(solved.status, ConstraintStatus::FullyConstrained);
    assert_eq!(solved.sketch.resolve().unwrap().area_mm2, 84.0);
    assert_eq!(solved.sketch.outer, sketch.outer);
    assert_eq!(sketch, rectangle());
}

#[test]
fn incompatible_fixes_produce_a_transitive_contradiction_witness() {
    let mut sketch = rectangle();
    let before = sketch.clone();
    let equations = [
        Constraint::Horizontal { line: CurveId(20) },
        Constraint::Horizontal { line: CurveId(21) },
        Constraint::Fixed {
            point: PointId(30),
            xy: [0.0, 5.0],
        },
        Constraint::Fixed {
            point: PointId(99),
            xy: [9.0, 6.0],
        },
    ];
    assert!(matches!(
        solve(&sketch, &equations),
        Err(ConstraintError::Contradictory {
            axis: Axis::Y,
            first: PointId(30),
            first_mm: 5.0,
            second: PointId(99),
            second_mm: 6.0,
        })
    ));
    assert_eq!(sketch, before);
    sketch.points[0].xy[1] = 100.0;
    assert!(matches!(
        solve(&sketch, &equations),
        Err(ConstraintError::Contradictory { .. })
    ));
}

#[test]
fn malformed_targets_and_geometric_collapse_are_different_errors() {
    let sketch = rectangle();
    assert!(matches!(
        solve(&sketch, &[Constraint::Vertical { line: CurveId(500) }]),
        Err(ConstraintError::InvalidInput(_))
    ));
    assert!(matches!(
        solve(
            &sketch,
            &[Constraint::Fixed {
                point: PointId(30),
                xy: [f64::NAN, 1.0]
            }]
        ),
        Err(ConstraintError::InvalidInput(_))
    ));
    assert!(matches!(
        solve(
            &sketch,
            &[
                Constraint::Horizontal { line: CurveId(20) },
                Constraint::Vertical { line: CurveId(20) },
            ]
        ),
        Err(ConstraintError::InvalidProfile(_))
    ));
    assert_eq!(sketch, rectangle());
}

#[test]
fn controller_screen_constraints_build_truly_exact_occt_geometry() {
    let example = include_str!("../examples/parts/controller-cover-exact.json");
    let source = Part::from_json(example).unwrap();
    let mut feature = source.features[0].clone();
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &mut feature.kind
    else {
        panic!("fixture is an exact extrusion");
    };

    let mut candidate = (**sketch).clone();
    candidate
        .points
        .iter_mut()
        .find(|p| p.id == PointId(14))
        .unwrap()
        .xy[1] += 0.25;
    let mut equations = rect_constraints(9).to_vec();
    equations.extend([
        Constraint::Fixed {
            point: PointId(13),
            xy: [-22.0, -12.5],
        },
        Constraint::Fixed {
            point: PointId(15),
            xy: [22.0, 12.5],
        },
    ]);
    let solved = solve(&candidate, &equations).unwrap();
    assert_eq!(
        solved.status,
        ConstraintStatus::UnderConstrained {
            degrees_of_freedom: 28
        }
    );
    assert_eq!(solved.sketch.outer, sketch.outer);
    assert_eq!(solved.sketch.holes, sketch.holes);
    assert_eq!(solved.sketch.plane, sketch.plane);
    assert_eq!(
        solved
            .sketch
            .points
            .iter()
            .find(|p| p.id == PointId(14))
            .unwrap()
            .xy,
        [22.0, -12.5]
    );
    assert!(matches!(
        solve(&candidate, &[Constraint::Horizontal { line: CurveId(13) }]),
        Err(ConstraintError::InvalidInput(_))
    ));

    **sketch = solved.sketch;
    // Serialize the numeric draft to a new Part; never overwrite the existing
    // formula-authored fixture or reuse its expression_sources.
    let new_part = Part::from_json(
        &json!({
            "schema_version": 2, "name": "Controller cover draft", "units": "mm",
            "features": [feature],
        })
        .to_string(),
    )
    .unwrap();
    let expected_volume = 3.0 * (80.0 * 48.0 - (4.0 - PI) * 25.0 - 44.0 * 25.0 - 2.0 * PI * 6.25);
    let actual = new_part.evaluate().unwrap().volume();
    assert!((actual - expected_volume).abs() < 1e-6);
    assert!((actual - source.evaluate().unwrap().volume() - 300.0).abs() < 1e-6);
}

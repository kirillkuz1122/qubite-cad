//! A regular three-point minor arc and the straight continuation at one
//! endpoint. A tangent relation adds one angular equation; it creates no
//! centre, radius, alignment pin or implicit coincidence.

use cadrum::DVec2;
use std::f64::consts::FRAC_PI_2;

use super::{
    ArcSide, Curve, CurveId, ExactCurve, ExactSketch, MIN_LENGTH, PointId, bad, geometry,
    valid_coord,
};
use crate::error::CadError;

// These are branch guards, not the tangency tolerance. Do not continue
// through a flat/semicircular arc, or take a shortcut to a same-facing cusp.
const TURN_MARGIN: f64 = 0.001;
const TURN_LIMIT: f64 = FRAC_PI_2 - TURN_MARGIN;
const FACING_LIMIT: f64 = FRAC_PI_2 - 0.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineArcJoin {
    line: CurveId,
    arc: CurveId,
    // Line tip, shared endpoint, arc through point, arc far endpoint.
    points: [PointId; 4],
}

impl LineArcJoin {
    pub fn vertex(self) -> PointId {
        self.points[1]
    }

    pub fn points(self) -> [PointId; 4] {
        self.points
    }

    // Saved arc side uses the canonical ascending endpoint ID convention.
    // The equation always traverses the arc away from the common endpoint.
    pub(super) fn orient_side(self, side: ArcSide) -> ArcSide {
        if self.vertex() < self.points[3] {
            side
        } else {
            match side {
                ArcSide::Left => ArcSide::Right,
                ArcSide::Right => ArcSide::Left,
            }
        }
    }
}

impl ExactSketch {
    /// Find an oriented, adjacent line/arc pair in a single contour,
    /// using identical anchor IDs rather than coincident coordinates.
    /// This is topological eligibility only; the solver also checks the
    /// arc branch, the equation's independence and the resulting profile.
    pub fn line_arc_join(&self, line: CurveId, arc: CurveId) -> Result<LineArcJoin, CadError> {
        let invalid = || {
            bad(format!(
                "line #{} and arc #{} must be distinct adjacent curves sharing exactly one endpoint",
                line.0, arc.0
            ))
        };
        if line == arc || line.0 == 0 || arc.0 == 0 {
            return Err(invalid());
        }
        if self
            .straight_slot()
            .is_some_and(|(_, s)| s.owns_curve(line) || s.owns_curve(arc))
        {
            return Err(bad("a generated slot edge cannot take a tangent relation"));
        }
        for contour in std::iter::once(&self.outer).chain(&self.holes) {
            let edges = &contour.curves;
            for (&first, &second) in edges.iter().zip(edges.iter().cycle().skip(1)) {
                let order = (first.id(), second.id());
                let (segment, curved, follows_line) = if order == (line, arc) {
                    (first, second, true)
                } else if order == (arc, line) {
                    (second, first, false)
                } else {
                    continue;
                };
                let (
                    Curve::Line {
                        start: p, end: q, ..
                    },
                    Curve::Arc {
                        start: a,
                        through: t,
                        end: b,
                        ..
                    },
                ) = (segment, curved)
                else {
                    return Err(invalid());
                };
                let points = if follows_line && q == a {
                    [p, a, t, b]
                } else if !follows_line && b == p {
                    [q, b, t, a]
                } else {
                    return Err(invalid());
                };
                if (0..4).any(|i| points[i].0 == 0 || points[..i].contains(&points[i])) {
                    return Err(invalid());
                }
                return Ok(LineArcJoin { line, arc, points });
            }
        }
        Err(invalid())
    }
}

pub(super) fn verified_join(
    sketch: &ExactSketch,
    line: CurveId,
    arc: CurveId,
    vertex: PointId,
) -> Result<LineArcJoin, CadError> {
    let join = sketch.line_arc_join(line, arc)?;
    if join.vertex() != vertex {
        return Err(bad("tangent endpoints no longer share the saved vertex"));
    }
    Ok(join)
}

pub(super) fn saved_side(sketch: &ExactSketch, join: LineArcJoin) -> Result<ArcSide, CadError> {
    let [l, a, t, b] = join
        .points()
        .map(|id| sketch.points.iter().find(|p| p.id == id).map(|p| p.xy));
    let [Some(l), Some(a), Some(t), Some(b)] = [l, a, t, b] else {
        return Err(bad("missing tangent anchor"));
    };
    let directed = super::arcs::side([a, t, b]);
    if sample([l, a, t, b], directed).is_none() {
        return Err(bad(
            "tangency needs a regular minor arc and a line continuing away from its endpoint",
        ));
    }
    Ok(join.orient_side(directed))
}

pub(super) struct Sample {
    pub rad: f64,
    pub tolerance_rad: f64,
    pub scale_mm: f64,
    pub gradient: [[f64; 2]; 4],
}

fn rays([l, a, t, b]: [[f64; 2]; 4]) -> [DVec2; 4] {
    let [l, a, t, b] = [l, a, t, b].map(DVec2::from_array);
    [l - a, t - a, b - a, b - t]
}

fn rotation(from: DVec2, to: DVec2) -> f64 {
    from.perp_dot(to).atan2(from.dot(to))
}

fn side_sign(side: ArcSide) -> f64 {
    match side {
        ArcSide::Left => 1.,
        ArcSide::Right => -1.,
    }
}

fn regular_turn(turn: f64) -> bool {
    // Use the same open interval for the reader, the seed, and every
    // continuous solver step. The lower floating-point boundary can be
    // represented exactly, so a Range::contains here is not equivalent.
    turn > TURN_MARGIN && turn < TURN_LIMIT
}

fn angles([line, first, chord, last]: [DVec2; 4]) -> (f64, f64) {
    // By the inscribed angle theorem, tangent(A) = chord(A,B)
    // rotated by heading(A,T) - heading(T,B); both directed away from A.
    let turn = rotation(last, first);
    let (s, c) = turn.sin_cos();
    let tangent = chord * c + chord.perp() * s;
    (turn, rotation(-line, tangent))
}

pub(super) fn sample(positions: [[f64; 2]; 4], side: ArcSide) -> Option<Sample> {
    if !positions.into_iter().flatten().all(valid_coord) {
        return None;
    }
    let edges = rays(positions);
    let scale_mm = edges
        .map(DVec2::length)
        .into_iter()
        .fold(f64::INFINITY, f64::min);
    if scale_mm <= MIN_LENGTH {
        return None;
    }
    let (turn, rad) = angles(edges);
    if !regular_turn(turn * side_sign(side)) || rad.abs() >= FACING_LIMIT {
        return None;
    }
    let [_, a, t, b] = positions.map(DVec2::from_array);
    let ExactCurve::Arc { sweep_rad, .. } = geometry::make_arc(a, t, b)? else {
        return None;
    };
    if !regular_turn(sweep_rad.abs() * 0.5) {
        return None;
    }
    let extent = positions
        .into_iter()
        .flatten()
        .map(f64::abs)
        .fold(1., f64::max);
    let tolerance_rad = 1e-10_f64.max(64. * f64::EPSILON * extent / scale_mm);
    if tolerance_rad > 1e-6 {
        return None;
    }
    let [line, first, chord, last] = edges.map(|v| v.perp() / v.length_squared());
    let [tip, through, far] = [-line, first + last, chord - last];
    Some(Sample {
        rad,
        tolerance_rad,
        scale_mm,
        gradient: [tip, -tip - through - far, through, far].map(|v| v.to_array()),
    })
}

pub(super) fn matches(points: [[f64; 2]; 4], side: ArcSide) -> bool {
    sample(points, side).is_some_and(|s| s.rad.abs() <= s.tolerance_rad)
}

/// A linearly interpolated nonzero vector turns monotonically on an
/// interval of less than pi. Add those directed angle envelopes to bound
/// the entire step, not just its samples. Damping can take smaller steps
/// when the bound is conservative about independent motions.
pub(super) fn stays_on_branch(from: [[f64; 2]; 4], to: [[f64; 2]; 4], side: ArcSide) -> bool {
    if from == to {
        // No interpolation on a stationary seed. Let the same predicate
        // used by the reader decide whether this configuration is valid.
        return sample(from, side).is_some();
    }
    let old = rays(from);
    let new = rays(to);
    let mut change = [0.; 4];
    for (i, (a, b)) in old.into_iter().zip(new).enumerate() {
        let step = b - a;
        let norm = step.length_squared();
        let nearest = if norm == 0. {
            a
        } else {
            a + step * (-a.dot(step) / norm).clamp(0., 1.)
        };
        if nearest.length() <= MIN_LENGTH {
            return false;
        }
        change[i] = rotation(a, b);
    }
    let (turn, angle) = angles(old);
    let side = side_sign(side);
    let bounds = |start, deltas: &[f64]| {
        deltas
            .iter()
            .fold([start; 2], |[lo, hi], &d| [lo + d.min(0.), hi + d.max(0.)])
    };
    let [lo, hi] = bounds(turn * side, &[change[1] * side, -change[3] * side]);
    let [left, right] = bounds(angle, &[-change[0], change[1], change[2], -change[3]]);
    regular_turn(lo) && regular_turn(hi) && left > -FACING_LIMIT && right < FACING_LIMIT
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> [[f64; 2]; 4] {
        [[-18., 24.], [0., 0.], [20., -10.], [40., 0.]]
    }

    #[test]
    fn exact_tangent_not_a_cusp_and_gradient_matches_all_four_anchors() {
        for scale in [1., -1.] {
            let p = setup().map(|[x, y]| [x + 30., y * scale - 17.]);
            let side = super::super::arcs::side([p[1], p[2], p[3]]);
            let s = sample(p, side).unwrap();
            assert!(s.rad.abs() <= s.tolerance_rad);
            for point in 0..4 {
                for axis in 0..2 {
                    let mut a = p;
                    let mut b = p;
                    a[point][axis] += 1e-4;
                    b[point][axis] -= 1e-4;
                    let f = |q| sample(q, side).unwrap().rad;
                    assert!(((f(a) - f(b)) / 2e-4 - s.gradient[point][axis]).abs() < 1e-9);
                }
            }
            let mut cusp = p;
            cusp[0] = [2. * p[1][0] - p[0][0], 2. * p[1][1] - p[0][1]];
            assert!(sample(cusp, side).is_none());
            assert!(!stays_on_branch(p, cusp, side));
        }
    }

    #[test]
    fn stationary_seed_and_verify_use_identical_strict_turn_margins() {
        use super::super::{
            Anchor, Contour, LoopId,
            constraints::{ConstraintStatus, solve},
            relations::{Relation, RelationId, RelationSet, VERSION},
        };

        // This was accepted by Sample's inclusive lower bound but refused
        // by the continuous-step guard, even without moving an anchor.
        let exact_lower = TURN_MARGIN;
        assert!(!regular_turn(exact_lower));
        assert!(!regular_turn(TURN_LIMIT));
        let half = 0.3125;
        let seed = |turn: f64, sag: f64| {
            [
                [-half * turn.cos(), half * turn.sin()],
                [0., 0.],
                [half, -sag],
                [half * 2., 0.],
            ]
        };
        let lower = seed(exact_lower, 0.00015625001302083463);
        assert_eq!(angles(rays(lower)).0, -exact_lower);
        for (positions, eligible) in std::iter::once((lower, false)).chain(
            [
                (TURN_MARGIN - 1e-8, false),
                (TURN_MARGIN + 1e-8, true),
                (TURN_LIMIT - 1e-8, true),
                (TURN_LIMIT + 1e-8, false),
            ]
            .map(|(turn, ok)| (seed(turn, half * (turn * 0.5).tan()), ok)),
        ) {
            assert_eq!(
                sample(positions, ArcSide::Right).is_some(),
                eligible,
                "{positions:?}"
            );
            assert_eq!(
                stays_on_branch(positions, positions, ArcSide::Right),
                eligible
            );
            let stored = Relation::LineArcTangent {
                id: RelationId(1),
                line: CurveId(41),
                arc: CurveId(57),
                vertex: PointId(2),
                side: ArcSide::Right,
            };
            let draft = ExactSketch {
                plane: None,
                points: (1..=4u32)
                    .zip(positions)
                    .map(|(id, xy)| Anchor {
                        id: PointId(id),
                        xy,
                    })
                    .collect(),
                outer: Contour {
                    id: LoopId(1),
                    curves: vec![
                        Curve::Line {
                            id: CurveId(41),
                            start: PointId(1),
                            end: PointId(2),
                        },
                        Curve::Arc {
                            id: CurveId(57),
                            start: PointId(2),
                            through: PointId(3),
                            end: PointId(4),
                        },
                        Curve::Line {
                            id: CurveId(89),
                            start: PointId(4),
                            end: PointId(1),
                        },
                    ],
                },
                holes: vec![],
                relations: None,
            };
            let mut saved = draft.clone();
            saved.relations = Some(RelationSet {
                version: VERSION,
                next_relation_id: 2,
                items: vec![stored],
                reference_lengths: vec![],
                reference_only_history: false,
            });
            assert_eq!(saved.validate_relations().is_ok(), eligible);
            let state = saved.constraint_state(&[]);
            assert_eq!(state.is_ok(), eligible, "{state:?}");
            let solution = solve(&draft, &[stored.equation()]);
            assert_eq!(solution.is_ok(), eligible, "{solution:?}");
            if let Ok(s) = solution {
                assert_eq!(s.sketch, draft);
                assert_eq!(
                    s.status,
                    ConstraintStatus::UnderConstrained {
                        degrees_of_freedom: 7
                    }
                );
                assert_eq!(state.unwrap().degrees_of_freedom, 7);
            }
        }
    }

    #[test]
    fn two_good_samples_cannot_jump_over_degenerate_geometry() {
        let p = setup();
        let mirror = p.map(|xy| xy.map(|v| -v));
        assert!(matches(p, ArcSide::Right));
        assert!(matches(mirror, ArcSide::Right));
        assert!(!stays_on_branch(p, mirror, ArcSide::Right));
        let translated = p.map(|[x, y]| [x + 40., y + 13.]);
        assert!(stays_on_branch(p, translated, ArcSide::Right));
        for through in [[20., 0.], [20., -20.], [20., -22.], [20., 10.]] {
            let mut q = p;
            q[2] = through;
            assert!(sample(q, ArcSide::Right).is_none());
            assert!(!stays_on_branch(p, q, ArcSide::Right));
        }
    }
}

//! A driver for the radius of a regular minor three-point arc. It does not
//! introduce a centre or a sweep in the saved geometry. This first slice
//! deliberately holds the chord in the saved hard X/Y chart and moves only
//! the independent through anchor. Its position along the arc is not fixed
//! by the radius alone.

use std::collections::BTreeMap;
use std::f64::consts::PI;

use cadrum::DVec2;
use serde::{Deserialize, Serialize};

use super::{
    Curve, CurveId, EPS, ExactCurve, ExactSketch, MIN_LENGTH, PointId, bad, geometry, valid_radius,
};
use crate::error::CadError;

const SWEEP_MARGIN_RAD: f64 = 0.002;

/// The side of the minor arc relative to the chord directed from the lower
/// to the higher endpoint ID. Reversing a contour does not flip this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArcSide {
    Left,
    Right,
}

pub(super) fn anchors(curves: &BTreeMap<CurveId, Curve>, id: CurveId) -> Option<[PointId; 3]> {
    let &Curve::Arc {
        start,
        through,
        end,
        ..
    } = curves.get(&id)?
    else {
        return None;
    };
    Some([start.min(end), through, start.max(end)])
}

pub(super) fn isolated_anchors(
    curves: &BTreeMap<CurveId, Curve>,
    id: CurveId,
) -> Result<[PointId; 3], &'static str> {
    let [a, t, b] = anchors(curves, id).ok_or("the selected curve is not a three-point arc")?;
    if a == b
        || a == t
        || b == t
        || curves.iter().any(|(&other, c)| {
            other != id
                && match *c {
                    Curve::Line { start, end, .. } => t == start || t == end,
                    Curve::Arc {
                        start,
                        through,
                        end,
                        ..
                    } => t == start || t == through || t == end,
                    Curve::Circle { center, .. } => t == center,
                }
        })
    {
        return Err("the through point of the arc is shared with other geometry");
    }
    Ok([a, t, b])
}

/// The affine isolation check is the same on write, on read and in tools.
/// In particular an arc endpoint appearing at the origin is NOT pinned,
/// and an effectively stationary projection from an unrelated nonlinear
/// row is NOT a hard constraint.
pub(super) fn check_chart(
    xy: [[f64; 2]; 3],
    groups: &[[Option<usize>; 2]],
    points: [usize; 3],
) -> Result<(), &'static str> {
    let [a, t, b] = points;
    if groups[a] != [None; 2] || groups[b] != [None; 2] {
        return Err("both chord endpoints must be fixed by saved X/Y constraints");
    }
    for (axis, group) in groups[t].into_iter().enumerate() {
        if let Some(group) = group
            && groups
                .iter()
                .enumerate()
                .any(|(i, g)| i != t && g[axis] == Some(group))
        {
            return Err("the through point must not share any free X/Y coordinate");
        }
    }
    match groups[t] {
        [Some(_), Some(_)] => Ok(()),
        [None, None] => Err("the arc radius is already determined by the fixed through point"),
        [gx, _] => {
            // Along a fixed axis away from the midpoint, a circle section
            // can have two nearby solutions. Only support the explicit
            // bisector on a horizontal/vertical chord in the one-axis case.
            let along = usize::from(gx.is_some());
            let across = 1 - along;
            if xy[0][across] == xy[2][across] && xy[1][along] == (xy[0][along] + xy[2][along]) * 0.5
            {
                Ok(())
            } else {
                Err("a one-axis through point must lie on the hard-constrained chord bisector")
            }
        }
    }
}

pub(super) fn side(xy: [[f64; 2]; 3]) -> ArcSide {
    let [a, t, b] = xy.map(DVec2::from_array);
    if (b - a).perp_dot(t - a).is_sign_positive() {
        ArcSide::Left
    } else {
        ArcSide::Right
    }
}

pub(super) fn valid_target(xy: [[f64; 2]; 3], mm: f64) -> bool {
    let [a, _, b] = xy.map(DVec2::from_array);
    let half = a.distance(b) * 0.5;
    valid_radius(mm)
        && mm > half / (SWEEP_MARGIN_RAD * 0.5).cos()
        && mm < half / (SWEEP_MARGIN_RAD * 0.5).sin()
}

pub(super) struct Sample {
    pub mm: f64,
    pub tolerance_mm: f64,
    pub gradient: [f64; 2],
}

impl Sample {
    pub fn accepts(&self, mm: f64) -> bool {
        (self.mm - mm).abs() <= self.tolerance_mm
    }
}

pub(super) fn sample(xy: [[f64; 2]; 3], branch: ArcSide) -> Option<Sample> {
    let [a, t, b] = xy.map(DVec2::from_array);
    let ExactCurve::Arc {
        radius, sweep_rad, ..
    } = geometry::make_arc(a, t, b)?
    else {
        return None;
    };
    let ta = t - a;
    let tb = t - b;
    let chord = b - a;
    let cross = chord.perp_dot(ta);
    if side(xy) != branch
        || !(SWEEP_MARGIN_RAD..PI - SWEEP_MARGIN_RAD).contains(&sweep_rad.abs())
        || cross.abs() / chord.length() <= MIN_LENGTH
    {
        return None;
    }
    // R = |T-A| |T-B| |B-A| / (2 |(B-A) × (T-A)|).
    // The chord is hard-fixed, so only the derivative of T is needed.
    let gradient =
        radius * (ta / ta.length_squared() + tb / tb.length_squared() - chord.perp() / cross);
    let scale = xy
        .into_iter()
        .flatten()
        .map(f64::abs)
        .fold(radius.max(1.0), f64::max);
    let tolerance_mm = 1e-10_f64.max(32.0 * f64::EPSILON * scale * gradient.length().max(1.0));
    // Do not accept a nearly flat, poorly conditioned arc merely by
    // loosening the radius check past physical sketch tolerances.
    (gradient.is_finite() && tolerance_mm <= EPS * 0.25).then_some(Sample {
        mm: radius,
        tolerance_mm,
        gradient: gradient.to_array(),
    })
}

impl ExactSketch {
    /// Measure the actual circumradius of a three-point arc, including valid
    /// major arcs. See ConstraintState::can_dimension_arc_radius to tell
    /// whether the more limited driving operation is available.
    pub fn arc_radius_mm(&self, arc: CurveId) -> Result<f64, CadError> {
        let xy = self.arc_positions(arc)?;
        let [start, through, end] = xy.map(DVec2::from_array);
        match geometry::make_arc(start, through, end) {
            Some(ExactCurve::Arc { radius, .. }) => Ok(radius),
            _ => Err(bad(format!("arc #{} is degenerate", arc.0))),
        }
    }

    pub(super) fn arc_positions(&self, arc: CurveId) -> Result<[[f64; 2]; 3], CadError> {
        let curves = std::iter::once(&self.outer)
            .chain(&self.holes)
            .flat_map(|l| &l.curves)
            .map(|&c| (c.id(), c))
            .collect();
        let [a, t, b] = anchors(&curves, arc)
            .ok_or_else(|| bad(format!("curve #{} is not a three-point arc", arc.0)))?;
        let xy = |id| {
            self.points
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.xy)
                .ok_or_else(|| bad(format!("arc #{} references a missing anchor", arc.0)))
        };
        Ok([xy(a)?, xy(t)?, xy(b)?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn through_gradient_matches_the_exact_curve_on_both_sides_of_an_oblique_chord() {
        for mirror in [1., -1.] {
            let xy = [[0., 0.], [17., 11. * mirror], [40., 8. * mirror]];
            let branch = side(xy);
            let got = sample(xy, branch).unwrap();
            for axis in 0..2 {
                let mut plus = xy;
                let mut minus = xy;
                let delta = 1e-4;
                plus[1][axis] += delta;
                minus[1][axis] -= delta;
                let numerical = (sample(plus, branch).unwrap().mm
                    - sample(minus, branch).unwrap().mm)
                    / (2.0 * delta);
                assert!((numerical - got.gradient[axis]).abs() < 1e-7);
            }
        }
    }
}

//! Stable adjacent straight sides and the signed principal angle between
//! their rays. Geometry is sketch-local, and ray order is by CurveId, not
//! by click order or contour winding.

use super::{Curve, CurveId, ExactSketch, MIN_LENGTH, PointId, bad, valid_coord};
use crate::error::CadError;

pub const MIN_ANGLE_DEGREES: f64 = 0.1;
pub const MAX_ANGLE_DEGREES: f64 = 179.9;
const SEED_MARGIN_RAD: f64 = 0.000_872_664_625_997_164_8; // 0.05 degrees
const MAX_ANGLE_ERROR_RAD: f64 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StraightCorner {
    lines: [CurveId; 2],
    points: [PointId; 3],
}

impl StraightCorner {
    pub fn lines(self) -> [CurveId; 2] {
        self.lines
    }
    /// First ray tip, common vertex, second ray tip.
    pub fn points(self) -> [PointId; 3] {
        self.points
    }
    pub fn vertex(self) -> PointId {
        self.points[1]
    }
}

impl ExactSketch {
    /// Find the two distinct, cyclically adjacent straight sides of one
    /// profile loop. Coincident coordinates do not create adjacency.
    pub fn straight_corner(
        &self,
        first: CurveId,
        second: CurveId,
    ) -> Result<StraightCorner, CadError> {
        let lines = [first.min(second), first.max(second)];
        let invalid = || {
            bad(format!(
                "curves #{} and #{} must be distinct adjacent straight lines sharing one vertex",
                first.0, second.0
            ))
        };
        if first == second || lines[0].0 == 0 {
            return Err(invalid());
        }
        for contour in std::iter::once(&self.outer).chain(&self.holes) {
            let curves = &contour.curves;
            for (&a, &b) in curves.iter().zip(curves.iter().cycle().skip(1)) {
                let pair = [a, b].map(Curve::id);
                if [pair[0].min(pair[1]), pair[0].max(pair[1])] != lines {
                    continue;
                }
                let [a, b] = if pair == lines { [a, b] } else { [b, a] };
                let [
                    Curve::Line {
                        start: a0, end: a1, ..
                    },
                    Curve::Line {
                        start: b0, end: b1, ..
                    },
                ] = [a, b]
                else {
                    return Err(invalid());
                };
                if a0 == a1 || b0 == b1 {
                    return Err(invalid());
                }
                let mut common = [a0, a1].into_iter().filter(|p| *p == b0 || *p == b1);
                let vertex = common.next().ok_or_else(&invalid)?;
                if common.next().is_some() {
                    return Err(invalid());
                }
                let tips = [
                    if a0 == vertex { a1 } else { a0 },
                    if b0 == vertex { b1 } else { b0 },
                ];
                return Ok(StraightCorner {
                    lines,
                    points: [tips[0], vertex, tips[1]],
                });
            }
        }
        Err(invalid())
    }

    /// Signed angle at the named corner in local sketch degrees.
    pub fn corner_degrees(&self, corner: StraightCorner) -> Result<f64, CadError> {
        let [first, second] = corner.lines();
        if self.straight_corner(first, second)? != corner {
            return Err(bad(
                "the selected corner no longer matches its straight sides",
            ));
        }
        let mut positions = [[0.; 2]; 3];
        for (xy, id) in positions.iter_mut().zip(corner.points()) {
            *xy = self
                .points
                .iter()
                .find(|p| p.id == id)
                .ok_or_else(|| bad("missing corner anchor"))?
                .xy;
        }
        let angle = sample(positions).ok_or_else(|| {
            bad("the angle is collinear, too short or too close to a straight angle")
        })?;
        Ok(angle.rad.to_degrees())
    }
}

pub(super) fn verified_corner(
    sketch: &ExactSketch,
    first: CurveId,
    second: CurveId,
    vertex: PointId,
) -> Result<StraightCorner, CadError> {
    let corner = sketch.straight_corner(first, second)?;
    if corner.lines() != [first, second] || corner.vertex() != vertex {
        return Err(bad(
            "angle requires canonical side order and the common vertex",
        ));
    }
    Ok(corner)
}

pub(super) fn valid_signed(degrees: f64) -> bool {
    (MIN_ANGLE_DEGREES..=MAX_ANGLE_DEGREES).contains(&degrees.abs())
}

pub(super) fn matches(points: [[f64; 2]; 3], signed_deg: f64) -> bool {
    valid_signed(signed_deg)
        && sample(points).is_some_and(|got| got.accepts(signed_deg.to_radians()))
}

pub(super) struct Measurement {
    pub rad: f64,
    pub tolerance_rad: f64,
    pub short_ray_mm: f64,
    pub gradient: [[f64; 2]; 3],
}

impl Measurement {
    pub fn accepts(&self, target_rad: f64) -> bool {
        self.rad.is_sign_positive() == target_rad.is_sign_positive()
            && (self.rad - target_rad).abs() <= self.tolerance_rad
    }
}

fn diff(u: [f64; 2], v: [f64; 2]) -> [f64; 2] {
    [u[0] - v[0], u[1] - v[1]]
}
fn cross(u: [f64; 2], v: [f64; 2]) -> f64 {
    u[0] * v[1] - u[1] * v[0]
}
fn dot(u: [f64; 2], v: [f64; 2]) -> f64 {
    u[0] * v[0] + u[1] * v[1]
}
fn length([x, y]: [f64; 2]) -> f64 {
    x.hypot(y)
}
fn rays([a, v, b]: [[f64; 2]; 3]) -> [[f64; 2]; 2] {
    [diff(a, v), diff(b, v)]
}

pub(super) fn sample(points: [[f64; 2]; 3]) -> Option<Measurement> {
    if !points.into_iter().flatten().all(valid_coord) {
        return None;
    }
    let [u, v] = rays(points);
    let [lu, lv] = [length(u), length(v)];
    let short_ray_mm = lu.min(lv);
    if short_ray_mm <= MIN_LENGTH {
        return None;
    }
    let rad = cross(u, v).atan2(dot(u, v));
    if !(SEED_MARGIN_RAD..=std::f64::consts::PI - SEED_MARGIN_RAD).contains(&rad.abs()) {
        return None;
    }
    let extent = points
        .into_iter()
        .flatten()
        .map(f64::abs)
        .fold(1.0, f64::max);
    let tolerance_rad = 1e-10_f64.max(32.0 * f64::EPSILON * extent / short_ray_mm);
    if tolerance_rad > MAX_ANGLE_ERROR_RAD {
        return None;
    }
    // ∂ atan2(dy,dx)/∂[dx,dy] = perp(ray)/|ray|².
    let [[ux, uy], [vx, vy]] = [u, v].map(|ray| {
        let [x, y] = ray;
        let denom = dot(ray, ray);
        [-y / denom, x / denom]
    });
    Some(Measurement {
        rad,
        tolerance_rad,
        short_ray_mm,
        gradient: [[-ux, -uy], [ux - vx, uy - vy], [vx, vy]],
    })
}

/// A linear coordinate step traces a quadratic signed cross product.
/// Checking only the endpoints can jump over two zeros (or touch a
/// double zero), even when endpoint angles have the same sign.
pub(super) fn stays_on_branch(from: [[f64; 2]; 3], to: [[f64; 2]; 3], facing: f64) -> bool {
    let [u0, v0] = rays(from);
    let [u1, v1] = rays(to);
    let [du, dv] = [diff(u1, u0), diff(v1, v0)];
    let facing = facing.signum();
    let floor = 64.0 * f64::EPSILON * length(u0).max(length(u1)) * length(v0).max(length(v1));
    if facing * cross(u0, v0) <= floor || facing * cross(u1, v1) <= floor {
        return false;
    }
    let c2 = facing * cross(du, dv);
    let c1 = facing * (cross(u0, dv) + cross(du, v0));
    if c2 > 0.0 {
        let t = -c1 / (2.0 * c2);
        if t > 0.0 && t < 1.0 {
            let at = |p: [f64; 2], d: [f64; 2]| [p[0] + t * d[0], p[1] + t * d[1]];
            return facing * cross(at(u0, du), at(v0, dv)) > floor;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_endpoint_angles_do_not_authorize_a_jump_across_zero_area() {
        let old = [[2., 0.], [0., 0.], [0., 2.]];
        let mirrored_both = [[-2., 0.], [0., 0.], [0., -2.]];
        assert!(matches(old, 90.0));
        assert!(matches(mirrored_both, 90.0));
        assert!(!stays_on_branch(old, mirrored_both, 1.0));
        let regular = [[1., 2.], [0., 0.], [-1., 2.]];
        assert!(stays_on_branch(old, regular, 1.0));
        assert!(!stays_on_branch(old, regular, -1.0));
    }

    #[test]
    fn angle_of_rays_on_opposite_sides_of_world_heading_cut_is_small() {
        let ray = |degrees: f64| {
            let radians = degrees.to_radians();
            [10.0 * radians.cos(), 10.0 * radians.sin()]
        };
        assert!(matches([ray(179.), [0., 0.], ray(-179.)], 2.));
        assert!(!matches([ray(179.), [0., 0.], ray(-179.)], -2.));
    }
}

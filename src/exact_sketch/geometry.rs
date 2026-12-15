use std::f64::consts::{PI, TAU};

use cadrum::DVec2;

use crate::error::CadError;

use super::{EPS, ExactCurve, MIN_LENGTH, ResolvedContour, bad, valid_coord, valid_radius};

pub(super) fn make_arc(start: DVec2, through: DVec2, end: DVec2) -> Option<ExactCurve> {
    let u = through - start;
    let v = end - start;
    let size = u.length().max(v.length());
    let twice_cross = 2.0 * u.perp_dot(v);
    if u.length() <= MIN_LENGTH
        || v.length() <= MIN_LENGTH
        || through.distance(end) <= MIN_LENGTH
        || twice_cross.abs() <= EPS * size
    {
        return None;
    }
    let center =
        start + (u.perp() * v.length_squared() - v.perp() * u.length_squared()) / twice_cross;
    let radius = start.distance(center);
    if ![center.x, center.y].into_iter().all(valid_coord) || !valid_radius(radius) {
        return None;
    }
    let angle = |p: DVec2| (p - center).y.atan2((p - center).x);
    let initial = angle(start);
    let middle = (angle(through) - initial).rem_euclid(TAU);
    let ccw = (angle(end) - initial).rem_euclid(TAU);
    let sweep_rad = if middle < ccw { ccw } else { ccw - TAU };
    Some(ExactCurve::Arc {
        start,
        through,
        end,
        center,
        radius,
        sweep_rad,
    })
}

impl ExactCurve {
    pub(super) fn on_edge(self) -> DVec2 {
        match self {
            Self::Line { start, .. } | Self::Arc { start, .. } => start,
            Self::Circle { center, radius } => center + DVec2::X * radius,
        }
    }

    pub(super) fn end(self) -> DVec2 {
        match self {
            Self::Line { end, .. } | Self::Arc { end, .. } => end,
            Self::Circle { .. } => self.on_edge(),
        }
    }

    pub(super) fn area_contribution(self, origin: DVec2) -> f64 {
        match self {
            Self::Line { start, end } => (start - origin).perp_dot(end - origin) / 2.0,
            Self::Arc {
                start,
                end,
                center,
                radius,
                sweep_rad,
                ..
            } => ((center - origin).perp_dot(end - start) + radius * radius * sweep_rad) / 2.0,
            Self::Circle { radius, .. } => PI * radius * radius,
        }
    }

    fn radial(self) -> Radial {
        match self {
            Self::Arc {
                start,
                end,
                center,
                radius,
                sweep_rad,
                ..
            } => {
                let delta = start - center;
                Radial {
                    center,
                    radius,
                    arc: Some(ArcSpan {
                        start,
                        end,
                        angle: delta.y.atan2(delta.x),
                        sweep: sweep_rad,
                    }),
                }
            }
            Self::Circle { center, radius } => Radial {
                center,
                radius,
                arc: None,
            },
            Self::Line { .. } => unreachable!("line isn't radial"),
        }
    }
}

#[derive(Clone, Copy)]
struct ArcSpan {
    start: DVec2,
    end: DVec2,
    angle: f64,
    sweep: f64,
}

#[derive(Clone, Copy)]
struct Radial {
    center: DVec2,
    radius: f64,
    arc: Option<ArcSpan>,
}

impl Radial {
    fn contains_angle(self, point: DVec2, strict: bool) -> bool {
        let Some(arc) = self.arc else { return true };
        let delta = point - self.center;
        let theta = ((delta.y.atan2(delta.x) - arc.angle) * arc.sweep.signum()).rem_euclid(TAU);
        let tolerance = EPS / self.radius;
        if strict {
            theta > tolerance && theta < arc.sweep.abs() - tolerance
        } else {
            theta <= arc.sweep.abs() + tolerance || theta >= TAU - tolerance
        }
    }

    fn mid(self) -> DVec2 {
        let Some(arc) = self.arc else {
            return self.center + self.radius * DVec2::X;
        };
        let t = arc.angle + arc.sweep / 2.0;
        self.center + self.radius * DVec2::new(t.cos(), t.sin())
    }
}

#[derive(Default)]
pub(super) struct Hits {
    pub points: Vec<DVec2>,
    pub overlap: bool,
}

impl Hits {
    fn push(&mut self, p: DVec2) {
        if !self.points.iter().any(|&q| p.distance(q) <= EPS) {
            self.points.push(p);
        }
    }
}

pub(super) fn intersections(a: ExactCurve, b: ExactCurve) -> Hits {
    match (a, b) {
        (ExactCurve::Line { start: a, end: b }, ExactCurve::Line { start: c, end: d }) => {
            line_line(a, b, c, d)
        }
        (ExactCurve::Line { start, end }, curve) | (curve, ExactCurve::Line { start, end }) => {
            line_radial(start, end, curve.radial())
        }
        (a, b) => radial_radial(a.radial(), b.radial()),
    }
}

fn line_line(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> Hits {
    let mut hits = Hits::default();
    let (u, v) = ((b - a).normalize(), (d - c).normalize());
    let (len_u, len_v) = (a.distance(b), c.distance(d));
    let cross = u.perp_dot(v);
    let w = c - a;
    if cross.abs() <= 1e-12 {
        if u.perp_dot(w).abs() > EPS {
            return hits;
        }
        let (c_pos, d_pos) = (w.dot(u), (d - a).dot(u));
        let lo = c_pos.min(d_pos).max(0.0);
        let hi = c_pos.max(d_pos).min(len_u);
        if hi >= lo - EPS {
            if hi > lo + EPS {
                hits.overlap = true;
            } else {
                hits.push(a + u * ((lo + hi) / 2.0));
            }
        }
        return hits;
    }
    let t = w.perp_dot(v) / cross;
    let s = w.perp_dot(u) / cross;
    if (-EPS..=len_u + EPS).contains(&t) && (-EPS..=len_v + EPS).contains(&s) {
        hits.push(a + u * t);
    }
    hits
}

fn line_radial(start: DVec2, end: DVec2, circle: Radial) -> Hits {
    let mut hits = Hits::default();
    let dir = (end - start).normalize();
    let length = end.distance(start);
    let c = circle.center - start;
    let distance = dir.perp_dot(c).abs();
    if distance > circle.radius + EPS {
        return hits;
    }
    let offset = if (circle.radius - distance).abs() <= EPS {
        0.0
    } else {
        ((circle.radius - distance) * (circle.radius + distance)).sqrt()
    };
    let along = c.dot(dir);
    for t in [along - offset, along + offset] {
        if (-EPS..=length + EPS).contains(&t) {
            let p = start + dir * t;
            if circle.contains_angle(p, false) {
                hits.push(p);
            }
        }
    }
    hits
}

fn radial_radial(a: Radial, b: Radial) -> Hits {
    let mut hits = Hits::default();
    let delta = b.center - a.center;
    let distance = delta.length();
    if distance <= EPS {
        if (a.radius - b.radius).abs() > EPS {
            return hits;
        }
        let (Some(a_arc), Some(b_arc)) = (a.arc, b.arc) else {
            hits.overlap = true;
            return hits;
        };
        // Same supporting circle. An endpoint in the other's interior or a
        // midpoint in both means a shared open interval, not a single touch.
        for point in [a_arc.start, a_arc.end, a.mid()] {
            hits.overlap |= b.contains_angle(point, true);
            if b.contains_angle(point, false) {
                hits.push(point);
            }
        }
        for point in [b_arc.start, b_arc.end, b.mid()] {
            hits.overlap |= a.contains_angle(point, true);
            if a.contains_angle(point, false) {
                hits.push(point);
            }
        }
        return hits;
    }
    let diff = (a.radius - b.radius).abs();
    let sum = a.radius + b.radius;
    if distance > sum + EPS || distance < diff - EPS {
        return hits;
    }
    let dir = delta / distance;
    let along = ((a.radius - b.radius) * sum / distance + distance) / 2.0;
    let span = if (distance - sum).abs() <= EPS || (distance - diff).abs() <= EPS {
        0.0
    } else {
        ((a.radius - along) * (a.radius + along)).max(0.0).sqrt()
    };
    let foot = a.center + dir * along;
    let offset = dir.perp() * span;
    for p in [foot - offset, foot + offset] {
        if a.contains_angle(p, false) && b.contains_angle(p, false) {
            hits.push(p);
        }
    }
    hits
}

/// Analytic ray intersections. Reject a ray that goes through a vertex or
/// tangency and rotate it, rather than approximating the contour with chords.
pub(super) fn point_inside(point: DVec2, contour: &ResolvedContour) -> Result<bool, CadError> {
    for k in 0..=2 * contour.curves.len() + 4 {
        let angle = k as f64 * 2.399_963_229_728_653;
        let dir = DVec2::new(angle.cos(), angle.sin());
        if let Some(crossings) = ray_crossings(point, dir, contour) {
            return Ok(crossings % 2 == 1);
        }
    }
    Err(bad(format!(
        "containment at contour #{} is ambiguous within the join tolerance",
        contour.id.0
    )))
}

fn ray_crossings(point: DVec2, dir: DVec2, contour: &ResolvedContour) -> Option<usize> {
    let mut count = 0;
    for c in &contour.curves {
        let sides = |p: DVec2| dir.perp_dot(p - point);
        let curve = c.geometry;
        if !matches!(curve, ExactCurve::Circle { .. })
            && (sides(curve.on_edge()).abs() <= EPS || sides(curve.end()).abs() <= EPS)
        {
            return None;
        }
        if let ExactCurve::Line { start, end } = curve {
            let (s, e) = (sides(start), sides(end));
            if s.signum() != e.signum() {
                let hit = start + (end - start) * (s / (s - e));
                count += usize::from(dir.dot(hit - point) > EPS);
            }
        } else {
            let circle = curve.radial();
            let distance = sides(circle.center).abs();
            if (distance - circle.radius).abs() <= EPS {
                return None;
            }
            if distance < circle.radius {
                let along = dir.dot(circle.center - point);
                let span = ((circle.radius - distance) * (circle.radius + distance)).sqrt();
                for t in [along - span, along + span] {
                    if t > EPS && circle.contains_angle(point + dir * t, false) {
                        count += 1;
                    }
                }
            }
        }
    }
    Some(count)
}

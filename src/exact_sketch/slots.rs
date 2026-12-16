//! A center-to-center slot in a straight outer profile. An optional axis
//! is free at a saved pose or held by an explicit driving angle.
//! Two analytic semicircles and two straight lines are stored as ordinary
//! SketchV1 curves. The typed driver owns their six numeric anchors.

use std::collections::{BTreeMap, BTreeSet};

use cadrum::DVec2;
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    Anchor, Contour, Curve, CurveId, ExactCurve, ExactSketch, JOIN_TOL_MM, LoopId, MAX_CURVES,
    MAX_POINTS, MIN_LENGTH, PointId, bad, constraints::Constraint, geometry, valid_coord,
};
use crate::error::CadError;

pub const MIN_SLOT_MM: f64 = 0.25;
const ROTATION_MARGIN_MM: f64 = 2.0 * JOIN_TOL_MM;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotDimension {
    Width,
    CenterSpacing,
}

/// A free slot retains its last valid pose but no driving angle.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlotOrientation {
    Free { degrees: f64 },
    Driven { degrees: f64 },
}

impl SlotOrientation {
    pub fn degrees(self) -> f64 {
        match self {
            Self::Free { degrees } | Self::Driven { degrees } => degrees,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlotAngleEdit {
    Keep,
    /// Release the angle without moving the slot (also converts a legacy horizontal slot).
    Free,
    Drive(f64),
    /// Move a free axis along the unique shortest sweep (<180°).
    Drag(f64),
}

fn present_orientation<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<SlotOrientation>, D::Error> {
    SlotOrientation::deserialize(d).map(Some)
}

/// IDs trace the local upper line, second cap, lower line and first cap,
/// independent of their world orientation.
/// Anchor IDs trace the same directed loop, with a third point on each cap.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StraightSlot {
    pub hole: LoopId,
    pub curves: [CurveId; 4],
    pub points: [PointId; 6],
    pub left_center: [f64; 2],
    pub width_mm: f64,
    pub spacing_mm: f64,
    /// Absent means the original horizontal v1 slot, not a free angle.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_orientation"
    )]
    pub orientation: Option<SlotOrientation>,
}

impl StraightSlot {
    pub(super) fn new(
        sketch: &mut ExactSketch,
        left_center: [f64; 2],
        width_mm: f64,
        spacing_mm: f64,
        orientation: Option<SlotOrientation>,
    ) -> Result<Self, CadError> {
        if !sketch.holes.is_empty()
            || !straight_outer(sketch)
            || sketch.outer.curves.len() > MAX_CURVES - 4
            || sketch.points.len() > MAX_POINTS - 6
        {
            return Err(bad(
                "a straight slot requires an isolated cutout in one straight outline",
            ));
        }
        let exhausted = || bad("slot geometry IDs are exhausted");
        let last_point = sketch.points.iter().map(|a| a.id.0).max().unwrap_or(0);
        let last_curve = sketch
            .outer
            .curves
            .iter()
            .map(|c| c.id().0)
            .max()
            .unwrap_or(0);
        last_point.checked_add(6).ok_or_else(exhausted)?;
        last_curve.checked_add(4).ok_or_else(exhausted)?;
        let slot = Self {
            hole: LoopId(sketch.outer.id.0.checked_add(1).ok_or_else(exhausted)?),
            curves: std::array::from_fn(|i| CurveId(last_curve + i as u32 + 1)),
            points: std::array::from_fn(|i| PointId(last_point + i as u32 + 1)),
            left_center,
            width_mm,
            spacing_mm,
            orientation,
        };
        let xy = slot.positions()?;
        sketch.points.extend(
            slot.points
                .into_iter()
                .zip(xy)
                .map(|(id, xy)| Anchor { id, xy }),
        );
        sketch.holes.push(Contour {
            id: slot.hole,
            curves: slot.boundary().to_vec(),
        });
        Ok(slot)
    }

    fn boundary(self) -> [Curve; 4] {
        let [tl, tr, right, br, bl, left] = self.points;
        let [top, cap_r, bottom, cap_l] = self.curves;
        [
            Curve::Line {
                id: top,
                start: tl,
                end: tr,
            },
            Curve::Arc {
                id: cap_r,
                start: tr,
                through: right,
                end: br,
            },
            Curve::Line {
                id: bottom,
                start: br,
                end: bl,
            },
            Curve::Arc {
                id: cap_l,
                start: bl,
                through: left,
                end: tl,
            },
        ]
    }

    pub(super) fn positions(self) -> Result<[[f64; 2]; 6], CadError> {
        slot_outline(
            self.left_center,
            self.spacing_mm,
            self.width_mm,
            self.orientation.map(SlotOrientation::degrees),
        )
    }

    pub fn angle_degrees(self) -> f64 {
        self.orientation.map_or(0., SlotOrientation::degrees)
    }

    pub fn angle_is_free(self) -> bool {
        matches!(self.orientation, Some(SlotOrientation::Free { .. }))
    }

    pub fn right_center(self) -> [f64; 2] {
        let [x, y] = self.left_center;
        if let Some(pose) = self.orientation {
            let (s, c) = pose.degrees().to_radians().sin_cos();
            [x + self.spacing_mm * c, y + self.spacing_mm * s]
        } else {
            [x + self.spacing_mm, y]
        }
    }

    pub(super) fn updated(
        self,
        sketch: &ExactSketch,
        left_center: [f64; 2],
        width_mm: f64,
        spacing_mm: f64,
        angle: SlotAngleEdit,
    ) -> Result<Self, CadError> {
        let orientation = match angle {
            SlotAngleEdit::Keep => self.orientation,
            SlotAngleEdit::Free => Some(SlotOrientation::Free {
                degrees: self.angle_degrees(),
            }),
            SlotAngleEdit::Drive(degrees) => Some(SlotOrientation::Driven { degrees }),
            SlotAngleEdit::Drag(degrees) => {
                if !self.angle_is_free() {
                    return Err(bad("release the slot angle before dragging it"));
                }
                if left_center != self.left_center
                    || width_mm != self.width_mm
                    || spacing_mm != self.spacing_mm
                {
                    return Err(bad(
                        "dragging the slot angle cannot also move the center or change sizes",
                    ));
                }
                if !valid_angle(degrees) {
                    return Err(bad("slot angle must be in [-180°, 180°)"));
                }
                self.verify_sweep(sketch, degrees)?;
                Some(SlotOrientation::Free { degrees })
            }
        };
        let updated = Self {
            left_center,
            width_mm,
            spacing_mm,
            orientation,
            ..self
        };
        updated.positions()?;
        Ok(updated)
    }

    pub(super) fn verify_free_clearance(
        self,
        outer: &Contour,
        position: impl Fn(PointId) -> Option<[f64; 2]>,
    ) -> Result<(), CadError> {
        let axis = [self.left_center, self.right_center()].map(DVec2::from_array);
        let must_exceed = self.width_mm * 0.5 + ROTATION_MARGIN_MM;
        for edge in &outer.curves {
            let Curve::Line { start, end, .. } = *edge else {
                return Err(bad("a free slot requires a straight outline"));
            };
            let [Some(a), Some(b)] =
                [position(start), position(end)].map(|p| p.map(DVec2::from_array))
            else {
                return Err(bad("a free slot requires valid outline points"));
            };
            if a.distance(b) <= MIN_LENGTH || segment_distance(axis, [a, b]) <= must_exceed {
                return Err(bad(
                    "a free slot needs clearance to rotate inside the outline",
                ));
            }
        }
        Ok(())
    }

    fn verify_sweep(self, sketch: &ExactSketch, target: f64) -> Result<(), CadError> {
        let from = self.angle_degrees();
        let delta = target - from;
        let delta = if delta >= 180. {
            delta - 360.
        } else if delta < -180. {
            delta + 360.
        } else {
            delta
        };
        if delta == 0. {
            return Ok(());
        }
        if delta.abs() == 180. {
            return Err(bad("ambiguous half-turn; drag the slot in shorter steps"));
        }
        let points: BTreeMap<_, _> = sketch
            .points
            .iter()
            .map(|p| (p.id, DVec2::from_array(p.xy)))
            .collect();
        let mut sides = Vec::with_capacity(sketch.outer.curves.len());
        for &edge in &sketch.outer.curves {
            let Curve::Line { start, end, .. } = edge else {
                return Err(bad("slot sweep requires a straight outline"));
            };
            let [Some(&a), Some(&b)] = [points.get(&start), points.get(&end)] else {
                return Err(bad("slot sweep requires valid outline points"));
            };
            if a.distance(b) <= MIN_LENGTH {
                return Err(bad("slot sweep requires nondegenerate outline edges"));
            }
            sides.push([a, b]);
        }
        let sweep = RotationSweep {
            sides: &sides,
            anchor: DVec2::from_array(self.left_center),
            spacing: self.spacing_mm,
            radius: self.width_mm * 0.5,
        };
        if !sweep.clear(from.to_radians(), delta.to_radians(), 8) {
            return Err(bad(
                "slot rotation must stay clear of the outline; use a smaller drag",
            ));
        }
        Ok(())
    }

    pub fn owns_curve(self, id: CurveId) -> bool {
        self.curves.contains(&id)
    }

    pub fn owns_point(self, id: PointId) -> bool {
        self.points.contains(&id)
    }

    fn verify_binding(self, sketch: &ExactSketch) -> Result<(), CadError> {
        let valid = straight_outer(sketch)
            && matches!(sketch.holes.as_slice(),[h] if h.id == self.hole && h.curves == self.boundary())
            && self.points.into_iter().collect::<BTreeSet<_>>().len() == self.points.len()
            && self.points.iter().all(|p| p.0 != 0 && sketch.points.iter().any(|a| a.id == *p))
            && self.curves.into_iter().collect::<BTreeSet<_>>().len() == self.curves.len()
            && self.curves.iter().all(|c| c.0 != 0)
            && sketch.outer.curves.iter().all(|line| {
                matches!(*line, Curve::Line { id, start, end }
                    if !self.curves.contains(&id) && !self.owns_point(start) && !self.owns_point(end))
            });
        if !valid {
            return Err(bad(
                "straight slot must retain its own four curves and six isolated anchors",
            ));
        }
        self.positions().map(|_| ())
    }

    fn owns_operand(self, row: Constraint) -> bool {
        match row {
            Constraint::Fixed { point, .. } => self.owns_point(point),
            Constraint::Horizontal { line }
            | Constraint::Vertical { line }
            | Constraint::Dimension { line, .. }
            | Constraint::Length { line, .. } => self.curves.contains(&line),
            Constraint::PointDimension { start, end, .. } => {
                self.owns_point(start) || self.owns_point(end)
            }
            Constraint::EqualLength { first, second } => {
                self.owns_curve(first) || self.owns_curve(second)
            }
            Constraint::Angle {
                first,
                second,
                vertex,
                ..
            } => {
                [first, second].iter().any(|id| self.curves.contains(id)) || self.owns_point(vertex)
            }
            Constraint::Radius { circle, .. } => self.curves.contains(&circle),
            Constraint::ArcRadius { arc, .. } => self.curves.contains(&arc),
            Constraint::LineArcTangent {
                line, arc, vertex, ..
            } => self.owns_curve(line) || self.owns_curve(arc) || self.owns_point(vertex),
            Constraint::StraightSlot { .. } => false,
        }
    }
}

fn valid_angle(degrees: f64) -> bool {
    (-180. ..180.).contains(&degrees)
}

/// Exact analytic construction shared by authoring and the pointer ghost.
/// The legacy path deliberately retains its original arithmetic and JSON.
pub(crate) fn slot_outline(
    center: [f64; 2],
    spacing_mm: f64,
    width_mm: f64,
    degrees: Option<f64>,
) -> Result<[[f64; 2]; 6], CadError> {
    if ![width_mm, spacing_mm]
        .into_iter()
        .all(|n| n.is_finite() && n >= MIN_SLOT_MM)
        || !center.into_iter().all(valid_coord)
    {
        return Err(bad(
            "slot width and center spacing must be finite and at least 0.25 mm",
        ));
    }
    let [x, y] = center;
    let r = width_mm * 0.5;
    let points = if let Some(angle) = degrees {
        if !valid_angle(angle) {
            return Err(bad("slot angle must be in [-180°, 180°)"));
        }
        let (s, c) = angle.to_radians().sin_cos();
        let u = DVec2::new(c, s);
        let n = u.perp() * r;
        let a = DVec2::from_array(center);
        let b = a + u * spacing_mm;
        [a + n, b + n, b + u * r, b - n, a - n, a - u * r].map(|p| p.to_array())
    } else {
        let right = x + spacing_mm;
        [
            [x, y + r],
            [right, y + r],
            [right + r, y],
            [right, y - r],
            [x, y - r],
            [x - r, y],
        ]
    };
    if points.into_iter().flatten().all(valid_coord) {
        Ok(points)
    } else {
        Err(bad("slot extent is outside the sketch coordinate range"))
    }
}

struct RotationSweep<'a> {
    sides: &'a [[DVec2; 2]],
    anchor: DVec2,
    spacing: f64,
    radius: f64,
}

impl RotationSweep<'_> {
    fn clear(&self, start: f64, delta: f64, remaining: u8) -> bool {
        let middle = start + delta * 0.5;
        let (s, c) = middle.sin_cos();
        let b = self.anchor + DVec2::new(c, s) * self.spacing;
        let separation = self
            .sides
            .iter()
            .map(|side| segment_distance([self.anchor, b], *side))
            .fold(f64::INFINITY, f64::min);
        let gap = separation - (self.radius + ROTATION_MARGIN_MM);
        if gap <= 0.0 {
            return false;
        }
        // The entire centre segment can move by at most S · |delta|/2
        // away from this midpoint. A capsule has the same bound.
        if gap > self.spacing * delta.abs() * 0.5 {
            return true;
        }
        remaining > 0
            && self.clear(start, delta * 0.5, remaining - 1)
            && self.clear(middle, delta * 0.5, remaining - 1)
    }
}

fn segment_distance([a, b]: [DVec2; 2], [c, d]: [DVec2; 2]) -> f64 {
    let hits = geometry::intersections(
        ExactCurve::Line { start: a, end: b },
        ExactCurve::Line { start: c, end: d },
    );
    if hits.overlap || !hits.points.is_empty() {
        return 0.;
    }
    let to = |p: DVec2, start: DVec2, end: DVec2| {
        let u = end - start;
        let t = (p - start).dot(u) / u.length_squared();
        p.distance(start + u * t.clamp(0., 1.))
    };
    [to(a, c, d), to(b, c, d), to(c, a, b), to(d, a, b)]
        .into_iter()
        .fold(f64::INFINITY, f64::min)
}

fn straight_outer(sketch: &ExactSketch) -> bool {
    sketch.outer.curves.len() >= 3
        && sketch
            .outer
            .curves
            .iter()
            .all(|c| matches!(c, Curve::Line { .. }))
}

pub(super) fn owned_slot(
    sketch: &ExactSketch,
    mut equations: impl Iterator<Item = Constraint> + Clone,
) -> Result<Option<StraightSlot>, CadError> {
    let mut result = None;
    for row in equations.clone() {
        if let Constraint::StraightSlot { slot } = row
            && result.replace(slot).is_some()
        {
            return Err(bad("only one driving straight slot is supported"));
        }
    }
    if let Some(slot) = result {
        slot.verify_binding(sketch)?;
        if equations.any(|row| slot.owns_operand(row)) {
            return Err(bad(
                "edit the complete slot, not a generated point or curve",
            ));
        }
    }
    Ok(result)
}

/// Only numeric roundoff, not the wire join tolerance. A valid saved slot
/// must keep its positions verbatim; read does not project it onto the shape.
pub(super) fn coordinates_match(expected: &[[f64; 2]; 6], actual: &[[f64; 2]; 6]) -> bool {
    expected
        .iter()
        .flatten()
        .zip(actual.iter().flatten())
        .all(|(&a, &b)| (a - b).abs() <= 8.0 * f64::EPSILON * a.abs().max(b.abs()).max(1.0))
}

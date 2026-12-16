//! An explicitly placed horizontal slot in a straight outer profile.
//! Two analytic semicircles and two straight lines are stored as ordinary
//! SketchV1 curves. The typed driver owns their six numeric anchors.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{
    Anchor, Contour, Curve, CurveId, ExactSketch, LoopId, MAX_CURVES, MAX_POINTS, PointId, bad,
    constraints::Constraint, valid_coord,
};
use crate::error::CadError;

pub const MIN_SLOT_MM: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotDimension {
    Width,
    CenterSpacing,
}

/// IDs are in canonical order: upper line, right cap, lower line, left cap.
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
}

impl StraightSlot {
    pub(super) fn new(
        sketch: &mut ExactSketch,
        left_center: [f64; 2],
        width_mm: f64,
        spacing_mm: f64,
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
        if ![self.width_mm, self.spacing_mm]
            .into_iter()
            .all(|n| n.is_finite() && n >= MIN_SLOT_MM)
            || !self.left_center.into_iter().all(valid_coord)
        {
            return Err(bad(
                "slot width and center spacing must be finite and at least 0.25 mm",
            ));
        }
        let r = self.width_mm / 2.0;
        let [left, y] = self.left_center;
        let right = left + self.spacing_mm;
        let points = [
            [left, y + r],
            [right, y + r],
            [right + r, y],
            [right, y - r],
            [left, y - r],
            [left - r, y],
        ];
        if points.into_iter().flatten().all(valid_coord) {
            Ok(points)
        } else {
            Err(bad("slot extent is outside the sketch coordinate range"))
        }
    }

    pub fn right_center(self) -> [f64; 2] {
        [self.left_center[0] + self.spacing_mm, self.left_center[1]]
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

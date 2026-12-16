//! Point drag in a closed, straight, affine SketchV1. A pointer target is
//! not an equation: it chooses a translation of the already-free X/Y
//! components without changing the stored constraints or their rank.

use super::AxisLock;
use super::{Anchor, Curve, ExactSketch, PointId, valid_coord};
use crate::error::CadError;
use crate::exact_sketch::relations::Relation;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorMove {
    pub point: PointId,
    pub target_xy: [f64; 2],
}

#[derive(Debug, thiserror::Error)]
pub enum AnchorMoveError {
    #[error(
        "vertex drag currently supports one closed outline of straight edges with only X/Y constraints"
    )]
    Unsupported,
    #[error("point #{} is not a contour vertex", .0.0)]
    NotVertex(PointId),
    #[error("point #{} has no available axis of movement", .0.0)]
    Locked(PointId),
    #[error("the pointer does not move this vertex along a free axis")]
    NoMovement,
    #[error("the target or a linked vertex is outside the sketch coordinate range")]
    OutsideBounds,
    #[error("moving the point would reverse the ordering of the contour")]
    ReversedContour,
    #[error("the sketch does not allow this move: {0}")]
    InvalidSketch(#[source] CadError),
}

/// A drag snapshot tied to the exact geometry at pointer press. The
/// renderer may request preview points repeatedly without rebuilding the
/// equation graph, validating the wire, or evaluating OpenCASCADE.
#[derive(Debug, Clone)]
pub struct LinearAnchorDrag {
    base: ExactSketch,
    origin: [f64; 2],
    axes: [bool; 2],
    // Canonical signed coordinate offsets from the handle, in base point
    // order, not differences reconstructed from rounded world positions.
    offsets: Vec<[Option<f64>; 2]>,
    positive_winding: bool,
}

impl ExactSketch {
    /// Prepare a transient move of a contour vertex. Caller-supplied locks
    /// are read-only coordinates (e.g. from existing feature expressions).
    /// Unsupported geometry is distinct from a genuinely fixed vertex.
    pub fn prepare_anchor_move(
        &self,
        point: PointId,
        locks: &[AxisLock],
    ) -> Result<LinearAnchorDrag, AnchorMoveError> {
        if !self.holes.is_empty()
            || self.outer.curves.len() < 3
            || self
                .outer
                .curves
                .iter()
                .any(|c| !matches!(c, Curve::Line { .. }))
            || self.relations.as_ref().is_some_and(|set| {
                set.items.iter().any(|r| {
                    !matches!(
                        r,
                        Relation::Fixed { .. }
                            | Relation::Horizontal { .. }
                            | Relation::Vertical { .. }
                            | Relation::Dimension { .. }
                            | Relation::PointDimension { .. }
                    )
                })
            })
        {
            return Err(AnchorMoveError::Unsupported);
        }
        if !self.outer.curves.iter().any(
            |c| matches!(c, Curve::Line { start, end, .. } if *start == point || *end == point),
        ) {
            return Err(AnchorMoveError::NotVertex(point));
        }

        // Use the solver's own chart so transitive spans, formula axes and
        // literal fixed values have identical semantics to driving sizes.
        let state = self
            .constraint_state(locks)
            .map_err(AnchorMoveError::InvalidSketch)?;
        let selected = state
            .point_state
            .get(&point)
            .ok_or(AnchorMoveError::NotVertex(point))?;
        let axes = selected.free_component.map(|g| g.is_some());
        if axes == [false; 2] {
            return Err(AnchorMoveError::Locked(point));
        }
        let offsets = self
            .points
            .iter()
            .map(|p| {
                let member = &state.point_state[&p.id];
                std::array::from_fn(|axis| {
                    let group = selected.free_component[axis];
                    (group.is_some() && member.free_component[axis] == group)
                        .then(|| member.chart_offset[axis] - selected.chart_offset[axis])
                })
            })
            .collect();
        let resolved = self.resolve().map_err(AnchorMoveError::InvalidSketch)?;
        Ok(LinearAnchorDrag {
            base: self.clone(),
            axes,
            offsets,
            origin: selected.xy,
            positive_winding: resolved.outer.signed_area_mm2.is_sign_positive(),
        })
    }
}

impl LinearAnchorDrag {
    pub fn origin(&self) -> [f64; 2] {
        self.origin
    }

    pub fn free_axes(&self) -> [bool; 2] {
        self.axes
    }

    /// Cheap tentative 2D positions only. May display an invalid outline;
    /// never treat these points as an accepted sketch or a document update.
    pub fn preview_points(&self, target_xy: [f64; 2]) -> Result<Vec<Anchor>, AnchorMoveError> {
        if !target_xy.into_iter().all(valid_coord) {
            return Err(AnchorMoveError::OutsideBounds);
        }
        let changed: [bool; 2] =
            std::array::from_fn(|axis| self.axes[axis] && self.origin[axis] != target_xy[axis]);
        if changed == [false; 2] {
            return Err(AnchorMoveError::NoMovement);
        }
        let mut points = self.base.points.clone();
        for (point, offsets) in points.iter_mut().zip(&self.offsets) {
            for (axis, offset) in offsets.iter().enumerate() {
                if let Some(offset) = offset
                    && changed[axis]
                {
                    let coord = target_xy[axis] + offset;
                    if !valid_coord(coord) {
                        return Err(AnchorMoveError::OutsideBounds);
                    }
                    point.xy[axis] = coord;
                }
            }
        }
        Ok(points)
    }

    /// Accept the final pointer target as coordinates only. Reject collapsed
    /// or crossing wires, winding flips, and any lost hard relation.
    pub fn apply(&self, target_xy: [f64; 2]) -> Result<ExactSketch, AnchorMoveError> {
        let mut next = self.base.clone();
        next.points = self.preview_points(target_xy)?;
        let resolved = next.resolve().map_err(AnchorMoveError::InvalidSketch)?;
        if resolved.outer.signed_area_mm2.is_sign_positive() != self.positive_winding {
            return Err(AnchorMoveError::ReversedContour);
        }
        Ok(next)
    }
}

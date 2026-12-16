//! Point drag in a closed, straight, affine SketchV1. A pointer target is
//! not an equation: it chooses a translation of the already-free X/Y
//! components without changing the stored constraints or their rank.

use super::nonlinear::{Variable, continuous_segments};
use super::{Anchor, AxisLock, ConstraintState, Curve, ExactSketch, PointId, valid_coord};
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
        "vertex drag requires a closed outline of straight edges with X/Y constraints or equal axis-aligned lengths"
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
    coupled: Option<EqualMotion>,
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
                            | Relation::EqualLength { .. }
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
        let coupled = EqualMotion::prepare(self, &state, point, selected)?;
        let axes = match &coupled {
            Some(m) => m.responses[m.handle].map(|r| r.derivative != [0.; 2]),
            None => selected.free_component.map(|g| g.is_some()),
        };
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
            coupled,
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
        if let Some(motion) = &self.coupled {
            return motion.preview(&self.base.points, target_xy);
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

/// A pair of axis-aligned lengths is linear until a segment collapses.
/// Cache d(point)/d(cursor) in canonical point order; no solve on motion.
#[derive(Debug, Clone)]
struct EqualMotion {
    responses: Vec<[AxisResponse; 2]>,
    linked: Vec<[[usize; 2]; 2]>,
    handle: usize,
}

#[derive(Debug, Clone, Copy)]
struct AxisResponse {
    derivative: [f64; 2],
    // Rebuild from the signed chart span, not the difference of two
    // rounded coordinates. A 32.1 mm span may be 32.09999999998 in world
    // coordinates at x=800000, but must still be 32.1 on return to zero.
    root: usize,
    offset: f64,
}

impl EqualMotion {
    fn prepare(
        base: &ExactSketch,
        state: &ConstraintState,
        point: PointId,
        selected: &super::PointState,
    ) -> Result<Option<Self>, AnchorMoveError> {
        let relations = base
            .relations
            .iter()
            .flat_map(|s| &s.items)
            .filter_map(|row| match *row {
                Relation::EqualLength { first, second, .. } => Some([first, second]),
                _ => None,
            });
        let mut linked = Vec::new();
        let index = |id| {
            base.points
                .iter()
                .position(|p| p.id == id)
                .ok_or(AnchorMoveError::NotVertex(id))
        };
        for lines in relations {
            let mut pair = [[0; 2]; 2];
            for (dst, line) in pair.iter_mut().zip(lines) {
                let [a, b] = state.lines[&line];
                let [u, v] = [a, b].map(|p| &state.point_state[&p]);
                // Coincident coordinates alone must not impose orientation.
                if !(0..2).any(|axis| {
                    u.free_component[axis] == v.free_component[axis] && u.xy[axis] == v.xy[axis]
                }) {
                    return Err(AnchorMoveError::Unsupported);
                }
                *dst = [index(a)?, index(b)?];
            }
            linked.push(pair);
        }
        if linked.is_empty() {
            return Ok(None);
        }
        let map = state.mobility.affine_response(selected.free_component);
        let handle = index(point)?;
        let responses = base
            .points
            .iter()
            .map(|p| {
                let member = &state.point_state[&p.id];
                std::array::from_fn(|a| {
                    let group = member.free_component[a];
                    let root = if group == selected.free_component[a] {
                        handle
                    } else {
                        group.unwrap_or(handle)
                    };
                    AxisResponse {
                        derivative: group
                            .and_then(|g| map.get(&Variable::new(a, g)).copied())
                            .unwrap_or_default(),
                        root,
                        offset: member.chart_offset[a]
                            - state.point_state[&base.points[root].id].chart_offset[a],
                    }
                })
            })
            .collect();
        Ok(Some(Self {
            responses,
            linked,
            handle,
        }))
    }

    fn preview(&self, base: &[Anchor], target: [f64; 2]) -> Result<Vec<Anchor>, AnchorMoveError> {
        let [x, y] = base[self.handle].xy;
        let delta = [target[0] - x, target[1] - y];
        let movement = |r: AxisResponse| r.derivative[0] * delta[0] + r.derivative[1] * delta[1];
        let [dx, dy] = self.responses[self.handle].map(movement);
        // A perpendicular gesture on a diagonal handle is a true no-op.
        if dx.hypot(dy) <= 64. * f64::EPSILON * delta[0].hypot(delta[1]).max(1.) {
            return Err(AnchorMoveError::NoMovement);
        }
        let mut points = base.to_vec();
        for (p, rows) in points.iter_mut().zip(&self.responses) {
            for (axis, (v, response)) in p.xy.iter_mut().zip(*rows).enumerate() {
                let shift = movement(response);
                if shift != 0. {
                    let follows_cursor = response.root == self.handle
                        && response.derivative[1 - axis] == 0.
                        && (response.derivative[axis] - 1.).abs() < 1e-13;
                    let value = if follows_cursor {
                        target[axis]
                    } else {
                        base[response.root].xy[axis] + shift
                    };
                    *v = value + response.offset;
                }
                if !valid_coord(*v) {
                    return Err(AnchorMoveError::OutsideBounds);
                }
            }
        }
        if points[self.handle].xy == base[self.handle].xy {
            return Err(AnchorMoveError::NoMovement);
        }
        // Refuse even a double inversion: contour winding alone would miss it.
        for pairs in &self.linked {
            let at = |anchors: &[Anchor]| pairs.map(|pair| pair.map(|i| anchors[i].xy));
            if !continuous_segments(at(base), at(&points)) {
                return Err(AnchorMoveError::ReversedContour);
            }
        }
        Ok(points)
    }
}

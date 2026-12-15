//! Exact linear positional constraints for an existing SketchV1 wire layout.
//!
//! The legacy sketched-solid solver uses the same fixed and coordinate-difference
//! equations, but also has nonlinear distance equations. Here, coordinates are
//! assigned by equality classes: no iteration, rank tolerance, or nonconvergence
//! is used to classify a contradiction. This module does not change file formats.

use std::collections::BTreeMap;

use super::{Curve, CurveId, ExactSketch, MAX_CURVES, MAX_HOLES, MAX_POINTS, PointId, valid_coord};
use crate::error::CadError;

/// Upper bound for a single solve; redundant equations are allowed.
pub const MAX_CONSTRAINTS: usize = 2048;

/// A positional equation (coordinates in sketch-local mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Constraint {
    /// Set both coordinates of the named anchor to explicit values.
    Fixed { point: PointId, xy: [f64; 2] },
    /// A named straight line's two endpoint Y coordinates are identical.
    Horizontal { line: CurveId },
    /// A named straight line's two endpoint X coordinates are identical.
    Vertical { line: CurveId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
}

/// A transient formula-controlled coordinate. It is intentionally not a
/// saved relation or a user-visible degree of freedom.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AxisLock {
    pub point: PointId,
    pub axis: Axis,
    pub mm: f64,
}

/// Positional degrees of freedom of the anchors, not a count of curve radii,
/// plane frame variables, or constraints inferred from the outline's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstraintStatus {
    FullyConstrained,
    UnderConstrained { degrees_of_freedom: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    /// A validated SketchV1 profile. Curve/point/loop IDs, plane and radii are
    /// unchanged; only anchor positions can differ.
    pub sketch: ExactSketch,
    pub status: ConstraintStatus,
}

#[derive(Debug, thiserror::Error)]
pub enum ConstraintError {
    #[error("invalid sketch constraint input: {0}")]
    InvalidInput(String),
    #[error(
        "contradictory {axis:?} coordinate: point {first:?} requires {first_mm} mm and point {second:?} requires {second_mm} mm in the same equality group"
    )]
    Contradictory {
        axis: Axis,
        first: PointId,
        first_mm: f64,
        second: PointId,
        second_mm: f64,
    },
    #[error("equations are consistent, but resulting profile is invalid: {0}")]
    InvalidProfile(#[source] CadError),
}

/// Solve fixed positions and horizontal/vertical straight lines without
/// mutating the input, even on failure.
///
/// Each free coordinate class takes the mean of its input coordinates
/// (least movement in squared distance), using deterministic point-ID order.
/// Every member receives the same floating-point value; incompatible explicit
/// fixes are rejected rather than being averaged with tolerance. ExactSketch's
/// normal geometry checks validate the projected coordinates before return.
pub fn solve(
    sketch: &ExactSketch,
    constraints: &[Constraint],
) -> Result<Solution, ConstraintError> {
    solve_with_axis_locks(sketch, constraints, &[])
}

pub(crate) fn solve_with_axis_locks(
    sketch: &ExactSketch,
    constraints: &[Constraint],
    locked: &[AxisLock],
) -> Result<Solution, ConstraintError> {
    if sketch.points.len() > MAX_POINTS
        || sketch.holes.len() > MAX_HOLES
        || constraints.len() > MAX_CONSTRAINTS
        || locked.len() > MAX_POINTS * 2
        || std::iter::once(&sketch.outer)
            .chain(&sketch.holes)
            .map(|c| c.curves.len())
            .try_fold(0usize, |n, count| {
                n.checked_add(count).filter(|n| *n <= MAX_CURVES)
            })
            .is_none()
    {
        return Err(invalid(
            "profile or constraint count exceeds the supported limit",
        ));
    }
    let mut points = BTreeMap::new();
    for (index, point) in sketch.points.iter().enumerate() {
        if point.id.0 == 0
            || !point.xy.into_iter().all(valid_coord)
            || points.insert(point.id, index).is_some()
        {
            return Err(invalid(format!(
                "invalid or duplicate point {:?}",
                point.id
            )));
        }
    }
    let point_index = |point: PointId| {
        points
            .get(&point)
            .copied()
            .ok_or_else(|| invalid(format!("point {point:?} does not exist")))
    };
    let mut curves = BTreeMap::new();
    for curve in std::iter::once(&sketch.outer)
        .chain(&sketch.holes)
        .flat_map(|loop_| &loop_.curves)
    {
        if curve.id().0 == 0 || curves.insert(curve.id(), *curve).is_some() {
            return Err(invalid(format!(
                "invalid or duplicate curve {:?}",
                curve.id()
            )));
        }
    }
    let [mut x, mut y] = std::array::from_fn(|_| EqualityClasses::new(sketch.points.len()));
    let mut fixes = [Vec::new(), Vec::new()];
    for &AxisLock { point, axis, mm } in locked {
        if !valid_coord(mm) {
            return Err(invalid(format!(
                "axis lock for {point:?} has invalid coordinates"
            )));
        }
        let axis = usize::from(axis == Axis::Y);
        fixes[axis].push((point, point_index(point)?, mm));
    }
    for &constraint in constraints {
        match constraint {
            Constraint::Fixed { point, xy } => {
                let index = point_index(point)?;
                if !xy.into_iter().all(valid_coord) {
                    return Err(invalid(format!(
                        "fix for {point:?} has invalid coordinates"
                    )));
                }
                for (axis, coordinate) in xy.into_iter().enumerate() {
                    fixes[axis].push((point, index, coordinate));
                }
            }
            Constraint::Horizontal { line } | Constraint::Vertical { line } => {
                let Some(Curve::Line { start, end, .. }) = curves.get(&line) else {
                    return Err(invalid(format!("curve {line:?} is not a straight line")));
                };
                let pair = [point_index(*start)?, point_index(*end)?];
                if matches!(constraint, Constraint::Horizontal { .. }) {
                    y.join(pair);
                } else {
                    x.join(pair);
                }
            }
        }
    }

    let mut projected = sketch.clone();
    let mut degrees_of_freedom = 0;
    for (axis_index, (axis, mut classes)) in [(Axis::X, x), (Axis::Y, y)].into_iter().enumerate() {
        let mut groups = vec![Group::default(); sketch.points.len()];
        for &(point, index, mm) in &fixes[axis_index] {
            let group = &mut groups[classes.root(index)];
            if let Some((first, first_mm)) = group.fixed {
                if first_mm != mm {
                    return Err(ConstraintError::Contradictory {
                        axis,
                        first,
                        first_mm,
                        second: point,
                        second_mm: mm,
                    });
                }
            } else {
                group.fixed = Some((point, mm));
            }
        }
        for &index in points.values() {
            groups[classes.root(index)].sample(sketch.points[index].xy[axis_index]);
        }
        degrees_of_freedom += groups
            .iter()
            .filter(|g| g.count > 0 && g.fixed.is_none())
            .count();
        for (index, point) in projected.points.iter_mut().enumerate() {
            point.xy[axis_index] = groups[classes.root(index)].value();
        }
    }
    projected
        .resolve()
        .map_err(ConstraintError::InvalidProfile)?;
    let status = if degrees_of_freedom == 0 {
        ConstraintStatus::FullyConstrained
    } else {
        ConstraintStatus::UnderConstrained { degrees_of_freedom }
    };
    Ok(Solution {
        sketch: projected,
        status,
    })
}

fn invalid(message: impl Into<String>) -> ConstraintError {
    ConstraintError::InvalidInput(message.into())
}

#[derive(Default, Clone, Copy)]
struct Group {
    fixed: Option<(PointId, f64)>,
    first: f64,
    same: bool,
    sum: f64,
    count: usize,
}

impl Group {
    fn sample(&mut self, value: f64) {
        if self.count == 0 {
            self.first = value;
            self.same = true;
        } else {
            self.same &= self.first == value;
        }
        self.count += 1;
        self.sum += value;
    }

    fn value(self) -> f64 {
        if let Some((_, mm)) = self.fixed {
            mm
        } else if self.same {
            // Avoid rounding a class already satisfied in the input.
            self.first
        } else {
            self.sum / self.count as f64
        }
    }
}

struct EqualityClasses(Vec<usize>);

impl EqualityClasses {
    fn new(count: usize) -> Self {
        Self((0..count).collect())
    }

    fn root(&mut self, mut point: usize) -> usize {
        while point != self.0[point] {
            self.0[point] = self.0[self.0[point]];
            point = self.0[point];
        }
        point
    }

    fn join(&mut self, pair: [usize; 2]) {
        let [a, b] = pair.map(|point| self.root(point));
        self.0[a.max(b)] = a.min(b);
    }
}

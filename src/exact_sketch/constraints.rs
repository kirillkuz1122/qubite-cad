//! Direct linear constraints for SketchV1. Equality classes carry the exact
//! H/V identities. Signed, local-axis dimensions connect those classes by
//! offsets. Each connected component has just one translation variable,
//! removed by a fixed coordinate or a formula. True lengths, adjacent
//! angles, equal segment lengths, tangency and arc radii share the remaining chart.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{
    Anchor, Curve, CurveId, ExactSketch, JOIN_TOL_MM, MAX_COORD_MM, MAX_CURVES, MAX_HOLES,
    MAX_POINTS, PointId, StraightCorner, angles, bad, valid_coord, valid_radius,
};
use crate::error::CadError;

mod anchor_move;
pub(super) mod nonlinear;

pub use anchor_move::{AnchorMove, AnchorMoveError, LinearAnchorDrag};

/// Upper bound for one solve; additionally bounded nonlinear rows must be independent.
pub const MAX_CONSTRAINTS: usize = 2048;

/// Coordinates and distances are in sketch-local mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Constraint {
    Fixed {
        point: PointId,
        xy: [f64; 2],
    },
    Horizontal {
        line: CurveId,
    },
    Vertical {
        line: CurveId,
    },
    /// end[axis] - start[axis]. Not the length of a sloping line.
    Dimension {
        line: CurveId,
        axis: Axis,
        delta_mm: f64,
    },
    PointDimension {
        start: PointId,
        end: PointId,
        axis: Axis,
        delta_mm: f64,
    },
    /// Euclidean length along a straight segment, in mm.
    Length {
        line: CurveId,
        mm: f64,
    },
    /// Same true length in any orientation; no shared vertex required.
    EqualLength {
        first: CurveId,
        second: CurveId,
    },
    /// Signed degrees between the two rays in canonical side ID order.
    Angle {
        first: CurveId,
        second: CurveId,
        vertex: PointId,
        signed_deg: f64,
    },
    Radius {
        circle: CurveId,
        mm: f64,
    },
    ArcRadius {
        arc: CurveId,
        mm: f64,
        side: super::ArcSide,
    },
    /// Smooth continuation at a shared vertex of a line and a minor arc.
    LineArcTangent {
        line: CurveId,
        arc: CurveId,
        vertex: PointId,
        side: super::ArcSide,
    },
    StraightSlot {
        slot: super::StraightSlot,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    Y,
}

impl Axis {
    pub(super) fn index(self) -> usize {
        usize::from(self == Self::Y)
    }
}

/// A transient formula-controlled coordinate. It is intentionally not a
/// saved relation or a user-visible degree of freedom.
#[derive(Debug, Clone, Copy)]
pub struct AxisLock {
    pub point: PointId,
    pub axis: Axis,
    pub mm: f64,
}

/// Positional freedoms of the anchors and an explicit free slot axis. For the whole sketch,
/// including independent circle radii, use ExactSketch::constraint_state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstraintStatus {
    FullyConstrained,
    UnderConstrained { degrees_of_freedom: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    /// IDs, topology and plane are unchanged.
    pub sketch: ExactSketch,
    pub status: ConstraintStatus,
}

/// Report for the authored constraints and transient formula locks, not
/// inferred coincidences. A known length doesn't make the line stationary.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConstraintState {
    pub degrees_of_freedom: usize,
    pub locked_points: BTreeSet<PointId>,
    pub locked_curves: BTreeSet<CurveId>,
    /// One isolated orientational degree, if the generated slot owns a free axis.
    pub slot_angle_free: bool,
    lines: BTreeMap<CurveId, [PointId; 2]>,
    point_state: BTreeMap<PointId, PointState>,
    available_radii: BTreeSet<CurveId>,
    available_arc_radii: BTreeSet<CurveId>,
    mobility: nonlinear::Mobility,
}

#[derive(Debug, Clone, PartialEq)]
struct PointState {
    xy: [f64; 2],
    // None is the single absolute world frame. Otherwise all coordinates
    // with a given component ID share one translation variable, before
    // checking the nonlinear row space.
    free_component: [Option<usize>; 2],
    // The durable signed spans give offsets from the component root.
    chart_offset: [f64; 2],
}

impl ConstraintState {
    /// False for a projection already implied by the other equations,
    /// zero projections with no direction, and unsupported targets.
    pub fn can_dimension(&self, line: CurveId, axis: Axis) -> bool {
        self.lines
            .get(&line)
            .is_some_and(|&[a, b]| self.can_dimension_points(a, b, axis))
    }

    pub fn can_dimension_points(&self, start: PointId, end: PointId, axis: Axis) -> bool {
        let (Some(a), Some(b)) = (self.point_state.get(&start), self.point_state.get(&end)) else {
            return false;
        };
        let i = axis.index();
        valid_span(b.xy[i] - a.xy[i])
            && self.mobility.permits(nonlinear::terms(
                i,
                a.free_component[i],
                b.free_component[i],
                1.0,
            ))
    }

    /// Whether a line's true length responds to an independent motion at
    /// the current nonsingular configuration.
    pub fn can_dimension_length(&self, line: CurveId) -> bool {
        let Some(&[a, b]) = self.lines.get(&line) else {
            return false;
        };
        let (Some(a), Some(b)) = (self.point_state.get(&a), self.point_state.get(&b)) else {
            return false;
        };
        let [dx, dy] = std::array::from_fn(|i| b.xy[i] - a.xy[i]);
        let len = dx.hypot(dy);
        nonlinear::valid_mm(len)
            && self
                .mobility
                .permits([dx, dy].into_iter().enumerate().flat_map(|(i, d)| {
                    nonlinear::terms(i, a.free_component[i], b.free_component[i], d / len)
                }))
    }

    /// An angle driver must vary locally, after the hard X/Y relations
    /// and the current nonlinear constraints have both been considered.
    pub fn can_dimension_angle(&self, corner: StraightCorner) -> bool {
        let [first, second] = corner.lines();
        let [a, o, b] = corner.points();
        if ![(first, [a, o]), (second, [o, b])]
            .into_iter()
            .all(|(id, [a, b])| {
                self.lines
                    .get(&id)
                    .is_some_and(|&pair| pair == [a, b] || pair == [b, a])
            })
        {
            return false;
        }
        let [Some(a), Some(o), Some(b)] = corner.points().map(|p| self.point_state.get(&p)) else {
            return false;
        };
        let points = [a, o, b];
        let Some(angular) = angles::sample(points.map(|p| p.xy)) else {
            return false;
        };
        let mut row = BTreeMap::<_, f64>::new();
        for (p, grad) in points.into_iter().zip(angular.gradient) {
            for (axis, derivative) in grad.into_iter().enumerate() {
                if let Some(group) = p.free_component[axis] {
                    *row.entry(nonlinear::Variable::new(axis, group))
                        .or_default() += derivative * angular.short_ray_mm;
                }
            }
        }
        // Prevent shared group terms from appearing available merely
        // because either group's individual contribution is nonzero.
        self.mobility
            .permits(row.iter().map(|(&g, &value)| (g, value)))
    }

    pub fn can_dimension_radius(&self, circle: CurveId) -> bool {
        self.available_radii.contains(&circle)
    }

    /// A new driving radius is supported only on a regular minor arc with
    /// a hard-pinned chord and no shared/free formula-driven through point.
    pub fn can_dimension_arc_radius(&self, arc: CurveId) -> bool {
        self.available_arc_radii.contains(&arc)
    }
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
    #[error(
        "contradictory {axis:?} dimension between {points:?}: required {delta_mm} mm, got {actual_mm} mm"
    )]
    ContradictoryDimension {
        points: [PointId; 2],
        axis: Axis,
        delta_mm: f64,
        actual_mm: f64,
    },
    #[error("line #{} cannot be {mm} mm long with these fixed projections (minimum {lower_bound} mm)", line.0)]
    ImpossibleLength {
        line: CurveId,
        mm: f64,
        lower_bound: f64,
    },
    #[error("line #{} is fixed at {actual_mm} mm, not {mm} mm",line.0)]
    FixedLengthConflict {
        line: CurveId,
        mm: f64,
        actual_mm: f64,
    },
    #[error("the true length of line #{} is already determined by other constraints",line.0)]
    DependentLength { line: CurveId },
    #[error("true-length constraints exceed the supported number or connected size")]
    LengthLimit,
    #[error("true-length constraints are dependent or singular at this configuration")]
    SingularLength,
    #[error("could not solve the true length of line #{} in this configuration",line.0)]
    LengthDidNotConverge { line: CurveId },
    #[error(
        "corner angle on {sides:?} is too near a straight angle, unstable or on the opposite branch"
    )]
    AngleBranch { sides: [CurveId; 2] },
    #[error("corner angle on {sides:?} is fixed at {actual_deg}°, not {signed_deg}°")]
    FixedAngleConflict {
        sides: [CurveId; 2],
        actual_deg: f64,
        signed_deg: f64,
    },
    #[error("corner angle on {sides:?} is already determined by other constraints")]
    DependentAngle { sides: [CurveId; 2] },
    #[error("equal lengths on {lines:?} are redundant, singular or already fixed")]
    DependentEqualLength { lines: [CurveId; 2] },
    #[error("could not make the lengths of {lines:?} equal without breaking other constraints")]
    EqualLengthDidNotConverge { lines: [CurveId; 2] },
    #[error("nonlinear constraints exceed the supported number or connected size")]
    NonlinearLimit,
    #[error("length and angle constraints are dependent or singular at this configuration")]
    SingularAngle,
    #[error("could not solve the corner angle on {sides:?} in this configuration")]
    AngleDidNotConverge { sides: [CurveId; 2] },
    #[error("unsupported driving radius of arc #{}: {reason}", arc.0)]
    ArcRadiusUnsupported { arc: CurveId, reason: &'static str },
    #[error("could not solve the radius of arc #{} in its original minor branch", arc.0)]
    ArcRadiusDidNotConverge { arc: CurveId },
    #[error("unsupported tangency between line #{} and arc #{}: {reason}", line.0, arc.0)]
    TangentBranch {
        line: CurveId,
        arc: CurveId,
        reason: &'static str,
    },
    #[error("the tangency between line #{} and arc #{} is fixed or a connected equation is redundant", line.0, arc.0)]
    DependentTangency { line: CurveId, arc: CurveId },
    #[error("could not make line #{} smooth with arc #{} on its original minor branch", line.0, arc.0)]
    TangentDidNotConverge { line: CurveId, arc: CurveId },
    #[error("equations are consistent, but resulting profile is invalid: {0}")]
    InvalidProfile(#[source] CadError),
}

/// Solve without mutating the input. The linear path minimizes squared
/// displacement; the bounded nonlinear path takes local, damped steps.
/// Neither averages fixed coordinates or claims a global solution.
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
    solve_system(sketch, constraints, locked, &[]).map(|(solution, _)| solution)
}

impl ExactSketch {
    pub fn constraint_state(&self, locks: &[AxisLock]) -> Result<ConstraintState, CadError> {
        self.constraint_state_with_radii(locks, &[])
    }

    pub fn constraint_state_with_radii(
        &self,
        locks: &[AxisLock],
        formula_radii: &[CurveId],
    ) -> Result<ConstraintState, CadError> {
        self.validate_relations()?;
        let (solution, state) = self.solve_saved(locks, formula_radii)?;
        if solution.sketch != *self {
            return Err(bad("formula coordinates no longer match this sketch"));
        }
        Ok(state)
    }

    pub(super) fn solve_saved(
        &self,
        locks: &[AxisLock],
        formula_radii: &[CurveId],
    ) -> Result<(Solution, ConstraintState), CadError> {
        let equations: Vec<_> = self
            .relations
            .iter()
            .flat_map(|set| &set.items)
            .map(|r| r.equation())
            .collect();
        solve_system(self, &equations, locks, formula_radii).map_err(|e| bad(e.to_string()))
    }
}

pub(super) fn valid_span(delta: f64) -> bool {
    (JOIN_TOL_MM..=2.0 * MAX_COORD_MM).contains(&delta.abs())
}

/// Subtracting large, nonzero endpoints can lose low bits. Permit only a
/// few floating-point roundoff units, not a modelling or join tolerance.
pub(super) fn span_matches(start: f64, end: f64, delta: f64) -> bool {
    let scale = start.abs().max(end.abs()).max(delta.abs()).max(1.0);
    ((end - start) - delta).abs() <= 8.0 * f64::EPSILON * scale
}

pub(super) fn line_points(
    curves: &BTreeMap<CurveId, Curve>,
    line: CurveId,
) -> Result<[PointId; 2], ConstraintError> {
    if let Some(&Curve::Line { start, end, .. }) = curves.get(&line) {
        Ok([start, end])
    } else {
        Err(invalid(format!("curve #{} is not a straight line", line.0)))
    }
}

impl Constraint {
    pub(super) fn dimension_points(
        self,
        curves: &BTreeMap<CurveId, Curve>,
    ) -> Result<[PointId; 2], ConstraintError> {
        match self {
            Self::Dimension { line, .. } => line_points(curves, line),
            Self::PointDimension { start, end, .. } => Ok([start, end]),
            _ => Err(invalid("expected a projected dimension")),
        }
    }
}

fn solve_system(
    sketch: &ExactSketch,
    constraints: &[Constraint],
    locked: &[AxisLock],
    formula_radii: &[CurveId],
) -> Result<(Solution, ConstraintState), ConstraintError> {
    if sketch.points.len() > MAX_POINTS
        || sketch.holes.len() > MAX_HOLES
        || constraints.len() > MAX_CONSTRAINTS
        || locked.len() > MAX_POINTS * 2
        || formula_radii.len() > MAX_CURVES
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
    let mut axes: [AxisSystem; 2] = std::array::from_fn(|_| AxisSystem::new(sketch.points.len()));
    let mut radii = BTreeMap::new();
    for &circle in formula_radii {
        let Some(Curve::Circle { radius, .. }) = curves.get(&circle) else {
            return Err(invalid(format!("{circle:?} is not a circle")));
        };
        radii.insert(circle, *radius);
    }
    let formula_points: BTreeSet<_> = locked.iter().map(|lock| lock.point).collect();
    let owned_slot = super::slots::owned_slot(sketch, constraints.iter().copied())
        .map_err(|error| invalid(error.to_string()))?;
    if let Some(slot) = owned_slot
        && slot
            .points
            .iter()
            .any(|point| formula_points.contains(point))
    {
        return Err(invalid(
            "a generated slot point cannot be owned by a formula",
        ));
    }
    let mut nonlinear_rows = Vec::new();
    let mut arc_radii = BTreeSet::new();
    let mut tangent_joins = BTreeSet::new();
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
                    axes[axis].fixed.push((point, index, coordinate));
                }
            }
            Constraint::Horizontal { line } | Constraint::Vertical { line } => {
                let [a, b] = line_points(&curves, line)?;
                let axis = usize::from(matches!(constraint, Constraint::Horizontal { .. }));
                axes[axis].equal.join([point_index(a)?, point_index(b)?]);
            }
            Constraint::Dimension { axis, delta_mm, .. }
            | Constraint::PointDimension { axis, delta_mm, .. } => {
                let [start, end] = constraint.dimension_points(&curves)?;
                if !valid_span(delta_mm) || start == end {
                    return Err(invalid("invalid projected distance"));
                }
                axes[axis.index()].spans.push(Span {
                    pair: [point_index(start)?, point_index(end)?],
                    delta: delta_mm,
                });
            }
            Constraint::Length { line, mm } => {
                let [a, b] = line_points(&curves, line)?;
                nonlinear_rows.push(nonlinear::Equation::Length {
                    line,
                    pair: [point_index(a)?, point_index(b)?],
                    mm,
                });
            }
            Constraint::EqualLength { first, second } => {
                let lines = [first.min(second), first.max(second)];
                let indices = |line| {
                    let [a, b] = line_points(&curves, line)?;
                    Ok::<_, ConstraintError>([point_index(a)?, point_index(b)?])
                };
                nonlinear_rows.push(nonlinear::Equation::EqualLength {
                    lines,
                    pairs: [indices(lines[0])?, indices(lines[1])?],
                });
            }
            Constraint::Angle {
                first,
                second,
                vertex,
                signed_deg,
            } => {
                let corner = angles::verified_corner(sketch, first, second, vertex)
                    .map_err(|error| invalid(error.to_string()))?;
                let [a, o, b] = corner.points();
                nonlinear_rows.push(nonlinear::Equation::Angle {
                    sides: corner.lines(),
                    points: [point_index(a)?, point_index(o)?, point_index(b)?],
                    signed_deg,
                });
            }
            Constraint::ArcRadius { arc, mm, side } => {
                let refused = |reason| ConstraintError::ArcRadiusUnsupported { arc, reason };
                let [a, t, b] = super::arcs::isolated_anchors(&curves, arc).map_err(refused)?;
                if formula_points.contains(&t) {
                    return Err(refused("the through point contains a formula coordinate"));
                }
                if !arc_radii.insert(arc) {
                    return Err(refused("the arc already has a driving radius"));
                }
                nonlinear_rows.push(nonlinear::Equation::ArcRadius {
                    arc,
                    points: [point_index(a)?, point_index(t)?, point_index(b)?],
                    mm,
                    side,
                });
            }
            Constraint::LineArcTangent {
                line,
                arc,
                vertex,
                side,
            } => {
                let join = super::tangent::verified_join(sketch, line, arc, vertex)
                    .map_err(|error| invalid(error.to_string()))?;
                if !tangent_joins.insert((line, arc, vertex)) {
                    return Err(ConstraintError::DependentTangency { line, arc });
                }
                let [l, a, t, b] = join.points();
                nonlinear_rows.push(nonlinear::Equation::LineArcTangent {
                    line,
                    arc,
                    points: [
                        point_index(l)?,
                        point_index(a)?,
                        point_index(t)?,
                        point_index(b)?,
                    ],
                    side: join.orient_side(side),
                });
            }
            Constraint::StraightSlot { slot } => {
                let expected = slot
                    .positions()
                    .map_err(|error| invalid(error.to_string()))?;
                let mut indices = [0; 6];
                let mut prior = [[0.0; 2]; 6];
                for (i, point) in slot.points.into_iter().enumerate() {
                    indices[i] = point_index(point)?;
                    prior[i] = sketch.points[indices[i]].xy;
                }
                // The explicit center, width and spacing place all six
                // owned anchors. Fix those coordinates in this chart only;
                // never save synthetic relations or pin unrelated geometry.
                let positions = if super::slots::coordinates_match(&expected, &prior) {
                    prior
                } else {
                    expected
                };
                for (i, point) in slot.points.into_iter().enumerate() {
                    for (axis, xy) in axes.iter_mut().enumerate() {
                        xy.fixed.push((point, indices[i], positions[i][axis]));
                    }
                }
            }
            Constraint::Radius { circle, mm } => {
                if !valid_radius(mm) || !matches!(curves.get(&circle), Some(Curve::Circle { .. })) {
                    return Err(invalid(format!("invalid radius or circle {circle:?}")));
                }
                if radii.insert(circle, mm).is_some_and(|prior| prior != mm) {
                    return Err(invalid(format!("conflicting radius on {circle:?}")));
                }
            }
        }
    }
    // Availability and persisted validity are based on durable X/Y rows.
    // Formula locks and temporary alignment pins cannot by themselves
    // supply the chord anchors that must also be present when reloading.
    let hard_groups = if curves.values().any(|c| matches!(c, Curve::Arc { .. })) {
        let [x, y] = axes.each_mut().map(AxisSystem::structural_components);
        x.into_iter().zip(y).map(|(x, y)| [x, y]).collect()
    } else {
        Vec::new()
    };
    for &AxisLock { point, axis, mm } in locked {
        if !valid_coord(mm) {
            return Err(invalid(format!(
                "axis lock for {point:?} has invalid coordinates"
            )));
        }
        axes[axis.index()]
            .fixed
            .push((point, point_index(point)?, mm));
    }
    let [x, y] = axes;
    let values = [
        x.project(Axis::X, &sketch.points, &points)?,
        y.project(Axis::Y, &sketch.points, &points)?,
    ];
    let linear_dof: usize = values.iter().map(|v| v.free).sum();
    let free_components = |index: usize| {
        std::array::from_fn(|a| (!values[a].locked[index]).then_some(values[a].components[index]))
    };
    let mut projected = sketch.clone();
    for (index, point) in projected.points.iter_mut().enumerate() {
        point.xy = std::array::from_fn(|a| values[a].coordinates[index]);
    }
    let mobility = if nonlinear_rows.is_empty() {
        nonlinear::Mobility::default()
    } else {
        let mut xy: Vec<_> = projected.points.iter().map(|p| p.xy).collect();
        let groups: Vec<_> = (0..xy.len()).map(free_components).collect();
        for &row in &nonlinear_rows {
            if let nonlinear::Equation::EqualLength { lines, pairs } = row
                && !nonlinear::continuous_segments(
                    pairs.map(|pair| pair.map(|i| sketch.points[i].xy)),
                    pairs.map(|pair| pair.map(|i| xy[i])),
                )
            {
                return Err(ConstraintError::EqualLengthDidNotConverge { lines });
            }
            if let nonlinear::Equation::Angle {
                sides,
                points,
                signed_deg,
            } = row
                && !angles::stays_on_branch(
                    points.map(|i| sketch.points[i].xy),
                    points.map(|i| xy[i]),
                    signed_deg,
                )
            {
                // Impose the new hard X/Y rows only if their seed still
                // lies on the same regular branch of each saved corner.
                return Err(ConstraintError::AngleBranch { sides });
            }
            if let nonlinear::Equation::LineArcTangent {
                line,
                arc,
                points,
                side,
            } = row
            {
                let before = points.map(|i| sketch.points[i].xy);
                let after = points.map(|i| xy[i]);
                if super::tangent::sample(before, side).is_none()
                    || (before != after && !super::tangent::stays_on_branch(before, after, side))
                {
                    return Err(ConstraintError::TangentBranch {
                        line,
                        arc,
                        reason: "the new hard X/Y constraints leave the regular minor/smooth branch",
                    });
                }
            }
            if let nonlinear::Equation::ArcRadius {
                arc, points, side, ..
            } = row
            {
                let before = points.map(|p| sketch.points[p].xy);
                let after = points.map(|p| xy[p]);
                let refused = |reason| ConstraintError::ArcRadiusUnsupported { arc, reason };
                super::arcs::check_chart(after, &hard_groups, points).map_err(refused)?;
                if before[0] != after[0] || before[2] != after[2] {
                    return Err(refused("unassign the radius before moving the fixed chord"));
                }
                if super::arcs::sample(before, side).is_none() {
                    return Err(refused(
                        "the original minor arc branch is unstable or has changed",
                    ));
                }
            }
        }
        let result = nonlinear::run(&mut xy, &groups, &nonlinear_rows, nonlinear::Mode::Solve)?;
        for (p, xy) in projected.points.iter_mut().zip(xy) {
            p.xy = xy;
        }
        // Low-level solve callers may supply constraints without saved
        // relations. Recheck their hard spreads after f64 materialization.
        for &constraint in constraints {
            if let Constraint::Dimension { axis, delta_mm, .. }
            | Constraint::PointDimension { axis, delta_mm, .. } = constraint
            {
                let [a, b] = constraint.dimension_points(&curves)?;
                let [a, b] = [point_index(a)?, point_index(b)?]
                    .map(|i| projected.points[i].xy[axis.index()]);
                if !span_matches(a, b, delta_mm) {
                    return Err(invalid(
                        "nonlinear solution could not retain an exact projected dimension",
                    ));
                }
            }
        }
        result
    };
    let free_slot = owned_slot.filter(|slot| slot.angle_is_free());
    let slot_angle_free = free_slot.is_some();
    let degrees_of_freedom = linear_dof - mobility.rank() + usize::from(slot_angle_free);
    let mut state = ConstraintState {
        degrees_of_freedom,
        slot_angle_free,
        mobility,
        ..Default::default()
    };
    for (index, point) in projected.points.iter().enumerate() {
        let free_component = free_components(index);
        state.point_state.insert(
            point.id,
            PointState {
                xy: point.xy,
                free_component,
                chart_offset: std::array::from_fn(|axis| values[axis].offsets[index]),
            },
        );
        if !free_slot.is_some_and(|slot| slot.owns_point(point.id))
            && free_component
                .iter()
                .enumerate()
                .all(|(i, group)| state.mobility.fixes(i, *group))
        {
            state.locked_points.insert(point.id);
        }
    }
    for curve in std::iter::once(&mut projected.outer)
        .chain(&mut projected.holes)
        .flat_map(|c| &mut c.curves)
    {
        let locked = match curve {
            Curve::Line { id, start, end } => {
                state.lines.insert(*id, [*start, *end]);
                state.locked_points.contains(start) && state.locked_points.contains(end)
            }
            Curve::Arc {
                id,
                start,
                through,
                end,
            } => {
                if !owned_slot.is_some_and(|slot| slot.owns_curve(*id))
                    && !arc_radii.contains(id)
                    && !formula_points.contains(through)
                    && let Ok(anchors) = super::arcs::isolated_anchors(&curves, *id)
                    && let [Ok(a), Ok(t), Ok(b)] = anchors.map(point_index)
                    && let Some((xy, sample)) = {
                        let xy = [a, t, b].map(|i| state.point_state[&sketch.points[i].id].xy);
                        super::arcs::sample(xy, super::arcs::side(xy)).map(|sample| (xy, sample))
                    }
                    && super::arcs::check_chart(xy, &hard_groups, [a, t, b]).is_ok()
                    && super::arcs::valid_target(xy, sample.mm)
                    && state
                        .mobility
                        .permits(
                            sample
                                .gradient
                                .into_iter()
                                .enumerate()
                                .filter_map(|(axis, v)| {
                                    free_components(t)[axis]
                                        .map(|group| (nonlinear::Variable::new(axis, group), v))
                                }),
                        )
                {
                    state.available_arc_radii.insert(*id);
                }
                [*start, *through, *end]
                    .iter()
                    .all(|p| state.locked_points.contains(p))
            }
            Curve::Circle { id, center, radius } => {
                if let Some(&mm) = radii.get(id) {
                    *radius = mm;
                    state.locked_points.contains(center)
                } else {
                    state.degrees_of_freedom += 1;
                    state.available_radii.insert(*id);
                    false
                }
            }
        };
        if locked {
            state.locked_curves.insert(curve.id());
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
    Ok((
        Solution {
            sketch: projected,
            status,
        },
        state,
    ))
}

fn invalid(message: impl Into<String>) -> ConstraintError {
    ConstraintError::InvalidInput(message.into())
}

#[derive(Clone, Copy)]
struct Span {
    pair: [usize; 2],
    delta: f64,
}

struct AxisSystem {
    equal: EqualityClasses,
    fixed: Vec<(PointId, usize, f64)>,
    spans: Vec<Span>,
}

struct Projection {
    coordinates: Vec<f64>,
    offsets: Vec<f64>,
    components: Vec<usize>,
    locked: Vec<bool>,
    free: usize,
}

impl AxisSystem {
    fn new(count: usize) -> Self {
        Self {
            equal: EqualityClasses::new(count),
            fixed: Vec::new(),
            spans: Vec::new(),
        }
    }

    // Non-projecting structural chart used for the restricted arc scope.
    // The IDs of components need not match the numeric projection chart;
    // only same/different group and absolute anchoring are relevant.
    fn structural_components(&mut self) -> Vec<Option<usize>> {
        let n = self.equal.0.len();
        let mut chart = EqualityClasses::new(n + 1);
        for i in 0..n {
            chart.join([i, self.equal.root(i)]);
        }
        for span in &self.spans {
            chart.join(span.pair);
        }
        for &(_, i, _) in &self.fixed {
            chart.join([i, n]);
        }
        let fixed = chart.root(n);
        (0..n)
            .map(|i| {
                let g = chart.root(i);
                (g != fixed).then_some(g)
            })
            .collect()
    }

    /// Work on the quotient graph of equal coordinates. Traverse from
    /// fixed groups first, so an absolute fixed value is never reconstructed
    /// by subtracting (and re-adding) a floating-point chain of offsets.
    fn project(
        mut self,
        axis: Axis,
        points: &[Anchor],
        by_id: &BTreeMap<PointId, usize>,
    ) -> Result<Projection, ConstraintError> {
        let n = points.len();
        let group: Vec<_> = (0..n).map(|i| self.equal.root(i)).collect();
        let mut fixed = vec![None; n];
        for (point, index, mm) in self.fixed {
            let slot = &mut fixed[group[index]];
            if let Some((first, first_mm)) = *slot {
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
                *slot = Some((point, mm));
            }
        }
        self.spans
            .sort_unstable_by_key(|s| s.pair.map(|i| points[i].id));
        let mut graph = vec![Vec::new(); n];
        for span in &self.spans {
            let [a, b] = span.pair.map(|i| group[i]);
            graph[a].push((b, span.delta));
            graph[b].push((a, -span.delta));
        }
        let roots = || by_id.values().map(|&i| group[i]);
        let mut component = vec![usize::MAX; n];
        let mut position = vec![0.0; n];
        let mut free = 0;
        for seed in roots().filter(|&g| fixed[g].is_some()).chain(roots()) {
            if component[seed] != usize::MAX {
                continue;
            }
            component[seed] = seed;
            free += usize::from(fixed[seed].is_none());
            position[seed] = fixed[seed].map_or(0.0, |(_, mm)| mm);
            let mut queue = VecDeque::from([seed]);
            while let Some(g) = queue.pop_front() {
                for &(next, offset) in &graph[g] {
                    if component[next] != usize::MAX {
                        continue;
                    }
                    component[next] = seed;
                    position[next] = fixed[next].map_or(position[g] + offset, |(_, mm)| mm);
                    queue.push_back(next);
                }
            }
        }
        // Keep already-satisfied components byte-stable, even after a
        // decimal dimension has been saved and reopened far from zero.
        let components: Vec<_> = group.iter().map(|&g| component[g]).collect();
        let locked: Vec<_> = components.iter().map(|&g| fixed[g].is_some()).collect();
        let input = |i: usize| points[i].xy[axis.index()];
        let mut translations = vec![Mean::default(); n];
        let mut unchanged = vec![true; n];
        for &i in by_id.values() {
            let root = components[i];
            let g = group[i];
            unchanged[root] &=
                input(i) == input(g) && fixed[g].is_none_or(|(_, mm)| mm == input(i));
            translations[root].sample(input(i) - position[g]);
        }
        for span in &self.spans {
            let [a, b] = span.pair;
            unchanged[components[a]] &= span_matches(input(a), input(b), span.delta);
        }
        let coordinates: Vec<_> = (0..n)
            .map(|i| {
                let root = components[i];
                if unchanged[root] {
                    input(i)
                } else if locked[i] {
                    position[group[i]]
                } else {
                    position[group[i]] + translations[root].value()
                }
            })
            .collect();
        // Cross edges close cycles; a second pinned group has the same
        // effect. Never overwrite a conflicting target or average it away.
        for span in self.spans {
            let [a, b] = span.pair.map(|i| coordinates[i]);
            if !span_matches(a, b, span.delta) {
                return Err(ConstraintError::ContradictoryDimension {
                    axis,
                    points: span.pair.map(|i| points[i].id),
                    delta_mm: span.delta,
                    actual_mm: b - a,
                });
            }
        }
        Ok(Projection {
            coordinates,
            offsets: group.iter().map(|&g| position[g]).collect(),
            components,
            locked,
            free,
        })
    }
}

#[derive(Default, Clone, Copy)]
struct Mean {
    sum: f64,
    count: usize,
}

impl Mean {
    fn sample(&mut self, value: f64) {
        self.count += 1;
        self.sum += value;
    }

    fn value(self) -> f64 {
        self.sum / self.count as f64
    }
}

pub(super) struct EqualityClasses(Vec<usize>);

impl EqualityClasses {
    pub(super) fn new(count: usize) -> Self {
        Self((0..count).collect())
    }

    pub(super) fn root(&mut self, mut point: usize) -> usize {
        while point != self.0[point] {
            self.0[point] = self.0[self.0[point]];
            point = self.0[point];
        }
        point
    }

    pub(super) fn join(&mut self, pair: [usize; 2]) -> bool {
        let [a, b] = pair.map(|point| self.root(point));
        self.0[a.max(b)] = a.min(b);
        a != b
    }
}

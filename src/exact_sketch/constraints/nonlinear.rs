//! Bounded solve in the affine chart left by exact X/Y constraints.
//! Lengths, angles, line-arc tangents and arc radii share the same
//! weighted QR and rank logic. Each free (axis, component) is one unknown.

mod affine;

use std::collections::BTreeMap;

use super::super::{ArcSide, MIN_LENGTH, angles, arcs, tangent};
use super::{ConstraintError, CurveId, EqualityClasses, MAX_COORD_MM, valid_coord};

/// Additional bounds only for the nonlinear path, not for existing sketches.
pub(in crate::exact_sketch) const MAX_NONLINEAR_ROWS: usize = 24;
const MAX_BLOCK_VARIABLES: usize = 48;
const MAX_STEPS: usize = 48;
const MAX_DAMPING_TRIALS: usize = 8;
const RANK_TOL: f64 = 1e-8;

pub(in crate::exact_sketch) fn valid_mm(mm: f64) -> bool {
    mm > MIN_LENGTH && mm <= 2.0 * MAX_COORD_MM * std::f64::consts::SQRT_2
}

pub(in crate::exact_sketch) fn matches(points: [[f64; 2]; 2], mm: f64) -> bool {
    let [[ax, ay], [bx, by]] = points;
    ((bx - ax).hypot(by - ay) - mm).abs() <= tolerance(points, mm)
}

fn tolerance(points: [[f64; 2]; 2], mm: f64) -> f64 {
    let scale = points
        .into_iter()
        .flatten()
        .map(f64::abs)
        .fold(mm.max(1.0), f64::max);
    // Absolute solver error below the wire join tolerance, with room for
    // subtraction at a large placement. Same predicate on write and read.
    1e-10_f64.max(16.0 * f64::EPSILON * scale)
}

type Segments = [[[f64; 2]; 2]; 2];

fn segment_vector([[x, y], [u, v]]: [[f64; 2]; 2]) -> [f64; 2] {
    [u - x, v - y]
}

/// Reject a step through a collapsed segment, even if both endpoint samples
/// look valid. The vector interpolates linearly in the hard chart.
pub(super) fn continuous_segments(before: Segments, after: Segments) -> bool {
    before.into_iter().zip(after).all(|(a, b)| {
        let [x, y] = segment_vector(a);
        let [u, v] = segment_vector(b);
        let [dx, dy] = [u - x, v - y];
        let norm2 = dx * dx + dy * dy;
        let t = if norm2 == 0. {
            0.
        } else {
            (-(dx * x + dy * y) / norm2).clamp(0., 1.)
        };
        (x + t * dx).hypot(y + t * dy) > MIN_LENGTH
    })
}

struct EqualSample {
    residual: f64,
    tolerance: f64,
    shorter: f64,
    directions: [[f64; 2]; 2],
}

fn equal_sample(pairs: Segments) -> Option<EqualSample> {
    if !pairs.into_iter().flatten().flatten().all(valid_coord) {
        return None;
    }
    let vectors = pairs.map(segment_vector);
    let lengths = vectors.map(|[x, y]| x.hypot(y));
    if !lengths.into_iter().all(valid_mm) {
        return None;
    }
    Some(EqualSample {
        residual: lengths[0] - lengths[1],
        tolerance: tolerance(pairs[0], lengths[0]).max(tolerance(pairs[1], lengths[1])),
        shorter: lengths[0].min(lengths[1]),
        directions: std::array::from_fn(|i| vectors[i].map(|d| d / lengths[i])),
    })
}

pub(in crate::exact_sketch) fn equal_lengths(pairs: Segments) -> bool {
    equal_sample(pairs).is_some_and(|s| s.residual.abs() <= s.tolerance)
}

#[derive(Debug, Clone, Copy)]
pub(in crate::exact_sketch) enum Equation {
    Length {
        line: CurveId,
        pair: [usize; 2],
        mm: f64,
    },
    EqualLength {
        lines: [CurveId; 2],
        pairs: [[usize; 2]; 2],
    },
    /// First ray tip, common vertex, second ray tip.
    Angle {
        sides: [CurveId; 2],
        points: [usize; 3],
        signed_deg: f64,
    },
    ArcRadius {
        arc: CurveId,
        points: [usize; 3],
        mm: f64,
        side: ArcSide,
    },
    LineArcTangent {
        line: CurveId,
        arc: CurveId,
        points: [usize; 4],
        side: ArcSide,
    },
}

impl Equation {
    fn is_length(self) -> bool {
        matches!(self, Self::Length { .. })
    }

    fn pairs(self) -> [Option<[usize; 2]>; 3] {
        match self {
            Self::EqualLength { pairs: [a, b], .. } => [Some(a), Some(b), None],
            Self::Length { pair, .. } => [Some(pair), None, None],
            Self::Angle {
                points: [a, o, b], ..
            } => [Some([o, a]), Some([o, b]), None],
            Self::ArcRadius {
                points: [a, t, ..], ..
            } => [Some([a, t]), None, None],
            Self::LineArcTangent {
                points: [l, a, t, b],
                ..
            } => [Some([a, l]), Some([a, t]), Some([a, b])],
        }
    }

    fn materialized(self, positions: &[[f64; 2]]) -> bool {
        match self {
            Self::EqualLength { pairs, .. } => {
                equal_lengths(pairs.map(|pair| pair.map(|i| positions[i])))
            }
            Self::Length { pair, mm, .. } => matches(pair.map(|i| positions[i]), mm),
            Self::LineArcTangent { points, side, .. } => {
                tangent::matches(points.map(|i| positions[i]), side)
            }
            Self::Angle {
                points, signed_deg, ..
            } => angles::matches(points.map(|i| positions[i]), signed_deg),
            Self::ArcRadius {
                points, side, mm, ..
            } => arcs::sample(points.map(|i| positions[i]), side).is_some_and(|s| s.accepts(mm)),
        }
    }

    fn did_not_converge(self) -> ConstraintError {
        match self {
            Self::EqualLength { lines, .. } => ConstraintError::EqualLengthDidNotConverge { lines },
            Self::Length { line, .. } => ConstraintError::LengthDidNotConverge { line },
            Self::Angle { sides, .. } => ConstraintError::AngleDidNotConverge { sides },
            Self::ArcRadius { arc, .. } => ConstraintError::ArcRadiusDidNotConverge { arc },
            Self::LineArcTangent { line, arc, .. } => {
                ConstraintError::TangentDidNotConverge { line, arc }
            }
        }
    }

    fn preflight(
        self,
        positions: &[[f64; 2]],
        groups: &[[Option<usize>; 2]],
        has_support: bool,
    ) -> Result<(), ConstraintError> {
        match self {
            Self::EqualLength { lines, pairs } => {
                if lines[0] >= lines[1] || pairs.iter().any(|p| p[0] == p[1]) {
                    return Err(ConstraintError::InvalidInput(
                        "equal lengths need distinct regular segments".into(),
                    ));
                }
                if !has_support {
                    return if self.materialized(positions) {
                        Err(ConstraintError::DependentEqualLength { lines })
                    } else {
                        Err(self.did_not_converge())
                    };
                }
            }
            Self::Length { line, pair, mm } => {
                if !valid_mm(mm) || pair[0] == pair[1] {
                    return Err(invalid_line(line));
                }
                let [a, b] = pair.map(|i| positions[i]);
                let lower_bound = (0..2)
                    .map(|axis| {
                        let [first, last] = pair.map(|i| groups[i][axis]);
                        if first == last {
                            b[axis] - a[axis]
                        } else {
                            0.0
                        }
                    })
                    .fold(0.0_f64, f64::hypot);
                if lower_bound > mm + tolerance([a, b], mm) {
                    return Err(ConstraintError::ImpossibleLength {
                        line,
                        mm,
                        lower_bound,
                    });
                }
                if !has_support {
                    return if matches([a, b], mm) {
                        Err(ConstraintError::DependentLength { line })
                    } else {
                        Err(ConstraintError::FixedLengthConflict {
                            line,
                            mm,
                            actual_mm: lower_bound,
                        })
                    };
                }
                if lower_bound > 0.0 && (mm - lower_bound).abs() <= tolerance([a, b], mm) {
                    // The remaining projection must go exactly to zero,
                    // where the length derivative in that direction is 0.
                    return Err(ConstraintError::SingularLength);
                }
            }
            Self::Angle {
                sides,
                points,
                signed_deg,
            } => {
                if !angles::valid_signed(signed_deg) {
                    return Err(ConstraintError::InvalidInput(
                        "unsupported corner angle target".into(),
                    ));
                }
                let at = angles::sample(points.map(|i| positions[i]))
                    .ok_or(ConstraintError::AngleBranch { sides })?;
                if !has_support {
                    return if at.accepts(signed_deg.to_radians()) {
                        Err(ConstraintError::DependentAngle { sides })
                    } else {
                        Err(ConstraintError::FixedAngleConflict {
                            sides,
                            actual_deg: at.rad.to_degrees(),
                            signed_deg,
                        })
                    };
                }
                if at.rad.is_sign_positive() != signed_deg.is_sign_positive() {
                    return Err(ConstraintError::AngleBranch { sides });
                }
            }
            Self::LineArcTangent {
                line,
                arc,
                points,
                side,
            } => {
                if tangent::sample(points.map(|i| positions[i]), side).is_none() {
                    return Err(ConstraintError::TangentBranch {
                        line,
                        arc,
                        reason: "not a regular minor arc or smooth continuation",
                    });
                }
                if !has_support {
                    return if self.materialized(positions) {
                        Err(ConstraintError::DependentTangency { line, arc })
                    } else {
                        Err(self.did_not_converge())
                    };
                }
            }
            Self::ArcRadius {
                arc,
                points,
                side,
                mm,
            } => {
                let xy = points.map(|i| positions[i]);
                let refused = |reason| ConstraintError::ArcRadiusUnsupported { arc, reason };
                arcs::check_chart(xy, groups, points).map_err(refused)?;
                if arcs::sample(xy, side).is_none() {
                    return Err(refused(
                        "the original minor arc branch is unstable or has changed",
                    ));
                }
                if !arcs::valid_target(xy, mm) {
                    return Err(refused(
                        "the target radius is outside the regular minor range for this chord",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(in crate::exact_sketch) enum Mode {
    Verify,
    Solve,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Variable {
    axis: usize,
    component: usize,
}

impl Variable {
    pub(super) fn new(axis: usize, component: usize) -> Self {
        Self { axis, component }
    }
}

/// The derivative of a coordinate difference in the hard linear chart.
pub(super) fn terms(
    axis: usize,
    a: Option<usize>,
    b: Option<usize>,
    scale: f64,
) -> impl Iterator<Item = (Variable, f64)> + Clone {
    let from = |component| Variable::new(axis, component);
    [
        a.filter(|_| a != b).map(|i| (from(i), -scale)),
        b.filter(|_| a != b).map(|i| (from(i), scale)),
    ]
    .into_iter()
    .flatten()
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(in crate::exact_sketch) struct Mobility {
    blocks: Vec<MobilityBlock>,
    rank: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct MobilityBlock {
    variables: Vec<Variable>,
    weights: Vec<f64>,
    basis: Vec<Vec<f64>>,
}

impl Mobility {
    pub(super) fn rank(&self) -> usize {
        self.rank
    }

    /// Conservative: the entire regular block is isolated, or the axis
    /// is already exact-fixed. A zero derivative alone is NOT a lock.
    pub(super) fn fixes(&self, axis: usize, group: Option<usize>) -> bool {
        group.is_none_or(|g| {
            self.blocks.iter().any(|b| {
                b.basis.len() == b.variables.len() && b.variables.contains(&Variable::new(axis, g))
            })
        })
    }

    /// Does a prospective driver actually vary to first order? Refuse
    /// unavailable/singular selections instead of storing a redundant row.
    pub(super) fn permits(&self, terms: impl Iterator<Item = (Variable, f64)> + Clone) -> bool {
        if terms.clone().any(|(v, coeff)| {
            coeff.abs() > RANK_TOL && !self.blocks.iter().any(|b| b.variables.contains(&v))
        }) {
            return true;
        }
        self.blocks.iter().any(|b| {
            let mut row = vec![0.0; b.variables.len()];
            for (v, coeff) in terms.clone() {
                if let Some(i) = b.variables.iter().position(|&other| other == v) {
                    row[i] += coeff * b.weights[i];
                }
            }
            orthogonalize(&mut row, &b.basis);
            norm(&row) > RANK_TOL
        })
    }
}

/// Verify or solve the same chart. Verify never projects stored points,
/// and never recurses through the profile or calls an iterative solver.
pub(in crate::exact_sketch) fn run(
    positions: &mut [[f64; 2]],
    groups: &[[Option<usize>; 2]],
    equations: &[Equation],
    mode: Mode,
) -> Result<Mobility, ConstraintError> {
    if equations.len() > MAX_NONLINEAR_ROWS {
        return Err(limit(equations));
    }
    let mut by_variable = BTreeMap::new();
    let mut components = EqualityClasses::new(positions.len() * 2);
    let mut supports = Vec::with_capacity(equations.len());
    for &eq in equations {
        let mut support: Vec<_> = eq
            .pairs()
            .into_iter()
            .flatten()
            .flat_map(|pair| {
                let [a, b] = pair.map(|i| groups[i]);
                (0..2).flat_map(move |axis| terms(axis, a[axis], b[axis], 1.0).map(|(v, _)| v))
            })
            .collect();
        if !eq.is_length() {
            // Keep all symbolic supports, even if a component happens to
            // have zero derivative at the seed. Only cancel identical
            // shifts of both ends of the same ray.
            support.sort_unstable();
            support.dedup();
        }
        eq.preflight(positions, groups, !support.is_empty())?;
        let mut indices = Vec::with_capacity(support.len());
        for &v in &support {
            let next = by_variable.len();
            indices.push(*by_variable.entry(v).or_insert(next));
        }
        for &index in &indices[1..] {
            components.join([indices[0], index]);
        }
        supports.push(indices[0]);
    }
    let mut blocks = BTreeMap::<usize, (Vec<Variable>, Vec<Equation>)>::new();
    for (variable, index) in by_variable {
        blocks
            .entry(components.root(index))
            .or_default()
            .0
            .push(variable);
    }
    for (&eq, index) in equations.iter().zip(supports) {
        blocks.entry(components.root(index)).or_default().1.push(eq);
    }
    let mut weights = BTreeMap::<Variable, f64>::new();
    for group in groups {
        for (axis, maybe) in group.iter().enumerate() {
            if let Some(id) = maybe {
                *weights.entry(Variable::new(axis, *id)).or_default() += 1.0;
            }
        }
    }
    let mut mobility = Mobility::default();
    for (_, (variables, equations)) in blocks {
        if variables.len() > MAX_BLOCK_VARIABLES {
            return Err(limit(&equations));
        }
        let weights: Vec<_> = variables
            .iter()
            .map(|v| weights[v].sqrt().recip())
            .collect();
        let bindings: BTreeMap<_, _> = variables
            .iter()
            .copied()
            .enumerate()
            .map(|(i, v)| (v, (i, weights[i])))
            .collect();
        let point = |i: usize| {
            std::array::from_fn(|axis| Coordinate {
                origin: positions[i][axis],
                delta: groups[i][axis].and_then(|g| bindings.get(&Variable::new(axis, g)).copied()),
            })
        };
        let mut rows = equations
            .into_iter()
            .map(|eq| Row::compile(eq, point))
            .collect::<Result<Vec<_>, _>>()?;
        rows.sort_unstable_by_key(Row::key);
        let (deltas, basis) = match mode {
            Mode::Verify => analyze(&rows, vec![0.0; variables.len()])?,
            Mode::Solve => solve(&rows, variables.len())?,
        };
        if matches!(mode, Mode::Solve) {
            // A variable belongs to only one block; unrelated coordinates
            // are copied verbatim, including signed zero.
            for (i, p) in positions.iter_mut().enumerate() {
                for (axis, coord) in p.iter_mut().enumerate() {
                    if let Some((v, w)) =
                        groups[i][axis].and_then(|g| bindings.get(&Variable::new(axis, g)).copied())
                        && deltas[v] != 0.0
                    {
                        *coord += deltas[v] * w;
                    }
                }
            }
        }
        mobility.rank += basis.len();
        mobility.blocks.push(MobilityBlock {
            variables,
            weights,
            basis,
        });
    }
    // Shared translations are invariant mathematically, but check the
    // actual f64 coordinates after all block shifts, never just the model.
    for eq in equations {
        if !eq.materialized(positions) {
            return Err(eq.did_not_converge());
        }
    }
    Ok(mobility)
}

fn limit(rows: &[Equation]) -> ConstraintError {
    if rows.iter().any(|eq| !eq.is_length()) {
        ConstraintError::NonlinearLimit
    } else {
        ConstraintError::LengthLimit
    }
}

fn invalid_line(line: CurveId) -> ConstraintError {
    ConstraintError::InvalidInput(format!("invalid true length target on line #{}", line.0))
}

#[derive(Debug, Clone, Copy)]
struct Coordinate {
    origin: f64,
    delta: Option<(usize, f64)>,
}

impl Coordinate {
    fn at(self, x: &[f64]) -> f64 {
        match self.delta {
            Some((i, weight)) if x[i] != 0.0 => self.origin + x[i] * weight,
            _ => self.origin,
        }
    }
}

enum Row {
    Length {
        equation: Equation,
        points: [[Coordinate; 2]; 2],
        mm: f64,
    },
    EqualLength {
        equation: Equation,
        pairs: [[[Coordinate; 2]; 2]; 2],
    },
    Angle {
        equation: Equation,
        points: [[Coordinate; 2]; 3],
        wanted_rad: f64,
        // Fixed over a solve: every least-squares comparison uses the
        // same conversion of angular radians to a physical mm residual.
        scale_mm: f64,
    },
    ArcRadius {
        equation: Equation,
        points: [[Coordinate; 2]; 3],
        mm: f64,
        side: ArcSide,
    },
    LineArcTangent {
        equation: Equation,
        points: [[Coordinate; 2]; 4],
        side: ArcSide,
        scale_mm: f64,
    },
}

impl Row {
    fn compile(
        eq: Equation,
        at: impl Fn(usize) -> [Coordinate; 2],
    ) -> Result<Self, ConstraintError> {
        match eq {
            Equation::EqualLength { pairs, .. } => Ok(Self::EqualLength {
                equation: eq,
                pairs: pairs.map(|pair| pair.map(&at)),
            }),
            Equation::Length { pair, mm, .. } => Ok(Self::Length {
                equation: eq,
                points: pair.map(at),
                mm,
            }),
            Equation::Angle {
                sides,
                points,
                signed_deg,
            } => {
                let points = points.map(at);
                let at = angles::sample(points.map(|p| p.map(|coord| coord.origin)))
                    .ok_or(ConstraintError::AngleBranch { sides })?;
                Ok(Self::Angle {
                    equation: eq,
                    points,
                    wanted_rad: signed_deg.to_radians(),
                    scale_mm: at.short_ray_mm,
                })
            }
            Equation::LineArcTangent { points, side, .. } => {
                let points = points.map(at);
                let seed = points.map(|p| p.map(|c| c.origin));
                let got = tangent::sample(seed, side).ok_or_else(|| eq.did_not_converge())?;
                Ok(Self::LineArcTangent {
                    equation: eq,
                    points,
                    side,
                    scale_mm: got.scale_mm,
                })
            }
            Equation::ArcRadius {
                points, mm, side, ..
            } => Ok(Self::ArcRadius {
                equation: eq,
                points: points.map(at),
                mm,
                side,
            }),
        }
    }

    fn equation(&self) -> Equation {
        match *self {
            Self::Length { equation, .. }
            | Self::EqualLength { equation, .. }
            | Self::Angle { equation, .. }
            | Self::ArcRadius { equation, .. }
            | Self::LineArcTangent { equation, .. } => equation,
        }
    }

    fn key(&self) -> ([CurveId; 2], u8) {
        // Angle and equal length can address the very same pair.
        match self.equation() {
            Equation::Length { line, .. } => ([line, CurveId(0)], 0),
            Equation::Angle { sides, .. } => (sides, 0),
            Equation::EqualLength { lines, .. } => (lines, 1),
            Equation::ArcRadius { arc, .. } => ([arc, CurveId(0)], 0),
            Equation::LineArcTangent { line, arc, .. } => ([line, arc], 2),
        }
    }

    /// With line orientation fixed by hard coordinates the norm is the
    /// absolute value of a signed span. On each non-collapsing branch that
    /// span is affine. Equal coordinates alone do not prove this property.
    fn affine_equality(&self) -> bool {
        let Self::EqualLength { pairs, .. } = self else {
            return false;
        };
        pairs
            .iter()
            .all(|[a, b]| (0..2).any(|i| a[i].origin == b[i].origin && a[i].delta == b[i].delta))
    }

    fn same_branch(&self, previous: &[f64], trial: &[f64]) -> bool {
        if let Self::EqualLength { pairs, .. } = self {
            let at = |x: &[f64]| pairs.map(|pair| pair.map(|point| point.map(|coord| coord.at(x))));
            return continuous_segments(at(previous), at(trial));
        }
        if let Self::Angle {
            points, wanted_rad, ..
        } = self
        {
            let positions = |q: &[f64]| points.map(|p| p.map(|c| c.at(q)));
            return angles::stays_on_branch(positions(previous), positions(trial), *wanted_rad);
        }
        if let Self::LineArcTangent { points, side, .. } = self {
            let at = |q: &[f64]| points.map(|p| p.map(|c| c.at(q)));
            return tangent::stays_on_branch(at(previous), at(trial), *side);
        }
        // For ArcRadius the two chord endpoints are constant. The valid
        // minor-arc side is an open half-disk with the chord as diameter,
        // hence convex; sampling both ends cannot conceal a branch jump.
        true
    }

    fn sample(&self, x: &[f64]) -> Result<Sample, ConstraintError> {
        match *self {
            Self::EqualLength { equation, pairs } => {
                let xy = pairs.map(|pair| pair.map(|point| point.map(|coord| coord.at(x))));
                let got = equal_sample(xy).ok_or_else(|| equation.did_not_converge())?;
                // d(|AB|-|CD|) = -u_AB dA + u_AB dB + u_CD dC - u_CD dD.
                // Common endpoints and shared H/V components must accumulate.
                let mut gradient = vec![0.; x.len()];
                for (i, pair) in pairs.into_iter().enumerate() {
                    for (j, point) in pair.into_iter().enumerate() {
                        let sign = if i == j { -1. } else { 1. };
                        for (control, dir) in point.into_iter().zip(got.directions[i]) {
                            if let Some((v, w)) = control.delta {
                                gradient[v] += sign * w * dir;
                            }
                        }
                    }
                }
                Ok(Sample {
                    residual: got.residual,
                    tolerance: got.tolerance,
                    rank_margin: 8. * (got.tolerance / got.shorter).sqrt(),
                    rank_scale: 1.,
                    gradient,
                })
            }
            Self::Length {
                equation,
                points,
                mm,
            } => {
                let positions = points.map(|p| p.map(|c| c.at(x)));
                if !positions.into_iter().flatten().all(valid_coord) {
                    return Err(equation.did_not_converge());
                }
                let [dx, dy] = std::array::from_fn(|i| positions[1][i] - positions[0][i]);
                let len = dx.hypot(dy);
                if len <= MIN_LENGTH {
                    return Err(ConstraintError::SingularLength);
                }
                let mut gradient = vec![0.0; x.len()];
                for (axis, value) in [dx, dy].into_iter().enumerate() {
                    for (point, sign) in [(0, -1.0), (1, 1.0)] {
                        if let Some((g, w)) = points[point][axis].delta {
                            gradient[g] += sign * value / len * w;
                        }
                    }
                }
                let tolerance = tolerance(positions, mm);
                Ok(Sample {
                    residual: len - mm,
                    tolerance,
                    // An extremum can appear satisfied within tolerance
                    // but lose rank at the exact root.
                    rank_margin: 8.0 * (tolerance / mm).sqrt(),
                    rank_scale: 1.0,
                    gradient,
                })
            }
            Self::Angle {
                equation,
                points,
                wanted_rad,
                scale_mm,
            } => {
                let got = angles::sample(points.map(|p| p.map(|c| c.at(x))))
                    .ok_or_else(|| equation.did_not_converge())?;
                if got.rad.is_sign_positive() != wanted_rad.is_sign_positive() {
                    return Err(equation.did_not_converge());
                }
                // Both angles are in the same open half of (-pi, pi):
                // subtraction has no full-turn jump or supplementary root.
                let mut gradient = vec![0.0; x.len()];
                for (controls, derivative) in points.iter().zip(got.gradient) {
                    for (point, v) in controls.iter().zip(derivative) {
                        if let Some((g, w)) = point.delta {
                            // Multiple coordinates can share a variable.
                            gradient[g] += v * w * scale_mm;
                        }
                    }
                }
                Ok(Sample {
                    residual: (got.rad - wanted_rad) * scale_mm,
                    tolerance: got.tolerance_rad * scale_mm,
                    rank_margin: 8.0 * got.tolerance_rad.sqrt(),
                    // Diagnose in the scale of the final set of rays,
                    // not in a chart based on their pre-edit sizes.
                    rank_scale: got.short_ray_mm / scale_mm,
                    gradient,
                })
            }
            Self::LineArcTangent {
                equation,
                points,
                side,
                scale_mm,
            } => {
                let got = tangent::sample(points.map(|p| p.map(|c| c.at(x))), side)
                    .ok_or_else(|| equation.did_not_converge())?;
                let mut gradient = vec![0.; x.len()];
                for (controls, derivative) in points.into_iter().zip(got.gradient) {
                    for (control, v) in controls.into_iter().zip(derivative) {
                        if let Some((i, w)) = control.delta {
                            gradient[i] += v * w * scale_mm;
                        }
                    }
                }
                Ok(Sample {
                    residual: got.rad * scale_mm,
                    tolerance: got.tolerance_rad * scale_mm,
                    rank_margin: 8.0 * got.tolerance_rad.sqrt(),
                    rank_scale: got.scale_mm / scale_mm,
                    gradient,
                })
            }
            Self::ArcRadius {
                equation,
                points,
                mm,
                side,
            } => {
                let got = arcs::sample(points.map(|p| p.map(|c| c.at(x))), side)
                    .ok_or_else(|| equation.did_not_converge())?;
                let mut gradient = vec![0.0; x.len()];
                for (c, v) in points[1].into_iter().zip(got.gradient) {
                    if let Some((i, w)) = c.delta {
                        gradient[i] += v * w;
                    }
                }
                Ok(Sample {
                    residual: got.mm - mm,
                    tolerance: got.tolerance_mm,
                    rank_margin: 8.0 * (got.tolerance_mm / mm).sqrt(),
                    rank_scale: 1.0 / got.gradient[0].hypot(got.gradient[1]).max(1.0),
                    gradient,
                })
            }
        }
    }
}

struct Sample {
    residual: f64,
    tolerance: f64,
    rank_margin: f64,
    rank_scale: f64,
    gradient: Vec<f64>,
}

fn sample(rows: &[Row], x: &[f64]) -> Result<Vec<Sample>, ConstraintError> {
    rows.iter().map(|r| r.sample(x)).collect()
}

fn cost(samples: &[Sample]) -> f64 {
    samples.iter().map(|s| s.residual * s.residual).sum()
}

fn converged(samples: &[Sample]) -> bool {
    samples.iter().all(|s| s.residual.abs() <= s.tolerance)
}

type Analysis = (Vec<f64>, Vec<Vec<f64>>);

fn analyze(rows: &[Row], x: Vec<f64>) -> Result<Analysis, ConstraintError> {
    let samples = sample(rows, &x)?;
    analyze_samples(rows, x, &samples)
}

fn analyze_samples(
    rows: &[Row],
    x: Vec<f64>,
    samples: &[Sample],
) -> Result<Analysis, ConstraintError> {
    if let Some((row, _)) = rows
        .iter()
        .zip(samples)
        .find(|(_, s)| s.residual.abs() > s.tolerance)
    {
        return Err(row.equation().did_not_converge());
    }
    let margin = samples
        .iter()
        .map(|s| s.rank_margin)
        .fold(RANK_TOL, f64::max);
    let basis = basis(samples, margin, true);
    if basis.len() != rows.len() {
        return Err(singular(rows));
    }
    Ok((x, basis))
}

fn solve(rows: &[Row], variables: usize) -> Result<Analysis, ConstraintError> {
    let mut x = vec![0.0; variables];
    let mut samples = sample(rows, &x)?;
    // A complete independent affine block has a direct QR solution. Try it
    // first to avoid introducing damping error into exact H/V dimensions.
    let affine = rows.iter().all(Row::affine_equality);
    let mut damping = 1e-5_f64;
    'step: for _ in 0..MAX_STEPS {
        if converged(&samples) {
            return analyze_samples(rows, x, &samples);
        }
        let cost_now = cost(&samples);
        let basis = basis(&samples, RANK_TOL, false);
        if basis.is_empty() {
            return Err(singular(rows));
        }
        for attempt in 0..MAX_DAMPING_TRIALS {
            let direct = affine && attempt == 0 && basis.len() == rows.len();
            let delta = damped_step(&samples, &basis, if direct { 0. } else { damping });
            let next: Vec<_> = x.iter().zip(delta).map(|(p, d)| p + d).collect();
            if let Ok(next_samples) = sample(rows, &next)
                && cost(&next_samples) < cost_now
                && rows.iter().all(|row| row.same_branch(&x, &next))
            {
                x = next;
                samples = next_samples;
                damping = (damping * 0.25).max(1e-12);
                continue 'step;
            }
            damping = (damping * 8.0).min(1e8);
        }
        break;
    }
    analyze_samples(rows, x, &samples)
}
fn singular(rows: &[Row]) -> ConstraintError {
    if let Some((line, arc)) = rows.iter().find_map(|row| match row.equation() {
        Equation::LineArcTangent { line, arc, .. } => Some((line, arc)),
        _ => None,
    }) {
        ConstraintError::DependentTangency { line, arc }
    } else if let Some(arc) = rows.iter().find_map(|row| match row.equation() {
        Equation::ArcRadius { arc, .. } => Some(arc),
        _ => None,
    }) {
        ConstraintError::ArcRadiusUnsupported {
            arc,
            reason: "the radius row is dependent or singular",
        }
    } else if let Some(lines) = rows.iter().find_map(|row| match row.equation() {
        Equation::EqualLength { lines, .. } => Some(lines),
        _ => None,
    }) {
        ConstraintError::DependentEqualLength { lines }
    } else if rows.iter().any(|row| !row.equation().is_length()) {
        ConstraintError::SingularAngle
    } else {
        ConstraintError::SingularLength
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn norm(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

fn orthogonalize(row: &mut [f64], basis: &[Vec<f64>]) {
    // Two passes mitigate loss of orthogonality on a near-dependent row.
    for _ in 0..2 {
        for v in basis {
            let coeff = dot(row, v);
            for (r, val) in row.iter_mut().zip(v) {
                *r -= coeff * val;
            }
        }
    }
}

/// Rank-revealing orthogonal basis of the actual Jacobian row space,
/// independent of the damping used to take a step.
fn basis(samples: &[Sample], threshold: f64, diagnose: bool) -> Vec<Vec<f64>> {
    let mut rows: Vec<_> = samples
        .iter()
        .map(|s| {
            if diagnose && s.rank_scale != 1.0 {
                s.gradient.iter().map(|x| x * s.rank_scale).collect()
            } else {
                s.gradient.clone()
            }
        })
        .collect();
    let mut basis = Vec::new();
    while let Some((i, len)) = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (i, norm(r)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
    {
        if len <= threshold {
            break;
        }
        let mut direction = rows.swap_remove(i);
        orthogonalize(&mut direction, &basis);
        let len = norm(&direction);
        if len <= threshold {
            continue;
        }
        for v in &mut direction {
            *v /= len;
        }
        for row in &mut rows {
            orthogonalize(row, std::slice::from_ref(&direction));
        }
        basis.push(direction);
    }
    basis
}

/// Solve the damped least-squares step in the row space, not in the full
/// sketch space. This leaves untouched (e.g. whole-body translation) modes
/// out of the step. Insert the rows into a QR seeded with sqrt(damping)*I.
fn damped_step(samples: &[Sample], basis: &[Vec<f64>], damping: f64) -> Vec<f64> {
    let n = basis.len();
    let mut upper = vec![vec![0.0; n]; n];
    for (i, row) in upper.iter_mut().enumerate() {
        row[i] = damping.sqrt();
    }
    let mut rhs = vec![0.0; n];
    for sample in samples {
        let mut added: Vec<_> = basis.iter().map(|v| dot(&sample.gradient, v)).collect();
        let mut b = -sample.residual;
        for i in 0..n {
            let [a, z] = [upper[i][i], added[i]];
            if z == 0.0 {
                continue;
            }
            let scale = a.hypot(z);
            let (cos, sin) = (a / scale, z / scale);
            for (u, d) in upper[i][i..].iter_mut().zip(&mut added[i..]) {
                (*u, *d) = (cos * *u + sin * *d, -sin * *u + cos * *d);
            }
            (rhs[i], b) = (cos * rhs[i] + sin * b, -sin * rhs[i] + cos * b);
        }
    }
    for i in (0..n).rev() {
        rhs[i] = (rhs[i] - dot(&upper[i][i + 1..], &rhs[i + 1..])) / upper[i][i];
    }
    let mut step = vec![0.0; basis[0].len()];
    for (row, r) in basis.iter().zip(rhs) {
        for (d, v) in step.iter_mut().zip(row) {
            *d += v * r;
        }
    }
    step
}

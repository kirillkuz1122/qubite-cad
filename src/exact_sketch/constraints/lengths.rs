//! Bounded solve for true lengths in the affine chart left by exact X/Y
//! constraints. Only one variable per free (axis, component) is moved.
//! The no-length path never enters this solver.

use std::collections::BTreeMap;

use super::super::MIN_LENGTH;
use super::{ConstraintError, CurveId, EqualityClasses, MAX_COORD_MM, valid_coord};

/// Additional bounds only for the nonlinear path, not for existing sketches.
pub(in crate::exact_sketch) const MAX_LENGTHS: usize = 24;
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

#[derive(Debug, Clone, Copy)]
pub(in crate::exact_sketch) struct Equation {
    pub line: CurveId,
    pub pair: [usize; 2],
    pub mm: f64,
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
    fn new(axis: usize, component: usize) -> Self {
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
    if equations.len() > MAX_LENGTHS {
        return Err(ConstraintError::LengthLimit);
    }
    let mut by_variable = BTreeMap::new();
    let support = |eq: Equation| {
        let [a, b] = eq.pair.map(|i| groups[i]);
        (0..2).flat_map(move |axis| terms(axis, a[axis], b[axis], 1.0).map(|(v, _)| v))
    };
    let mut components = EqualityClasses::new(positions.len() * 2);
    let mut supports = Vec::with_capacity(equations.len());
    for &eq in equations {
        if !valid_mm(eq.mm) || eq.pair[0] == eq.pair[1] {
            return Err(invalid_line(eq.line));
        }
        let [a, b] = eq.pair.map(|i| positions[i]);
        let lower_bound = (0..2)
            .map(|axis| {
                let [first, last] = eq.pair.map(|i| groups[i][axis]);
                if first == last {
                    b[axis] - a[axis]
                } else {
                    0.0
                }
            })
            .fold(0.0_f64, f64::hypot);
        let support: Vec<_> = support(eq).collect();
        if lower_bound > eq.mm + tolerance([a, b], eq.mm) {
            return Err(ConstraintError::ImpossibleLength {
                line: eq.line,
                mm: eq.mm,
                lower_bound,
            });
        }
        if support.is_empty() {
            return if matches([a, b], eq.mm) {
                Err(ConstraintError::DependentLength { line: eq.line })
            } else {
                Err(ConstraintError::FixedLengthConflict {
                    line: eq.line,
                    mm: eq.mm,
                    actual_mm: lower_bound,
                })
            };
        }
        if lower_bound > 0.0 && (eq.mm - lower_bound).abs() <= tolerance([a, b], eq.mm) {
            // The remaining projection must go exactly to zero, at the
            // extremum where the length derivative in that direction is 0.
            // Do not announce a lock on a numerically near-zero solution.
            return Err(ConstraintError::SingularLength);
        }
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
            return Err(ConstraintError::LengthLimit);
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
        let mut rows: Vec<_> = equations
            .into_iter()
            .map(|eq| Row {
                line: eq.line,
                points: eq.pair.map(point),
                mm: eq.mm,
            })
            .collect();
        rows.sort_unstable_by_key(|row| row.line);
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
        if !matches(eq.pair.map(|i| positions[i]), eq.mm) {
            return Err(ConstraintError::LengthDidNotConverge { line: eq.line });
        }
    }
    Ok(mobility)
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

struct Row {
    line: CurveId,
    points: [[Coordinate; 2]; 2],
    mm: f64,
}

impl Row {
    fn sample(&self, x: &[f64]) -> Result<Sample, ConstraintError> {
        let points = self.points.map(|p| p.map(|c| c.at(x)));
        if !points.into_iter().flatten().all(valid_coord) {
            return Err(ConstraintError::LengthDidNotConverge { line: self.line });
        }
        let [dx, dy] = std::array::from_fn(|i| points[1][i] - points[0][i]);
        let len = dx.hypot(dy);
        if len <= MIN_LENGTH {
            return Err(ConstraintError::SingularLength);
        }
        let mut gradient = vec![0.0; x.len()];
        for (axis, value) in [dx, dy].into_iter().enumerate() {
            for (point, sign) in [(0, -1.0), (1, 1.0)] {
                if let Some((g, w)) = self.points[point][axis].delta {
                    gradient[g] += sign * value / len * w;
                }
            }
        }
        let tolerance = tolerance(points, self.mm);
        Ok(Sample {
            residual: len - self.mm,
            tolerance,
            // A squared-distance extremum can appear satisfied to within
            // tolerance while still losing rank at the exact root. Keep a
            // conservative angular margin at the resolution of a length.
            rank_margin: 8.0 * (tolerance / self.mm).sqrt(),
            gradient,
        })
    }
}

struct Sample {
    residual: f64,
    tolerance: f64,
    rank_margin: f64,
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
        return Err(ConstraintError::LengthDidNotConverge { line: row.line });
    }
    let margin = samples
        .iter()
        .map(|s| s.rank_margin)
        .fold(RANK_TOL, f64::max);
    let basis = basis(samples, margin);
    if basis.len() != rows.len() {
        return Err(ConstraintError::SingularLength);
    }
    Ok((x, basis))
}

fn solve(rows: &[Row], variables: usize) -> Result<Analysis, ConstraintError> {
    let mut x = vec![0.0; variables];
    let mut samples = sample(rows, &x)?;
    let mut damping = 1e-5_f64;
    'step: for _ in 0..MAX_STEPS {
        if converged(&samples) {
            return analyze_samples(rows, x, &samples);
        }
        let cost_now = cost(&samples);
        let basis = basis(&samples, RANK_TOL);
        if basis.is_empty() {
            return Err(ConstraintError::SingularLength);
        }
        for _ in 0..MAX_DAMPING_TRIALS {
            let delta = damped_step(&samples, &basis, damping);
            let next: Vec<_> = x.iter().zip(delta).map(|(p, d)| p + d).collect();
            if let Ok(next_samples) = sample(rows, &next)
                && cost(&next_samples) < cost_now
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
fn basis(samples: &[Sample], threshold: f64) -> Vec<Vec<f64>> {
    let mut rows: Vec<_> = samples.iter().map(|s| s.gradient.clone()).collect();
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

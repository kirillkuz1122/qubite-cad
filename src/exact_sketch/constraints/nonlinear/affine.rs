//! Response to a pointer only when the nominally nonlinear rows have been
//! proved affine on this branch (e.g. equal H/V lengths). Do this once at
//! pointer press. A local tangent is not a drag model for a general arc or
//! an inclined equal-length segment!

use super::{Mobility, Variable, orthogonalize};
use std::collections::BTreeMap;

impl Mobility {
    /// Return a 2-column displacement map for every affected free component.
    /// In weighted solver coordinates, P = I - Q Qᵀ removes the row space.
    /// V = W P W Eᵀ maps the two handle axes E to feasible motions. Normalize
    /// by (E V)⁺ so a free handle follows the cursor; if it can only follow a
    /// line, use the nearest point on that line, not an arbitrary choice of axis.
    pub(in crate::exact_sketch::constraints) fn affine_response(
        &self,
        groups: [Option<usize>; 2],
    ) -> BTreeMap<Variable, [f64; 2]> {
        let handles: [Option<Variable>; 2] =
            std::array::from_fn(|a| groups[a].map(|id| Variable::new(a, id)));
        let mut result = BTreeMap::<Variable, [f64; 2]>::new();
        for (axis, handle) in handles.into_iter().enumerate() {
            let Some(handle) = handle else { continue };
            let Some((block, j)) = self.blocks.iter().find_map(|b| {
                b.variables
                    .iter()
                    .position(|&k| k == handle)
                    .map(|j| (b, j))
            }) else {
                result.entry(handle).or_default()[axis] = 1.;
                continue;
            };
            if block.variables.len() == block.basis.len() {
                continue;
            }
            let mut column = vec![0.; block.variables.len()];
            column[j] = block.weights[j];
            orthogonalize(&mut column, &block.basis);
            for ((&var, &w), v) in block.variables.iter().zip(&block.weights).zip(column) {
                result.entry(var).or_default()[axis] = v * w;
            }
        }
        let [[a, b], [c, d]] = handles.map(|h| {
            h.and_then(|key| result.get(&key).copied())
                .unwrap_or_default()
        });
        let b = (b + c) / 2.;
        let trace = a + d;
        if trace < 1e-24 {
            return BTreeMap::new();
        }
        let det = a * d - b * b;
        let (m, n, p) = if det > 1e-12 * trace * trace {
            (d / det, -b / det, a / det)
        } else {
            // The pseudoinverse of a rank-one PSD matrix is G / trace(G)^2.
            (a / trace / trace, b / trace / trace, d / trace / trace)
        };
        for response in result.values_mut() {
            let [x, y] = *response;
            *response =
                [m * x + n * y, n * x + p * y].map(|v| if v.abs() < 1e-13 { 0. } else { v });
        }
        result
    }
}

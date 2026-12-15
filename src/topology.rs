//! Runtime selection guards for a single evaluated B-rep.
//!
//! Use these handles for a pick or edit preview, not for serializing a parametric
//! feature. A new evaluation has a new selection scope, even if OCCT happens to
//! reuse its internal shape IDs or returns geometrically identical output.

use std::{error::Error, fmt, sync::Arc};

use cadrum::{Edge, Face, Solid};
/// Located occurrence prototype for one restricted rectangular extrusion.
pub mod located_prism;

/// One evaluated body and the scope in which its face and edge picks are valid.
///
/// Keep this object for redraws of the same evaluation. Use [Self::replace] when
/// installing a new evaluation, including cache hits or transformed instances.
pub struct TopologySnapshot {
    solid: Solid,
    scope: Arc<()>,
}

/// An opaque runtime handle to a face in one [TopologySnapshot].
#[derive(Clone)]
pub struct FacePick {
    scope: Arc<()>,
    slot: usize,
}

/// An opaque runtime handle to an edge in one [TopologySnapshot].
#[derive(Clone)]
pub struct EdgePick {
    scope: Arc<()>,
    slot: usize,
}

/// A topology pick cannot be used with this evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StalePick;

impl fmt::Display for StalePick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("selection belongs to a different geometry evaluation; pick again")
    }
}

impl Error for StalePick {}

impl TopologySnapshot {
    /// Start a fresh selection scope for this body.
    pub fn new(solid: Solid) -> Self {
        Self {
            solid,
            scope: Arc::new(()),
        }
    }

    /// Access the same evaluated body (e.g. to preview an operation).
    pub fn solid(&self) -> &Solid {
        &self.solid
    }

    /// Install a new evaluation and invalidate all picks from the previous one.
    ///
    /// Call only after a new evaluation succeeds. Keeping the last successful
    /// snapshot on a failed edit also keeps its selections valid.
    pub fn replace(&mut self, solid: Solid) {
        *self = Self::new(solid);
    }

    /// Iterate faces with their pick handles in this scope.
    pub fn faces(&self) -> impl Iterator<Item = (FacePick, &Face)> + '_ {
        self.solid.iter_face().enumerate().map(|(slot, face)| {
            (
                FacePick {
                    slot,
                    scope: Arc::clone(&self.scope),
                },
                face,
            )
        })
    }

    /// Iterate edges with their pick handles in this scope.
    pub fn edges(&self) -> impl Iterator<Item = (EdgePick, &Edge)> + '_ {
        self.solid.iter_edge().enumerate().map(|(slot, edge)| {
            (
                EdgePick {
                    slot,
                    scope: Arc::clone(&self.scope),
                },
                edge,
            )
        })
    }

    /// Resolve a current face handle, or reject it without looking for a near match.
    pub fn resolve_face(&self, pick: &FacePick) -> Result<&Face, StalePick> {
        if !Arc::ptr_eq(&self.scope, &pick.scope) {
            return Err(StalePick);
        }
        self.solid.iter_face().nth(pick.slot).ok_or(StalePick)
    }

    /// Resolve a current edge handle, or reject it without looking for a near match.
    pub fn resolve_edge(&self, pick: &EdgePick) -> Result<&Edge, StalePick> {
        if !Arc::ptr_eq(&self.scope, &pick.scope) {
            return Err(StalePick);
        }
        self.solid.iter_edge().nth(pick.slot).ok_or(StalePick)
    }
}

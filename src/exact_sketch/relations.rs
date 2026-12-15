//! Saved, declarative positional relations on stable SketchV1 IDs.
//! Reading/evaluating verifies coordinates; it never projects or moves them.

use serde::{Deserialize, Deserializer, Serialize};

use super::{
    Curve, CurveId, ExactSketch, MAX_CURVES, MAX_HOLES, MAX_POINTS, PointId, bad,
    constraints::{Constraint, MAX_CONSTRAINTS},
    valid_coord,
};
use crate::error::CadError;
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelationId(pub u32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationSet {
    #[serde(deserialize_with = "supported_version")]
    pub version: u32,
    /// Next unused ID, retained even if the collection becomes empty.
    pub next_relation_id: u32,
    pub items: Vec<Relation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Relation {
    Fixed {
        id: RelationId,
        point: PointId,
        xy: [f64; 2],
    },
    Horizontal {
        id: RelationId,
        line: CurveId,
    },
    Vertical {
        id: RelationId,
        line: CurveId,
    },
}

impl Relation {
    pub fn id(self) -> RelationId {
        match self {
            Self::Fixed { id, .. } | Self::Horizontal { id, .. } | Self::Vertical { id, .. } => id,
        }
    }

    /// Convert a saved relation to a draft solver equation. This is not
    /// called implicitly by the document reader or evaluator.
    pub fn equation(self) -> Constraint {
        match self {
            Self::Fixed { point, xy, .. } => Constraint::Fixed { point, xy },
            Self::Horizontal { line, .. } => Constraint::Horizontal { line },
            Self::Vertical { line, .. } => Constraint::Vertical { line },
        }
    }
}

fn supported_version<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let version = u32::deserialize(deserializer)?;
    if version != VERSION {
        return Err(serde::de::Error::custom(format!(
            "unsupported SketchV1 relation version {version}; expected {VERSION}"
        )));
    }
    Ok(version)
}

pub(super) fn deserialize_present<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RelationSet>, D::Error> {
    // Missing property uses the field default. An explicit null is not a
    // serialized relation set and must not disappear on the next save.
    RelationSet::deserialize(deserializer).map(Some)
}

impl ExactSketch {
    // Existing H/V relations bind a line and its endpoint identities, not
    // whichever geometry a generic replacement puts under that curve ID.
    pub(crate) fn preserve_bound_line_endpoints(&self, replacement: &Self) -> Result<(), CadError> {
        let Some(relations) = &self.relations else {
            return Ok(());
        };
        let endpoints = |sketch: &Self| {
            std::iter::once(&sketch.outer)
                .chain(&sketch.holes)
                .flat_map(|loop_| &loop_.curves)
                .filter_map(|curve| match *curve {
                    Curve::Line { id, start, end } => Some((id, [start.min(end), start.max(end)])),
                    _ => None,
                })
                .collect::<BTreeMap<_, _>>()
        };
        let old = endpoints(self);
        let new = endpoints(replacement);
        for &relation in &relations.items {
            let line = match relation.equation() {
                Constraint::Horizontal { line } | Constraint::Vertical { line } => line,
                Constraint::Fixed { .. } => continue,
            };
            let existing = old.get(&line);
            if existing.is_none() || existing != new.get(&line) {
                return Err(bad(format!(
                    "saved relation #{}: bound line #{} endpoints cannot be replaced by a feature edit",
                    relation.id().0,
                    line.0
                )));
            }
        }
        Ok(())
    }

    /// Verify the saved equalities against the already-resolved coordinates.
    /// No solver or OCCT is used, including for suppressed features.
    pub fn validate_relations(&self) -> Result<(), CadError> {
        let Some(relations) = &self.relations else {
            return Ok(());
        };
        if relations.version != VERSION {
            return Err(bad(format!(
                "unsupported relation version {}; expected {VERSION}",
                relations.version
            )));
        }
        if relations.items.len() > MAX_CONSTRAINTS
            || self.points.len() > MAX_POINTS
            || self.holes.len() > MAX_HOLES
        {
            return Err(bad(
                "saved relations or profile exceed the supported limits",
            ));
        }
        if relations.next_relation_id == 0 {
            return Err(bad("next_relation_id must be positive"));
        }
        let mut points = BTreeMap::new();
        for anchor in &self.points {
            if anchor.id.0 == 0
                || !anchor.xy.into_iter().all(valid_coord)
                || points.insert(anchor.id, anchor.xy).is_some()
            {
                return Err(bad(
                    "saved relations require unique, valid point IDs/coordinates",
                ));
            }
        }
        let mut curves = BTreeMap::new();
        for &curve in std::iter::once(&self.outer)
            .chain(&self.holes)
            .flat_map(|contour| &contour.curves)
        {
            if curve.id().0 == 0 || curves.insert(curve.id(), curve).is_some() {
                return Err(bad("saved relations require unique, valid curve IDs"));
            }
            if curves.len() > MAX_CURVES {
                return Err(bad("profile exceeds the supported curve limit"));
            }
        }
        let mut ids = BTreeSet::new();
        for &relation in &relations.items {
            let id = relation.id();
            let issue = |message: String| bad(format!("saved relation #{}: {message}", id.0));
            if id.0 == 0 || id.0 >= relations.next_relation_id || !ids.insert(id) {
                return Err(issue(
                    "ID is zero, duplicate, or not below next_relation_id".into(),
                ));
            }
            let xy = |point: PointId| {
                points
                    .get(&point)
                    .copied()
                    .ok_or_else(|| issue(format!("point #{} does not exist", point.0)))
            };
            match relation.equation() {
                Constraint::Fixed {
                    point,
                    xy: expected,
                } => {
                    let actual = xy(point)?;
                    if !expected.into_iter().all(valid_coord) {
                        return Err(issue(
                            "fixed target is not a valid literal coordinate".into(),
                        ));
                    }
                    if actual != expected {
                        return Err(issue(format!(
                            "fixed point #{} requires {:?} mm; found {:?} mm",
                            point.0, expected, actual
                        )));
                    }
                }
                equation @ (Constraint::Horizontal { line } | Constraint::Vertical { line }) => {
                    let Some(Curve::Line { start, end, .. }) = curves.get(&line) else {
                        return Err(issue(format!("curve #{} is not a straight line", line.0)));
                    };
                    let start = xy(*start)?;
                    let end = xy(*end)?;
                    let (axis, name) = if matches!(equation, Constraint::Horizontal { .. }) {
                        (1, "horizontal")
                    } else {
                        (0, "vertical")
                    };
                    if start[axis] != end[axis] {
                        return Err(issue(format!(
                            "line #{} is not {name}: {} mm != {} mm",
                            line.0, start[axis], end[axis]
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

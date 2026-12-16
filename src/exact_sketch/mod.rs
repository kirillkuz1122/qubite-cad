//! Persistent analytic planar profiles for extrusion.
//!
//! The sketch stores dimensional anchors and explicit outer/inner loops,
//! not sampled polylines. This is not a general constraint solver; named
//! expressions are resolved by Part before this module validates the wire.

mod angles;
mod arcs;
pub mod constraints;
mod geometry;
pub mod relations;
mod slots;
mod tangent;

use std::collections::{BTreeMap, BTreeSet};

use cadrum::{DVec2, DVec3, Edge};
use serde::{Deserialize, Serialize};

use crate::error::CadError;

pub use self::angles::{MAX_ANGLE_DEGREES, MIN_ANGLE_DEGREES, StraightCorner};
pub use self::arcs::ArcSide;
use self::geometry::{intersections, point_inside};
#[cfg(feature = "gui")]
pub(crate) use self::slots::slot_outline;
pub use self::slots::{MIN_SLOT_MM, SlotAngleEdit, SlotDimension, SlotOrientation, StraightSlot};
pub use self::tangent::LineArcJoin;

pub const MAX_POINTS: usize = 512;
pub const MAX_CURVES: usize = 256;
pub const MAX_HOLES: usize = 63;
pub const MAX_COORD_MM: f64 = 1.0e6;
/// Minimum separation used for topology, in mm.
pub const JOIN_TOL_MM: f64 = 1.0e-6;
const EPS: f64 = JOIN_TOL_MM;
const MIN_LENGTH: f64 = 10.0 * EPS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PointId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CurveId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LoopId(pub u32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExactSketch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane: Option<SketchPlane>,
    pub points: Vec<Anchor>,
    pub outer: Contour,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holes: Vec<Contour>,
    #[serde(
        default,
        deserialize_with = "relations::deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub relations: Option<relations::RelationSet>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SketchPlane {
    pub origin: [f64; 3],
    pub normal: [f64; 3],
    pub x_axis: [f64; 3],
}

impl SketchPlane {
    pub fn validate(self) -> Result<(), CadError> {
        let n = DVec3::from_array(self.normal);
        let x = DVec3::from_array(self.x_axis);
        if !self.origin.iter().all(|v| valid_coord(*v))
            || !n.is_finite()
            || !x.is_finite()
            || (n.length_squared() - 1.0).abs() > 1e-8
            || (x.length_squared() - 1.0).abs() > 1e-8
            || n.dot(x).abs() > 1e-8
        {
            return Err(bad(
                "plane: origin must be finite mm, normal and x_axis must be orthonormal",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub id: PointId,
    pub xy: [f64; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contour {
    pub id: LoopId,
    pub curves: Vec<Curve>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Curve {
    Line {
        id: CurveId,
        start: PointId,
        end: PointId,
    },
    Arc {
        id: CurveId,
        start: PointId,
        through: PointId,
        end: PointId,
    },
    Circle {
        id: CurveId,
        center: PointId,
        radius: f64,
    },
}

impl Curve {
    pub fn id(self) -> CurveId {
        match self {
            Self::Line { id, .. } | Self::Arc { id, .. } | Self::Circle { id, .. } => id,
        }
    }

    fn endpoints(self) -> Option<(PointId, PointId)> {
        match self {
            Self::Line { start, end, .. } | Self::Arc { start, end, .. } => Some((start, end)),
            Self::Circle { .. } => None,
        }
    }
}

/// Geometry in sketch-local XY coordinates. Arc sweep is signed in radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExactCurve {
    Line {
        start: DVec2,
        end: DVec2,
    },
    Arc {
        start: DVec2,
        through: DVec2,
        end: DVec2,
        center: DVec2,
        radius: f64,
        sweep_rad: f64,
    },
    Circle {
        center: DVec2,
        radius: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IdentifiedCurve {
    pub id: CurveId,
    pub geometry: ExactCurve,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedContour {
    pub id: LoopId,
    pub curves: Vec<IdentifiedCurve>,
    pub signed_area_mm2: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSketch {
    pub plane: Option<SketchPlane>,
    pub outer: ResolvedContour,
    pub holes: Vec<ResolvedContour>,
    pub area_mm2: f64,
}

impl ExactSketch {
    /// Resolve anchor references, exact arcs and topology. No OCCT call is
    /// made; this also works as the editor's early feedback.
    pub fn resolve(&self) -> Result<ResolvedSketch, CadError> {
        self.validate_relations()?;
        if let Some(plane) = self.plane {
            plane.validate()?;
        }
        if self.points.len() > MAX_POINTS
            || self.holes.len() > MAX_HOLES
            || self.outer.curves.len() + self.holes.iter().map(|h| h.curves.len()).sum::<usize>()
                > MAX_CURVES
        {
            return Err(bad(format!(
                "limits: {MAX_POINTS} points, {MAX_CURVES} curves, {MAX_HOLES} holes"
            )));
        }
        let mut points = BTreeMap::new();
        for anchor in &self.points {
            if anchor.id.0 == 0
                || !anchor.xy.iter().all(|v| valid_coord(*v))
                || points
                    .insert(anchor.id, DVec2::from_array(anchor.xy))
                    .is_some()
            {
                return Err(bad(format!(
                    "points: invalid or duplicate ID {} or coordinate",
                    anchor.id.0
                )));
            }
        }
        let mut loop_ids = BTreeSet::new();
        let mut curve_ids = BTreeSet::new();
        let mut resolve = |contour: &Contour| {
            if contour.id.0 == 0 || !loop_ids.insert(contour.id) {
                return Err(bad(format!(
                    "invalid or duplicate contour ID {}",
                    contour.id.0
                )));
            }
            resolve_contour(contour, &points, &mut curve_ids)
        };
        let outer = resolve(&self.outer)?;
        let mut holes: Vec<ResolvedContour> = Vec::with_capacity(self.holes.len());
        let mut area_mm2 = outer.signed_area_mm2.abs();
        for contour in &self.holes {
            let hole = resolve(contour)?;
            reject_contact(&outer, &hole)?;
            if !point_inside(hole.curves[0].geometry.on_edge(), &outer)? {
                return Err(bad(format!(
                    "hole #{} must be strictly inside outer #{}",
                    hole.id.0, outer.id.0
                )));
            }
            for prior in &holes {
                reject_contact(prior, &hole)?;
                if point_inside(hole.curves[0].geometry.on_edge(), prior)?
                    || point_inside(prior.curves[0].geometry.on_edge(), &hole)?
                {
                    return Err(bad(format!(
                        "holes #{} and #{} cannot be nested",
                        prior.id.0, hole.id.0
                    )));
                }
            }
            area_mm2 -= hole.signed_area_mm2.abs();
            holes.push(hole);
        }
        if !area_mm2.is_finite() || area_mm2 <= MIN_LENGTH * MIN_LENGTH {
            return Err(bad("profile has no usable enclosed area"));
        }
        Ok(ResolvedSketch {
            plane: self.plane,
            outer,
            holes,
            area_mm2,
        })
    }
}

impl ResolvedSketch {
    pub(crate) fn exact_edges(&self) -> Result<Vec<Edge>, CadError> {
        let point = |p: DVec2| DVec3::new(p.x, p.y, 0.0);
        std::iter::once(&self.outer)
            .chain(&self.holes)
            .flat_map(|loop_| &loop_.curves)
            .map(|curve| {
                let edge = match curve.geometry {
                    ExactCurve::Line { start, end } => Edge::line(point(start), point(end)),
                    ExactCurve::Arc {
                        start,
                        through,
                        end,
                        ..
                    } => Edge::arc_3pts(point(start), point(through), point(end)),
                    ExactCurve::Circle { center, radius } => {
                        Edge::circle(radius, DVec3::Z).map(|edge| edge.translate(point(center)))
                    }
                };
                edge.map_err(|e| {
                    bad(format!(
                        "curve #{}: kernel rejected exact edge: {e}",
                        curve.id.0
                    ))
                })
            })
            .collect()
    }
}

fn resolve_contour(
    contour: &Contour,
    points: &BTreeMap<PointId, DVec2>,
    ids: &mut BTreeSet<CurveId>,
) -> Result<ResolvedContour, CadError> {
    let count = contour.curves.len();
    if count == 0 {
        return Err(bad(format!("contour #{} is empty", contour.id.0)));
    }
    let one_circle = matches!(contour.curves.as_slice(), [Curve::Circle { .. }]);
    if !one_circle {
        for (i, curve) in contour.curves.iter().enumerate() {
            if !matches!(
                (curve.endpoints(), contour.curves[(i + 1) % count].endpoints()),
                (Some((_, end)), Some((next, _))) if end == next
            ) {
                return Err(bad(format!(
                    "contour #{} is disconnected after curve #{} (loops must share anchor IDs; a circle is a loop by itself)",
                    contour.id.0,
                    curve.id().0
                )));
            }
        }
    }
    let mut resolved = Vec::with_capacity(count);
    let point = |id: PointId| {
        points
            .get(&id)
            .copied()
            .ok_or_else(|| bad(format!("unknown anchor #{}", id.0)))
    };
    for &curve in &contour.curves {
        let id = curve.id();
        if id.0 == 0 || !ids.insert(id) {
            return Err(bad(format!("invalid or duplicate curve ID {}", id.0)));
        }
        let geometry = match curve {
            Curve::Line { start, end, .. } => {
                let (start, end) = (point(start)?, point(end)?);
                if start.distance(end) <= MIN_LENGTH {
                    return Err(bad(format!("curve #{}: degenerate line", id.0)));
                }
                ExactCurve::Line { start, end }
            }
            Curve::Arc {
                start,
                through,
                end,
                ..
            } => geometry::make_arc(point(start)?, point(through)?, point(end)?).ok_or_else(
                || {
                    bad(format!(
                        "curve #{}: degenerate, collinear or out-of-range arc",
                        id.0
                    ))
                },
            )?,
            Curve::Circle { center, radius, .. } => {
                if !valid_radius(radius) {
                    return Err(bad(format!("curve #{}: invalid circle radius", id.0)));
                }
                ExactCurve::Circle {
                    center: point(center)?,
                    radius,
                }
            }
        };
        resolved.push(IdentifiedCurve { id, geometry });
    }
    for i in 0..count {
        for j in i + 1..count {
            let a = resolved[i].geometry;
            let b = resolved[j].geometry;
            let hit = intersections(a, b);
            let adjacent = j == i + 1;
            let wraps = i == 0 && j == count - 1;
            if hit.overlap
                || hit.points.iter().any(|&p| {
                    !(adjacent && a.end().distance(p) <= EPS
                        || wraps && a.on_edge().distance(p) <= EPS)
                })
            {
                return Err(bad(format!(
                    "contour #{} crosses or overlaps itself at curves #{} and #{}",
                    contour.id.0, resolved[i].id.0, resolved[j].id.0
                )));
            }
        }
    }
    let origin = resolved[0].geometry.on_edge();
    let signed_area_mm2 = resolved
        .iter()
        .map(|c| c.geometry.area_contribution(origin))
        .sum::<f64>();
    if !signed_area_mm2.is_finite() || signed_area_mm2.abs() <= MIN_LENGTH * MIN_LENGTH {
        return Err(bad(format!(
            "contour #{} has zero enclosed area",
            contour.id.0
        )));
    }
    Ok(ResolvedContour {
        id: contour.id,
        curves: resolved,
        signed_area_mm2,
    })
}

fn reject_contact(a: &ResolvedContour, b: &ResolvedContour) -> Result<(), CadError> {
    for ca in &a.curves {
        for cb in &b.curves {
            let hit = intersections(ca.geometry, cb.geometry);
            if hit.overlap || !hit.points.is_empty() {
                return Err(bad(format!(
                    "contours #{} and #{} touch or cross (curves #{} and #{})",
                    a.id.0, b.id.0, ca.id.0, cb.id.0
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn bad(message: impl std::fmt::Display) -> CadError {
    CadError::InvalidParameter(format!("profile.sketch_v1: {message}"))
}

fn valid_coord(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_COORD_MM
}

fn valid_radius(r: f64) -> bool {
    r.is_finite() && (MIN_LENGTH..=MAX_COORD_MM).contains(&r)
}

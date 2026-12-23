//! Geometry-verified roles for one straight rectangular XY extrusion.
//! Surface handles are ephemeral. Only the six named design roles of this
//! constrained source feature can be persisted, not generic CAD topology.

use std::collections::{BTreeMap, BTreeSet};

use cadrum::{DVec3, Edge, Solid, SurfaceKind, Tessellation};

use super::{EdgePick, FacePick, TopologySnapshot};
use crate::{
    error::CadError,
    exact_sketch::{Curve, SketchPlane},
    part::{Feature, FeatureKind, Mode, Part, Profile},
};
use serde::{Deserialize, Serialize};

const TOL_MM: f64 = 5e-7;
const MIN_SPAN_MM: f64 = 1e-4;
const MAX_COORD_MM: f64 = 1e6;

#[derive(Debug, thiserror::Error)]
pub enum LocatedPrismError {
    #[error("located provenance supports only one bounded XY rectangular SketchV1 extrusion")]
    Unsupported,
    #[error("could not evaluate rectangular extrusion: {0}")]
    Evaluate(#[source] CadError),
    #[error("could not verify rectangular extrusion topology or tessellation")]
    Unverifiable,
}

type Result<T> = std::result::Result<T, LocatedPrismError>;

/// The six geometric roles of a verified principal-axis rectangular extrusion.
/// The order in ALL must match the roles of FACE_CORNERS, not OCCT face order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PrismSide {
    XMin,
    XMax,
    YMin,
    YMax,
    ZMin,
    ZMax,
}

impl PrismSide {
    pub const ALL: [Self; 6] = [
        Self::XMin,
        Self::XMax,
        Self::YMin,
        Self::YMax,
        Self::ZMin,
        Self::ZMax,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::XMin => "−X",
            Self::XMax => "+X",
            Self::YMin => "−Y",
            Self::YMax => "+Y",
            Self::ZMin => "−Z",
            Self::ZMax => "+Z",
        }
    }
    fn axes(self) -> (DVec3, DVec3) {
        match self {
            Self::XMin => (DVec3::NEG_X, DVec3::NEG_Y),
            Self::XMax => (DVec3::X, DVec3::Y),
            Self::YMin => (DVec3::NEG_Y, DVec3::X),
            Self::YMax => (DVec3::Y, DVec3::NEG_X),
            Self::ZMin => (DVec3::NEG_Z, DVec3::X),
            Self::ZMax => (DVec3::Z, DVec3::X),
        }
    }
}

/// A design reference, never a face ordinal or an OCCT pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaceSupport {
    pub source_feature_id: u32,
    pub side: PrismSide,
}

/// Read-only authoring discovery. Only `support` is used as persisted input;
/// the other fields describe the exact current evaluation.
#[derive(Clone, Debug, Serialize)]
pub struct SketchSupportDescriptor {
    pub support: FaceSupport,
    pub frame: SketchPlane,
    pub outline_uv_mm: [[f64; 2]; 4],
}

/// Geometry and scoped handles from one verified, evaluated rectangular extrusion.
pub struct LocatedPrism {
    snapshot: TopologySnapshot,
    bounds: Bounds,
    edges: BTreeMap<[u8; 2], EdgePick>,
    faces: [FacePick; 6],
}

/// The current snapshot's tessellation and its scoped face handle per triangle.
/// XYZ values retain f64 world coordinates. No kernel pointer tags are exposed.
pub struct LocatedPrismMesh {
    vertices: Vec<DVec3>,
    indices: Vec<usize>,
    faces: Vec<FacePick>,
}

impl LocatedPrismMesh {
    /// Iterate real, verified triangles paired with their source handles.
    /// The pair cannot be reordered independently by the caller.
    pub fn triangles(&self) -> impl Iterator<Item = ([DVec3; 3], &FacePick)> + '_ {
        self.indices
            .as_chunks::<3>()
            .0
            .iter()
            .zip(&self.faces)
            .map(|(triangle, face)| (triangle.map(|i| self.vertices[i]), face))
    }
}

impl LocatedPrism {
    /// Evaluate a single axis-aligned rectangular SketchV1 extrusion and verify
    /// that all located face and edge occurrences agree with its geometry.
    /// No part data or external assets are modified.
    pub fn from_part(part: &Part) -> Result<Self> {
        let bounds = Bounds::from_part(part)?;
        let solid = part.evaluate().map_err(LocatedPrismError::Evaluate)?;
        Self::verify(bounds, solid)
    }

    /// The caller must pass the successful current evaluation of this Part.
    /// No kernel evaluation or meshing happens here.
    #[cfg(feature = "gui")]
    pub(crate) fn from_evaluated(part: &Part, solid: &Solid) -> Result<Self> {
        Self::verify(Bounds::from_part(part)?, solid.shallow())
    }

    /// Recheck against the accumulated solid *before* a consumer is evaluated.
    /// No meshing, index rebinding or nested timeline evaluation.
    pub(crate) fn from_prefix(features: &[Feature], body: &Solid) -> Result<Self> {
        Self::verify(Bounds::from_features(features)?, body.shallow())
    }

    pub fn source_feature_id(&self) -> u32 {
        self.bounds.source_id
    }

    pub fn supports(&self) -> impl Iterator<Item = SketchSupportDescriptor> + '_ {
        PrismSide::ALL
            .into_iter()
            .map(|side| SketchSupportDescriptor {
                support: FaceSupport {
                    source_feature_id: self.source_feature_id(),
                    side,
                },
                frame: self.frame(side),
                outline_uv_mm: self.outline_uv(side),
            })
    }

    /// Right-handed face frame; UV origin is the corner of minimum local U,V.
    pub fn frame(&self, side: PrismSide) -> SketchPlane {
        let (n, u) = side.axes();
        let v = n.cross(u);
        let mut origin = self.bounds.lo;
        for i in 0..3 {
            if n[i] > 0. || u[i] < 0. || v[i] < 0. {
                origin[i] = self.bounds.hi[i];
            }
        }
        SketchPlane {
            origin: origin.to_array(),
            normal: n.to_array(),
            x_axis: u.to_array(),
        }
    }

    pub fn outline_uv(&self, side: PrismSide) -> [[f64; 2]; 4] {
        let (n, u) = side.axes();
        let span = self.bounds.hi - self.bounds.lo;
        let width = span.dot(u).abs();
        let height = span.dot(n.cross(u)).abs();
        [[0., 0.], [width, 0.], [width, height], [0., height]]
    }

    fn verify(bounds: Bounds, solid: Solid) -> Result<Self> {
        let snapshot = TopologySnapshot::new(solid);
        let mut edges = BTreeMap::new();
        for (pick, edge) in snapshot.edges() {
            let key = bounds
                .edge_key(edge)
                .ok_or(LocatedPrismError::Unverifiable)?;
            if edges.insert(key, pick).is_some() {
                return Err(LocatedPrismError::Unverifiable);
            }
        }
        if edges.len() != 12 {
            return Err(LocatedPrismError::Unverifiable);
        }

        let mut faces: [Option<FacePick>; 6] = std::array::from_fn(|_| None);
        for (pick, face) in snapshot.faces() {
            let mut corners = 0u8;
            let mut boundary = BTreeSet::new();
            for edge in face.iter_edge() {
                let key = bounds
                    .edge_key(edge)
                    .ok_or(LocatedPrismError::Unverifiable)?;
                if !edges.contains_key(&key) || !boundary.insert(key) {
                    return Err(LocatedPrismError::Unverifiable);
                }
                corners |= (1 << key[0]) | (1 << key[1]);
            }
            let side = Bounds::side(corners).ok_or(LocatedPrismError::Unverifiable)?;
            let axis = side / 2;
            let plane = face.surface().filter(|s| s.kind == SurfaceKind::Plane);
            if boundary.len() != 4
                || corners.count_ones() != 4
                || plane.is_none_or(|s| {
                    !s.origin.is_finite()
                        || !s.axis_z.is_finite()
                        || (s.origin[axis] - bounds.at_side(side)).abs() > TOL_MM
                        || s.axis_z[axis].abs() < 1.0 - 1e-10
                })
                || faces[side].replace(pick).is_some()
            {
                return Err(LocatedPrismError::Unverifiable);
            }
        }
        let faces = faces
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .and_then(|f| f.try_into().ok())
            .ok_or(LocatedPrismError::Unverifiable)?;
        Ok(Self {
            snapshot,
            bounds,
            edges,
            faces,
        })
    }

    /// The one evaluation scope to use when resolving the returned handles.
    pub fn snapshot(&self) -> &TopologySnapshot {
        &self.snapshot
    }

    /// Match both endpoints of one verified edge to its located occurrence.
    /// Reversing the endpoints does not change the result. A diagonal, point
    /// on the line interior, non-finite value or uncertain corner is refused.
    pub fn edge_at_endpoints(&self, a: DVec3, b: DVec3) -> Option<EdgePick> {
        let key = self.bounds.edge_ends(a, b)?;
        self.edges.get(&key).cloned()
    }

    /// Produce the real snapshot mesh with a checked located face handle on
    /// every triangle. Reject anything but a two-triangle tiling of each
    /// verified rectangle, including duplicate or ambiguous triangles.
    pub fn mesh_with_faces(&self) -> Result<LocatedPrismMesh> {
        let mesh = Solid::mesh([self.snapshot.solid()], Tessellation::default())
            .map_err(|_| LocatedPrismError::Unverifiable)?;
        let faces = self.bind_triangles(&mesh.vertices, &mesh.indices)?;
        Ok(LocatedPrismMesh {
            vertices: mesh.vertices,
            indices: mesh.indices,
            faces,
        })
    }

    #[cfg(feature = "gui")]
    pub(crate) fn render_face_slots(
        &self,
        vertices: &[DVec3],
        indices: &[u32],
    ) -> Result<Vec<u32>> {
        let indices: &[u32; 36] = indices
            .try_into()
            .map_err(|_| LocatedPrismError::Unverifiable)?;
        self.bind_triangle_slots(vertices, &indices.map(|i| i as usize))
    }

    #[cfg(feature = "gui")]
    pub(crate) fn edge_boundaries(&self) -> impl Iterator<Item = (EdgePick, u64)> + '_ {
        self.edges.iter().map(|(key, edge)| {
            let pair = (1 << key[0]) | (1 << key[1]);
            let adjacent = FACE_CORNERS
                .into_iter()
                .enumerate()
                .filter(|&(_, side)| pair & !side == 0)
                .fold(0, |mask, (slot, _)| mask | (1 << slot));
            (edge.clone(), adjacent)
        })
    }

    #[cfg(feature = "gui")]
    pub(crate) fn into_render_scope(self) -> (TopologySnapshot, Vec<FacePick>) {
        (self.snapshot, self.faces.into())
    }

    fn bind_triangles(&self, vertices: &[DVec3], indices: &[usize]) -> Result<Vec<FacePick>> {
        self.bind_triangle_slots(vertices, indices).map(|slots| {
            slots
                .into_iter()
                .map(|slot| self.faces[slot as usize].clone())
                .collect()
        })
    }

    fn bind_triangle_slots(&self, vertices: &[DVec3], indices: &[usize]) -> Result<Vec<u32>> {
        if indices.len() != 36 || vertices.len() > 24 {
            return Err(LocatedPrismError::Unverifiable);
        }
        let mut first = [None; 6];
        let mut complete = [false; 6];
        let mut faces = Vec::with_capacity(12);
        for triangle in indices.as_chunks::<3>().0 {
            let mut corners = 0u8;
            for &index in triangle {
                let corner = vertices
                    .get(index)
                    .and_then(|vertex| self.bounds.corner(*vertex))
                    .ok_or(LocatedPrismError::Unverifiable)?;
                corners |= 1 << corner;
            }
            let side = Bounds::side(corners)
                .filter(|_| corners.count_ones() == 3)
                .ok_or(LocatedPrismError::Unverifiable)?;
            if complete[side] {
                return Err(LocatedPrismError::Unverifiable);
            }
            if let Some(other) = first[side] {
                if (corners | other) != FACE_CORNERS[side] || !diagonal(corners & other) {
                    return Err(LocatedPrismError::Unverifiable);
                }
                complete[side] = true;
            } else {
                first[side] = Some(corners);
            }
            faces.push(side as u32);
        }
        if !complete.into_iter().all(|side| side) {
            return Err(LocatedPrismError::Unverifiable);
        }
        Ok(faces)
    }
}

// Corner number encodes low/high X, Y, Z as bits 0, 1, 2. Each side
// mask contains four such corners. These are geometric, not OCCT ordinals.
const FACE_CORNERS: [u8; 6] = [0x55, 0xAA, 0x33, 0xCC, 0x0F, 0xF0];

fn diagonal(mut corners: u8) -> bool {
    if corners.count_ones() != 2 {
        return false;
    }
    let a = corners.trailing_zeros();
    corners &= corners - 1;
    (a ^ corners.trailing_zeros()).count_ones() == 2
}

struct Bounds {
    source_id: u32,
    lo: DVec3,
    hi: DVec3,
}

impl Bounds {
    fn from_part(part: &Part) -> Result<Self> {
        Self::from_features(&part.features[..part.built_count()])
    }

    fn from_features(features: &[Feature]) -> Result<Self> {
        let mut active = features.iter().filter(|f| f.enabled);
        let Some(feature) = active.next() else {
            return Err(LocatedPrismError::Unsupported);
        };
        let FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            height,
            symmetric: false,
            on_plane,
            at,
            mode: Mode::Add,
        } = &feature.kind
        else {
            return Err(LocatedPrismError::Unsupported);
        };
        if active.next().is_some()
            || sketch.points.len() != 4
            || sketch.outer.curves.len() != 4
            || !sketch.holes.is_empty()
            || !height.is_finite()
            || *height < MIN_SPAN_MM
        {
            return Err(LocatedPrismError::Unsupported);
        }
        let plane_origin = if let Some(plane) = sketch.plane {
            if on_plane.is_some()
                || plane.normal != [0.0, 0.0, 1.0]
                || plane.x_axis != [1.0, 0.0, 0.0]
            {
                return Err(LocatedPrismError::Unsupported);
            }
            DVec3::from_array(plane.origin)
        } else {
            if on_plane
                .as_deref()
                .is_some_and(|p| !p.trim().eq_ignore_ascii_case("xy"))
            {
                return Err(LocatedPrismError::Unsupported);
            }
            DVec3::ZERO
        };
        let shift = DVec3::from_array(*at) + plane_origin;
        let mut lo = DVec3::splat(f64::INFINITY).with_z(0.0);
        let mut hi = DVec3::splat(f64::NEG_INFINITY).with_z(*height);
        let mut coords = BTreeMap::new();
        for point in &sketch.points {
            let xy = DVec3::new(point.xy[0], point.xy[1], 0.0);
            if !xy.is_finite() || coords.insert(point.id, xy).is_some() {
                return Err(LocatedPrismError::Unsupported);
            }
            lo = lo.min(xy);
            hi = hi.max(xy);
        }

        if (hi - lo).min_element() < MIN_SPAN_MM {
            return Err(LocatedPrismError::Unsupported);
        }
        let mut seen = BTreeSet::new();
        for p in coords.values() {
            if !(p.x == lo.x || p.x == hi.x)
                || !(p.y == lo.y || p.y == hi.y)
                || !seen.insert((p.x == hi.x, p.y == hi.y))
            {
                return Err(LocatedPrismError::Unsupported);
            }
        }
        for curve in &sketch.outer.curves {
            let Curve::Line { start, end, .. } = curve else {
                return Err(LocatedPrismError::Unsupported);
            };
            let (Some(a), Some(b)) = (coords.get(start), coords.get(end)) else {
                return Err(LocatedPrismError::Unsupported);
            };
            if (a.x == b.x) == (a.y == b.y) {
                return Err(LocatedPrismError::Unsupported);
            }
        }

        let lo = lo + shift;
        let hi = hi + shift;
        if !lo.is_finite() || !hi.is_finite() || lo.abs().max(hi.abs()).max_element() > MAX_COORD_MM
        {
            return Err(LocatedPrismError::Unsupported);
        }
        Ok(Self {
            source_id: feature.id,
            lo,
            hi,
        })
    }

    fn corner(&self, point: DVec3) -> Option<u8> {
        if !point.is_finite() {
            return None;
        }
        let mut corner = 0;
        for axis in 0..3 {
            let near_lo = (point[axis] - self.lo[axis]).abs() <= TOL_MM;
            let near_hi = (point[axis] - self.hi[axis]).abs() <= TOL_MM;
            match (near_lo, near_hi) {
                (true, false) => {}
                (false, true) => corner |= 1 << axis,
                _ => return None,
            }
        }
        Some(corner)
    }

    fn side(corners: u8) -> Option<usize> {
        let mut sides = FACE_CORNERS
            .iter()
            .enumerate()
            .filter(|&(_, side)| corners & !side == 0)
            .map(|(i, _)| i);
        let side = sides.next()?;
        sides.next().is_none().then_some(side)
    }

    fn at_side(&self, side: usize) -> f64 {
        if side.is_multiple_of(2) {
            self.lo[side / 2]
        } else {
            self.hi[side / 2]
        }
    }

    fn edge_ends(&self, start: DVec3, end: DVec3) -> Option<[u8; 2]> {
        let (a, b) = (self.corner(start)?, self.corner(end)?);
        ((a ^ b).count_ones() == 1).then_some([a.min(b), a.max(b)])
    }

    fn edge_key(&self, edge: &Edge) -> Option<[u8; 2]> {
        self.edge_ends(edge.start_point(), edge.end_point())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::StalePick;

    const FIXTURE: &str = include_str!("../../tests/fixtures/located-rectangular-extrusion.json");

    #[test]
    fn real_mesh_locates_both_caps_and_top_bottom_edges_despite_colliding_raw_ids() {
        let part = Part::from_json(FIXTURE).unwrap();
        let prism = LocatedPrism::from_part(&part).unwrap();
        let raw = Solid::mesh([prism.snapshot().solid()], Tessellation::default()).unwrap();
        let caps: Vec<_> = raw
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .zip(&raw.face_ids)
            .filter(|(t, _)| {
                t.iter().all(|i| raw.vertices[*i].z == 0.0)
                    || t.iter().all(|i| raw.vertices[*i].z == 2.0)
            })
            .map(|(_, raw_id)| *raw_id)
            .collect();
        assert_eq!(caps.len(), 4);
        assert!(caps.iter().all(|id| *id == caps[0]));

        let mesh = prism.mesh_with_faces().unwrap();
        let mut sides = [0; 6];
        for (tri, pick) in mesh.triangles() {
            let face = prism.snapshot().resolve_face(pick).unwrap();
            let normal = face.surface().unwrap().axis_z.abs();
            let axis = normal.max_position();
            let at = face.center()[axis];
            assert!(tri.iter().all(|point| (point[axis] - at).abs() <= TOL_MM));
            let side = axis * 2 + usize::from(at == prism.bounds.hi[axis]);
            sides[side] += 1;
        }
        assert_eq!(sides, [2; 6]);

        let start = DVec3::ZERO;
        let end = DVec3::X * 9.0;
        let lift = DVec3::Z * 2.0;
        let low = prism.edge_at_endpoints(start, end).unwrap();
        let high = prism.edge_at_endpoints(end + lift, start + lift).unwrap();
        let low_edge = prism.snapshot().resolve_edge(&low).unwrap();
        let high_edge = prism.snapshot().resolve_edge(&high).unwrap();
        assert_eq!(low_edge.id(), high_edge.id());
        assert_eq!(low_edge.start_point().z, 0.0);
        assert_eq!(high_edge.start_point().z, 2.0);
        assert!(prism.edge_at_endpoints(start, end + lift).is_none());
        assert!(prism.edge_at_endpoints(start + DVec3::X, end).is_none());

        let rebuilt = LocatedPrism::from_part(&part).unwrap();
        assert!(matches!(
            rebuilt.snapshot().resolve_edge(&low),
            Err(StalePick)
        ));
        assert!(matches!(
            rebuilt.snapshot().resolve_face(&mesh.faces[0]),
            Err(StalePick)
        ));
    }

    #[test]
    fn translated_prism_mapping_is_geometric_and_refuses_duplicate_or_unknown_triangles() {
        let mut part = Part::from_json(FIXTURE).unwrap();
        let FeatureKind::Extrude { at, .. } = &mut part.features[0].kind else {
            unreachable!()
        };
        *at = [12.0, -7.0, 5.0];
        let prism = LocatedPrism::from_part(&part).unwrap();
        let mesh = prism.mesh_with_faces().unwrap();
        let reversed: Vec<_> = mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .rev()
            .flatten()
            .copied()
            .collect();
        let bound = prism.bind_triangles(&mesh.vertices, &reversed).unwrap();
        for (old, new) in mesh.faces.iter().rev().zip(&bound) {
            let old = prism.snapshot().resolve_face(old).unwrap();
            let new = prism.snapshot().resolve_face(new).unwrap();
            assert!(std::ptr::eq(old, new));
        }
        let edge = prism
            .edge_at_endpoints(DVec3::new(12.0, -7.0, 7.0), DVec3::new(21.0, -7.0, 7.0))
            .unwrap();
        assert_eq!(
            prism
                .snapshot()
                .resolve_edge(&edge)
                .unwrap()
                .start_point()
                .z,
            7.0
        );

        let mut duplicate = mesh.indices.clone();
        let first = [duplicate[0], duplicate[1], duplicate[2]];
        let same_face = mesh
            .faces
            .iter()
            .skip(1)
            .position(|f| {
                std::ptr::eq(
                    prism.snapshot().resolve_face(f).unwrap(),
                    prism.snapshot().resolve_face(&mesh.faces[0]).unwrap(),
                )
            })
            .unwrap()
            + 1;
        duplicate[same_face * 3..same_face * 3 + 3].copy_from_slice(&first);
        assert!(matches!(
            prism.bind_triangles(&mesh.vertices, &duplicate),
            Err(LocatedPrismError::Unverifiable)
        ));

        let mut vertices = mesh.vertices.clone();
        vertices[mesh.indices[0]].z += 0.2;
        assert!(matches!(
            prism.bind_triangles(&vertices, &mesh.indices),
            Err(LocatedPrismError::Unverifiable)
        ));
    }

    #[test]
    fn persisted_rectangular_relations_are_verified_without_projection_or_mutation() {
        use crate::exact_sketch::relations::Relation;
        use serde_json::json;

        let mut file: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        file["features"][0]["profile"]["sketch"]["relations"] = json!({
            "version": 1,
            "next_relation_id": 4,
            "items": [
                {"id": 1, "type": "fixed", "point": 1, "xy": [0.0, 0.0]},
                {"id": 2, "type": "horizontal", "line": 1},
                {"id": 3, "type": "vertical", "line": 2}
            ]
        });
        let part = Part::from_json(&file.to_string()).unwrap();
        let before = part.to_json().unwrap();
        let prism = LocatedPrism::from_part(&part).unwrap();
        assert_eq!(prism.mesh_with_faces().unwrap().triangles().count(), 12);
        assert!(
            prism
                .edge_at_endpoints(DVec3::ZERO, DVec3::X * 9.0)
                .is_some()
        );
        assert_eq!(part.to_json().unwrap(), before);

        // A caller can construct a malformed in-memory Part despite file
        // validation. Keep its rectangle unchanged, and make only a fixed
        // relation inconsistent. The usual evaluator must reject, not solve.
        let mut invalid = part.clone();
        let FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            ..
        } = &mut invalid.features[0].kind
        else {
            unreachable!()
        };
        let Relation::Fixed { xy, .. } = &mut sketch.relations.as_mut().unwrap().items[0] else {
            unreachable!()
        };
        *xy = [1.0, 0.0];
        let invalid_before = invalid.to_json().unwrap();
        assert!(matches!(
            LocatedPrism::from_part(&invalid),
            Err(LocatedPrismError::Evaluate(_))
        ));
        assert_eq!(invalid.to_json().unwrap(), invalid_before);
        assert_eq!(part.to_json().unwrap(), before);
    }

    #[test]
    fn unknown_and_coincident_input_bodies_are_never_inferred_into_prisms() {
        let mut part = Part::from_json(FIXTURE).unwrap();
        let mut extra = part.features[0].clone();
        extra.id = 2;
        part.features.push(extra);
        assert!(matches!(
            LocatedPrism::from_part(&part),
            Err(LocatedPrismError::Unsupported)
        ));

        let curved = Part::from_json(include_str!(
            "../../examples/parts/controller-cover-exact.json"
        ))
        .unwrap();
        assert!(matches!(
            LocatedPrism::from_part(&curved),
            Err(LocatedPrismError::Unsupported)
        ));

        let mut thin = Part::from_json(FIXTURE).unwrap();
        let FeatureKind::Extrude { height, .. } = &mut thin.features[0].kind else {
            unreachable!()
        };
        *height = TOL_MM;
        assert!(matches!(
            LocatedPrism::from_part(&thin),
            Err(LocatedPrismError::Unsupported)
        ));
    }
}

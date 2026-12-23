//! Inspect visible Part faces; expose a stable support only for a verified located prism.
use std::collections::{HashMap, hash_map::Entry};

use cadrum::SurfaceKind;

use crate::{topology::located_prism::LocatedPrism, viewport::MeshProvenance};

use super::{
    edge_probe::{EdgeDetails, EdgeProbe, MAX_TRIANGLES},
    *,
};

pub(super) struct PartMesh {
    pub(super) stats: ModelStats,
    pub(super) mesh: MeshData,
    pub(super) provenance: MeshProvenance,
}

impl PartMesh {
    pub(super) fn new(solid: &Solid) -> Result<Self, CadError> {
        let stats = ModelStats::from_solid(solid);
        let (mesh, provenance) = MeshData::from_solid_with_provenance(solid, stats.tolerance)?;
        Ok(Self {
            stats,
            mesh,
            provenance,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct FaceDetails {
    pub(super) area: f64,
    pub(super) kind: &'static str,
}

/// Only the verified, located-prism path may issue this descriptor. No mesh
/// slot, OCCT pointer or last-hit coordinate crosses into the saved Part.
#[derive(Clone, Copy)]
pub(super) struct SketchFace {
    pub(super) support: crate::part::FaceSupport,
    pub(super) outline: [[f64; 2]; 4],
    frame: crate::exact_sketch::SketchPlane,
}

impl SketchFace {
    pub(super) fn from_located(prism: &LocatedPrism, side: crate::part::PrismSide) -> Self {
        Self {
            support: crate::part::FaceSupport {
                source_feature_id: prism.source_feature_id(),
                side,
            },
            outline: prism.outline_uv(side),
            frame: prism.frame(side),
        }
    }

    fn axes(self) -> [cadrum::DVec3; 2] {
        let u = cadrum::DVec3::from_array(self.frame.x_axis);
        [u, cadrum::DVec3::from_array(self.frame.normal).cross(u)]
    }

    pub(super) fn axis_labels(self) -> [&'static str; 2] {
        self.axes().map(|axis| match axis.to_array() {
            [1., 0., 0.] => "+X",
            [-1., 0., 0.] => "−X",
            [0., 1., 0.] => "+Y",
            [0., -1., 0.] => "−Y",
            [0., 0., 1.] => "+Z",
            [0., 0., -1.] => "−Z",
            _ => "?", // no nonprincipal frames are issued in this version
        })
    }

    pub(super) fn world_corners(self) -> [[f32; 3]; 4] {
        let origin = cadrum::DVec3::from_array(self.frame.origin);
        let [u, v] = self.axes();
        self.outline
            .map(|[x, y]| (origin + u * x + v * y).to_array().map(|n| n as f32))
    }
}

pub(super) struct FaceProbe {
    sketch_faces: Option<[SketchFace; 6]>,
    pub(super) choosing_support: bool,
    snapshot: crate::topology::TopologySnapshot,
    picks: Vec<crate::topology::FacePick>,
    by_triangle: Vec<u32>,
    selected: Option<(u32, FaceDetails)>,
    pub(super) presented: bool,
    pub(super) edges: Option<EdgeProbe>,
    edge_mode: bool,
    edge_selected: Option<EdgeDetails>,
}

impl FaceProbe {
    pub(super) fn new(
        solid: &Solid,
        part: Option<&Part>,
        mesh: &MeshData,
        provenance: MeshProvenance,
    ) -> Option<Self> {
        let triangles = mesh.triangle_count();
        if triangles == 0 {
            return None;
        }
        let MeshProvenance {
            face_ids,
            small_mesh_world_vertices,
        } = provenance;
        // A proven located profile does not consult the colliding raw IDs.
        // Fall back to the original face/box logic on any unsupported result.
        if let Some(part) = part
            && let Some(vertices) = small_mesh_world_vertices
            && let Ok(prism) = LocatedPrism::from_evaluated(part, solid)
            && let Ok(by_triangle) = prism.render_face_slots(&vertices, &mesh.indices)
        {
            let edges = EdgeProbe::from_located(&prism);
            let sketch_faces =
                crate::part::PrismSide::ALL.map(|side| SketchFace::from_located(&prism, side));
            let (snapshot, picks) = prism.into_render_scope();
            let mut probe = Self::with_scope(snapshot, picks, by_triangle, edges);
            probe.sketch_faces = Some(sketch_faces);
            return Some(probe);
        }
        if face_ids.len() != triangles {
            return None;
        }
        let snapshot = crate::topology::TopologySnapshot::new(solid.shallow());
        let mut picks = Vec::new();
        // These are IDs only within this tessellation of one occurrence.
        // If a raw TShape ID names more than one face, all its hits are refused.
        let mut ids = HashMap::new();
        for (pick, face) in snapshot.faces() {
            match ids.entry(face.id()) {
                Entry::Vacant(entry) => {
                    let slot = u32::try_from(picks.len()).ok()?;
                    entry.insert(slot);
                    picks.push(pick);
                }
                Entry::Occupied(mut entry) => {
                    entry.insert(u32::MAX);
                }
            }
        }
        let by_triangle = face_ids
            .into_iter()
            .map(|id| ids.get(&id).copied().unwrap_or(u32::MAX))
            .collect();
        let edges = if part.is_some_and(edge_probe::supports_part) && triangles <= MAX_TRIANGLES {
            EdgeProbe::new(&snapshot, &ids)
        } else {
            None
        };
        Some(Self::with_scope(snapshot, picks, by_triangle, edges))
    }

    fn with_scope(
        snapshot: crate::topology::TopologySnapshot,
        picks: Vec<crate::topology::FacePick>,
        by_triangle: Vec<u32>,
        edges: Option<EdgeProbe>,
    ) -> Self {
        Self {
            sketch_faces: None,
            choosing_support: false,
            snapshot,
            picks,
            edges,
            edge_mode: false,
            edge_selected: None,
            by_triangle,
            selected: None,
            presented: false,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.presented = false;
        self.clear_selection();
    }

    pub(super) fn slot_at(&self, triangle: usize) -> Option<u32> {
        let slot = *self.by_triangle.get(triangle)?;
        (slot != u32::MAX).then_some(slot)
    }

    pub(super) fn select(&mut self, slot: Option<u32>) {
        self.selected = None;
        let Some(slot) = slot.filter(|_| self.presented) else {
            return;
        };
        let Some(face) = self
            .picks
            .get(slot as usize)
            .and_then(|pick| self.snapshot.resolve_face(pick).ok())
        else {
            return;
        };
        let area = face.area();
        if !area.is_finite() || area <= 0.0 {
            return;
        }
        let kind = match face.surface().map(|s| s.kind) {
            Some(SurfaceKind::Plane) => "Плоскость",
            Some(SurfaceKind::Cylinder { .. }) => "Цилиндр",
            Some(SurfaceKind::Cone { .. }) => "Конус",
            Some(SurfaceKind::Sphere { .. }) => "Сфера",
            Some(SurfaceKind::Torus { .. }) => "Тор",
            None => "Другая поверхность",
        };
        self.selected = Some((slot, FaceDetails { area, kind }));
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
        self.edge_selected = None;
    }

    pub(super) fn supports_face_sketch(&self) -> bool {
        self.sketch_faces.is_some()
    }

    pub(super) fn edge_mode(&self) -> bool {
        self.edge_mode
    }

    pub(super) fn set_edge_mode(&mut self, enabled: bool) {
        self.edge_mode = enabled && self.edges.is_some();
        self.clear_selection();
    }

    pub(super) fn select_edge(&mut self, details: Option<EdgeDetails>) {
        self.clear_selection();
        if self.presented && self.edge_mode {
            self.edge_selected = details;
        }
    }

    pub(super) fn snapshot(&self) -> &crate::topology::TopologySnapshot {
        &self.snapshot
    }

    fn details(&self) -> Option<FaceDetails> {
        let (slot, details) = self.selected?;
        self.snapshot
            .resolve_face(self.picks.get(slot as usize)?)
            .ok()?;
        self.presented.then_some(details)
    }
}

impl QcApp {
    pub(super) fn face_probe_enabled(&self) -> bool {
        self.part.is_some()
            && self.assembly.is_none()
            && !self.section_enabled
            && self.sketch.is_none()
            && self.operation.is_none()
            && self.studio.tab == workbench::StudioTab::Model
            && self.dialog == Dialog::None
            && !self.palette_open
            && self.pending_unsaved.is_none()
    }

    pub(super) fn invalidate_face_probe(&mut self) {
        if let Some(probe) = &mut self.face_probe {
            if probe.edge_mode() {
                self.studio.picked_point = None;
            }
            probe.invalidate();
        }
    }

    pub(super) fn fresh_face_details(&self) -> Option<FaceDetails> {
        if !self.face_probe_enabled()
            || self.dirty
            || self.frame_camera != Some(self.camera)
            || !self.studio.body_selected
        {
            return None;
        }
        self.face_probe.as_ref()?.details()
    }

    pub(super) fn fresh_sketch_face(&self) -> Option<SketchFace> {
        self.fresh_face_details()?;
        if self.failed_at.is_some() {
            return None;
        }
        let probe = self.face_probe.as_ref()?;
        let (slot, _) = probe.selected?;
        probe.sketch_faces.as_ref()?.get(slot as usize).copied()
    }

    pub(super) fn fresh_edge_details(&self) -> Option<EdgeDetails> {
        if !self.face_probe_enabled()
            || self.dirty
            || self.frame_camera != Some(self.camera)
            || !self.studio.body_selected
        {
            return None;
        }
        let probe = self.face_probe.as_ref()?;
        (probe.presented && probe.edge_mode)
            .then_some(probe.edge_selected)
            .flatten()
    }
}

//! Read-only inspection of visible Part faces. No saved associations.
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

pub(super) struct FaceProbe {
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
            let (snapshot, picks) = prism.into_render_scope();
            return Some(Self::with_scope(snapshot, picks, by_triangle, edges));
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

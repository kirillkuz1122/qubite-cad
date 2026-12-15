//! Read-only inspection of visible Part faces. No saved associations.
use std::collections::{HashMap, hash_map::Entry};

use cadrum::SurfaceKind;

use super::*;

pub(super) struct PartMesh {
    pub(super) stats: ModelStats,
    pub(super) mesh: MeshData,
    pub(super) face_ids: Vec<u64>,
}

impl PartMesh {
    pub(super) fn new(solid: &Solid) -> Result<Self, CadError> {
        let stats = ModelStats::from_solid(solid);
        let (mesh, face_ids) = MeshData::from_solid_with_face_ids(solid, stats.tolerance)?;
        Ok(Self {
            stats,
            mesh,
            face_ids,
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
}

impl FaceProbe {
    pub(super) fn new(solid: &Solid, face_ids: Vec<u64>, triangles: usize) -> Option<Self> {
        if triangles == 0 || face_ids.len() != triangles {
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
        Some(Self {
            snapshot,
            picks,
            by_triangle,
            selected: None,
            presented: false,
        })
    }

    pub(super) fn invalidate(&mut self) {
        self.presented = false;
        self.selected = None;
    }

    pub(super) fn select(&mut self, triangles: &[usize]) {
        self.selected = None;
        if !self.presented {
            return;
        }
        let Some(slot) = triangles
            .first()
            .and_then(|i| self.by_triangle.get(*i))
            .copied()
        else {
            return;
        };
        if triangles
            .iter()
            .any(|i| self.by_triangle.get(*i) != Some(&slot))
        {
            return;
        }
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
}

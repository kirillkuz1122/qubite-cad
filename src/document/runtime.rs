use std::collections::BTreeMap;

use cadrum::{DQuat, DVec3, Solid};
use serde::Serialize;

use super::{
    ComponentId, ComponentKind, Document, DocumentError, InstanceId, MAX_EXPANDED_PLACEMENTS, Pose,
    children, resolve_params,
};

const MAX_ASSEMBLY_DEPTH: usize = 64;

/// One placed leaf definition; a path distinguishes occurrences of a shared subassembly.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Occurrence {
    pub component: ComponentId,
    pub path: Vec<InstanceId>,
    pub world_pose: Pose,
}

/// Evaluated geometry, intentionally not part of the JSON schema.
#[derive(Debug)]
pub struct BuiltOccurrence {
    pub occurrence: Occurrence,
    pub solid: Solid,
}

impl Document {
    /// Expand the root into part placements in stored child order. All
    /// placements, including assembly-only nodes, count toward the limit.
    pub fn occurrences(&self) -> Result<Vec<Occurrence>, DocumentError> {
        let index = self.index();
        let mut stack = vec![(self.root(), Vec::new(), Pose::IDENTITY)];
        let mut result = Vec::new();
        let mut scheduled = 1;
        while let Some((id, path, world_pose)) = stack.pop() {
            let c = index.get(&id).ok_or(DocumentError::UnknownComponent(id))?;
            match &c.body {
                ComponentKind::Part { .. } => result.push(Occurrence {
                    component: id,
                    path,
                    world_pose,
                }),
                ComponentKind::Assembly { .. } => {
                    let child_list = children(c);
                    if path.len() == MAX_ASSEMBLY_DEPTH && !child_list.is_empty() {
                        return Err(DocumentError::Limit("assembly depth", MAX_ASSEMBLY_DEPTH));
                    }
                    scheduled += child_list.len();
                    if scheduled > MAX_EXPANDED_PLACEMENTS {
                        return Err(DocumentError::Limit(
                            "expanded placements",
                            MAX_EXPANDED_PLACEMENTS,
                        ));
                    }
                    for i in child_list.iter().rev() {
                        let mut child_path = path.clone();
                        child_path.push(i.id);
                        stack.push((i.component, child_path, world_pose.compose(i.pose)?));
                    }
                }
            }
        }
        Ok(result)
    }

    /// Rebuild the proposed parameters before committing. A failed
    /// assembly build leaves document metadata and local defaults untouched.
    pub fn set_parameters_checked(
        &mut self,
        parameters: BTreeMap<String, crate::expr::ParamValue>,
    ) -> Result<(), DocumentError> {
        let mut candidate = self.clone();
        candidate.set_parameters(parameters)?;
        candidate.build_bodies()?;
        *self = candidate;
        Ok(())
    }

    /// Evaluate each referenced definition once and apply its occurrence
    /// transforms. This does not fuse touching components or add mating constraints.
    pub fn build_bodies(&self) -> Result<Vec<BuiltOccurrence>, DocumentError> {
        let placements = self.occurrences()?;
        let global = resolve_params(self.parameters())?;
        let mut cache: BTreeMap<ComponentId, Solid> = BTreeMap::new();
        let mut result = Vec::with_capacity(placements.len());
        for occurrence in placements {
            let id = occurrence.component;
            let source = match cache.entry(id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let mut part = Self::bound_part(self.component(id)?, &global)?
                        .ok_or(DocumentError::NotPart(id))?;
                    part.base_dir = self.base_dir.clone();
                    let solid = part.evaluate().map_err(|e| DocumentError::part(id, e))?;
                    entry.insert(solid)
                }
            };
            let mut solid = source.clone();
            let q = DQuat::from_array(occurrence.world_pose.rotation_xyzw);
            let (axis, angle) = q.to_axis_angle();
            if angle.abs() > 1e-12 {
                solid = solid.rotate(DVec3::ZERO, axis, angle);
            }
            let translation = DVec3::from_array(occurrence.world_pose.translation_mm);
            if translation != DVec3::ZERO {
                solid = solid.translate(translation);
            }
            result.push(BuiltOccurrence { occurrence, solid });
        }
        Ok(result)
    }
}

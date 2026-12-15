//! Versioned parametric documents and nested assemblies.
//!
//! The persistent graph contains no meshes or kernel handles. See
//! docs/DOCUMENT.md for persistence, stable identity and adapter contracts.

mod authoring;
mod pose;
mod runtime;
mod storage;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::CadError;
use crate::expr::{self, ParamValue};
use crate::part::Part;

pub use authoring::{
    AssemblyDefinition, AssemblyEdit, AssemblyEditError, AssemblyEditResult, AssemblyInspection,
    AssemblySession, MAX_ASSEMBLY_EDITS,
};
pub use pose::Pose;
pub use runtime::{BuiltOccurrence, Occurrence};

/// Canonical project-file suffix (case insensitive).
pub fn is_project_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".qcad.json"))
}

pub const FORMAT: &str = "qubite-cad-document";
pub const VERSION: u32 = 1;
pub const MAX_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_COMPONENTS: usize = 1024;
pub const MAX_INSTANCES: usize = 16_384;
pub const MAX_EXPANDED_PLACEMENTS: usize = 16_384;
const MAX_NAME_CHARS: usize = 128;

#[derive(Debug, Error)]
pub enum DocumentError {
    #[error("I/O {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("document JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported document format: {0}")]
    Format(String),
    #[error("unsupported document schema_version {0}; expected {VERSION}")]
    Version(u32),
    #[error("invalid {field}: {message}")]
    Invalid {
        field: &'static str,
        message: String,
    },
    #[error("unknown component {0:?}")]
    UnknownComponent(ComponentId),
    #[error("unknown instance {0:?}")]
    UnknownInstance(InstanceId),
    #[error("component {0:?} is not an assembly")]
    NotAssembly(ComponentId),
    #[error("component {0:?} is not a part")]
    NotPart(ComponentId),
    #[error("component {0:?} is still in use")]
    ComponentInUse(ComponentId),
    #[error("assembly graph contains a component cycle")]
    Cycle,
    #[error("placement must have finite mm translation and a unit quaternion")]
    InvalidPose,
    #[error("{0} exceeded ({1})")]
    Limit(&'static str, usize),
    #[error("component {id:?}: {source}")]
    Part {
        id: ComponentId,
        #[source]
        source: Box<CadError>,
    },
}

impl DocumentError {
    pub(super) fn invalid(field: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            field,
            message: message.into(),
        }
    }

    pub(super) fn part(id: ComponentId, source: CadError) -> Self {
        Self::Part {
            id,
            source: Box::new(source),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ComponentId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstanceId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LengthUnit {
    #[serde(rename = "mm")]
    Millimeter,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub id: InstanceId,
    pub name: String,
    pub component: ComponentId,
    #[serde(default)]
    pub pose: Pose,
}

/// Reusable definition, not an occurrence. Editing a part affects all components that place it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ComponentKind {
    Part {
        #[serde(with = "storage::part_json")]
        part: Box<Part>,
        /// Map local part parameter names to document parameter names.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        parameter_bindings: BTreeMap<String, String>,
    },
    Assembly {
        #[serde(default)]
        instances: Vec<Instance>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub id: ComponentId,
    pub name: String,
    pub body: ComponentKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    format: String,
    schema_version: u32,
    name: String,
    units: LengthUnit,
    root: ComponentId,
    next_component_id: u32,
    next_instance_id: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    parameters: BTreeMap<String, ParamValue>,
    components: Vec<Component>,
}

#[derive(Debug, Clone)]
pub struct Document {
    project: Project,
    /// Directory for external assets; never persisted.
    base_dir: Option<PathBuf>,
}

impl Document {
    fn singleton(name: String, body: ComponentKind) -> Result<Self, DocumentError> {
        check_name("document.name", &name)?;
        let root = ComponentId(1);
        Ok(Self {
            project: Project {
                format: FORMAT.into(),
                schema_version: VERSION,
                name: name.clone(),
                units: LengthUnit::Millimeter,
                root,
                next_component_id: 2,
                next_instance_id: 1,
                parameters: BTreeMap::new(),
                components: vec![Component {
                    id: root,
                    name,
                    body,
                }],
            },
            base_dir: None,
        })
    }

    pub fn new_assembly(name: impl Into<String>) -> Result<Self, DocumentError> {
        Self::singleton(name.into(), ComponentKind::Assembly { instances: vec![] })
    }

    pub fn name(&self) -> &str {
        &self.project.name
    }

    pub fn units(&self) -> LengthUnit {
        self.project.units
    }

    pub fn root(&self) -> ComponentId {
        self.project.root
    }

    pub fn parameters(&self) -> &BTreeMap<String, ParamValue> {
        &self.project.parameters
    }

    pub fn components(&self) -> &[Component] {
        &self.project.components
    }

    pub fn component(&self, id: ComponentId) -> Result<&Component, DocumentError> {
        self.components()
            .iter()
            .find(|c| c.id == id)
            .ok_or(DocumentError::UnknownComponent(id))
    }

    fn component_mut(&mut self, id: ComponentId) -> Result<&mut Component, DocumentError> {
        self.project
            .components
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(DocumentError::UnknownComponent(id))
    }

    pub fn add_assembly(&mut self, name: impl Into<String>) -> Result<ComponentId, DocumentError> {
        self.add_component(name.into(), ComponentKind::Assembly { instances: vec![] })
    }

    fn add_component(
        &mut self,
        name: String,
        body: ComponentKind,
    ) -> Result<ComponentId, DocumentError> {
        check_name("component.name", &name)?;
        if self.components().len() >= MAX_COMPONENTS {
            return Err(DocumentError::Limit("components", MAX_COMPONENTS));
        }
        let id = ComponentId(self.project.next_component_id);
        let next = next_id("component", id.0)?;
        self.project.components.push(Component { id, name, body });
        self.project.next_component_id = next;
        Ok(id)
    }

    /// Remove an unreferenced definition; its ID is never reused.
    pub fn remove_component(&mut self, id: ComponentId) -> Result<(), DocumentError> {
        self.component(id)?;
        if id == self.root()
            || self.components().iter().any(|c| match &c.body {
                ComponentKind::Assembly { instances } => {
                    instances.iter().any(|i| i.component == id)
                }
                ComponentKind::Part { .. } => false,
            })
        {
            return Err(DocumentError::ComponentInUse(id));
        }
        self.project.components.retain(|c| c.id != id);
        Ok(())
    }

    pub fn add_instance(
        &mut self,
        parent: ComponentId,
        target: ComponentId,
        name: impl Into<String>,
        pose: Pose,
    ) -> Result<InstanceId, DocumentError> {
        let name = name.into();
        check_name("instance.name", &name)?;
        pose.validate()?;
        if !matches!(self.component(parent)?.body, ComponentKind::Assembly { .. }) {
            return Err(DocumentError::NotAssembly(parent));
        }
        self.component(target)?;
        if self.creates_cycle(parent, target)? {
            return Err(DocumentError::Cycle);
        }
        if self
            .components()
            .iter()
            .map(|c| children(c).len())
            .sum::<usize>()
            >= MAX_INSTANCES
        {
            return Err(DocumentError::Limit("instances", MAX_INSTANCES));
        }
        let id = InstanceId(self.project.next_instance_id);
        let next = next_id("instance", id.0)?;
        let ComponentKind::Assembly { instances } = &mut self.component_mut(parent)?.body else {
            return Err(DocumentError::NotAssembly(parent));
        };
        instances.push(Instance {
            id,
            name,
            component: target,
            pose,
        });
        self.project.next_instance_id = next;
        Ok(id)
    }

    pub fn remove_instance(
        &mut self,
        parent: ComponentId,
        id: InstanceId,
    ) -> Result<(), DocumentError> {
        let ComponentKind::Assembly { instances } = &mut self.component_mut(parent)?.body else {
            return Err(DocumentError::NotAssembly(parent));
        };
        let pos = instances
            .iter()
            .position(|i| i.id == id)
            .ok_or(DocumentError::UnknownInstance(id))?;
        instances.remove(pos);
        Ok(())
    }

    /// Reposition an instance without changing its ID or occurrence paths.
    pub fn set_instance_pose(
        &mut self,
        parent: ComponentId,
        id: InstanceId,
        pose: Pose,
    ) -> Result<(), DocumentError> {
        pose.validate()?;
        let ComponentKind::Assembly { instances } = &mut self.component_mut(parent)?.body else {
            return Err(DocumentError::NotAssembly(parent));
        };
        let existing = instances
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or(DocumentError::UnknownInstance(id))?;
        existing.pose = pose;
        Ok(())
    }

    /// Transactionally replace project parameters. Local defaults in parts are never rewritten.
    pub fn set_parameters(
        &mut self,
        parameters: BTreeMap<String, ParamValue>,
    ) -> Result<(), DocumentError> {
        let resolved = resolve_params(&parameters)?;
        for component in self.components() {
            Self::validate_bindings(component, &resolved)?;
        }
        self.project.parameters = parameters;
        Ok(())
    }

    pub fn bind_parameter(
        &mut self,
        id: ComponentId,
        local_parameter: &str,
        document_parameter: &str,
    ) -> Result<(), DocumentError> {
        let mut candidate = self.component(id)?.clone();
        let ComponentKind::Part {
            parameter_bindings, ..
        } = &mut candidate.body
        else {
            return Err(DocumentError::NotPart(id));
        };
        parameter_bindings.insert(local_parameter.into(), document_parameter.into());
        Self::bound_part(&candidate, &resolve_params(self.parameters())?)?;
        *self.component_mut(id)? = candidate;
        Ok(())
    }

    fn validate_bindings(
        component: &Component,
        resolved: &BTreeMap<String, f64>,
    ) -> Result<(), DocumentError> {
        if let ComponentKind::Part {
            parameter_bindings, ..
        } = &component.body
            && !parameter_bindings.is_empty()
        {
            Self::bound_part(component, resolved)?;
        }
        Ok(())
    }

    fn bound_part(
        component: &Component,
        resolved: &BTreeMap<String, f64>,
    ) -> Result<Option<Part>, DocumentError> {
        let ComponentKind::Part {
            part,
            parameter_bindings,
        } = &component.body
        else {
            return Ok(None);
        };
        if parameter_bindings.is_empty() {
            return Ok(Some((**part).clone()));
        }
        let mut params = part.parameters.clone();
        for (local, global) in parameter_bindings {
            if !params.contains_key(local) {
                return Err(DocumentError::invalid(
                    "parameter_bindings",
                    format!(
                        "component {:?} has no local parameter {local}",
                        component.id
                    ),
                ));
            }
            let value = resolved.get(global).ok_or_else(|| {
                DocumentError::invalid(
                    "parameter_bindings",
                    format!(
                        "component {:?}: unknown document parameter {global}",
                        component.id
                    ),
                )
            })?;
            params.insert(local.clone(), ParamValue::Number(*value));
        }
        // Rehydrate expression sources without Part::set_parameters, which
        // eagerly constructs primitives during validation. Document metadata
        // operations must not execute OCCT or read external assets.
        let mut encoded = part
            .to_value()
            .map_err(|e| DocumentError::part(component.id, e))?;
        encoded["parameters"] = serde_json::to_value(params)?;
        let part = Part::from_json(&encoded.to_string())
            .map_err(|e| DocumentError::part(component.id, e))?;
        Ok(Some(part))
    }

    fn creates_cycle(
        &self,
        parent: ComponentId,
        target: ComponentId,
    ) -> Result<bool, DocumentError> {
        let index = self.index();
        let mut stack = vec![target];
        let mut seen = BTreeSet::new();
        while let Some(id) = stack.pop() {
            if id == parent {
                return Ok(true);
            }
            if seen.insert(id) {
                let comp = index.get(&id).ok_or(DocumentError::UnknownComponent(id))?;
                stack.extend(children(comp).iter().map(|i| i.component));
            }
        }
        Ok(false)
    }

    fn index(&self) -> BTreeMap<ComponentId, &Component> {
        self.components().iter().map(|c| (c.id, c)).collect()
    }

    fn validate(&self) -> Result<(), DocumentError> {
        check_name("document.name", self.name())?;
        if self.components().len() > MAX_COMPONENTS {
            return Err(DocumentError::Limit("components", MAX_COMPONENTS));
        }
        let index = self.index();
        if index.len() != self.components().len() || index.contains_key(&ComponentId(0)) {
            return Err(DocumentError::invalid(
                "component.id",
                "IDs must be nonzero and unique",
            ));
        }
        if !index.contains_key(&self.root()) {
            return Err(DocumentError::UnknownComponent(self.root()));
        }
        check_counter(
            "next_component_id",
            self.project.next_component_id,
            index.keys().map(|id| id.0),
        )?;

        let resolved = resolve_params(self.parameters())?;
        let mut instances = BTreeSet::new();
        let mut degree: BTreeMap<_, usize> = index.keys().map(|id| (*id, 0)).collect();
        for c in self.components() {
            check_name("component.name", &c.name)?;
            Self::validate_bindings(c, &resolved)?;
            for i in children(c) {
                check_name("instance.name", &i.name)?;
                i.pose.validate()?;
                if !instances.insert(i.id) || i.id.0 == 0 {
                    return Err(DocumentError::invalid(
                        "instance.id",
                        "IDs must be nonzero and unique",
                    ));
                }
                if instances.len() > MAX_INSTANCES {
                    return Err(DocumentError::Limit("instances", MAX_INSTANCES));
                }
                *degree
                    .get_mut(&i.component)
                    .ok_or(DocumentError::UnknownComponent(i.component))? += 1;
            }
        }
        check_counter(
            "next_instance_id",
            self.project.next_instance_id,
            instances.into_iter().map(|id| id.0),
        )?;
        let mut ready: VecDeque<_> = degree
            .iter()
            .filter_map(|(id, n)| (*n == 0).then_some(*id))
            .collect();
        let mut visited = 0;
        while let Some(id) = ready.pop_front() {
            visited += 1;
            for child in children(index[&id]) {
                let n = degree
                    .get_mut(&child.component)
                    .expect("references validated");
                *n -= 1;
                if *n == 0 {
                    ready.push_back(child.component);
                }
            }
        }
        if visited != index.len() {
            return Err(DocumentError::Cycle);
        }
        Ok(())
    }
}

fn children(component: &Component) -> &[Instance] {
    match &component.body {
        ComponentKind::Part { .. } => &[],
        ComponentKind::Assembly { instances } => instances,
    }
}

fn check_name(field: &'static str, name: &str) -> Result<(), DocumentError> {
    if name.trim().is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(DocumentError::invalid(
            field,
            "expected 1–128 printable characters",
        ));
    }
    Ok(())
}

fn next_id(field: &'static str, id: u32) -> Result<u32, DocumentError> {
    id.checked_add(1)
        .ok_or_else(|| DocumentError::invalid("id", format!("{field} ID space exhausted")))
}

fn check_counter(
    field: &'static str,
    next: u32,
    ids: impl Iterator<Item = u32>,
) -> Result<(), DocumentError> {
    if next <= ids.max().unwrap_or(0) {
        return Err(DocumentError::invalid(
            field,
            "must be greater than every existing ID",
        ));
    }
    Ok(())
}

fn resolve_params(
    parameters: &BTreeMap<String, ParamValue>,
) -> Result<BTreeMap<String, f64>, DocumentError> {
    expr::resolve_parameters(parameters)
        .map_err(|e| DocumentError::invalid("parameters", e.to_string()))
}

//! Transport-neutral placement editing. This does not rebuild or solve geometry.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{
    ComponentId, ComponentKind, Document, DocumentError, Instance, InstanceId, Occurrence, Pose,
    children,
};

pub const MAX_ASSEMBLY_EDITS: usize = 64;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssemblyEdit {
    Insert {
        parent: ComponentId,
        component: ComponentId,
        name: String,
        #[serde(default)]
        pose: Pose,
    },
    SetPose {
        parent: ComponentId,
        instance: InstanceId,
        pose: Pose,
    },
    Undo {},
    Redo {},
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AssemblyEditResult {
    Insert { instance: InstanceId },
    SetPose { instance: InstanceId },
    Undo { instance: InstanceId },
    Redo { instance: InstanceId },
}

#[derive(Debug, Error)]
pub enum AssemblyEditError {
    #[error("assembly edit {index} (zero-based): {source}")]
    Edit {
        index: usize,
        #[source]
        source: DocumentError,
    },
    #[error("assembly edit limit exceeded (maximum {MAX_ASSEMBLY_EDITS} per batch)")]
    Limit,
}

#[derive(Debug, Serialize)]
pub struct AssemblyInspection<'a> {
    pub root: ComponentId,
    pub next_instance_id: InstanceId,
    pub definitions: Vec<AssemblyDefinition<'a>>,
    pub occurrences: Vec<Occurrence>,
}

#[derive(Debug, Serialize)]
pub struct AssemblyDefinition<'a> {
    pub id: ComponentId,
    pub name: &'a str,
    pub kind: &'static str,
    pub instances: &'a [Instance],
}

impl Document {
    /// Inspect definition-local placements and leaf world transforms; no asset reads.
    pub fn inspect_assembly(&self) -> Result<AssemblyInspection<'_>, DocumentError> {
        if !matches!(
            self.component(self.root())?.body,
            ComponentKind::Assembly { .. }
        ) {
            return Err(DocumentError::NotAssembly(self.root()));
        }
        let definitions = self
            .components()
            .iter()
            .map(|component| AssemblyDefinition {
                id: component.id,
                name: &component.name,
                kind: match component.body {
                    ComponentKind::Part { .. } => "part",
                    ComponentKind::Assembly { .. } => "assembly",
                },
                instances: children(component),
            })
            .collect();
        Ok(AssemblyInspection {
            root: self.root(),
            next_instance_id: InstanceId(self.project.next_instance_id),
            definitions,
            occurrences: self.occurrences()?,
        })
    }
}

/// Owned placement session. Only the document and its monotonically increasing
/// instance ID counter persist on save, not the undo and redo stacks.
#[derive(Debug, Clone)]
pub struct AssemblySession {
    document: Document,
    undo: Vec<Change>,
    redo: Vec<Change>,
}

#[derive(Debug, Clone)]
enum Change {
    Insert {
        parent: ComponentId,
        instance: Instance,
        embedded: Option<Arc<super::Component>>,
    },
    Pose {
        parent: ComponentId,
        instance: InstanceId,
        before: Pose,
        after: Pose,
    },
}

impl AssemblySession {
    pub fn new(document: Document) -> Result<Self, DocumentError> {
        document.inspect_assembly()?;
        Ok(Self {
            document,
            undo: Vec::new(),
            redo: Vec::new(),
        })
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn into_document(self) -> Document {
        self.document
    }

    /// Apply all edits, in order, or leave both the document and history intact.
    pub fn apply_batch(
        &mut self,
        edits: Vec<AssemblyEdit>,
    ) -> Result<Vec<AssemblyEditResult>, AssemblyEditError> {
        if edits.len() > MAX_ASSEMBLY_EDITS {
            return Err(AssemblyEditError::Limit);
        }
        let mut candidate = self.clone();
        let mut results = Vec::with_capacity(edits.len());
        for (index, edit) in edits.into_iter().enumerate() {
            results.push(
                candidate
                    .apply(edit)
                    .map_err(|source| AssemblyEditError::Edit { index, source })?,
            );
        }
        *self = candidate;
        Ok(results)
    }

    /// Atomically create an embedded definition and its first root placement.
    /// Undo removes both; redo restores both IDs without rewinding counters.
    pub fn embed_part(
        &mut self,
        part: crate::part::Part,
        pose: Pose,
    ) -> Result<InstanceId, DocumentError> {
        if part
            .features
            .iter()
            .any(|f| matches!(f.kind, crate::part::FeatureKind::Step { .. }))
        {
            return Err(DocumentError::invalid(
                "embedded part",
                "linked STEP features are not supported",
            ));
        }
        let mut candidate = self.clone();
        let name = part.name.clone();
        let parent = candidate.document.root();
        let component = candidate.document.add_part(&name, part)?;
        let id = candidate
            .document
            .add_instance(parent, component, name, pose)?;
        candidate.document.occurrences()?;
        let instance = candidate.instance(parent, id)?.clone();
        let embedded = Arc::new(candidate.document.component(component)?.clone());
        candidate.record(Change::Insert {
            parent,
            instance,
            embedded: Some(embedded),
        });
        *self = candidate;
        Ok(id)
    }

    fn apply(&mut self, edit: AssemblyEdit) -> Result<AssemblyEditResult, DocumentError> {
        let (change, result) = match edit {
            AssemblyEdit::Insert {
                parent,
                component,
                name,
                pose,
            } => {
                let id = self.document.add_instance(parent, component, name, pose)?;
                self.document.occurrences()?;
                let instance = self.instance(parent, id)?.clone();
                (
                    Change::Insert {
                        parent,
                        instance,
                        embedded: None,
                    },
                    AssemblyEditResult::Insert { instance: id },
                )
            }
            AssemblyEdit::SetPose {
                parent,
                instance,
                pose,
            } => {
                let before = self.instance(parent, instance)?.pose;
                self.document.set_instance_pose(parent, instance, pose)?;
                self.document.occurrences()?;
                (
                    Change::Pose {
                        parent,
                        instance,
                        before,
                        after: pose,
                    },
                    AssemblyEditResult::SetPose { instance },
                )
            }
            AssemblyEdit::Undo {} => return self.undo(),
            AssemblyEdit::Redo {} => return self.redo(),
        };
        self.record(change);
        Ok(result)
    }

    fn record(&mut self, change: Change) {
        self.redo.clear();
        // Keep a finite history even for a long-lived native client.
        if self.undo.len() == MAX_ASSEMBLY_EDITS {
            self.undo.remove(0);
        }
        self.undo.push(change);
    }

    fn instance(&self, parent: ComponentId, id: InstanceId) -> Result<&Instance, DocumentError> {
        match &self.document.component(parent)?.body {
            ComponentKind::Assembly { instances } => instances
                .iter()
                .find(|i| i.id == id)
                .ok_or(DocumentError::UnknownInstance(id)),
            ComponentKind::Part { .. } => Err(DocumentError::NotAssembly(parent)),
        }
    }

    fn undo(&mut self) -> Result<AssemblyEditResult, DocumentError> {
        let change = self
            .undo
            .pop()
            .ok_or_else(|| DocumentError::invalid("history", "nothing to undo in this session"))?;
        let instance = match &change {
            Change::Insert {
                parent,
                instance,
                embedded,
            } => {
                self.document.remove_instance(*parent, instance.id)?;
                if let Some(component) = embedded {
                    self.document.remove_component(component.id)?;
                }
                instance.id
            }
            Change::Pose {
                parent,
                instance,
                before,
                ..
            } => {
                self.document
                    .set_instance_pose(*parent, *instance, *before)?;
                *instance
            }
        };
        self.redo.push(change);
        Ok(AssemblyEditResult::Undo { instance })
    }

    fn redo(&mut self) -> Result<AssemblyEditResult, DocumentError> {
        let change = self
            .redo
            .pop()
            .ok_or_else(|| DocumentError::invalid("history", "nothing to redo in this session"))?;
        let instance = match &change {
            Change::Insert {
                parent,
                instance,
                embedded,
            } => {
                if let Some(component) = embedded {
                    self.document.project.components.push((**component).clone());
                }
                // LIFO redo restores an earlier validated insertion in its original
                // position. The persistent allocator is never rewound.
                let ComponentKind::Assembly { instances } =
                    &mut self.document.component_mut(*parent)?.body
                else {
                    return Err(DocumentError::NotAssembly(*parent));
                };
                instances.push(instance.clone());
                instance.id
            }
            Change::Pose {
                parent,
                instance,
                after,
                ..
            } => {
                self.document
                    .set_instance_pose(*parent, *instance, *after)?;
                *instance
            }
        };
        self.undo.push(change);
        Ok(AssemblyEditResult::Redo { instance })
    }
}

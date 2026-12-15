use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{
    ComponentId, ComponentKind, Document, DocumentError, FORMAT, MAX_DOCUMENT_BYTES, Project,
    VERSION,
};
use crate::atomic::TempFile;
use crate::part::{FeatureKind, Part};

fn io(path: &Path, source: std::io::Error) -> DocumentError {
    DocumentError::Io {
        path: path.into(),
        source,
    }
}

fn parent(path: &Path) -> Result<PathBuf, DocumentError> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::canonicalize(dir).map_err(|e| io(dir, e))
}

fn read_document_text(path: &Path) -> Result<String, DocumentError> {
    let file = File::open(path).map_err(|e| io(path, e))?;
    if file.metadata().map_err(|e| io(path, e))?.len() > MAX_DOCUMENT_BYTES as u64 {
        return Err(DocumentError::Limit("document bytes", MAX_DOCUMENT_BYTES));
    }
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io(path, e))?;
    check_size(bytes.len())?;
    String::from_utf8(bytes).map_err(|e| {
        io(
            path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, e),
        )
    })
}

impl Document {
    /// Load a Qubite document or wrap an existing standalone part without writing it.
    /// No referenced STEP asset or B-rep is opened here.
    pub fn from_file(path: &Path) -> Result<Self, DocumentError> {
        let text = read_document_text(path)?;
        let mut doc = Self::from_json(&text)?;
        doc.base_dir = Some(parent(path)?);
        Ok(doc)
    }

    /// Read a canonical project only, returning the exact source text for an
    /// optimistic save guard. It never implicitly wraps legacy part JSON.
    pub fn open_project(path: &Path) -> Result<(Self, String), DocumentError> {
        let text = read_document_text(path)?;
        let mut doc = Self::parse(&text, false)?;
        if let [component] = doc.components()
            && let ComponentKind::Part { part, .. } = &component.body
        {
            // The legacy Part reader tolerates unknown fields. That is not
            // safe for a round-trippable project whose next Save rewrites it.
            let raw: Value = serde_json::from_str(&text)?;
            let raw_part = &raw["components"][0]["body"]["part"];
            let stable = part
                .to_value()
                .map_err(|error| DocumentError::part(component.id, error))?;
            if !preserves_part_fields(raw_part, &stable) {
                return Err(DocumentError::invalid(
                    "part document",
                    "contains data this editor cannot round-trip without rewriting or dropping it",
                ));
            }
        }
        doc.base_dir = Some(parent(path)?);
        Ok((doc, text))
    }

    /// Read a regular standalone v2 Part file for embedding without any linked
    /// assets or silently discarded metadata. The path is never stored.
    pub fn read_embeddable_part(path: &Path) -> Result<Part, DocumentError> {
        const MAX_EMBED_BYTES: u64 = 1024 * 1024;
        if super::is_project_path(path)
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            return Err(DocumentError::invalid(
                "embedded part",
                "choose a standalone v2 .json part, not a project",
            ));
        }
        let metadata = fs::symlink_metadata(path).map_err(|error| io(path, error))?;
        if !metadata.file_type().is_file() {
            return Err(DocumentError::invalid(
                "embedded part",
                "choose a regular standalone file",
            ));
        }
        let file = File::open(path).map_err(|error| io(path, error))?;
        let mut bytes = Vec::new();
        file.take(MAX_EMBED_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| io(path, error))?;
        if bytes.len() as u64 > MAX_EMBED_BYTES {
            return Err(DocumentError::Limit(
                "embedded part bytes",
                MAX_EMBED_BYTES as usize,
            ));
        }
        let text = std::str::from_utf8(&bytes).map_err(|error| {
            io(
                path,
                std::io::Error::new(std::io::ErrorKind::InvalidData, error),
            )
        })?;
        let raw: Value = serde_json::from_str(text)?;
        if raw.get("format").is_some()
            || raw["schema_version"].as_u64() != Some(crate::part::SCHEMA_VERSION as u64)
        {
            return Err(DocumentError::invalid(
                "embedded part",
                "only a standalone v2 Part is supported",
            ));
        }
        let id = ComponentId(0);
        let part = Part::from_json(text).map_err(|error| DocumentError::part(id, error))?;
        if part
            .features
            .iter()
            .any(|f| matches!(f.kind, FeatureKind::Step { .. }))
        {
            return Err(DocumentError::invalid(
                "embedded part",
                "linked STEP features are not supported",
            ));
        }
        let canonical = part
            .to_value()
            .map_err(|error| DocumentError::part(id, error))?;
        if !preserves_part_fields(&raw, &canonical) {
            return Err(DocumentError::invalid(
                "embedded part",
                "contains unsupported metadata that cannot be preserved",
            ));
        }
        Ok(part)
    }

    /// Clone the editable root definition without baking any formulas or global
    /// bindings. Multi-definition projects and bound components are deliberately
    /// outside this file-exchange lane.
    pub fn editable_root_part(&self) -> Result<Part, DocumentError> {
        let component = self.component(self.root())?;
        let ComponentKind::Part {
            part,
            parameter_bindings,
        } = &component.body
        else {
            return Err(DocumentError::NotPart(component.id));
        };
        if self.components().len() != 1 || !parameter_bindings.is_empty() {
            return Err(DocumentError::invalid(
                "part document",
                "editing requires one root part with no document parameter bindings",
            ));
        }
        let mut result = (**part).clone();
        result.base_dir = self.base_dir.clone();
        Ok(result)
    }

    /// Parse a document or legacy part JSON. String imports resolve STEP paths
    /// against the process directory until written or anchored by a file import.
    pub fn from_json(text: &str) -> Result<Self, DocumentError> {
        Self::parse(text, true)
    }

    fn parse(text: &str, allow_legacy: bool) -> Result<Self, DocumentError> {
        check_size(text.len())?;
        let header: Value = serde_json::from_str(text)?;
        if let Some(format) = header.get("format") {
            if format.as_str() != Some(FORMAT) {
                return Err(DocumentError::Format(format.to_string()));
            }
            let version = header
                .get("schema_version")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| {
                    DocumentError::invalid("schema_version", "expected a positive u32")
                })?;
            if version != VERSION {
                return Err(DocumentError::Version(version));
            }
            drop(header);
            let project: Project = serde_json::from_str(text)?;
            let doc = Self {
                project,
                base_dir: None,
            };
            doc.validate()?;
            Ok(doc)
        } else if allow_legacy && header.get("features").is_some() {
            drop(header);
            let part = Part::from_json(text).map_err(|e| DocumentError::part(ComponentId(1), e))?;
            Self::import_part(part)
        } else {
            let message = if allow_legacy {
                "missing document format or standalone features"
            } else {
                "expected a canonical qubite-cad-document wrapper"
            };
            Err(DocumentError::Format(message.into()))
        }
    }

    /// Wrap a standalone part, preserving feature IDs, expressions and rollback.
    /// An existing source file is never overwritten by the import.
    pub fn import_part(part: Part) -> Result<Self, DocumentError> {
        let base_dir = part.base_dir.clone();
        let name = match super::check_name("document.name", &part.name) {
            Ok(()) => part.name.clone(),
            Err(_) => "Imported part".into(),
        };
        let part = normalize_part(ComponentId(1), part)?;
        let mut doc = Self::singleton(
            name,
            ComponentKind::Part {
                part: Box::new(part),
                parameter_bindings: Default::default(),
            },
        )?;
        doc.base_dir = base_dir;
        Ok(doc)
    }

    /// Add a reusable part definition. If it came from another directory,
    /// its STEP paths are rebased to the document directory.
    pub fn add_part(
        &mut self,
        name: impl Into<String>,
        part: Part,
    ) -> Result<ComponentId, DocumentError> {
        let id = ComponentId(self.project.next_component_id);
        let part = self.contextualize_part(id, part)?;
        self.add_component(
            name.into(),
            ComponentKind::Part {
                part: Box::new(part),
                parameter_bindings: Default::default(),
            },
        )
    }

    /// Edit a reusable definition in place. All of its occurrences keep their
    /// IDs and will rebuild against the new part; broken bindings are rejected.
    pub fn replace_part(&mut self, id: ComponentId, definition: Part) -> Result<(), DocumentError> {
        let mut candidate = self.component(id)?.clone();
        let ComponentKind::Part { part, .. } = &mut candidate.body else {
            return Err(DocumentError::NotPart(id));
        };
        **part = self.contextualize_part(id, definition)?;
        Self::validate_bindings(&candidate, &super::resolve_params(self.parameters())?)?;
        *self.component_mut(id)? = candidate;
        Ok(())
    }

    fn contextualize_part(&self, id: ComponentId, part: Part) -> Result<Part, DocumentError> {
        let mut part = normalize_part(id, part)?;
        if part.base_dir.is_some() && has_relative_step(&part) {
            let dst = match &self.base_dir {
                Some(base) => base.clone(),
                None => std::env::current_dir().map_err(|e| io(Path::new("."), e))?,
            };
            part.rebase_step_paths(&dst);
        }
        part.base_dir = None;
        Ok(part)
    }

    /// Return the serialized document with paths relative to its current
    /// import directory. Use save_new when writing into another directory.
    pub fn to_json(&self) -> Result<String, DocumentError> {
        self.validate()?;
        let text = serde_json::to_string_pretty(&self.project)?;
        check_size(text.len())?;
        Ok(text)
    }

    /// Build a copy whose relative asset paths resolve from the output directory.
    pub(crate) fn rebased_for_file(&self, path: &Path) -> Result<Self, DocumentError> {
        let target_base = parent(path)?;
        let mut output = self.clone();
        for c in &mut output.project.components {
            if let ComponentKind::Part { part, .. } = &mut c.body {
                part.base_dir = self.base_dir.clone();
                if has_relative_step(part) {
                    // Establish the original context explicitly so a cwd error
                    // cannot silently change the target of an asset.
                    if part.base_dir.is_none() {
                        part.base_dir =
                            Some(std::env::current_dir().map_err(|e| io(Path::new("."), e))?);
                    }
                    part.rebase_step_paths(&target_base);
                }
            }
        }
        output.base_dir = Some(target_base);
        Ok(output)
    }

    /// Atomically create a new project file (never overwrite). Relative STEP
    /// references remain pointed at their original files, not a copied asset.
    pub fn save_new(&self, path: &Path) -> Result<(), DocumentError> {
        let json = self.rebased_for_file(path)?.to_json()?;
        let mut pending = TempFile::create(path).map_err(|e| io(path, e))?;
        let file = pending.file_mut();
        file.write_all(json.as_bytes()).map_err(|e| io(path, e))?;
        file.flush().map_err(|e| io(path, e))?;
        file.sync_all().map_err(|e| io(path, e))?;
        // The atomic link fails with AlreadyExists if another process won.
        // TempFile drops the staging name whether or not publication works.
        fs::hard_link(pending.path(), path).map_err(|e| io(path, e))?;
        Ok(())
    }
}

fn preserves_part_fields(source: &Value, normalized: &Value) -> bool {
    match (source, normalized) {
        (Value::Object(a), Value::Object(b)) => a.iter().all(|(key, value)| {
            b.get(key).map_or_else(
                || match key.as_str() {
                    // The writer omits these known empty/default fields.
                    "parameters" => value.as_object().is_some_and(|p| p.is_empty()),
                    "holes" => value.as_array().is_some_and(|p| p.is_empty()),
                    "enabled" => value == &Value::Bool(true),
                    "name" | "folder" | "plane" | "material" | "rollback" | "scale" => {
                        value.is_null()
                    }
                    _ => false,
                },
                |normalized| preserves_part_fields(value, normalized),
            )
        }),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| preserves_part_fields(a, b))
        }
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        _ => source == normalized,
    }
}

fn check_size(size: usize) -> Result<(), DocumentError> {
    if size > MAX_DOCUMENT_BYTES {
        return Err(DocumentError::Limit("document bytes", MAX_DOCUMENT_BYTES));
    }
    Ok(())
}

fn normalize_part(id: ComponentId, source: Part) -> Result<Part, DocumentError> {
    let base = source.base_dir.clone();
    let json = source.to_json().map_err(|e| DocumentError::part(id, e))?;
    let mut part = Part::from_json(&json).map_err(|e| DocumentError::part(id, e))?;
    part.base_dir = base;
    Ok(part)
}

fn has_relative_step(part: &Part) -> bool {
    part.features.iter().any(|f| {
        matches!(&f.kind,
            FeatureKind::Step { path, .. } if Path::new(path).is_relative()
        )
    })
}

pub(super) mod part_json {
    use super::*;

    pub fn serialize<S: Serializer>(part: &Part, serializer: S) -> Result<S::Ok, S::Error> {
        part.to_value()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<Part>, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Part::from_json(&value.to_string())
            .map(Box::new)
            .map_err(serde::de::Error::custom)
    }
}

//! Keep a canonical root-Part document as the source of truth for file storage.

use crate::document::{ComponentKind, Document, DocumentError, is_project_path};

use super::*;

pub(super) struct PartDocument {
    document: Document,
    source_text: String,
}

fn document_error(error: DocumentError) -> CadError {
    match error {
        DocumentError::Io { path, source } => CadError::Io { path, source },
        other => CadError::InvalidParameter(other.to_string()),
    }
}

impl QcApp {
    pub(super) fn open_project_file(&mut self, path: &Path) -> Result<(), CadError> {
        let (document, source_text) = match Document::open_project(path) {
            Ok(project) => project,
            Err(error) => return self.fail(document_error(error)),
        };
        let root = document
            .component(document.root())
            .map_err(document_error)?;
        if matches!(root.body, ComponentKind::Assembly { .. }) {
            return self.open_assembly_document(path, document);
        }
        let part = match document.editable_root_part() {
            Ok(part) => part,
            Err(error) => return self.fail(document_error(error)),
        };
        self.replace_part(part, true)?;
        self.part_document = Some(PartDocument {
            document,
            source_text,
        });
        self.set_paths_for(path);
        self.part_path = Some(path.to_path_buf());
        self.remember_recent(path);
        Ok(())
    }

    pub(super) fn save_project_part(&mut self, path: &Path) -> Result<(), CadError> {
        let state = self.part_document.as_ref().ok_or_else(|| {
            CadError::InvalidParameter("нет открытого документа .qcad.json".into())
        })?;
        if !is_project_path(path) {
            return Err(CadError::InvalidParameter(
                "Укажите путь .qcad.json: формат документа нельзя заменить на part.json".into(),
            ));
        }
        if self
            .last_report
            .as_ref()
            .is_none_or(|report| report.failed_at.is_some() || report.solid.is_none())
        {
            return Err(CadError::InvalidParameter(
                "Нельзя сохранить .qcad.json с неполным телом".into(),
            ));
        }
        let part = self
            .part
            .clone()
            .ok_or_else(|| CadError::InvalidParameter("нет открытой детали".into()))?;
        let current = self.part_path.as_deref();
        let same_target = current.is_some_and(|current| {
            path == current
                || fs::canonicalize(current)
                    .ok()
                    .zip(fs::canonicalize(path).ok())
                    .is_some_and(|(a, b)| a == b)
        });
        let at_path = |source| CadError::Io {
            path: path.to_path_buf(),
            source,
        };
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(at_path)?;
        let mut document = state.document.clone();
        let root = document.root();
        document.replace_part(root, part).map_err(document_error)?;
        let document = document.rebased_for_file(path).map_err(document_error)?;
        let source_text = document.to_json().map_err(document_error)?;
        let saved_part = document.editable_root_part().map_err(document_error)?;

        if same_target {
            // Check the bound, ordinary file after taking the same cooperative
            // sidecar lock used by other Qubite file writers.
            let _guard = atomic::PartLock::acquire(path).map_err(|error| {
                CadError::InvalidParameter(format!("Нельзя сохранить документ: {error}"))
            })?;
            let metadata = fs::symlink_metadata(path).map_err(at_path)?;
            if !metadata.file_type().is_file() {
                return Err(CadError::InvalidParameter(
                    "Документ не является обычным файлом; сохраните новую копию".into(),
                ));
            }
            let (_, actual) = Document::open_project(path).map_err(|error| {
                CadError::InvalidParameter(format!(
                    "Файл больше не совпадает с открытым документом: {error}. Сохраните новую копию"
                ))
            })?;
            if actual != state.source_text {
                return Err(CadError::InvalidParameter(
                    "Файл изменён после открытия. Сохраните новую копию или перечитайте документ"
                        .into(),
                ));
            }
            atomic::write_bytes(path, source_text.as_bytes()).map_err(at_path)?;
        } else {
            // Save As cannot overwrite a different document (including symlinks).
            atomic::write_bytes_new(path, source_text.as_bytes()).map_err(at_path)?;
        }

        // Rebase the editable model and its wrapper together only after success.
        self.set_paths_for(path);
        self.part_path = Some(path.to_path_buf());
        self.part = Some(saved_part);
        self.part_document = Some(PartDocument {
            document,
            source_text,
        });
        self.pending_restore = None;
        self.unsaved = false;
        self.autosaved_seq = self.change_seq;
        self.last_autosave_time = self.now_secs();
        self.remember_recent(path);
        self.status = Status::Ok(format!(".qcad.json сохранён: {}", path.display()));
        Ok(())
    }
}

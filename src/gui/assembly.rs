//! Native placement workspace. It does not expose part printing/export or solve joints.

use crate::document::{
    AssemblyEdit, AssemblyEditResult, AssemblySession, ComponentId, ComponentKind, Document,
    DocumentError, InstanceId, Pose,
};

use super::*;

mod embedding;
use embedding::EmbedDraft;
mod insertion;
use insertion::InsertPlacement;

const MAX_VIEW_LEAVES: usize = 64;
const MAX_VIEW_VERTICES: usize = 500_000;
pub(super) type Bounds = ([f32; 3], [f32; 3]);

pub(super) struct AssemblyWorkspace {
    session: AssemblySession,
    leaves: Vec<Leaf>,
    selected: Option<Vec<InstanceId>>,
    xyz: [String; 3],
    insertion: Option<InsertPlacement>,
    embedding: Option<EmbedDraft>,
    pub(super) bounds: Option<Bounds>,
}

struct Leaf {
    path: Vec<InstanceId>,
    parent: ComponentId,
    instance: InstanceId,
    names: Vec<String>,
    local: Pose,
    world: Pose,
    bounds: Bounds,
}

fn document_error(err: DocumentError) -> CadError {
    match err {
        DocumentError::Io { path, source } => CadError::Io { path, source },
        other => CadError::InvalidParameter(other.to_string()),
    }
}

fn leaf_geometry(
    session: &AssemblySession,
) -> Result<(Vec<Leaf>, MeshData, Option<Bounds>), CadError> {
    let doc = session.document();
    if doc.occurrences().map_err(document_error)?.len() > MAX_VIEW_LEAVES {
        return Err(CadError::InvalidParameter(format!(
            "Нативный просмотр поддерживает до {MAX_VIEW_LEAVES} размещённых деталей"
        )));
    }
    let built = doc.build_bodies().map_err(document_error)?;
    let mut mesh = MeshData::default();
    let mut leaves = Vec::new();
    let mut combined: Option<Bounds> = None;
    for body in built {
        let path = body.occurrence.path;
        let mut parent = doc.root();
        let mut names = Vec::new();
        let mut placement = None;
        for id in &path {
            let component = doc.component(parent).map_err(document_error)?;
            let ComponentKind::Assembly { instances } = &component.body else {
                return Err(CadError::InvalidParameter(
                    "путь не является размещением".into(),
                ));
            };
            let instance = instances
                .iter()
                .find(|i| i.id == *id)
                .ok_or_else(|| document_error(DocumentError::UnknownInstance(*id)))?;
            names.push(instance.name.clone());
            placement = Some((parent, instance.id, instance.pose));
            parent = instance.component;
        }
        let (parent, instance, local) =
            placement.ok_or_else(|| CadError::InvalidParameter("нет размещения детали".into()))?;
        let stats = ModelStats::from_solid(&body.solid);
        let item = MeshData::from_solid(&body.solid, stats.tolerance)?;
        if mesh.positions.len() + item.positions.len() > MAX_VIEW_VERTICES {
            return Err(CadError::Viewport(format!(
                "Сборка превышает лимит {MAX_VIEW_VERTICES} вершин"
            )));
        }
        let offset = mesh.positions.len() as u32;
        mesh.positions.extend(item.positions);
        mesh.normals.extend(item.normals);
        mesh.indices
            .extend(item.indices.into_iter().map(|index| index + offset));
        if let Some((lo, hi)) = &mut combined {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(stats.bbox.0[axis]);
                hi[axis] = hi[axis].max(stats.bbox.1[axis]);
            }
        } else {
            combined = Some(stats.bbox);
        }
        leaves.push(Leaf {
            path,
            parent,
            instance,
            names,
            local,
            world: body.occurrence.world_pose,
            bounds: stats.bbox,
        });
    }
    Ok((leaves, mesh, combined))
}

impl AssemblyWorkspace {
    pub(super) fn document(&self) -> &Document {
        self.session.document()
    }

    fn selected_leaf(&self) -> Option<&Leaf> {
        let selected = self.selected.as_ref()?;
        self.leaves.iter().find(|leaf| &leaf.path == selected)
    }

    pub(super) fn selected_bounds(&self) -> Option<Bounds> {
        self.selected_leaf().map(|leaf| leaf.bounds)
    }

    fn select(&mut self, path: Vec<InstanceId>) {
        self.selected = Some(path);
        if let Some(leaf) = self.selected_leaf() {
            self.xyz = leaf.local.translation_mm.map(|v| v.to_string());
        }
    }

    fn pose_edit(&self) -> Result<AssemblyEdit, CadError> {
        let leaf = self
            .selected_leaf()
            .ok_or_else(|| CadError::InvalidParameter("выберите размещение".into()))?;
        let mut pose = leaf.local;
        for (i, input) in self.xyz.iter().enumerate() {
            pose.translation_mm[i] = input
                .trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| {
                    CadError::InvalidParameter(format!(
                        "{}: введите конечное число (мм)",
                        ["X", "Y", "Z"][i]
                    ))
                })?;
        }
        Ok(AssemblyEdit::SetPose {
            parent: leaf.parent,
            instance: leaf.instance,
            pose,
        })
    }
}

impl QcApp {
    pub(super) fn open_assembly_document(
        &mut self,
        path: &Path,
        doc: Document,
    ) -> Result<(), CadError> {
        self.install_assembly(Some(path), doc)
    }

    pub(super) fn new_assembly_document(&mut self) -> Result<(), CadError> {
        let doc = Document::new_assembly("Новая сборка").map_err(document_error)?;
        self.install_assembly(None, doc)
    }

    fn install_assembly(&mut self, path: Option<&Path>, doc: Document) -> Result<(), CadError> {
        let candidate = (|| {
            let session = AssemblySession::new(doc).map_err(document_error)?;
            let (leaves, mesh, bounds) = leaf_geometry(&session)?;
            Ok((
                AssemblyWorkspace {
                    session,
                    leaves,
                    selected: None,
                    xyz: Default::default(),
                    insertion: None,
                    embedding: None,
                    bounds,
                },
                mesh,
            ))
        })();
        let (assembly, mesh) = match candidate {
            Ok(built) => built,
            Err(error) => return self.fail(error),
        };
        self.clear_studio_project();
        if let Some(bbox) = assembly.bounds {
            self.camera.fit(bbox);
        }
        let count = assembly.leaves.len();
        self.assembly = Some(assembly);
        self.palette_open = false;
        self.mesh = Some(mesh);
        if let Some(path) = path {
            self.path_input = path.display().to_string();
            self.part_path = Some(path.to_path_buf());
            self.remember_recent(path);
        } else {
            self.unsaved = true;
        }
        self.status = Status::Ok(format!("Сборка: {count} размещённых деталей"));
        Ok(())
    }

    fn apply_assembly_edit(&mut self, edit: AssemblyEdit) -> Result<(), CadError> {
        let Some(workspace) = self.assembly.as_mut() else {
            return Ok(());
        };
        let mut candidate = workspace.session.clone();
        let results = candidate
            .apply_batch(vec![edit])
            .map_err(|e| CadError::InvalidParameter(e.to_string()))?;
        let selected = match &results[..] {
            [AssemblyEditResult::Insert { instance }] => Some(*instance),
            _ => None,
        };
        self.commit_assembly_session(candidate, selected)
    }

    fn commit_assembly_session(
        &mut self,
        candidate: AssemblySession,
        selected: Option<InstanceId>,
    ) -> Result<(), CadError> {
        let (leaves, mesh, bounds) = leaf_geometry(&candidate)?;
        let Some(workspace) = &mut self.assembly else {
            return Ok(());
        };
        let added_geometry = leaves.len() > workspace.leaves.len();
        if let Some(instance) = selected {
            workspace.selected = Some(vec![instance]);
        }
        workspace.session = candidate;
        workspace.leaves = leaves;
        workspace.bounds = bounds;
        if let Some(path) = workspace.selected.clone() {
            workspace.select(path);
        }
        if added_geometry && let Some(bounds) = bounds {
            self.camera.fit(bounds);
        }
        self.mesh = Some(mesh);
        self.frame_camera = None;
        self.dirty = true;
        self.unsaved = true;
        self.status = Status::Ok("Размещение обновлено".into());
        Ok(())
    }

    pub(super) fn save_assembly_copy(&mut self, target: &Path) -> Result<(), CadError> {
        let Some(workspace) = self.assembly.as_ref() else {
            return Ok(());
        };
        if !crate::document::is_project_path(target) {
            return Err(CadError::InvalidParameter(
                "укажите новое имя в формате .qcad.json".into(),
            ));
        }
        // Never overwrite or fall back to a partial geometry export.
        workspace
            .document()
            .save_new(target)
            .map_err(document_error)?;
        self.part_path = Some(target.to_path_buf());
        self.path_input = target.display().to_string();
        self.unsaved = false;
        self.remember_recent(target);
        self.status = Status::Ok(format!("Сохранена копия сборки: {}", target.display()));
        Ok(())
    }

    pub(super) fn draw_assembly(&mut self, ui: &mut egui::Ui) {
        let mut action = PanelAction::None;
        let mut edit = None;
        let mut open_insert = false;
        let mut open_embed = false;
        let embedding_open = self
            .assembly
            .as_ref()
            .is_some_and(|workspace| workspace.embedding.is_some());
        let insertion_open = self
            .assembly
            .as_ref()
            .is_some_and(|workspace| workspace.insertion.is_some());
        egui::Panel::top("qc-assembly-toolbar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Сборка");
                if ui.button("Новая сборка").clicked() {
                    action = PanelAction::NewAssembly;
                }
                if ui.button("Открыть файл…").clicked() {
                    action = PanelAction::OpenDialog;
                }
                if ui.button("Сохранить новую копию…").clicked() {
                    action = PanelAction::SaveAsDialog;
                }
                if ui.button("Перечитать").clicked() {
                    action = PanelAction::Reload;
                }
                ui.separator();
                let can_insert = self.dialog == Dialog::None
                    && !insertion_open
                    && !embedding_open
                    && self
                        .assembly
                        .as_ref()
                        .is_some_and(AssemblyWorkspace::can_insert_part);
                open_insert = ui
                    .add_enabled(can_insert, egui::Button::new("Вставить деталь…"))
                    .clicked();
                open_embed = ui
                    .add_enabled(
                        self.dialog == Dialog::None && !insertion_open && !embedding_open,
                        egui::Button::new("Встроить деталь…"),
                    )
                    .clicked();
                ui.separator();
                if ui.button("Отменить размещение").clicked() {
                    edit = Some(AssemblyEdit::Undo {});
                }
                if ui.button("Повторить размещение").clicked() {
                    edit = Some(AssemblyEdit::Redo {});
                }
            });
        });
        egui::Panel::bottom("qc-assembly-status").show(ui, |ui| match &self.status {
            Status::Error(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            Status::Ok(message) => {
                ui.label(message);
            }
            Status::Empty => {}
        });
        let mut selection = None;
        let mut apply = false;
        egui::Panel::left("qc-assembly-tree")
            .resizable(true)
            .default_size(300.0)
            .show(ui, |ui| {
                let Some(workspace) = &mut self.assembly else {
                    return;
                };
                ui.heading(workspace.document().name());
                ui.label(format!("Размещения · {}", workspace.leaves.len()));
                egui::ScrollArea::vertical()
                    .max_height(ui.available_height() * 0.53)
                    .show(ui, |ui| {
                        for leaf in &workspace.leaves {
                            let path_ids = leaf
                                .path
                                .iter()
                                .map(|id| id.0.to_string())
                                .collect::<Vec<_>>()
                                .join("/");
                            ui.push_id(&leaf.path, |ui| {
                                if ui
                                    .selectable_label(
                                        workspace.selected.as_ref() == Some(&leaf.path),
                                        format!("{} · #{path_ids}", leaf.names.join(" › ")),
                                    )
                                    .clicked()
                                {
                                    selection = Some(leaf.path.clone());
                                }
                            });
                        }
                    });
                ui.separator();
                if let Some(leaf) = workspace.selected_leaf() {
                    ui.label("Положение в координатах родителя, мм");
                    ui.weak(format!(
                        "В мире: X {:.3}   Y {:.3}   Z {:.3}",
                        leaf.world.translation_mm[0],
                        leaf.world.translation_mm[1],
                        leaf.world.translation_mm[2]
                    ));
                    if leaf.path.len() > 1 {
                        ui.weak("Правка действует на все экземпляры родительской сборки.");
                    }
                    for (i, label) in ["X (мм)", "Y (мм)", "Z (мм)"].into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(label);
                            ui.add(
                                egui::TextEdit::singleline(&mut workspace.xyz[i])
                                    .id_salt(("assembly-xyz", i))
                                    .desired_width(100.0),
                            );
                        });
                    }
                    apply = ui.button("Применить XYZ").clicked();
                } else {
                    ui.weak("Выберите размещение. Вращение сохраняется при правке XYZ.");
                }
            });
        if let Some(workspace) = &mut self.assembly {
            if let Some(path) = selection {
                workspace.select(path);
            }
            if apply {
                match workspace.pose_edit() {
                    Ok(pose) => edit = Some(pose),
                    Err(error) => self.status = Status::Error(error.to_string()),
                }
            }
        }
        egui::CentralPanel::default().show(ui, |ui| {
            let view = self.viewport_panel(ui);
            if view != PanelAction::None {
                action = view;
            }
        });
        if open_embed && let Some(workspace) = &mut self.assembly {
            workspace.embedding = Some(EmbedDraft::default());
        }
        if embedding_open || open_embed {
            self.embed_ui(ui.ctx());
            self.flush_close(ui.ctx());
            return;
        }
        if open_insert && let Some(workspace) = &mut self.assembly {
            workspace.insertion = Some(InsertPlacement::default());
        }
        if (insertion_open || open_insert)
            && let Some(workspace) = &mut self.assembly
        {
            let new_edit = workspace.insertion_ui(ui.ctx());
            if let Some(new_edit) = new_edit {
                ui.ctx().request_repaint();
                match self.apply_assembly_edit(new_edit) {
                    Ok(()) => {
                        if let Some(workspace) = &mut self.assembly {
                            workspace.insertion = None;
                        }
                    }
                    Err(error) => {
                        if let Some(draft) = self
                            .assembly
                            .as_mut()
                            .and_then(|workspace| workspace.insertion.as_mut())
                        {
                            draft.error = Some(error.to_string());
                        }
                    }
                }
            }
            self.flush_close(ui.ctx());
            return;
        }
        let dialog = self.dialog_ui(ui.ctx());
        if dialog != PanelAction::None {
            action = dialog;
        }
        if self.dialog == Dialog::None && !ui.ctx().egui_wants_keyboard_input() {
            let shortcut = self.shortcut_action(ui.ctx());
            match shortcut {
                PanelAction::OpenDialog
                | PanelAction::SaveDefault
                | PanelAction::ResetCamera
                | PanelAction::Reload
                | PanelAction::Quit
                    if action == PanelAction::None =>
                {
                    action = shortcut
                }
                PanelAction::Undo => edit = Some(AssemblyEdit::Undo {}),
                PanelAction::Redo => edit = Some(AssemblyEdit::Redo {}),
                _ => {}
            }
        }
        if self.dialog == Dialog::None
            && let Some(edit) = edit
            && let Err(error) = self.apply_assembly_edit(edit)
        {
            self.status = Status::Error(error.to_string());
        }
        self.run_action(action, ui.ctx());
        self.flush_close(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

    struct Ui {
        app: QcApp,
        ctx: egui::Context,
        frame: FullOutput,
    }

    impl Ui {
        fn pass(&mut self, events: Vec<Event>) {
            self.frame = self.ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1250., 850.))),
                    events,
                    ..Default::default()
                },
                |ui| self.app.draw(ui),
            );
            self.frame.textures_delta.clear();
        }

        fn idle(&mut self) {
            self.pass(vec![]);
            self.pass(vec![]);
        }

        fn click(&mut self, text: &str) {
            fn find(shape: &Shape, text: &str) -> Option<Pos2> {
                match shape {
                    Shape::Text(t) if t.galley.text() == text => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    Shape::Vec(inner) => inner.iter().find_map(|s| find(s, text)),
                    _ => None,
                }
            }
            let pos = self
                .frame
                .shapes
                .iter()
                .filter_map(|s| find(&s.shape, text).filter(|p| s.clip_rect.contains(*p)))
                .next_back()
                .unwrap_or_else(|| panic!("missing visible label {text:?}"));
            self.pass(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.pass(vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }]);
            }
            self.idle();
        }

        fn key(&mut self, key: Key, mods: Modifiers) {
            let press = |pressed| Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: mods,
            };
            self.pass(vec![Event::ModifiersChanged(mods), press(true)]);
            self.pass(vec![press(false), Event::ModifiersChanged(Modifiers::NONE)]);
        }

        fn replace_text(&mut self, before: &str, after: &str) {
            self.click(before);
            self.key(Key::A, Modifiers::COMMAND);
            self.pass(vec![Event::Text(after.to_string())]);
            self.idle();
        }
    }

    #[test]
    fn native_assembly_pointer_select_edit_undo_save_reopen() {
        let marker = format!(
            "qc-native-assembly-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(marker);
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("shelf.qcad.json");
        let copy = dir.join("assembly-copy.qcad.json");
        let fixture = include_str!("../../examples/documents/wall-shelf.qcad.json");
        std::fs::write(&source, fixture).unwrap();
        let mut ui = Ui {
            app: QcApp::new(Some(source.clone())),
            ctx: egui::Context::default(),
            frame: FullOutput::default(),
        };
        ui.idle();
        assert_eq!(ui.app.assembly.as_ref().unwrap().leaves.len(), 3);
        assert!(ui.app.part.is_none());
        assert!(ui.app.mesh.as_ref().is_some_and(|mesh| !mesh.is_empty()));
        ui.click("Правая опора · #3");
        let selected = ui.app.assembly.as_ref().unwrap().selected_leaf().unwrap();
        let old_bounds = selected.bounds;
        assert_eq!(selected.path, [InstanceId(3)]);
        assert_eq!(selected.local.translation_mm, [55., 0., -18.]);
        ui.replace_text("55", "80.25");
        ui.click("Применить XYZ");
        let moved = ui.app.assembly.as_ref().unwrap().selected_leaf().unwrap();
        assert_eq!(moved.local.translation_mm, [80.25, 0., -18.]);
        assert!((moved.bounds.0[0] - old_bounds.0[0] - 25.25).abs() < 0.001);
        assert_eq!(
            ui.app.assembly.as_ref().unwrap().leaves[1]
                .world
                .translation_mm[0],
            -55.
        );
        assert!(ui.app.has_unsaved_changes());
        ui.click("Перечитать");
        assert!(ui.app.pending_unsaved().is_some());
        ui.click("Отмена");
        assert!(ui.app.pending_unsaved().is_none());
        ui.click("Отменить размещение");
        assert_eq!(
            ui.app
                .assembly
                .as_ref()
                .unwrap()
                .selected_leaf()
                .unwrap()
                .world
                .translation_mm[0],
            55.
        );
        ui.click("Повторить размещение");
        assert_eq!(
            ui.app
                .assembly
                .as_ref()
                .unwrap()
                .selected_leaf()
                .unwrap()
                .world
                .translation_mm[0],
            80.25
        );
        ui.click("Сохранить новую копию…");
        ui.click("Сохранить");
        assert!(copy.is_file(), "{:?}", ui.app.status);
        assert!(!ui.app.has_unsaved_changes());
        assert_eq!(std::fs::read_to_string(&source).unwrap(), fixture);
        let reopened = QcApp::new(Some(copy.clone()));
        let placed = &reopened.assembly.as_ref().unwrap().leaves[2];
        assert_eq!(placed.path, [InstanceId(3)]);
        assert_eq!(placed.world.translation_mm[0], 80.25);
        assert!((placed.bounds.0[0] - old_bounds.0[0] - 25.25).abs() < 0.001);
        assert!(ui.app.save_assembly_copy(&copy).is_err());
        let broken = dir.join("broken.qcad.json");
        let mut incomplete: serde_json::Value = serde_json::from_str(fixture).unwrap();
        incomplete["components"][2]["body"]["part"]["features"][1] =
            serde_json::json!({"id":2,"type":"step","path":"missing.stp"});
        std::fs::write(&broken, incomplete.to_string()).unwrap();
        assert!(ui.app.load_part(&broken).is_err());
        assert_eq!(ui.app.part_path.as_deref(), Some(copy.as_path()));
        assert_eq!(
            ui.app
                .assembly
                .as_ref()
                .unwrap()
                .selected_leaf()
                .unwrap()
                .world
                .translation_mm[0],
            80.25
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn native_assembly_save_new_keeps_relative_step_asset() {
        let marker = format!(
            "qc-native-assembly-step-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(marker);
        let source = dir.join("source");
        let target = dir.join("target");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let asset = source.join("linked.step");
        let fixture = include_str!("../../examples/documents/wall-shelf.qcad.json");
        let mut model: serde_json::Value = serde_json::from_str(fixture).unwrap();
        let shelf = Part::from_json(&model["components"][1]["body"]["part"].to_string())
            .unwrap()
            .evaluate()
            .unwrap();
        crate::io::export_step(&shelf, &asset).unwrap();
        model["components"][1]["body"]["part"]["features"] =
            serde_json::json!([{"id":1,"type":"step","path":"linked.step"}]);
        let original = source.join("shelf.qcad.json");
        let copy = target.join("copy.qcad.json");
        std::fs::write(&original, model.to_string()).unwrap();
        let mut app = QcApp::new(Some(original));
        let before = app.assembly.as_ref().unwrap().leaves[0].bounds;
        app.save_assembly_copy(&copy).unwrap();
        let reopened = QcApp::new(Some(copy.clone()));
        let placed = &reopened.assembly.as_ref().unwrap().leaves[0];
        assert_eq!(placed.bounds, before);
        let copied: serde_json::Value =
            serde_json::from_slice(&std::fs::read(copy).unwrap()).unwrap();
        let path = copied["components"][1]["body"]["part"]["features"][0]["path"]
            .as_str()
            .unwrap();
        assert_eq!(
            std::fs::canonicalize(target.join(path)).unwrap(),
            std::fs::canonicalize(asset).unwrap()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn native_inserts_existing_definition_via_dialog_with_stable_identity() {
        let marker = format!(
            "qc-insert-assembly-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(marker);
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("shelf.qcad.json");
        let copy = dir.join("assembly-copy.qcad.json");
        let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../examples/documents/wall-shelf.qcad.json"
        ))
        .unwrap();
        let mut broken = fixture["components"][2].clone();
        broken["id"] = serde_json::json!(4);
        broken["name"] = serde_json::json!("Недоступная деталь");
        broken["body"]["part"]["features"] =
            serde_json::json!([{"id":1,"type":"step","path":"missing-fixture.step"}]);
        fixture["components"].as_array_mut().unwrap().push(broken);
        fixture["next_component_id"] = serde_json::json!(5);
        let fixture = fixture.to_string();
        std::fs::write(&source, &fixture).unwrap();
        let mut ui = Ui {
            app: QcApp::new(Some(source.clone())),
            ctx: egui::Context::default(),
            frame: FullOutput::default(),
        };
        ui.idle();
        let before = ui.app.assembly.as_ref().unwrap().leaves[2].bounds;
        let old_mesh = ui.app.mesh.clone();
        ui.click("Вставить деталь…");
        ui.click("Выберите определение");
        ui.click("Недоступная деталь · компонент #4");
        ui.click("Добавить в сборку");
        let unchanged = ui.app.assembly.as_ref().unwrap();
        assert_eq!(unchanged.leaves.len(), 3);
        assert!(
            unchanged
                .insertion
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("missing-fixture.step"))
        );
        assert_eq!(
            unchanged
                .document()
                .inspect_assembly()
                .unwrap()
                .next_instance_id,
            InstanceId(4)
        );
        assert_eq!(ui.app.mesh, old_mesh);
        assert!(!ui.app.has_unsaved_changes());
        ui.click("Недоступная деталь · компонент #4");
        ui.click("Опора · компонент #3");
        ui.replace_text("X · 0", "bogus");
        ui.click("Добавить в сборку");
        let unchanged = ui.app.assembly.as_ref().unwrap();
        assert_eq!(unchanged.leaves.len(), 3);
        assert!(unchanged.insertion.as_ref().unwrap().error.is_some());
        assert_eq!(ui.app.mesh, old_mesh);
        assert!(!ui.app.has_unsaved_changes());

        ui.replace_text("bogus", "110.25");
        ui.replace_text("Y · 0", "-8");
        ui.replace_text("Z · 0", "-18");
        ui.click("Добавить в сборку");
        let workspace = ui.app.assembly.as_ref().unwrap();
        assert!(workspace.insertion.is_none());
        assert_eq!(workspace.document().components().len(), 4);
        assert_eq!(workspace.leaves.len(), 4);
        let new_leaf = workspace.selected_leaf().unwrap();
        assert_eq!(new_leaf.path, [InstanceId(4)]);
        assert_eq!(new_leaf.world.translation_mm, [110.25, -8., -18.]);
        let actual_bounds = new_leaf.bounds;
        assert!((actual_bounds.0[0] - before.0[0] - 55.25).abs() < 0.001);
        assert!((actual_bounds.0[1] - before.0[1] + 8.0).abs() < 0.001);
        assert_eq!(workspace.leaves[2].bounds, before);
        assert!(ui.app.mesh.as_ref().unwrap().positions.len() > old_mesh.unwrap().positions.len());
        assert!(ui.app.has_unsaved_changes());

        ui.click("Отменить размещение");
        assert_eq!(ui.app.assembly.as_ref().unwrap().leaves.len(), 3);
        ui.click("Повторить размещение");
        assert_eq!(
            ui.app
                .assembly
                .as_ref()
                .unwrap()
                .selected_leaf()
                .unwrap()
                .path,
            [InstanceId(4)]
        );
        ui.click("Сохранить новую копию…");
        ui.click("Сохранить");
        assert_eq!(std::fs::read_to_string(source).unwrap(), fixture);
        let reopened = QcApp::new(Some(copy.clone()));
        let built = &reopened.assembly.as_ref().unwrap().leaves[3];
        assert_eq!(built.path, [InstanceId(4)]);
        assert_eq!(built.bounds, actual_bounds);
        let persisted = Document::from_file(&copy).unwrap();
        assert_eq!(
            persisted.inspect_assembly().unwrap().next_instance_id,
            InstanceId(5)
        );
        let root = persisted.component(persisted.root()).unwrap();
        let ComponentKind::Assembly { instances } = &root.body else {
            panic!("root changed")
        };
        assert_eq!(instances[2].component, instances[3].component);
        assert_eq!(instances[3].component, ComponentId(3));
        assert_ne!(instances[2].id, instances[3].id);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn native_creates_assembly_and_embeds_a_standalone_part() {
        let marker = format!(
            "qc-create-assembly-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(marker);
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("mount.part.json");
        let bad = dir.join("linked.part.json");
        let saved = dir.join("new.qcad.json");
        let input = r#"{"schema_version":2,"name":"Embedded bracket","units":"mm","parameters":{"width":24},"features":[{"id":7,"type":"box","size":["width",12,5]}]}"#;
        std::fs::write(&source, input).unwrap();
        std::fs::write(&bad, r#"{"schema_version":2,"name":"Linked","features":[{"type":"step","id":9,"enabled":false,"path":"never-read.step"},{"type":"box","id":10,"size":[1,2,3]}]}"#).unwrap();

        let mut app = QcApp::new(None);
        app.new_part().unwrap();
        let mut ui = Ui {
            app,
            ctx: egui::Context::default(),
            frame: FullOutput::default(),
        };
        ui.idle();
        for decision in ["Отмена", "Не сохранять"] {
            ui.click("Файл");
            ui.click("Новая сборка");
            assert!(ui.app.pending_unsaved().is_some());
            ui.click(decision);
            if decision == "Отмена" {
                assert!(ui.app.part.is_some());
            }
        }
        let empty = ui.app.assembly.as_ref().unwrap();
        assert_eq!(empty.document().components().len(), 1);
        assert!(empty.leaves.is_empty() && ui.app.part_path.is_none());
        assert!(ui.app.has_unsaved_changes());
        let empty_eye = ui.app.camera.eye;

        ui.click("Встроить деталь…");
        ui.click("Отмена");
        assert_eq!(
            ui.app
                .assembly
                .as_ref()
                .unwrap()
                .document()
                .components()
                .len(),
            1
        );
        ui.click("Встроить деталь…");
        ui.replace_text("Путь к part.json", bad.to_str().unwrap());
        ui.click("Встроить в сборку");
        let empty = ui.app.assembly.as_ref().unwrap();
        assert!(empty.embedding.is_some());
        assert_eq!(empty.document().components().len(), 1);
        assert!(empty.leaves.is_empty());
        ui.click("Отмена");

        ui.click("Встроить деталь…");
        ui.replace_text("Путь к part.json", source.to_str().unwrap());
        ui.click("Встроить в сборку");
        let assembly = ui.app.assembly.as_ref().unwrap();
        assert!(assembly.embedding.is_none());
        assert_eq!(assembly.document().components().len(), 2);
        let leaf = assembly.selected_leaf().unwrap();
        assert_eq!(leaf.path, [InstanceId(1)]);
        assert_eq!(leaf.local, Pose::IDENTITY);
        let (lo, hi) = leaf.bounds;
        assert!(((hi[0] - lo[0]) - 24.).abs() < 1e-4);
        assert!(((hi[1] - lo[1]) - 12.).abs() < 1e-4);
        assert!(((hi[2] - lo[2]) - 5.).abs() < 1e-4);
        assert!(ui.app.mesh.as_ref().is_some_and(|mesh| !mesh.is_empty()));
        assert_ne!(
            ui.app.camera.eye, empty_eye,
            "first solid refits the empty viewport"
        );
        for axis in 0..3 {
            assert!((ui.app.camera.target[axis] - (lo[axis] + hi[axis]) * 0.5).abs() < 1e-4);
        }
        ui.click("Отменить размещение");
        let empty = ui.app.assembly.as_ref().unwrap();
        assert!(empty.leaves.is_empty());
        assert_eq!(empty.document().components().len(), 1);
        ui.click("Повторить размещение");
        assert_eq!(
            ui.app
                .assembly
                .as_ref()
                .unwrap()
                .selected_leaf()
                .unwrap()
                .path,
            [InstanceId(1)]
        );
        ui.click("Сохранить новую копию…");
        ui.replace_text("assembly-copy.qcad.json", saved.to_str().unwrap());
        ui.click("Сохранить");
        assert!(saved.is_file(), "{:?}", ui.app.status);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), input);
        let canonical = std::fs::read_to_string(&saved).unwrap();
        assert!(!canonical.contains(source.to_str().unwrap()));
        std::fs::remove_file(source).unwrap();

        let reopened = QcApp::new(Some(saved.clone()));
        let placed = reopened.assembly.as_ref().unwrap();
        assert_eq!(placed.leaves[0].bounds, (lo, hi));
        assert_eq!(placed.leaves[0].path, [InstanceId(1)]);
        let doc = Document::from_file(&saved).unwrap();
        let bodies = doc.build_bodies().unwrap();
        assert!((bodies[0].solid.volume() - 1440.).abs() < 1e-6);
        let embedded = doc.component(ComponentId(2)).unwrap();
        let ComponentKind::Part { part, .. } = &embedded.body else {
            panic!("expected embedded definition")
        };
        assert_eq!(part.features[0].id, 7);
        assert!(part.feature_expression_source(7).is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

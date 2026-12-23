//! Native commands that stage an actual OCCT result before committing history.
//! The existing Part schema stays canonical; previews never become saved data.

use super::*;
use studio_icons::Icon;

#[path = "stock_cut.rs"]
mod stock_cut;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StudioOperation {
    Box,
    Cylinder,
    Sphere,
    Cone,
    Extrude,
    Revolve,
    Hole,
    Fillet,
    Chamfer,
    Shell,
    LinearPattern,
    CircularPattern,
    Mirror,
}

impl StudioOperation {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Box => "Параллелепипед",
            Self::Cylinder => "Цилиндр",
            Self::Sphere => "Сфера",
            Self::Cone => "Конус",
            Self::Extrude => "Выдавить",
            Self::Revolve => "Вращение",
            Self::Hole => "Отверстие",
            Self::Fillet => "Скруглить",
            Self::Chamfer => "Фаска",
            Self::Shell => "Оболочка",
            Self::LinearPattern => "Линейный массив",
            Self::CircularPattern => "Круговой массив",
            Self::Mirror => "Зеркало",
        }
    }

    pub(super) fn keywords(self) -> &'static str {
        match self {
            Self::Box => "box cube куб заготовка габариты",
            Self::Cylinder => "cylinder круг цилиндр",
            Self::Sphere => "sphere шар сфера",
            Self::Cone => "cone конус",
            Self::Extrude => "extrude push выдавить вытянуть контур",
            Self::Revolve => "revolve ось вращение тело вращения",
            Self::Hole => "hole drill отверстие сквозное",
            Self::Fillet => "fillet round skr скругление радиус все рёбра",
            Self::Chamfer => "chamfer bevel faska фаска все рёбра",
            Self::Shell => "shell стенка оболочка толщина",
            Self::LinearPattern => "linear pattern array копия массив линейный",
            Self::CircularPattern => "circular pattern circle copies polar массив круговой",
            Self::Mirror => "mirror symmetry отражение симметрия",
        }
    }

    pub(super) fn icon(self) -> Icon {
        match self {
            Self::Box => Icon::Box,
            Self::Cylinder => Icon::Layers,
            Self::Sphere | Self::CircularPattern => Icon::Circle,
            Self::Cone | Self::Chamfer => Icon::Triangle,
            Self::Extrude => Icon::ArrowUpFromLine,
            Self::Revolve => Icon::Rotate3D,
            Self::Hole => Icon::CircleDot,
            Self::Fillet => Icon::Radius,
            Self::Shell => Icon::SquareDashed,
            Self::LinearPattern => Icon::Grid2X2,
            Self::Mirror => Icon::UnfoldHorizontal,
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Box => "Три размера и положение заготовки.",
            Self::Cylinder => "Радиус, высота и положение основания. Направление +Z.",
            Self::Sphere => "Радиус и положение центра.",
            Self::Cone => "Радиус основания, высота и положение. Направление +Z.",
            Self::Extrude => "Замкнутый контур, плоскость и расстояние. E в эскизе.",
            Self::Revolve => {
                "Замкнутый контур XY в координатах радиус–высота, X ≥ 0. Вокруг Z. Дуги при вращении заменяются отрезками."
            }
            Self::Hole => {
                "Вдоль −Z. Пустая глубина означает насквозь. Для бокового отверстия: эскиз XZ или YZ → C → E → «Вырез по габариту»."
            }
            Self::Fillet => "Один радиус для всех рёбер тела в этой версии.",
            Self::Chamfer => "Одинаковый отступ на всех рёбрах тела.",
            Self::Shell => "Стенка внутрь. Можно убрать верхнюю грань +Z.",
            Self::LinearPattern => "Повтор выбранной операции со сдвигом.",
            Self::CircularPattern => "Повтор выбранной операции вокруг оси X, Y или Z.",
            Self::Mirror => "Отразить выбранную операцию от координатной плоскости.",
        }
    }

    pub(super) fn needs_pattern_source(self) -> bool {
        matches!(
            self,
            Self::LinearPattern | Self::CircularPattern | Self::Mirror
        )
    }

    pub(super) fn needs_solid(self) -> bool {
        matches!(
            self,
            Self::Hole | Self::Fillet | Self::Chamfer | Self::Shell
        ) || self.needs_pattern_source()
    }

    pub(super) fn needs_profile(self) -> bool {
        matches!(self, Self::Extrude | Self::Revolve)
    }
}

/// A draft is independent of the selected history step and does not change it.
pub(super) struct OperationDraft {
    pub(super) operation: StudioOperation,
    approximate_revolve: bool,
    saved_sketch: Option<SavedSketchUpdate>,
    base: Feature,
    editor: FeatureEditor,
    origin: u64,
    restore_camera: Option<Camera>,
    preview: Option<OperationPreview>,
    error: Option<String>,
}

struct OperationPreview {
    part: Part,
    index: usize,
    report: EvalReport,
    stats: ModelStats,
    mesh: MeshData,
    provenance: crate::viewport::MeshProvenance,
}

impl OperationDraft {
    pub(super) fn requires_explicit_apply(&self) -> bool {
        self.approximate_revolve || self.saved_sketch.is_some()
    }

    fn result_label(&self) -> &'static str {
        if self.saved_sketch.is_some() {
            "Правка эскиза"
        } else if matches!(self.base.kind, FeatureKind::FaceSketchBoss(_)) {
            "Выступ на грани"
        } else if self.editor.through_all.is_some() {
            "Сквозь всё"
        } else if self.approximate_revolve {
            "Вращение (прибл.)"
        } else if self.operation == StudioOperation::Extrude && self.editor.is_cut() {
            match stock_cut::plane(&self.base) {
                Some(SketchPlanePreset::Xy) => "Вырез XY",
                Some(SketchPlanePreset::Xz) => "Вырез XZ",
                Some(SketchPlanePreset::Yz) => "Вырез YZ",
                None => "Вырез",
            }
        } else {
            self.operation.label()
        }
    }

    pub(super) fn preview_mesh(&self) -> Option<&MeshData> {
        self.preview.as_ref().map(|p| &p.mesh)
    }
}

impl QcApp {
    /// The inspector and the project parameter table both resolve expressions
    /// before arriving here. A formula can change several features in one edit.
    /// Skip metadata-only edits and preserve ordinary failed-history handling
    /// outside the suffix with affected material cuts.
    pub(super) fn commit_parameter_edit(
        &mut self,
        part: Part,
        label: &str,
    ) -> Result<(), CadError> {
        if let Some(old) = self.part.as_ref()
            && let Err(error) = stock_cut::check_edit(&mut self.eval_cache, old, &part)
        {
            return self.fail(error);
        }
        self.commit_part(part, label)
    }

    pub(super) fn studio_pattern_sources(&self) -> Vec<(usize, String)> {
        self.part
            .as_ref()
            .map(|part| {
                part.features
                    .iter()
                    .take(part.built_count())
                    .enumerate()
                    .filter(|(index, feature)| {
                        feature.kind.mode().is_some()
                            && feature.enabled
                            && matches!(self.statuses.get(*index), Some(FeatureStatus::Ok))
                    })
                    .map(|(index, feature)| {
                        (
                            index,
                            format!("{:02}  {}", index + 1, feature.display_name()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn studio_base_kind(&self, operation: StudioOperation) -> Result<FeatureKind, CadError> {
        if let Some(session) = self.sketch.as_ref().filter(|s| s.face.is_some()) {
            session.check_face_revision(self.change_seq)?;
            if operation != StudioOperation::Extrude {
                return Err(CadError::InvalidParameter(
                    "Для эскиза на грани доступен только выступ наружу.".into(),
                ));
            }
        }
        let default_at = [0.0; 3];
        let mode = Mode::Add;
        let z_top = self.stats.map_or(0.0, |stats| f64::from(stats.bbox.1[2]));
        let center = self.stats.map_or(default_at, |stats| {
            std::array::from_fn(|i| (f64::from(stats.bbox.0[i]) + f64::from(stats.bbox.1[i])) / 2.0)
        });
        let start = [center[0], center[1], z_top];
        let pattern_source = if operation.needs_pattern_source() {
            let sources = self.studio_pattern_sources();
            Some(
                sources
                    .iter()
                    .find(|(index, _)| Some(*index) == self.editor.selected)
                    .or_else(|| sources.last())
                    .map(|(index, _)| *index)
                    .ok_or_else(|| CadError::InvalidParameter(
                        "Выберите в истории действующую операцию создания, отверстие либо другой поддерживаемый инструмент.".into(),
                    ))?,
            )
        } else {
            None
        };
        Ok(match operation {
            StudioOperation::Box => FeatureKind::Box {
                size: [40.0, 30.0, 6.0],
                at: default_at,
                mode,
            },
            StudioOperation::Cylinder => FeatureKind::Cylinder {
                radius: 8.0,
                height: 10.0,
                segments: 32,
                at: start,
                mode,
            },
            StudioOperation::Sphere => FeatureKind::Sphere {
                radius: 8.0,
                segments: 32,
                at: start,
                mode,
            },
            StudioOperation::Cone => FeatureKind::Cone {
                radius: 8.0,
                height: 10.0,
                segments: 32,
                at: start,
                mode,
            },
            StudioOperation::Hole => {
                let at = if let Some([x, y, _]) = self.studio.picked_point {
                    [f64::from(x), f64::from(y), z_top]
                } else {
                    start
                };
                FeatureKind::Hole {
                    radius: 2.0,
                    depth: None,
                    at,
                    mode: Mode::Cut,
                }
            }
            StudioOperation::Fillet => FeatureKind::FilletAll { radius: 1.0 },
            StudioOperation::Chamfer => FeatureKind::ChamferAll { distance: 1.0 },
            StudioOperation::Shell => FeatureKind::Shell {
                thickness: 1.0,
                open_top: true,
            },
            StudioOperation::LinearPattern => FeatureKind::LinearPattern {
                of: pattern_source.unwrap_or_default(),
                dx: 8.0,
                dy: 0.0,
                dz: 0.0,
                count: 2,
            },
            StudioOperation::CircularPattern => FeatureKind::CircularPattern {
                of: pattern_source.unwrap_or_default(),
                axis: crate::part::Axis::Z,
                at: center,
                count: 4,
                angle_deg: 360.0,
            },
            StudioOperation::Mirror => FeatureKind::Mirror {
                of: pattern_source.unwrap_or_default(),
                plane: "yz".into(),
                offset: 0.0,
            },
            StudioOperation::Extrude | StudioOperation::Revolve => {
                let session = self.sketch.as_ref().ok_or_else(|| {
                    CadError::InvalidParameter("Сначала создайте замкнутый контур в эскизе.".into())
                })?;
                if operation == StudioOperation::Revolve {
                    if session.has_slot() {
                        return Err(CadError::InvalidParameter(
                            "Паз поддерживается в выдавливании. Для этого эскиза выберите «Выдавить».".into(),
                        ));
                    }
                    session
                        .check_dimension_input()
                        .map_err(CadError::InvalidParameter)?;
                    let profile = session
                        .editor
                        .build_profile()
                        .map_err(CadError::InvalidParameter)?
                        .profile;
                    if session.plane != SketchPlanePreset::Xy
                        || !session.editor.pending.is_empty()
                        || !matches!(&profile, Profile::Polygon { points } if points.iter().all(|p| p[0] >= 0.0))
                    {
                        return Err(CadError::InvalidParameter(
                            "Для вращения нужен замкнутый контур без отверстий в XY при X ≥ 0 (X — радиус, Y — высота). Для точных дуг выберите выдавливание.".into(),
                        ));
                    }
                    FeatureKind::Revolve {
                        profile,
                        angle_deg: 360.0,
                        at: [0.0; 3],
                        mode: session.editor.mode,
                    }
                } else {
                    session.extrusion_kind(self.change_seq)?
                }
            }
        })
    }

    pub(super) fn start_studio_operation(&mut self, operation: StudioOperation) {
        if self.operation.is_some() || self.editing_saved_sketch() {
            return;
        }
        if operation.needs_profile() && self.sketch.is_none() {
            if operation == StudioOperation::Revolve
                && self.studio.body_selected
                && self.studio.picked_point.is_some()
            {
                self.status = Status::Error(
                    "Вращение требует независимого эскиза XY, а не выбранной грани.".into(),
                );
                return;
            }
            self.start_sketch_from_selection();
            if self.sketch.is_some() {
                self.studio.next_sketch_operation = operation;
            }
            return;
        }
        if operation.needs_solid() && self.solid().is_none() {
            self.status = Status::Error("Сначала создайте или откройте тело.".into());
            return;
        }
        let base = match self.studio_base_kind(operation) {
            Ok(kind) => Feature::with_kind(kind, 1),
            Err(err) => {
                if let Some(session) = self.sketch.as_mut() {
                    let message = err.to_string();
                    session.message = Some(message.clone());
                    session.blocked_preview = Some(message);
                }
                self.status = Status::Error(err.to_string());
                return;
            }
        };
        if operation.needs_profile() {
            self.studio.next_sketch_operation = operation;
        }
        let approximate_revolve = operation == StudioOperation::Revolve
            && self.sketch.as_ref().is_some_and(|session| {
                session
                    .editor
                    .entities
                    .iter()
                    .any(|entity| matches!(entity, SketchEntity::Arc { .. }))
            });
        let mut editor = FeatureEditor::new();
        editor.select(Some(0), Some(&base), None);
        self.operation = Some(OperationDraft {
            operation,
            approximate_revolve,
            saved_sketch: None,
            base,
            editor,
            origin: self.change_seq,
            restore_camera: self.stats.is_none().then_some(self.camera),
            preview: None,
            error: None,
        });
        self.studio.inspector_visible = true;
        self.preview_studio_operation();
    }

    pub(super) fn preview_saved_sketch_edit(&mut self) {
        if self.operation.is_some() {
            return;
        }
        let Some((part, session)) = self.part.as_ref().zip(self.sketch.as_ref()) else {
            return;
        };
        let update = match session
            .check_face_revision(self.change_seq)
            .and_then(|_| session.saved_sketch_update(part))
        {
            Ok(update) => update,
            Err(err) => {
                let message = err.to_string();
                if let Some(session) = self.sketch.as_mut() {
                    session.message = Some(message.clone());
                    session.blocked_preview = Some(message.clone());
                }
                self.status = Status::Error(message);
                return;
            }
        };
        let Some(base) = part
            .position_of(update.feature_id())
            .and_then(|index| part.features.get(index))
            .cloned()
        else {
            return;
        };
        self.invalidate_face_probe();
        self.studio.body_selected = false;
        self.studio.picked_point = None;
        self.operation = Some(OperationDraft {
            operation: StudioOperation::Extrude,
            approximate_revolve: false,
            saved_sketch: Some(update),
            base,
            editor: FeatureEditor::new(),
            origin: self.change_seq,
            restore_camera: Some(self.camera),
            preview: None,
            error: None,
        });
        self.preview_studio_operation();
    }

    fn preview_candidate(&self, draft: &OperationDraft) -> Result<(Part, usize), CadError> {
        if let Some(update) = &draft.saved_sketch {
            let part = self.part.as_ref().ok_or_else(|| {
                CadError::InvalidParameter("Нет загруженной детали для правки.".into())
            })?;
            return update.candidate(part);
        }
        let mut part = self
            .part
            .clone()
            .unwrap_or_else(|| crate::template::build_part("Деталь", vec![]));
        let env = part.resolved_parameters()?;
        let (parsed, source) = draft.editor.parse(&draft.base, &env)?;
        validate_kind(&parsed.kind)?;
        let at = part.built_count();
        let id = history::stage(
            &mut part,
            HistoryCommand::Add {
                kind: parsed.kind,
                at,
            },
        )?
        .ok_or_else(|| CadError::InvalidParameter("Нет новой операции в истории.".into()))?;
        let index = part.position_of(id).ok_or_else(|| {
            CadError::InvalidParameter("Новая операция не найдена в истории.".into())
        })?;
        part.features[index].name = Some(draft.result_label().to_string());
        if let Some(source) = source {
            part.set_feature_expression_source(id, source);
        }
        Ok((part, index))
    }

    fn build_studio_preview(
        &mut self,
        draft: &OperationDraft,
    ) -> Result<OperationPreview, CadError> {
        if draft.origin != self.change_seq {
            return Err(CadError::InvalidParameter(
                "Документ изменился. Отмените этот предпросмотр и повторите команду.".into(),
            ));
        }
        let (part, index) = self.preview_candidate(draft)?;
        Self::validate_face_boss_dependencies(&mut self.eval_cache, &part)?;
        let check_cuts = stock_cut::affected(&part, index);
        if part.rollback.is_some()
            && (check_cuts
                || draft
                    .saved_sketch
                    .as_ref()
                    .is_some_and(|update| update.requires_full_history()))
        {
            // Keep the user's display marker but do not let it hide a
            // downstream feature that the moved outline would break.
            let mut full = part.clone();
            full.rollback = None;
            let report = self.eval_cache.evaluate_report(&full);
            if let Some(failed) = report.failed_at {
                let reason = match report.statuses.get(failed) {
                    Some(FeatureStatus::Error { message }) => message.clone(),
                    _ => format!("Сбой на шаге {}.", failed + 1),
                };
                let operation = match &draft.saved_sketch {
                    Some(update) if update.moves_vertex() => "Перемещение",
                    Some(update) if update.changes_slot() => "Правка паза",
                    Some(_) => "Правка связанного эскиза",
                    None => draft.operation.label(),
                };
                return Err(CadError::InvalidParameter(format!(
                    "{operation} нарушает полную историю: {reason}"
                )));
            }
        }
        let report = self.eval_cache.evaluate_report(&part);
        if let Some(failed) = report.failed_at {
            let error = match report.statuses.get(failed) {
                Some(FeatureStatus::Error { message }) => message.clone(),
                _ => format!("Сбой на шаге {}.", failed + 1),
            };
            return Err(CadError::InvalidParameter(error));
        }
        if draft.saved_sketch.is_some()
            && !matches!(report.statuses.get(index), Some(FeatureStatus::Ok))
        {
            return Err(CadError::InvalidParameter(
                "Изменённый эскиз не попал в построение.".into(),
            ));
        }
        if check_cuts {
            stock_cut::check(&mut self.eval_cache, self.part.as_ref(), &part, index, None)?;
        }
        let solid = report
            .solid
            .as_ref()
            .ok_or_else(|| CadError::InvalidParameter("Результат не содержит тела.".into()))?;
        let face_probe::PartMesh {
            stats,
            mesh,
            provenance,
        } = face_probe::PartMesh::new(solid)?;
        Ok(OperationPreview {
            part,
            index,
            report,
            stats,
            mesh,
            provenance,
        })
    }

    pub(super) fn preview_studio_operation(&mut self) {
        let Some(mut draft) = self.operation.take() else {
            return;
        };
        match self.build_studio_preview(&draft) {
            Ok(preview) => {
                if self.stats.is_none() && draft.preview.is_none() {
                    self.camera.fit(preview.stats.bbox);
                }
                draft.preview = Some(preview);
                draft.error = None;
            }
            Err(err) => {
                draft.preview = None;
                draft.error = Some(err.to_string());
            }
        }
        self.operation = Some(draft);
        self.dirty = true;
    }

    pub(super) fn apply_studio_operation(&mut self) {
        if self
            .operation
            .as_ref()
            .is_some_and(|draft| draft.preview.is_none())
        {
            self.preview_studio_operation();
        }
        let Some(mut draft) = self.operation.take() else {
            return;
        };
        if draft.origin != self.change_seq {
            draft.error = Some("Документ изменился. Отмените эту операцию и повторите её.".into());
            draft.preview = None;
        }
        let Some(preview) = draft.preview.take() else {
            self.operation = Some(draft);
            return;
        };
        let snapshot = self.snapshot(draft.result_label());
        self.part = Some(preview.part);
        self.apply_report_parts(
            preview.report,
            Some(face_probe::PartMesh {
                stats: preview.stats,
                mesh: preview.mesh,
                provenance: preview.provenance,
            }),
        );
        if let Some(snapshot) = snapshot {
            self.undo_stack.push(snapshot);
        }
        self.sketch = None;
        self.studio.picked_point = None;
        self.studio.tab = workbench::StudioTab::Model;
        let _ = self.select_feature(Some(preview.index));
        self.refresh_commit_status();
        self.mark_changed();
    }

    pub(super) fn cancel_studio_operation(&mut self) {
        if let Some(draft) = self.operation.take() {
            if let Some(camera) = draft.restore_camera {
                self.camera = camera;
            }
            if draft.saved_sketch.is_some() {
                if let Some(session) = self.sketch.as_mut() {
                    session.message = draft.error;
                }
                self.status =
                    Status::Ok("Изменения не применены. Вы всё ещё редактируете эскиз.".into());
            }
            self.dirty = true;
        }
    }

    pub(super) fn studio_operation_inspector(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let colors = self.studio.colors();
        let sources = if self
            .operation
            .as_ref()
            .is_some_and(|draft| draft.operation.needs_pattern_source())
        {
            self.studio_pattern_sources()
        } else {
            Vec::new()
        };
        let Some(draft) = self.operation.as_mut() else {
            return PanelAction::None;
        };
        if let Some(update) = &draft.saved_sketch {
            super::workbench::eyebrow(ui, "ПРЕДПРОСМОТР  /  ИСТОРИЯ", colors);
            ui.heading(update.preview_title());
            ui.weak(
                "Перестроение той же операции и её зависимостей. Исходная деталь пока не меняется.",
            );
            ui.add_space(6.0);
            if let Some(message) = &draft.error {
                ui.colored_label(colors.error, message.as_str());
            } else if let Some(preview) = &draft.preview {
                ui.colored_label(
                    colors.accent,
                    format!("Объём детали: {:.2} мм³", preview.stats.volume),
                );
            }
            let mut action = PanelAction::None;
            ui.add_space(7.0);
            if ui.button("Назад к эскизу").clicked() {
                action = PanelAction::CancelOperation;
            }
            if draft.preview.is_some()
                && super::workbench::accent_button(ui, update.apply_label(), colors).clicked()
            {
                action = PanelAction::ApplyOperation;
            }
            return action;
        }
        super::workbench::eyebrow(ui, "АКТИВНАЯ КОМАНДА", colors);
        ui.heading(draft.result_label());
        let mut fit_cut = false;
        if draft.operation == StudioOperation::Extrude
            && let Some(sketch) = self.sketch.as_ref().filter(|s| s.face.is_none())
            && let Some(stock) = self.last_report.as_ref().and_then(|r| r.solid.as_ref())
        {
            if ui.button("Сквозь всё").on_hover_text("Адаптивный вырез: при изменении детали длина пересчитывается. Начальное направление — в обе стороны.").clicked() {
                draft.editor.set_through_all();
                draft.preview = None;
                draft.error = None;
                fit_cut = true;
            }
            if ui.button("Вырез по габариту")
                .on_hover_text("Задать вычитание и охватить текущую деталь вдоль нормали эскиза. Положение в плоскости не меняется.")
                .clicked()
            {
                let (axis, start, distance) = stock_cut::span(sketch.plane, stock);
                draft.editor.set_stock_cut(axis, start, distance);
                draft.preview = None;
                draft.error = None;
                fit_cut = true;
            }
            if draft.editor.through_all.is_some() {
                ui.weak("Глубина пересчитывается при изменении детали.");
            } else {
                ui.weak("Вырез по габариту запоминает фиксированную длину.");
            }
        } else {
            ui.label(draft.operation.description());
        }
        if draft.approximate_revolve {
            ui.colored_label(colors.primary, "Приближённое вращение");
            ui.weak(format!(
                "Каждая дуга заменяется {ARC_SEGMENTS} отрезками. Выдавливание сохраняет точные дуги."
            ));
        }
        ui.add_space(6.0);
        ui.separator();

        let previous = draft.editor.clone();
        feature_fields_ui(
            ui,
            &mut draft.editor,
            &draft.base,
            Some(&sources),
            self.part.is_some(),
        );
        if previous != draft.editor {
            draft.preview = None;
            draft.error = None;
            self.dirty = true;
        }
        ui.add_space(6.0);
        if let Some(message) = &draft.error {
            ui.colored_label(colors.error, message.as_str());
        } else if let Some(preview) = &draft.preview {
            ui.colored_label(
                colors.accent,
                format!("Предпросмотр: {:.2} мм³", preview.stats.volume),
            );
        } else {
            ui.weak("Поля изменены. Пересчитайте предпросмотр или примените операцию.");
        }
        ui.add_space(5.0);
        let mut action = PanelAction::None;
        if ui.button("Предпросмотр").clicked() || fit_cut {
            action = PanelAction::PreviewOperation;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Отмена").clicked() {
                action = PanelAction::CancelOperation;
            }
            let apply = if draft.approximate_revolve {
                "Применить приближённо"
            } else {
                "Применить"
            };
            if super::workbench::accent_button(ui, apply, colors).clicked() {
                action = PanelAction::ApplyOperation;
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn blank_sketch_preview_and_hole_commit_share_real_geometry() {
        let mut app = QcApp::new(None);
        app.start_sketch();
        app.sketch_editor_mut()
            .unwrap()
            .add_rect([-24.0, -16.0], [24.0, 16.0])
            .unwrap();
        app.start_studio_operation(StudioOperation::Extrude);
        assert!(
            app.part().is_none(),
            "preview must not create a persisted document"
        );
        let preview = app
            .operation
            .as_ref()
            .unwrap()
            .preview
            .as_ref()
            .expect("real model preview");
        assert_eq!(preview.stats.size_mm(), (48.0, 32.0, 5.0));
        app.cancel_studio_operation();
        assert!(app.is_sketch_mode(), "cancel returns to the edited sketch");
        assert!(app.part().is_none());
        assert_eq!(app.sketch().unwrap().entities.len(), 4);
        app.start_studio_operation(StudioOperation::Extrude);
        app.apply_studio_operation();
        assert!(!app.is_sketch_mode());
        assert_eq!(app.part().unwrap().features.len(), 1);
        assert_eq!(app.bbox_mm(), Some((48.0, 32.0, 5.0)));
        let original = app.volume().unwrap();
        let change_seq = app.change_seq;
        app.start_studio_operation(StudioOperation::Hole);
        let preview = app
            .operation
            .as_ref()
            .unwrap()
            .preview
            .as_ref()
            .expect("actual cut");
        assert!((original - preview.stats.volume - 4.0 * PI * 5.0).abs() < 1e-6);
        assert_eq!(app.change_seq, change_seq);
        assert!((app.volume().unwrap() - original).abs() < 1e-6);
        app.apply_studio_operation();
        assert_eq!(app.change_seq, change_seq + 1);
        assert_eq!(app.part().unwrap().features.len(), 2);
        let cut = app.volume().unwrap();
        assert!(app.undo());
        assert!((app.volume().unwrap() - original).abs() < 1e-6);
        assert!(app.redo());
        assert!((app.volume().unwrap() - cut).abs() < 1e-6);
    }

    #[test]
    fn invalid_operation_does_not_replace_model_or_dirty_history() {
        let mut app = QcApp::new(None);
        app.new_part().unwrap();
        let before = app.part().unwrap().to_json().unwrap();
        let change_seq = app.change_seq;
        app.start_studio_operation(StudioOperation::Shell);
        let draft = app.operation.as_mut().unwrap();
        draft.base = Feature::with_kind(
            FeatureKind::Shell {
                thickness: -1.0,
                open_top: true,
            },
            1,
        );
        draft.editor.select(Some(0), Some(&draft.base), None);
        draft.preview = None;
        app.apply_studio_operation();
        let draft = app.operation.as_ref().unwrap();
        assert!(draft.error.is_some());
        assert!(draft.preview.is_none());
        assert_eq!(app.part().unwrap().to_json().unwrap(), before);
        assert_eq!(app.change_seq, change_seq);
        assert_eq!(app.undo_count(), 0);
    }

    #[test]
    fn single_offset_circle_preview_retains_center() {
        let mut app = QcApp::new(None);
        app.start_sketch();
        app.sketch_editor_mut()
            .unwrap()
            .add_circle([14.0, -3.0], 4.0)
            .unwrap();
        app.start_studio_operation(StudioOperation::Extrude);
        let preview = app.operation.as_ref().unwrap().preview.as_ref().unwrap();
        let (lo, hi) = preview.stats.bbox;
        assert!((lo[0] - 10.0).abs() < 1e-4);
        assert!((hi[0] - 18.0).abs() < 1e-4);
        assert!((lo[1] + 7.0).abs() < 1e-4);
        assert!((hi[1] - 1.0).abs() < 1e-4);
    }
}

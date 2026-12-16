//! Human-readable constraints and controls, including a fallback target list
//! for densely annotated sketches and an explicit pin/unpin tool.

use super::*;
use workbench::StudioColors;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineMode {
    Auto,
    Axes,
    Length,
    MeasuredLength,
    Angle,
}

impl SketchSession {
    pub(in crate::gui::sketch) fn dimension_hint(&self) -> Option<String> {
        if !self.dimension_inspector_active() {
            return None;
        }
        Some(match &self.dimensions.phase {
            Phase::Pick if self.editor.tool != SketchTool::Dimension => {
                "D продолжить · Enter проверить в 3D".into()
            }
            Phase::Pick => "Отрезок, дуга, окружность или две точки".into(),
            Phase::ReadReference(_) => "Справочная длина · не управляет эскизом".into(),
            Phase::Place(Reference::MeasuredLength(_)) => {
                "Справочная длина · щёлкните, где поставить выноску".into()
            }
            Phase::FirstPoint(_) => "Укажите вторую точку".into(),
            Phase::EqualSecond(_) => "Укажите второй отрезок равной длины · Esc отменить".into(),
            Phase::TangentSecond(_) => "Укажите дугу для касания · Esc отменить".into(),
            Phase::AngleSecond(_) => "Щёлкните по соседнему отрезку с общей вершиной".into(),
            Phase::Place(Reference::Angle(_)) => {
                "Угол между отрезками · щёлкните, где поставить дугу".into()
            }
            Phase::Place(Reference::Length(_)) => {
                "Длина вдоль отрезка · щёлкните, где поставить".into()
            }
            Phase::Place(Reference::Curve(id))
                if self.model().is_some_and(|m| m.arcs.contains_key(id)) =>
            {
                "Радиус дуги · щёлкните, где поставить R".into()
            }
            Phase::Place(Reference::Curve(id))
                if self
                    .model()
                    .is_some_and(|m| matches!(m.curves[id], Curve::Line { .. })) =>
            {
                "Поставьте размер по оси или выберите второй отрезок".into()
            }
            Phase::Place(_) => "Щёлкните, где поставить размер".into(),
            Phase::Fix => "Укажите точку фиксации · повторно: снять".into(),
            Phase::Input(input) => format!(
                "{} · Enter подтвердить",
                input.target.title(self.displayed_axes())
            ),
        })
    }

    pub(in crate::gui::sketch) fn constraint_caption(&self) -> Option<String> {
        let model = self.visible_model()?;
        if model.ids.len() != self.editor.entities.len() || !self.editor.pending.is_empty() {
            return None;
        }
        if let Some((_, slot)) = model.sketch.straight_slot() {
            let outer = model.state.degrees_of_freedom - usize::from(model.state.slot_angle_free);
            if slot.orientation.is_none() {
                return Some(match outer {
                    0 => "Внешний контур определён".to_string(),
                    n => format!("Внешний контур · степеней свободы: {n}"),
                });
            }
            return Some(if model.state.slot_angle_free {
                format!(
                    "Степеней свободы: {} · Угол паза свободен",
                    model.state.degrees_of_freedom
                )
            } else if outer == 0 {
                "Эскиз полностью определён".into()
            } else {
                format!("Внешний контур · степеней свободы: {outer} · Угол паза задан")
            });
        }
        Some(match model.state.degrees_of_freedom {
            0 => "Эскиз полностью определён".to_string(),
            n => format!("Степеней свободы: {n}"),
        })
    }

    pub(in crate::gui::sketch) fn constraint_badge(&self, ui: &mut egui::Ui, c: StudioColors) {
        if let Some(text) = self.constraint_caption() {
            let model = self.model().unwrap();
            let color = if model.state.degrees_of_freedom == 0 {
                c.success
            } else {
                c.accent
            };
            ui.colored_label(color,egui::RichText::new(text).strong())
                .on_hover_text("Учитываются положение и размеры. Заданные длины сами по себе не фиксируют положение детали.");
        }
    }

    fn selected_dimension_line(&self) -> Option<(CurveId, LineMode)> {
        let (line, mode) = match self.dimensions.phase {
            Phase::Place(Reference::Curve(line)) => (line, LineMode::Auto),
            Phase::Place(Reference::Projection(line)) => (line, LineMode::Axes),
            Phase::Place(Reference::Length(line)) => (line, LineMode::Length),
            Phase::Place(Reference::MeasuredLength(line)) => (line, LineMode::MeasuredLength),
            Phase::AngleSecond(line) => (line, LineMode::Angle),
            _ => return None,
        };
        self.model()
            .is_some_and(|model| matches!(model.curves[&line], Curve::Line { .. }))
            .then_some((line, mode))
    }

    /// Explicit dimension modes leave ordinary D placement available. For
    /// especially close edges the angle button asks directly for the second.
    fn line_dimension_choices(&mut self, ui: &mut egui::Ui, c: StudioColors) {
        let Some((line, mode)) = self.selected_dimension_line() else {
            return;
        };
        workbench::eyebrow(ui, "ТИП РАЗМЕРА", c);
        ui.horizontal_wrapped(|ui|{
            let axes=ui.selectable_label(matches!(mode,LineMode::Auto|LineMode::Axes),"По осям")
                .on_hover_text("Проекция по оси эскиза. Не переключаться на угол при клике по соседнему ребру.");
            let length=ui.selectable_label(mode==LineMode::Length,"Длина отрезка")
                .on_hover_text("Истинная длина вдоль отрезка. Не проекция и не выравнивание.");
            let angle=ui.selectable_label(mode==LineMode::Angle,"Угол между отрезками")
                .on_hover_text("Выберите второй прямой отрезок с общей вершиной.");
            let measured=ui.selectable_label(mode==LineMode::MeasuredLength,"Справочная длина")
                .on_hover_text("Измерить и сохранить подпись. Не меняет форму и не добавляет ограничение.");
            if measured.clicked() {
                self.begin_reference_length(line);
            } else {
                let next = if axes.clicked() { Some(Phase::Place(Reference::Projection(line))) }
                    else if length.clicked() { Some(Phase::Place(Reference::Length(line))) }
                    else if angle.clicked() { Some(Phase::AngleSecond(line)) }
                    else { None };
                if let Some(next) = next {
                    self.message = if mode==LineMode::MeasuredLength { self.prepare_dimensions().err() } else { None };
                    self.dimensions.phase=next;
                }
            }
        });
    }

    /// The selected edge can take a geometric relation instead of a
    /// dimension. Never infer intent from a small angle in a rough sketch.
    fn axis_choices(&mut self, ui: &mut egui::Ui, c: StudioColors) {
        let Some((line, mode)) = self.selected_dimension_line() else {
            return;
        };
        if matches!(mode, LineMode::Angle | LineMode::MeasuredLength) {
            return;
        }
        let Some(model) = self.model() else { return };
        workbench::eyebrow(ui, "ГЕОМЕТРИЧЕСКИЕ СВЯЗИ", c);
        let current = model.zero_projection(line);
        let links: Vec<_> = model
            .relations()
            .iter()
            .filter_map(|r| match *r {
                Relation::EqualLength { id, first, second } if first == line => Some((id, second)),
                Relation::EqualLength { id, first, second } if second == line => Some((id, first)),
                _ => None,
            })
            .collect();
        let tangents: Vec<_> = model
            .relations()
            .iter()
            .filter_map(|r| match *r {
                Relation::LineArcTangent {
                    id, line: l, arc, ..
                } if l == line => Some((id, arc)),
                _ => None,
            })
            .collect();
        let tangent_available = model.has_tangent_neighbor(line);
        let mut chosen = None;
        let options = [
            (
                Axis::Y,
                "Горизонталь",
                "Снять горизонталь",
                RelationEdit::AddHorizontal(line),
                0.0,
            ),
            (
                Axis::X,
                "Вертикаль",
                "Снять вертикаль",
                RelationEdit::AddVertical(line),
                std::f32::consts::FRAC_PI_2,
            ),
        ];
        ui.horizontal_wrapped(|ui| {
            for (axis, title, remove, edit, rotation) in options {
                if current.is_some_and(|(active, _)| active != axis) {
                    continue;
                }
                let (label, command, hint) = if let Some((_, id)) = current {
                    (
                        remove,
                        RelationEdit::Remove(id),
                        "Снять только эту связь без сдвига точек.",
                    )
                } else {
                    (
                        title,
                        edit,
                        "Выровнять отрезок и сохранить связь со смежными точками.",
                    )
                };
                let icon = studio_icons::Icon::Minus
                    .image(ui, 14.0, c.text)
                    .rotate(rotation, egui::Vec2::splat(0.5));
                if ui
                    .add(egui::Button::image_and_text(icon, label))
                    .on_hover_text(hint)
                    .clicked()
                {
                    chosen = Some(command);
                }
            }
            if ui
                .button("=  Равная длина")
                .on_hover_text(
                    "Связать длины двух отрезков. Достаточно задать размер одного из них.",
                )
                .clicked()
            {
                self.message = None;
                self.dimensions.phase = Phase::EqualSecond(line);
            }
            if tangent_available && ui
                .add(egui::Button::image_and_text(studio_icons::Icon::Circle.image(ui, 14., c.text), "Касание"))
                .on_hover_text("Сгладить стык прямого отрезка и малой дуги. Длины и радиус остаются отдельными размерами.")
                .clicked()
            {
                self.message = None;
                self.dimensions.phase = Phase::TangentSecond(line);
            }
        });
        for (id, other) in links {
            let remove = ui
                .small_button(format!("Снять равенство с №{}", other.0))
                .on_hover_text("Оба отрезка сохранят длину, но станут независимыми.");
            if remove.hovered() {
                self.dimensions.hovered = Some(id);
            }
            if remove.clicked() {
                chosen = Some(RelationEdit::Remove(id));
            }
        }
        for (id, arc) in tangents {
            let remove = ui
                .small_button(format!("Снять касание с дугой №{}", arc.0))
                .on_hover_text("Снять только касание, не меняя положение и размеры.");
            if remove.hovered() {
                self.dimensions.hovered = Some(id);
            }
            if remove.clicked() {
                chosen = Some(RelationEdit::Remove(id));
            }
        }
        if let Some(edit) = chosen
            && let Err(error) = self.solve_dimension(edit, None)
        {
            self.message = Some(error);
        }
    }

    pub(in crate::gui::sketch) fn dimension_inspector(
        &mut self,
        ui: &mut egui::Ui,
        c: StudioColors,
    ) -> PanelAction {
        self.dimensions.hovered = None;
        let mut action = PanelAction::None;
        let active = self.editor.tool == SketchTool::Dimension;
        let saved = self.saved_edit.is_some();
        workbench::eyebrow(
            ui,
            if saved {
                "ИСТОРИЯ  /  ЭСКИЗ"
            } else {
                "ЭСКИЗ  /  СВЯЗИ"
            },
            c,
        );
        ui.heading("Размер эскиза");
        self.constraint_badge(ui, c);
        if let Some(hint) = self.dimension_hint() {
            ui.label(hint);
        }
        if self.dimensions.can_infer {
            let mut auto = !self.dimensions.manual_only;
            let hint = "Вместе с первой правкой сохранить горизонтали и вертикали прямых отрезков. Закрепить точку (0; 0), если она есть.";
            if ui
                .checkbox(&mut auto, "Автосвязи H/V и начало")
                .on_hover_text(hint)
                .changed()
            {
                self.dimensions.manual_only = !auto;
                self.cancel_placement();
                self.message = self.prepare_dimensions().err();
            }
            if auto {
                ui.weak("Применятся с первым размером, связью или фиксацией.");
            }
        }
        let existing = match &self.dimensions.phase {
            Phase::Input(field) => field.existing,
            _ => None,
        };
        if let Phase::Input(field) = &self.dimensions.phase {
            if field.target.is_angle() {
                ui.weak("Введите угол в градусах (0,1°–179,9°). Сторона угла сохраняется.");
            } else {
                ui.weak("Введите значение на холсте. Можно 12,5 или 50/4. Сохранится число в мм.");
            }
            ui.horizontal_wrapped(|ui| {
                if workbench::accent_button(ui, "Задать размер", c).clicked() {
                    self.accept_input();
                    if self.message.is_none() {
                        self.fitted = false;
                    }
                }
                if ui.button("Отменить ввод").clicked() {
                    self.cancel_placement();
                }
                if let Some(id) = existing
                    && ui.button("Удалить размер").clicked()
                {
                    self.remove_dimension(id);
                }
            });
        } else if let Phase::ReadReference(id) = self.dimensions.phase {
            if let Some(label) = self
                .model()
                .and_then(|m| m.reference_labels().find(|label| label.id == id))
            {
                ui.label(format!("({})", canvas::measured(label.target, label.value)));
                ui.weak("Значение пересчитывается по отрезку; здесь его нельзя задать.");
                if ui.button("Удалить справочный размер").clicked()
                    && let Err(message) =
                        self.solve_dimension(RelationEdit::RemoveReferenceLength(id), None)
                {
                    self.message = Some(message);
                }
            }
            if ui.button("К выбору размера").clicked() {
                self.cancel_placement();
            }
        } else if !active {
            if ui.button("Продолжить размеры  D").clicked() {
                self.choose_tool(SketchTool::Dimension);
            }
        } else {
            self.line_dimension_choices(ui, c);
            self.axis_choices(ui, c);
            ui.horizontal_wrapped(|ui| {
                let fix = matches!(self.dimensions.phase,Phase::Fix);
                if ui.selectable_label(fix,"Закрепить точку").on_hover_text(
                    "Закрепить в текущем положении. Чтобы снять фиксацию, щёлкните отмеченную точку ещё раз.").clicked() {
                    self.cancel_placement();
                    if !fix {self.dimensions.phase=Phase::Fix;}
                }
                if ui.button("К выбору  Esc").clicked() {
                    self.choose_tool(SketchTool::Select);
                }
            });
            if let Some(draft) = self.model() {
                if draft.state.degrees_of_freedom > 0 && draft.state.locked_points.is_empty() {
                    ui.weak("Положение свободно. Закрепите точку, чтобы задать опору.");
                } else if matches!(self.dimensions.phase, Phase::Pick | Phase::FirstPoint(_)) {
                    ui.weak("Две точки: выберите ось положением выноски. Щёлкните по дуге для R или ободу окружности для Ø.");
                }
            }
        }
        if let Some(error) = &self.message {
            ui.colored_label(c.error, error);
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.editor.history.is_empty(),
                    egui::Button::new("Отменить  Ctrl+Z"),
                )
                .clicked()
            {
                self.sketch_history(false);
            }
            if ui
                .add_enabled(!self.editor.redo.is_empty(), egui::Button::new("Повторить"))
                .clicked()
            {
                self.sketch_history(true);
            }
        });
        let ready =
            self.check_dimension_input().is_ok() && (!saved || self.editor.has_canvas_edits());
        if ready
            && workbench::accent_button(
                ui,
                if saved {
                    "К предпросмотру правки"
                } else {
                    "К предпросмотру"
                },
                c,
            )
            .clicked()
        {
            action = if saved {
                PanelAction::PreviewSavedSketch
            } else {
                PanelAction::SketchDone
            };
        }
        if saved && ui.button("Отменить правку").clicked() {
            action = PanelAction::SketchCancel;
        }
        if let Some(model) = self.model() {
            let drivers: Vec<_> = model.drivers().collect();
            if !drivers.is_empty() {
                ui.add_space(5.0);
                workbench::eyebrow(ui, "УПРАВЛЯЮЩИЕ РАЗМЕРЫ", c);
                ui.weak("Двойной щелчок по управляющему размеру меняет значение.");
                egui::ScrollArea::vertical()
                    .id_salt("qc-dimension-list")
                    .max_height(232.0)
                    .show_rows(ui, 25.0, drivers.len(), |ui, rows| {
                        for driver in &drivers[rows] {
                            let separator = if driver.target.is_angle() { "" } else { " " };
                            let label = format!(
                                "№{} · {} · {}{separator}{}",
                                driver.id.0,
                                driver.target.title(self.displayed_axes()),
                                driver.value,
                                driver.target.unit()
                            );
                            let row = ui.selectable_label(existing == Some(driver.id), label);
                            if row.hovered() {
                                self.dimensions.hovered = Some(driver.id);
                            }
                            if row.clicked() {
                                let offset = self
                                    .model()
                                    .unwrap()
                                    .placed_label_offset(*driver, self.px_per_mm)
                                    .unwrap_or_else(|| {
                                        self.default_offset(ui.max_rect(), driver.target)
                                    });
                                self.edit_label(*driver, offset);
                            }
                        }
                    });
            }
        }
        if let Some(model) = self.model() {
            let measured: Vec<_> = model.reference_labels().collect();
            if !measured.is_empty() {
                ui.add_space(5.0);
                workbench::eyebrow(ui, "СПРАВОЧНЫЕ РАЗМЕРЫ", c);
                egui::ScrollArea::vertical().id_salt("qc-reference-list").max_height(120.0)
                    .show_rows(ui,25.0,measured.len(),|ui,rows|{
                        for label in &measured[rows] {
                            let chosen = matches!(self.dimensions.phase, Phase::ReadReference(id) if id == label.id);
                            let row = ui.selectable_label(chosen, format!("№{} · ({})", label.id.0, canvas::measured(label.target, label.value)));
                            if row.hovered() { self.dimensions.hovered = Some(label.id); }
                            if row.clicked()
                                && let Target::Length(line) = label.target
                            {
                                self.choose_tool(SketchTool::Dimension);
                                if self.editor.tool == SketchTool::Dimension {
                                    self.begin_reference_length(line);
                                }
                            }
                        }
                    });
            }
        }
        if !saved && self.editor.dimensions.is_some() {
            egui::CollapsingHeader::new("Связи контура").show(ui, |ui| {
                ui.weak("Снимите связи перед удалением рёбер. Форма останется прежней.");
                if ui.button("Снять все связи и размеры").clicked() {
                    self.editor.push_history();
                    self.editor.dimensions = None;
                    self.choose_tool(SketchTool::Select);
                }
            });
        }
        action
    }
}

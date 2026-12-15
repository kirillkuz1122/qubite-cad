//! Начало работы без внешнего руководства: эскиз → тело → файл детали и STL.

use super::*;

const STARTER_WIDTH_MM: f64 = 40.;
const STARTER_LENGTH_MM: f64 = 28.;

impl QcApp {
    pub(super) fn start_screen(&self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        if let Status::Error(message) = &self.status {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        egui::ScrollArea::vertical()
            .id_salt("qc-start-scroll")
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    appearance::dotted_mark(ui);
                    ui.heading(egui::RichText::new("Qubite CAD").size(34.0));
                    ui.add_space(12.0);
                    ui.heading("Создайте первую деталь");
                    ui.label("Нарисуйте контур, задайте толщину и сохраните модель.");
                    ui.add_space(12.0);
                    if appearance::primary(ui, "Начать с эскиза", [240.0, 44.0], true).clicked()
                    {
                        action = PanelAction::StartFirstPart;
                    }
                    ui.add_space(8.0);
                    if ui
                        .add_sized([240.0, 30.0], egui::Button::new("Открыть файл детали…"))
                        .clicked()
                    {
                        action = PanelAction::OpenDialog;
                    }
                    ui.add_space(8.0);
                    if ui
                        .add_sized([240.0, 30.0], egui::Button::new("Монтажный кронштейн…"))
                        .on_hover_text("Г-образная деталь с двумя редактируемыми отверстиями")
                        .clicked()
                    {
                        action = PanelAction::BracketDialog;
                    }
                    ui.add_space(16.0);
                    ui.separator();
                    if ui.button("Быстрая заготовка: куб 20 мм").clicked() {
                        action = PanelAction::NewPart;
                    }
                    if ui.button("Шаблоны для печати…").clicked() {
                        action = PanelAction::TemplatesDialog;
                    }
                    if ui.button("Плита для нескольких деталей…").clicked()
                    {
                        action = PanelAction::PlateDialog;
                    }
                });
                ui.add_space(12.0);
                ui.collapsing("Встроенные примеры", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for &name in EXAMPLE_PARTS {
                            if ui.button(name).clicked() {
                                action = PanelAction::OpenExample(name);
                            }
                        }
                    });
                });
                let recent = self.recent.existing();
                if !recent.is_empty() {
                    ui.collapsing("Недавние файлы", |ui| {
                        for (index, path) in recent.iter().enumerate() {
                            if ui.button(path.display().to_string()).clicked() {
                                action = PanelAction::OpenRecent(index);
                            }
                        }
                    });
                }
            });
        action
    }

    pub(super) fn start_first_part(&mut self) {
        if self.part.is_some() || self.sketch.is_some() {
            return;
        }
        self.start_sketch();
        if let Some(session) = self.sketch.as_mut() {
            session.first_part = true;
            session.editor.set_tool(SketchTool::Rect);
        }
    }

    pub(super) fn finish_sketch_action(&mut self) {
        let guided = self
            .sketch
            .as_ref()
            .is_some_and(|session| session.first_part);
        match self.finish_sketch() {
            Ok(()) if guided => self.first_part_done = true,
            Err(err) if guided => {
                if let Some(session) = self.sketch.as_mut() {
                    session.message = Some(err.to_string());
                }
            }
            _ => {}
        }
    }

    pub(super) fn first_part_next_steps(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        ui.horizontal_wrapped(|ui| {
            ui.strong("3. Деталь готова");
            ui.weak("Размеры и операции — на панели слева");
            if ui
                .button("Сохранить проект…")
                .on_hover_text("Файл JSON сохранит операции и размеры для редактирования")
                .clicked()
            {
                action = PanelAction::SaveAsDialog;
            }
            if ui
                .button("Экспорт STL…")
                .on_hover_text("Сетка для 3D-печати. Отредактировать проект можно из JSON")
                .clicked()
            {
                action = PanelAction::ExportStlDialog;
            }
            if ui
                .button("Отверстие…")
                .on_hover_text(
                    "Добавить отверстие отдельной операцией, чтобы позже менять его размеры",
                )
                .clicked()
            {
                action = PanelAction::HoleWizardDialog;
            }
            if ui.button("Скрыть подсказку").clicked() {
                self.first_part_done = false;
            }
        });
        action
    }
}

/// Габариты только осевых четырёхугольников, без изменения произвольных контуров.
pub(super) fn rectangle_bounds(profile: &Profile) -> Option<([f64; 2], [f64; 2])> {
    let points = match profile {
        Profile::Polygon { points } => points,
        Profile::Plate { outer, .. } => outer,
        _ => return None,
    };
    if points.len() != 4 || points.iter().flatten().any(|v| !v.is_finite()) {
        return None;
    }
    let mut lo = points[0];
    let mut hi = points[0];
    for point in points {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(point[axis]);
            hi[axis] = hi[axis].max(point[axis]);
        }
    }
    if (0..2).any(|axis| hi[axis] - lo[axis] <= 1e-8) {
        return None;
    }
    let mut seen = [false; 4];
    for (index, point) in points.iter().enumerate() {
        let next = points[(index + 1) % 4];
        if (point[0] == next[0]) == (point[1] == next[1]) {
            return None;
        }
        let x = if point[0] == lo[0] {
            0
        } else if point[0] == hi[0] {
            1
        } else {
            return None;
        };
        let y = if point[1] == lo[1] {
            0
        } else if point[1] == hi[1] {
            1
        } else {
            return None;
        };
        let corner = x + 2 * y;
        if seen[corner] {
            return None;
        }
        seen[corner] = true;
    }
    Some((lo, hi))
}

pub(super) fn resize_rectangle(mut profile: Profile, size: [f64; 2]) -> Result<Profile, CadError> {
    let Some((lo, hi)) = rectangle_bounds(&profile) else {
        return Ok(profile);
    };
    if size.iter().any(|v| !v.is_finite() || *v <= 1e-8) {
        return Err(CadError::InvalidParameter(
            "Размеры прямоугольника должны быть положительными".to_string(),
        ));
    }
    let points = match &mut profile {
        Profile::Polygon { points } => points,
        Profile::Plate { outer, .. } => outer,
        _ => unreachable!("rectangle_bounds проверяет тип профиля"),
    };
    for point in points {
        for axis in 0..2 {
            if size[axis] != hi[axis] - lo[axis] {
                let center = lo[axis] * 0.5 + hi[axis] * 0.5;
                let half = size[axis] * 0.5;
                point[axis] = if point[axis] == lo[axis] {
                    center - half
                } else {
                    center + half
                };
            }
        }
    }
    Ok(profile)
}

fn add_starter_rectangle(session: &mut SketchSession) -> Result<(), String> {
    if !session.editor.entities.is_empty() || !session.editor.pending.is_empty() {
        return Err("Пример можно вставить только в пустой эскиз".to_string());
    }
    let half_w = STARTER_WIDTH_MM / 2.;
    let half_h = STARTER_LENGTH_MM / 2.;
    session
        .editor
        .add_rect([-half_w, -half_h], [half_w, half_h])?;
    session.editor.set_tool(SketchTool::Select);
    session.fitted = false;
    session.message = None;
    Ok(())
}

pub(super) fn first_part_sketch_help(ui: &mut egui::Ui, session: &mut SketchSession) {
    ui.strong("1. Создайте контур");
    if session.editor.entities.is_empty() {
        if session.editor.tool == SketchTool::Rect {
            if session.editor.pending.is_empty() {
                ui.label("Щёлкните на сетке в точке первого угла прямоугольника.");
            } else {
                ui.label("Щёлкните по диагонали от первого угла, чтобы замкнуть контур.");
            }
        } else {
            ui.label("Выберите инструмент и нарисуйте один замкнутый контур.");
        }
        if session.editor.pending.is_empty()
            && ui.button("Вставить пример: 40 × 28 мм").clicked()
            && let Err(err) = add_starter_rectangle(session)
        {
            session.message = Some(err);
        }
    } else {
        ui.label("Замкнутый контур можно выдавить в 3D. Для отверстия нарисуйте окружность целиком внутри контура.");
    }
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw_frame(
        app: &mut QcApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1024.0, 700.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.draw(ui));
        output.textures_delta.clear();
        output
    }

    fn text_position(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| text_position(s, label)),
            _ => None,
        }
    }

    fn click_label(app: &mut QcApp, ctx: &egui::Context, label: &str) {
        let output = draw_frame(app, ctx, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| {
                let pos = text_position(&shape.shape, label)?;
                shape.clip_rect.contains(pos).then_some(pos)
            })
            .unwrap_or_else(|| panic!("кнопка не видна: {label}"));
        click_at(app, ctx, pos);
    }

    fn click_at(app: &mut QcApp, ctx: &egui::Context, pos: egui::Pos2) {
        for pressed in [true, false] {
            draw_frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    #[test]
    fn welcome_buttons_open_sketch_create_solid_and_offer_stl() {
        let mut app = QcApp::new(None);
        let ctx = egui::Context::default();
        click_label(&mut app, &ctx, "Начать с эскиза");
        assert!(app.is_sketch_mode());
        click_label(&mut app, &ctx, "Вставить пример: 40 × 28 мм");
        assert_eq!(app.sketch().unwrap().entities.len(), 4);
        click_label(&mut app, &ctx, "Выдавить (Enter)");
        assert!(app.solid().is_some(), "{:?}", app.status());
        click_label(&mut app, &ctx, "Экспорт STL…");
        assert_eq!(app.dialog, Dialog::ExportStl);
    }

    #[test]
    fn welcome_allows_drawing_a_real_rectangle_on_the_canvas() {
        let mut app = QcApp::new(None);
        let ctx = egui::Context::default();
        click_label(&mut app, &ctx, "Начать с эскиза");
        draw_frame(&mut app, &ctx, vec![]);
        click_at(&mut app, &ctx, egui::pos2(650., 205.));
        assert_eq!(app.sketch().unwrap().pending.len(), 1);
        click_at(&mut app, &ctx, egui::pos2(790., 325.));
        assert_eq!(app.sketch().unwrap().entities.len(), 4);
        click_label(&mut app, &ctx, "Выдавить (Enter)");
        assert!(app.volume().is_some_and(|volume| volume > 10.));
    }

    #[test]
    fn welcome_to_editable_part_and_print_export() {
        let mut app = QcApp::new(None);
        assert!(app.part().is_none());
        let ctx = egui::Context::default();
        app.run_action(PanelAction::StartFirstPart, &ctx);
        let session = app.sketch.as_mut().expect("пустой эскиз");
        assert!(session.first_part);
        assert_eq!(session.editor.tool, SketchTool::Rect);
        add_starter_rectangle(session).expect("контур пластины");
        assert!(add_starter_rectangle(session).is_err());
        session.editor.add_circle([0., 0.], 3.).expect("отверстие");
        app.run_action(PanelAction::SketchDone, &ctx);
        assert!(!app.is_sketch_mode(), "{:?}", app.status());
        assert!(app.first_part_done);
        let original = (40. * 28. - std::f64::consts::PI * 9.) * 5.;
        assert!((app.volume().expect("объём") - original).abs() < 1e-5);
        assert!(app.has_unsaved_changes());

        let size = app
            .editor
            .rect_size
            .as_mut()
            .expect("размеры прямоугольника");
        *size = ["46".to_string(), "30".to_string()];
        app.run_action(PanelAction::Apply, &ctx);
        let resized = (46. * 30. - std::f64::consts::PI * 9.) * 5.;
        assert!((app.volume().expect("объём после смены размеров") - resized).abs() < 1e-5);

        app.run_action(PanelAction::HoleWizardDialog, &ctx);
        app.hole_wizard.x = 12.;
        app.run_action(PanelAction::CreateHole, &ctx);
        assert!(matches!(
            app.part().unwrap().features[1].kind,
            FeatureKind::Hole { .. }
        ));
        app.editor.radius = "2".to_string();
        app.run_action(PanelAction::Apply, &ctx);
        let expected = resized - std::f64::consts::PI * 4. * 5.;
        assert!((app.volume().expect("объём после смены радиуса") - expected).abs() < 1e-5);

        let dir = std::env::temp_dir().join(format!(
            "qc-first-part-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&dir).unwrap();
        let stl = dir.join("plate.stl");
        let project = dir.join("plate.json");
        app.run_action(PanelAction::SaveAsDialog, &ctx);
        assert_eq!(app.dialog, Dialog::SaveAs);
        app.save_path = project.display().to_string();
        app.run_action(PanelAction::Save, &ctx);
        app.run_action(PanelAction::ExportStlDialog, &ctx);
        assert_eq!(app.dialog, Dialog::ExportStl);
        app.stl_path = stl.display().to_string();
        app.run_action(PanelAction::ExportStl, &ctx);
        let stl_bytes = fs::metadata(&stl).expect("STL на диске").len();
        assert!(stl_bytes > 84);
        let restored = QcApp::new(Some(project));
        assert!((restored.volume().expect("объём после открытия") - expected).abs() < 1e-5);
        assert!(!restored.first_part_done);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_axis_aligned_rectangles_get_width_and_length_fields() {
        let diamond = Profile::Polygon {
            points: vec![[0., -1.], [1., 0.], [0., 1.], [-1., 0.]],
        };
        assert_eq!(rectangle_bounds(&diamond), None);
        let diagonal = Profile::Polygon {
            points: vec![[-2., -1.], [2., 1.], [2., -1.], [-2., 1.]],
        };
        assert_eq!(rectangle_bounds(&diagonal), None);
        let rectangle = Profile::Polygon {
            points: vec![[-2., -1.], [2., -1.], [2., 1.], [-2., 1.]],
        };
        assert!(resize_rectangle(rectangle.clone(), [-1., 2.]).is_err());
        assert_eq!(
            resize_rectangle(rectangle.clone(), [4., 2.]).unwrap(),
            rectangle
        );
    }

    #[test]
    fn bad_first_sketch_stays_open_and_explains_the_error() {
        let mut app = QcApp::new(None);
        app.start_first_part();
        app.finish_sketch_action();
        assert!(app.part().is_none());
        assert!(app.sketch.as_ref().unwrap().message.is_some());
        assert!(!app.first_part_done);
        app.cancel_sketch();
        assert!(app.sketch.is_none());
    }
}

//! Параметрический монтажный уголок. За формой остаётся обычный Part JSON:
//! два объёма и два отверстия на разных плоскостях, без отдельного формата.

use super::*;

const VERSION_KEY: &str = "qc_bracket_version";
const NAMES: [&str; 6] = [
    "bracket_width",
    "bracket_depth",
    "bracket_height",
    "bracket_thickness",
    "bracket_base_hole",
    "bracket_wall_hole",
];
const LABELS: [&str; 6] = [
    "Ширина основания",
    "Глубина основания",
    "Высота стойки",
    "Толщина обеих полок",
    "Диаметр отверстия в основании",
    "Диаметр отверстия в стойке",
];
const DEFAULTS: [f64; 6] = [48., 34., 34., 5., 5., 5.];

#[derive(Default)]
pub(super) struct BracketForm {
    fields: [String; 6],
    error: Option<String>,
    editing: bool,
}

impl BracketForm {
    fn new() -> Self {
        Self {
            fields: DEFAULTS.map(format_value),
            ..Self::default()
        }
    }

    fn from_part(part: &Part) -> Self {
        let fields = NAMES.map(|name| match &part.parameters[name] {
            ParamValue::Number(n) => format_value(*n),
            ParamValue::Text(raw) => raw.clone(),
        });
        Self {
            fields,
            editing: true,
            error: None,
        }
    }

    fn parameters(&self, part: Option<&Part>) -> Result<BTreeMap<String, ParamValue>, CadError> {
        let mut params = part.map(|p| p.parameters.clone()).unwrap_or_default();
        params.insert(VERSION_KEY.to_string(), ParamValue::Number(1.));
        for (index, key) in NAMES.into_iter().enumerate() {
            let raw = self.fields[index].trim();
            if raw.is_empty() {
                return invalid(format!("Заполните поле «{}»", LABELS[index]));
            }
            // Запятая в одном числе допустима, а запятые в формулах остаются
            // разделителями аргументов (например, min(a, 20)).
            let number = raw
                .parse::<f64>()
                .or_else(|_| raw.replace(',', ".").parse());
            let value = match number {
                Ok(n) if n.is_finite() => ParamValue::Number(n),
                Ok(_) => return invalid(format!("«{}»: нужно конечное число", LABELS[index])),
                Err(_) => ParamValue::Text(raw.to_string()),
            };
            params.insert(key.to_string(), value);
        }
        let resolved = expr::resolve_parameters(&params)
            .map_err(|e| CadError::InvalidParameter(format!("Размеры: {e}")))?;
        let values = NAMES.map(|key| resolved[key]);
        validate_dimensions(values)?;
        Ok(params)
    }
}

fn invalid<T>(message: impl Into<String>) -> Result<T, CadError> {
    Err(CadError::InvalidParameter(message.into()))
}

fn validate_dimensions(
    [width, depth, height, thickness, base_hole, wall_hole]: [f64; 6],
) -> Result<(), CadError> {
    for (label, value) in LABELS
        .into_iter()
        .zip([width, depth, height, thickness, base_hole, wall_hole])
    {
        if !value.is_finite() || !(0.1..=10_000.).contains(&value) {
            return invalid(format!("«{label}»: укажите от 0,1 до 10 000 мм"));
        }
    }
    const EDGE_CLEARANCE: f64 = 1.;
    if base_hole + 2. * EDGE_CLEARANCE > width.min(depth - thickness) {
        return invalid(
            "Отверстие основания слишком большое. Увеличьте основание или уменьшите диаметр; до края и стойки нужно оставить по 1 мм.",
        );
    }
    if wall_hole + 2. * EDGE_CLEARANCE > width.min(height - thickness) {
        return invalid(
            "Отверстие стойки слишком большое. Увеличьте высоту или уменьшите диаметр; до края и основания нужно оставить по 1 мм.",
        );
    }
    Ok(())
}

pub(super) fn is_bracket(part: &Part) -> bool {
    matches!(
        part.parameters.get(VERSION_KEY),
        Some(ParamValue::Number(1.))
    ) && NAMES
        .into_iter()
        .all(|key| part.parameters.contains_key(key))
}

fn make_bracket(params: BTreeMap<String, ParamValue>) -> Result<Part, CadError> {
    let json = serde_json::json!({
        "schema_version": 2,
        "name": "Монтажный кронштейн",
        "units": "mm",
        "parameters": params,
        "next_feature_id": 5,
        "features": [
            {
                "id": 1, "type": "box", "name": "Основание", "mode": "add",
                "size": ["bracket_width", "bracket_depth", "bracket_thickness"],
                "at": [0, "bracket_depth/2", "bracket_thickness/2"]
            },
            {
                "id": 2, "type": "box", "name": "Стойка", "mode": "add",
                "size": ["bracket_width", "bracket_thickness", "bracket_height"],
                "at": [0, "bracket_thickness/2", "bracket_height/2"]
            },
            {
                "id": 3, "type": "extrude", "name": "Отверстие основания", "mode": "cut",
                "profile": { "type": "circle", "radius": "bracket_base_hole/2" },
                "on_plane": "xy", "height": "bracket_thickness+2",
                "at": [0, "(bracket_depth+bracket_thickness)/2", -1]
            },
            {
                "id": 4, "type": "extrude", "name": "Отверстие стойки", "mode": "cut",
                "profile": { "type": "circle", "radius": "bracket_wall_hole/2" },
                "on_plane": "xz", "height": "bracket_thickness+2",
                "at": [0, "bracket_thickness+1", "(bracket_height+bracket_thickness)/2"]
            }
        ]
    });
    Part::from_json(&json.to_string())
}

fn check_candidate(part: &Part) -> Result<(), CadError> {
    let report = part.evaluate_report();
    if let Some(index) = report.failed_at {
        let message = match report.statuses.get(index) {
            Some(FeatureStatus::Error { message }) => message.clone(),
            _ => format!("Не построилась операция {}", index + 1),
        };
        return invalid(message);
    }
    if report.solid.is_none() {
        return invalid("После изменения не осталось тела");
    }
    Ok(())
}

impl QcApp {
    pub(super) fn show_bracket_form(&mut self) {
        if self.sketch.is_some() {
            return;
        }
        self.bracket_form = match self.part.as_ref() {
            Some(part) if is_bracket(part) => BracketForm::from_part(part),
            None => BracketForm::new(),
            _ => return,
        };
        self.dialog = Dialog::Bracket;
    }

    fn apply_bracket_form(&mut self) -> Result<(), CadError> {
        if self.bracket_form.editing {
            let Some(mut part) = self.part.as_ref().filter(|part| is_bracket(part)).cloned() else {
                return invalid("Кронштейн больше не открыт");
            };
            let parameters = self.bracket_form.parameters(Some(&part))?;
            if part.parameters == parameters {
                return Ok(());
            }
            // Меняем только параметры. Добавленные операции, история,
            // переименования, файл и прежний ракурс остаются на месте.
            part.set_parameters(parameters)?;
            check_candidate(&part)?;
            self.commit_part(part, "изменить размеры кронштейна")?;
            self.reset_feature_edit();
        } else {
            // Создание доступно только с пустого экрана; не подменяем другие
            // файлы даже если состояние успело измениться за открытой формой.
            if self.part.is_some() || self.sketch.is_some() {
                return invalid("Чтобы создать новый кронштейн, начните с пустого экрана");
            }
            let part = make_bracket(self.bracket_form.parameters(None)?)?;
            check_candidate(&part)?;
            self.load_part_with(part)?;
            self.part_path = None;
            self.path_input = "bracket.json".to_string();
            self.save_path = self.path_input.clone();
            self.stl_path = "bracket.stl".to_string();
            self.step_path = "bracket.step".to_string();
            self.threemf_path = "bracket.3mf".to_string();
            self.slice_output = "bracket.gcode".to_string();
            self.mark_changed();
            self.status = Status::Ok(self.report_summary("Кронштейн создан"));
        }
        Ok(())
    }

    pub(super) fn confirm_bracket_form(&mut self) {
        match self.apply_bracket_form() {
            Ok(()) => self.dialog = Dialog::None,
            Err(error) => self.bracket_form.error = Some(error.to_string()),
        }
    }

    pub(super) fn bracket_dialog(&mut self, ctx: &egui::Context) -> PanelAction {
        let mut action = PanelAction::None;
        let editing = self.bracket_form.editing;
        let title = if editing {
            "Размеры кронштейна"
        } else {
            "Монтажный кронштейн"
        };
        let response = egui::Modal::new(egui::Id::unique("qc-bracket-form")).show(ctx, |ui| {
            ui.set_min_width(350.);
            ui.heading(title);
            ui.label("Основание и стойка образуют угол 90°. В каждой полке по одному сквозному отверстию.");
            ui.add_space(8.);
            egui::Grid::new("qc-bracket-dims").num_columns(2).show(ui, |ui| {
                for (idx, field) in self.bracket_form.fields.iter_mut().enumerate() {
                    ui.label(format!("{}, мм", LABELS[idx]));
                    let r = ui.add(
                        egui::TextEdit::singleline(field)
                            .id_salt(("qc-bracket-field",idx))
                            .desired_width(80.),
                    );
                    if r.changed() { self.bracket_form.error = None; }
                    ui.end_row();
                }
            });
            if let Some(error) = &self.bracket_form.error {
                ui.colored_label(appearance::Palette::get(ui).error, error);
            }
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| {
                let label = if editing { "Применить размеры" } else { "Создать кронштейн" };
                if appearance::primary(ui, label, [160., 36.], true).clicked() {
                    action = PanelAction::ApplyBracket;
                }
                if ui.button("Отмена").clicked() {
                    self.dialog = Dialog::None;
                }
            });
        });
        if response.should_close() {
            self.dialog = Dialog::None;
        }
        action
    }

    pub(super) fn bracket_next_steps(&self, ui: &mut egui::Ui) -> PanelAction {
        let mut action = PanelAction::None;
        let can_export = self.solid().is_some()
            && self.failed_at.is_none()
            && self.part.as_ref().is_some_and(|p| p.rollback.is_none());
        ui.horizontal_wrapped(|ui| {
            ui.strong("Монтажный кронштейн");
            for (label, button, enabled) in [
                ("Размеры и отверстия…", PanelAction::BracketDialog, true),
                ("Сохранить проект…", PanelAction::SaveAsDialog, true),
                ("Экспорт STL…", PanelAction::ExportStlDialog, can_export),
                ("Экспорт 3MF…", PanelAction::Export3mfDialog, can_export),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    action = button;
                }
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(app: &mut QcApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1024., 700.),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.draw(ui));
        output.textures_delta.clear();
        output
    }

    fn text_center(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| text_center(s, label)),
            _ => None,
        }
    }

    fn click(app: &mut QcApp, ctx: &egui::Context, label: &str) {
        // Модальное окно сначала измеряет контент, затем встаёт в центр.
        render(app, ctx, vec![]);
        let output = render(app, ctx, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| {
                let pos = text_center(&shape.shape, label)?;
                shape.clip_rect.contains(pos).then_some(pos)
            })
            .unwrap_or_else(|| panic!("Не видно кнопки «{label}»"));
        for pressed in [true, false] {
            render(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn expected_volume([width, depth, height, thickness, base_hole, wall_hole]: [f64; 6]) -> f64 {
        width * thickness * (depth + height - thickness)
            - std::f64::consts::PI * (base_hole.powi(2) + wall_hole.powi(2)) * thickness / 4.
    }

    fn check_geometry(app: &QcApp, dimensions: [f64; 6]) {
        let solid = app.solid().expect("кронштейн построен");
        let [lo, hi] = solid.bounding_box();
        for (actual, expected) in [
            (hi.x - lo.x, dimensions[0]),
            (hi.y - lo.y, dimensions[1]),
            (hi.z - lo.z, dimensions[2]),
        ] {
            assert!(
                (actual - expected).abs() < 1e-5,
                "actual {actual}, expected {expected}"
            );
        }
        let expected = expected_volume(dimensions);
        let actual = app.volume().unwrap();
        assert!(
            (actual - expected).abs() < 1e-5,
            "actual {actual}, expected {expected}"
        );
        assert!(app.failed_at.is_none());
    }

    fn verify_binary_stl(bytes: &[u8]) {
        let triangle_count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
        assert!(triangle_count > 24);
        assert_eq!(bytes.len(), 84 + 50 * triangle_count);
        let mut edges = BTreeMap::<([i64; 3], [i64; 3]), (usize, i32)>::new();
        for triangle in bytes[84..].chunks_exact(50) {
            let v: [[i64; 3]; 3] = std::array::from_fn(|point| {
                std::array::from_fn(|axis| {
                    let i = 12 + point * 12 + axis * 4;
                    let coord = f32::from_le_bytes(triangle[i..i + 4].try_into().unwrap());
                    assert!(coord.is_finite());
                    (f64::from(coord) * 100_000.).round() as i64
                })
            });
            for (p, q) in [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])] {
                assert_ne!(p, q, "Вырожденное ребро в STL");
                let (key, sign) = if p < q { ((p, q), 1) } else { ((q, p), -1) };
                let (count, winding) = edges.entry(key).or_default();
                *count += 1;
                *winding += sign;
            }
        }
        let defects = edges
            .values()
            .filter(|(count, winding)| *count != 2 || *winding != 0)
            .count();
        assert_eq!(
            defects, 0,
            "STL должен быть замкнут и согласован по ориентации"
        );
    }

    #[test]
    fn native_welcome_to_two_face_printable_bracket_and_reopen() {
        let mut app = QcApp::new(None);
        let ctx = egui::Context::default();
        appearance::install(&ctx);

        click(&mut app, &ctx, "Монтажный кронштейн…");
        assert_eq!(app.dialog, Dialog::Bracket);
        click(&mut app, &ctx, "Создать кронштейн");
        assert_eq!(app.dialog, Dialog::None, "{:?}", app.bracket_form.error);
        check_geometry(&app, DEFAULTS);
        assert!(app.has_unsaved_changes());

        // Это не повторное создание шаблона: другие редактирования остаются.
        app.apply_timeline_action(TimelineAction::Rename(1, "Стойка, вариант А".to_string()));
        let dir = std::env::temp_dir().join(format!(
            "qc-native-bracket-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&dir).unwrap();
        let project = dir.join("mount.json");
        let stl = dir.join("mount.stl");
        let three_mf = dir.join("mount.3mf");
        app.save_part(&project).unwrap();

        click(&mut app, &ctx, "Размеры и отверстия…");
        assert_eq!(app.dialog, Dialog::Bracket);
        let original_file = fs::read(&project).unwrap();
        app.bracket_form.fields[4] = "40".to_string();
        click(&mut app, &ctx, "Применить размеры");
        assert_eq!(app.dialog, Dialog::Bracket);
        assert!(
            app.bracket_form
                .error
                .as_deref()
                .is_some_and(|s| s.contains("слишком большое"))
        );
        check_geometry(&app, DEFAULTS);
        assert!(!app.has_unsaved_changes());
        assert_eq!(fs::read(&project).unwrap(), original_file);

        let new = [56., 42., 39., 6., 6.5, 8.];
        app.bracket_form.fields = new.map(format_value);
        app.bracket_form.fields[4] = "6,5".to_string();
        click(&mut app, &ctx, "Применить размеры");
        assert_eq!(app.dialog, Dialog::None, "{:?}", app.bracket_form.error);
        check_geometry(&app, new);
        assert_eq!(
            app.part().unwrap().features[1].name.as_deref(),
            Some("Стойка, вариант А")
        );
        assert_eq!(app.part_path.as_deref(), Some(project.as_path()));
        assert!(app.has_unsaved_changes());
        assert!(app.undo());
        check_geometry(&app, DEFAULTS);
        assert!(app.redo());
        check_geometry(&app, new);

        click(&mut app, &ctx, "Сохранить проект…");
        assert_eq!(app.dialog, Dialog::SaveAs);
        app.save_path = project.display().to_string();
        app.run_action(PanelAction::Save, &ctx);
        app.dialog = Dialog::None;

        click(&mut app, &ctx, "Экспорт STL…");
        assert_eq!(app.dialog, Dialog::ExportStl);
        app.stl_path = stl.display().to_string();
        app.run_action(PanelAction::ExportStl, &ctx);
        app.dialog = Dialog::None;
        verify_binary_stl(&fs::read(&stl).unwrap());

        click(&mut app, &ctx, "Экспорт 3MF…");
        assert_eq!(app.dialog, Dialog::Export3mf);
        app.threemf_path = three_mf.display().to_string();
        app.run_action(PanelAction::Export3mf, &ctx);
        let package = fs::read(&three_mf).unwrap();
        assert!(package.starts_with(b"PK"));
        assert!(package.windows(13).any(|s| s == b"3D/3dmodel.mo"));
        assert!(package.windows(17).any(|s| s == b"unit=\"millimeter\""));

        let mut reopened = QcApp::new(Some(project));
        assert!(reopened.part().is_some_and(is_bracket));
        check_geometry(&reopened, new);
        click(&mut reopened, &ctx, "Размеры и отверстия…");
        assert_eq!(reopened.bracket_form.fields[4], "6.5");
        assert_eq!(reopened.bracket_form.fields[5], "8");
        fs::remove_dir_all(&dir).unwrap();
    }
}

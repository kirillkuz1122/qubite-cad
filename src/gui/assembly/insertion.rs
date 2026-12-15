//! Insert an existing part definition as a new root placement.

use super::*;

#[derive(Default)]
pub(super) struct InsertPlacement {
    component: Option<ComponentId>,
    name: String,
    xyz: [String; 3],
    pub(super) error: Option<String>,
}

fn part_label(component: &crate::document::Component) -> String {
    format!("{} · компонент #{}", component.name, component.id.0)
}

impl InsertPlacement {
    fn edit(&self, document: &Document) -> Result<AssemblyEdit, CadError> {
        let id = self
            .component
            .ok_or_else(|| CadError::InvalidParameter("выберите определение детали".into()))?;
        let component = document.component(id).map_err(document_error)?;
        if !matches!(component.body, ComponentKind::Part { .. }) {
            return Err(CadError::InvalidParameter(
                "вставка поддерживает определения деталей, не подсборок".into(),
            ));
        }
        let mut xyz = [0.0; 3];
        for (i, input) in self.xyz.iter().enumerate() {
            if !input.trim().is_empty() {
                xyz[i] = input
                    .trim()
                    .replace(',', ".")
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.abs() <= 1_000_000.0)
                    .ok_or_else(|| {
                        CadError::InvalidParameter(format!(
                            "{}: введите число от −1 000 000 до 1 000 000 мм",
                            ["X", "Y", "Z"][i]
                        ))
                    })?;
            }
        }
        let name = self.name.trim();
        Ok(AssemblyEdit::Insert {
            parent: document.root(),
            component: id,
            name: if name.is_empty() {
                component.name.clone()
            } else {
                name.to_string()
            },
            pose: Pose::from_translation(xyz),
        })
    }
}

impl AssemblyWorkspace {
    pub(super) fn can_insert_part(&self) -> bool {
        self.document()
            .components()
            .iter()
            .any(|c| matches!(c.body, ComponentKind::Part { .. }))
    }

    pub(super) fn insertion_ui(&mut self, ctx: &egui::Context) -> Option<AssemblyEdit> {
        let document = self.session.document();
        let draft = self.insertion.as_mut()?;
        let mut confirmed = false;
        let mut canceled = false;
        egui::Modal::new(egui::Id::unique("qc-assembly-insert-part")).show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.heading("Добавить экземпляр детали");
            ui.weak("В корень сборки. Определение общее, положение экземпляра независимое.");
            let label = draft
                .component
                .and_then(|id| document.component(id).ok())
                .map_or_else(|| "Выберите определение".to_string(), part_label);
            egui::ComboBox::from_id_salt("assembly-insertion-component")
                .selected_text(label)
                .width(315.0)
                .show_ui(ui, |ui| {
                    for component in document
                        .components()
                        .iter()
                        .filter(|c| matches!(c.body, ComponentKind::Part { .. }))
                    {
                        ui.selectable_value(
                            &mut draft.component,
                            Some(component.id),
                            part_label(component),
                        );
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut draft.name)
                    .hint_text("Имя экземпляра (необязательно)")
                    .desired_width(315.0),
            );
            ui.label("Положение в корне сборки, мм (пусто = 0)");
            ui.horizontal(|ui| {
                for (i, hint) in ["X · 0", "Y · 0", "Z · 0"].into_iter().enumerate() {
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.xyz[i])
                            .id_salt(("new-placement-xyz", i))
                            .hint_text(hint)
                            .desired_width(86.0),
                    );
                }
            });
            if let Some(error) = &draft.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                confirmed = ui
                    .add_enabled(
                        draft.component.is_some(),
                        egui::Button::new("Добавить в сборку"),
                    )
                    .clicked();
                canceled = ui.button("Отмена").clicked();
            });
        });
        if canceled || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.insertion = None;
            return None;
        }
        if !confirmed {
            return None;
        }
        match draft.edit(document) {
            Ok(edit) => Some(edit),
            Err(error) => {
                draft.error = Some(error.to_string());
                None
            }
        }
    }
}

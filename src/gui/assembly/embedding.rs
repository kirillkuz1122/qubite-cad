use super::*;

#[derive(Default)]
pub(super) struct EmbedDraft {
    path: String,
    error: Option<String>,
}

impl QcApp {
    pub(super) fn embed_ui(&mut self, ctx: &egui::Context) {
        let Some(draft) = self
            .assembly
            .as_mut()
            .and_then(|workspace| workspace.embedding.as_mut())
        else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("qc-assembly-embed")).show(ctx, |ui| {
            ui.set_min_width(400.0);
            ui.heading("Встроить готовую деталь");
            ui.label("Локальная деталь v2 (.json) без ссылок STEP; источник не меняется.");
            ui.add(
                egui::TextEdit::singleline(&mut draft.path)
                    .hint_text("Путь к part.json")
                    .desired_width(370.0),
            );
            ui.weak("Создаёт определение и экземпляр в начале координат сборки.");
            if let Some(message) = &draft.error {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            ui.horizontal(|ui| {
                confirm = ui
                    .add_enabled(
                        !draft.path.trim().is_empty(),
                        egui::Button::new("Встроить в сборку"),
                    )
                    .clicked();
                cancel = ui.button("Отмена").clicked();
            });
        });
        let result = if confirm && !cancel {
            let path = PathBuf::from(draft.path.trim());
            Some(self.embed_part_file(&path))
        } else {
            None
        };
        if let Some(workspace) = &mut self.assembly {
            if cancel
                || ctx.input(|i| i.key_pressed(egui::Key::Escape))
                || matches!(result, Some(Ok(())))
            {
                workspace.embedding = None;
            } else if let Some(Err(error)) = result
                && let Some(draft) = &mut workspace.embedding
            {
                draft.error = Some(error.to_string());
            }
        }
        if confirm || cancel {
            ctx.request_repaint();
        }
    }

    fn embed_part_file(&mut self, path: &Path) -> Result<(), CadError> {
        let part = Document::read_embeddable_part(path).map_err(document_error)?;
        let workspace = self
            .assembly
            .as_ref()
            .ok_or_else(|| CadError::InvalidParameter("нет открытой сборки".into()))?;
        let mut candidate = workspace.session.clone();
        let id = candidate
            .embed_part(part, Pose::IDENTITY)
            .map_err(document_error)?;
        self.commit_assembly_session(candidate, Some(id))
    }
}

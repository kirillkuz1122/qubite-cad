//! Unified frontend routing for the workbench, keyboard and search.

use super::*;
use crate::command_catalog::{CommandId, NativeCommand, NativeContext};
use studio_icons::Icon;
use workbench::{StudioTab, eyebrow, icon_button};

impl PaletteCommand {
    pub(super) fn catalog_id(self) -> Option<CommandId> {
        use CommandId as Id;
        use StudioOperation as Op;
        Some(match self {
            Self::Sketch => Id::SketchStart,
            Self::Operation(Op::Box) => Id::SolidBox,
            Self::Operation(Op::Cylinder) => Id::SolidCylinder,
            Self::Operation(Op::Sphere) => Id::SolidSphere,
            Self::Operation(Op::Cone) => Id::SolidCone,
            Self::Operation(Op::Extrude) => Id::SolidExtrude,
            Self::Operation(Op::Hole) => Id::SolidHole,
            Self::Operation(Op::CircularPattern) => Id::SolidCircularPattern,
            Self::FilletAll => Id::SolidFilletAll,
            Self::ChamferAll => Id::SolidChamferAll,
            Self::Measure => Id::InspectMeasure,
            Self::CheckPrint => Id::InspectPrintability,
            Self::ExportStep => Id::ExportStep,
            Self::ExportStl => Id::ExportStl,
            Self::Export3mf => Id::ExportThreeMf,
            _ => return None,
        })
    }

    pub(super) fn catalog_action(self) -> Option<PanelAction> {
        use NativeCommand as Native;
        use StudioOperation as Op;
        Some(match self.catalog_id()?.definition().native? {
            Native::StartSketch => PanelAction::StartSketch,
            Native::FinishSketch => PanelAction::BeginOperation(Op::Extrude),
            Native::BoxDialog => PanelAction::BeginOperation(Op::Box),
            Native::CylinderDialog => PanelAction::BeginOperation(Op::Cylinder),
            Native::SphereDialog => PanelAction::BeginOperation(Op::Sphere),
            Native::ConeDialog => PanelAction::BeginOperation(Op::Cone),
            Native::HoleDialog => PanelAction::BeginOperation(Op::Hole),
            Native::CircularPatternDialog => PanelAction::BeginOperation(Op::CircularPattern),
            Native::FilletAll => PanelAction::BeginOperation(Op::Fillet),
            Native::ChamferAll => PanelAction::BeginOperation(Op::Chamfer),
            Native::Measure => PanelAction::ShowMeasure,
            Native::CheckPrint => PanelAction::CheckPrint,
            Native::ExportStepDialog => PanelAction::ExportStepDialog,
            Native::ExportStlDialog => PanelAction::ExportStlDialog,
            Native::Export3mfDialog => PanelAction::Export3mfDialog,
        })
    }

    pub(super) fn icon(self) -> Icon {
        match self {
            Self::NewPart | Self::Open | Self::OpenExample(_) => Icon::File,
            Self::Save => Icon::Save,
            Self::ExportStep | Self::ExportStl | Self::Export3mf | Self::ImportStep => Icon::Upload,
            Self::Slice => Icon::Layers,
            Self::Sketch => Icon::SquarePen,
            Self::HoleWizard => Icon::CircleDot,
            Self::FilletAll => Icon::Radius,
            Self::ChamferAll => Icon::Triangle,
            Self::Undo => Icon::Undo2,
            Self::Redo => Icon::Redo2,
            Self::Fit => Icon::Maximize,
            Self::Operation(operation) => operation.icon(),
            Self::SketchTool(tool) => workbench::sketch_tool_icon(tool),
            Self::Measure => Icon::Ruler,
            Self::Section => Icon::ScanLine,
            Self::Params | Self::About => Icon::SlidersHorizontal,
            Self::CheckPrint => Icon::Check,
            Self::Plate | Self::Templates => Icon::LayoutGrid,
        }
    }

    pub(super) fn detail(self) -> &'static str {
        match self {
            Self::NewPart => "Пустой проект без заготовки.",
            Self::Open => "Открыть редактируемый part.json. Ctrl+O.",
            Self::Save => "Сохранить part.json. Ctrl+S.",
            Self::Sketch => "Нарисовать свободный контур в редакторе эскиза.",
            Self::Measure => "Габариты, объём и выбранная точка. I.",
            Self::Section => "Показать или скрыть сечение тела по Z.",
            Self::CheckPrint => "Проверить сетку и габариты перед нарезкой.",
            Self::Operation(op) => op.description(),
            Self::FilletAll => StudioOperation::Fillet.description(),
            Self::ChamferAll => StudioOperation::Chamfer.description(),
            Self::ImportStep => "Вставить STEP как тело без исходной истории.",
            Self::ExportStep => "Экспорт точного тела в STEP. Ctrl+E.",
            Self::ExportStl => "Экспорт сетки STL в миллиметрах.",
            Self::Export3mf => "Экспорт объекта с миллиметровыми единицами.",
            Self::Undo => "Отменить последнее действие. Ctrl+Z.",
            Self::Redo => "Повторить отменённое действие. Ctrl+Y.",
            Self::Fit => "Вписать модель в окно. F.",
            Self::Params => "Именованные размеры и выражения.",
            Self::Plate => "Разложить несколько независимых деталей для печати.",
            Self::Slice => "Нарезать локально через установленный OrcaSlicer.",
            Self::Templates => "Открыть каталог печатных образцов.",
            Self::About => "Версия приложения, лицензии и 3D-адаптер.",
            Self::HoleWizard => "Сквозное или глухое отверстие под стандартный крепёж.",
            Self::OpenExample(_) => "Открыть встроенный пример детали.",
            Self::SketchTool(tool) => tool.shortcut(),
        }
    }
}

impl QcApp {
    pub(super) fn studio_command_available(&self, command: PaletteCommand) -> bool {
        if self.pending_unsaved.is_some() || self.dialog != Dialog::None || self.operation.is_some()
        {
            return false;
        }
        if self.editing_saved_sketch() {
            return matches!(
                command,
                PaletteCommand::Fit | PaletteCommand::SketchTool(SketchTool::Dimension)
            );
        }
        let sketching = self.sketch.is_some();
        let body = self.solid().is_some() && self.failed_at.is_none();
        let model = self.part.is_some();
        if let Some(native) = command.catalog_id().and_then(|id| id.definition().native) {
            // In Model the Extrude entry is also the route to a new sketch. The
            // typed FinishSketch action is checked once a profile is present.
            if native != NativeCommand::FinishSketch || sketching {
                let allowed = native.is_available(NativeContext {
                    sketch_active: sketching,
                    has_solid: body,
                });
                if !allowed {
                    return false;
                }
            }
        }
        if command == PaletteCommand::Operation(StudioOperation::Revolve)
            && self.sketch.as_ref().is_some_and(|s| s.face.is_some())
        {
            return false;
        }
        if sketching {
            return matches!(
                command,
                PaletteCommand::SketchTool(_)
                    | PaletteCommand::Fit
                    | PaletteCommand::Operation(
                        StudioOperation::Extrude | StudioOperation::Revolve
                    )
            );
        }
        match command {
            PaletteCommand::SketchTool(_) => false,
            PaletteCommand::Operation(op) => {
                if op.needs_pattern_source() {
                    body && !self.studio_pattern_sources().is_empty()
                } else {
                    body || !op.needs_solid()
                }
            }
            PaletteCommand::Undo => self.can_undo(),
            PaletteCommand::Redo => self.can_redo(),
            PaletteCommand::Save | PaletteCommand::Params => model,
            PaletteCommand::Fit => {
                body || (self.studio.tab == StudioTab::Print && self.plate_mesh.is_some())
            }
            PaletteCommand::Slice => {
                body && self.slice_rx.is_none() && !self.slice_output.trim().is_empty()
            }
            PaletteCommand::Measure
            | PaletteCommand::Section
            | PaletteCommand::CheckPrint
            | PaletteCommand::ExportStep
            | PaletteCommand::ExportStl
            | PaletteCommand::Export3mf
            | PaletteCommand::HoleWizard
            | PaletteCommand::FilletAll
            | PaletteCommand::ChamferAll => body,
            _ => true,
        }
    }

    pub(super) fn show_studio_palette(&mut self) {
        if self.palette_open
            || self.dialog != Dialog::None
            || self.operation.is_some()
            || self.pending_unsaved.is_some()
        {
            return;
        }
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_selected = 0;
        self.palette_focus = true;
    }

    pub(super) fn studio_palette(&mut self, ctx: &egui::Context) -> PanelAction {
        if !self.palette_open {
            return PanelAction::None;
        }
        let c = self.studio.colors();
        let width = (ctx.content_rect().width() - 48.0).clamp(280.0, 495.0);
        let mut chosen = None;
        let mut close = false;
        let input_id = egui::Id::unique("qc-studio-palette-input");
        let modal = egui::Modal::new(egui::Id::unique("qc-studio-palette"))
            .frame(
                c.frame(14)
                    .corner_radius(10.0)
                    .stroke(egui::Stroke::new(1.0, c.accent)),
            )
            .backdrop_color(egui::Color32::from_black_alpha(155))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.add(Icon::Search.image(ui, 18.0, c.accent));
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.palette_query)
                            .id_salt("qc-studio-query")
                            .id(input_id)
                            .desired_width((width - 72.0).max(190.0))
                            .hint_text("Найти инструмент…"),
                    );
                    if self.palette_focus {
                        response.request_focus();
                        self.palette_focus = false;
                    }
                    if response.changed() {
                        self.palette_selected = 0;
                    }
                    if ui.small_button("Esc").clicked() {
                        close = true;
                    }
                });
                ui.add_space(6.0);
                eyebrow(
                    ui,
                    if self.palette_query.trim().is_empty() {
                        "ДОСТУПНЫЕ КОМАНДЫ"
                    } else {
                        "РЕЗУЛЬТАТЫ ПОИСКА"
                    },
                    c,
                );
                let results: Vec<_> = palette_filter(&self.palette_query)
                    .into_iter()
                    .filter(|&command| self.studio_command_available(command))
                    .collect();
                let (up, down, enter, esc) = ui.input(|input| {
                    (
                        input.key_pressed(egui::Key::ArrowUp),
                        input.key_pressed(egui::Key::ArrowDown),
                        input.key_pressed(egui::Key::Enter),
                        input.key_pressed(egui::Key::Escape),
                    )
                });
                if esc {
                    close = true;
                }
                if results.is_empty() {
                    self.palette_selected = 0;
                    ui.weak("Нет подходящей команды в текущем режиме.");
                } else {
                    self.palette_selected = self.palette_selected.min(results.len() - 1);
                    if up {
                        self.palette_selected =
                            (self.palette_selected + results.len() - 1) % results.len();
                    }
                    if down {
                        self.palette_selected = (self.palette_selected + 1) % results.len();
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("qc-palette-list")
                        .max_height(280.0)
                        .show(ui, |ui| {
                            for (index, command) in results.iter().copied().enumerate() {
                                let selected = index == self.palette_selected;
                                let response =
                                    icon_button(ui, command.icon(), &command.label(), selected, c)
                                        .on_hover_text(command.detail());
                                if response.clicked() {
                                    chosen = Some(command);
                                }
                                if selected && (up || down) {
                                    response.scroll_to_me(Some(egui::Align::Center));
                                }
                            }
                        });
                    if enter && !esc {
                        chosen = Some(results[self.palette_selected]);
                    }
                }
                ui.add_space(5.0);
                ui.weak("Стрелки: выбрать  ·  Enter: выполнить");
            });
        if chosen.is_some() || close || modal.should_close() {
            self.palette_open = false;
            self.palette_focus = false;
            self.palette_query.clear();
            ctx.memory_mut(|mem| mem.surrender_focus(input_id));
        }
        if close {
            PanelAction::None
        } else {
            chosen.map_or(PanelAction::None, Self::palette_panel_action)
        }
    }
}

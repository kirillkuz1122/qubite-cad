//! Native studio layout. Configuration and timeline share the canonical QcApp state.

use super::*;
use studio_icons::Icon;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum StudioTab {
    Model,
    Print,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum StudioAppearance {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct StudioColors {
    pub panel: egui::Color32,
    pub ground: egui::Color32,
    pub canvas: egui::Color32,
    pub surface: egui::Color32,
    pub border: egui::Color32,
    pub text: egui::Color32,
    pub muted: egui::Color32,
    pub accent: egui::Color32,
    pub primary: egui::Color32,
    pub primary_ink: egui::Color32,
    pub success: egui::Color32,
    pub error: egui::Color32,
}

impl StudioColors {
    fn new(dark: bool) -> Self {
        let c = egui::Color32::from_rgb;
        if dark {
            Self {
                panel: c(27, 25, 22),
                ground: c(16, 15, 13),
                canvas: c(10, 9, 8),
                surface: c(36, 33, 29),
                border: c(60, 53, 46),
                text: c(243, 237, 227),
                muted: c(172, 161, 146),
                accent: c(113, 207, 255),
                primary: c(255, 155, 88),
                primary_ink: c(32, 20, 12),
                success: c(144, 222, 165),
                error: c(247, 158, 146),
            }
        } else {
            Self {
                panel: c(255, 252, 246),
                ground: c(242, 235, 222),
                canvas: c(250, 245, 234),
                surface: c(241, 234, 221),
                border: c(194, 179, 159),
                text: c(41, 32, 25),
                muted: c(100, 84, 70),
                accent: c(18, 93, 123),
                primary: c(248, 160, 101),
                primary_ink: c(42, 25, 13),
                success: c(35, 107, 60),
                error: c(141, 45, 37),
            }
        }
    }

    pub(super) fn frame(self, margin: i8) -> egui::Frame {
        egui::Frame::new().fill(self.panel).inner_margin(margin)
    }
}

pub(super) struct StudioState {
    pub tab: StudioTab,
    pub appearance: StudioAppearance,
    pub tree_visible: bool,
    pub inspector_visible: bool,
    pub timeline_visible: bool,
    pub axes_visible: bool,
    pub grid_visible: bool,
    pub pan_mode: bool,
    rename_focus: bool,
    pub picked_point: Option<[f32; 3]>,
    pub body_selected: bool,
    pub next_sketch_operation: StudioOperation,
    pub view: Option<ViewPreset>,
    dark: bool,
}

impl Default for StudioState {
    fn default() -> Self {
        Self {
            tab: StudioTab::Model,
            appearance: StudioAppearance::System,
            tree_visible: true,
            inspector_visible: true,
            timeline_visible: true,
            axes_visible: true,
            grid_visible: true,
            pan_mode: false,
            rename_focus: false,
            picked_point: None,
            body_selected: false,
            next_sketch_operation: StudioOperation::Extrude,
            view: Some(ViewPreset::Iso),
            dark: true,
        }
    }
}

impl StudioState {
    pub(super) fn colors(&self) -> StudioColors {
        StudioColors::new(self.dark)
    }

    pub(super) fn sync_theme(&mut self, ctx: &egui::Context) {
        self.dark = match self.appearance {
            StudioAppearance::Dark => true,
            StudioAppearance::Light => false,
            StudioAppearance::System => {
                ctx.input(|i| i.raw.system_theme) != Some(egui::Theme::Light)
            }
        };
        let id = egui::Id::unique("qc-workbench-theme");
        if ctx.data(|d| d.get_temp::<bool>(id)) == Some(self.dark) {
            return;
        }
        ctx.data_mut(|d| d.insert_temp(id, self.dark));
        let c = self.colors();
        let mut visuals = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = c.panel;
        visuals.window_fill = c.panel;
        visuals.extreme_bg_color = c.ground;
        visuals.faint_bg_color = c.surface;
        visuals.override_text_color = None;
        visuals.warn_fg_color = c.primary;
        visuals.error_fg_color = c.error;
        visuals.selection.bg_fill = c.accent.gamma_multiply(if self.dark { 0.25 } else { 0.19 });
        visuals.selection.stroke = egui::Stroke::new(1.0, c.accent);
        visuals.window_stroke = egui::Stroke::new(1.0, c.border);
        visuals.widgets.noninteractive.bg_fill = c.ground;
        visuals.widgets.noninteractive.weak_bg_fill = c.ground;
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, c.border);
        visuals.widgets.inactive.bg_fill = c.surface;
        visuals.widgets.inactive.weak_bg_fill = c.surface;
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, c.border);
        visuals.widgets.hovered.bg_fill = if self.dark { c.border } else { c.ground };
        visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, c.accent);
        visuals.widgets.active.bg_fill = visuals.selection.bg_fill;
        visuals.widgets.active.weak_bg_fill = visuals.selection.bg_fill;
        visuals.widgets.active.bg_stroke = visuals.selection.stroke;
        for visuals in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
        ] {
            visuals.fg_stroke = egui::Stroke::new(1.0, c.text);
        }
        let theme = if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        ctx.set_theme(theme);
        ctx.set_visuals_of(theme, visuals);
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(6.0, 5.0);
            style.spacing.button_padding = egui::vec2(7.0, 4.0);
        });
    }
}

pub(super) fn eyebrow(ui: &mut egui::Ui, title: &str, c: StudioColors) {
    ui.label(
        egui::RichText::new(title)
            .color(c.muted)
            .monospace()
            .size(10.0),
    );
}

pub(super) fn accent_button(ui: &mut egui::Ui, title: &str, c: StudioColors) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(title).strong().color(c.primary_ink)).fill(c.primary),
    )
}

pub(super) fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    text: &str,
    selected: bool,
    c: StudioColors,
) -> egui::Response {
    let tint = if selected { c.accent } else { c.text };
    ui.add(egui::Button::image_and_text(icon.image(ui, 14.0, tint), text).selected(selected))
}

pub(super) fn icon_only(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    selected: bool,
    c: StudioColors,
) -> egui::Response {
    let tint = if selected { c.accent } else { c.text };
    let response = ui.add_sized(
        [27.0, 25.0],
        egui::Button::image(icon.image(ui, 15.0, tint)).selected(selected),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response.on_hover_text(label)
}

fn ribbon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    detail: &str,
    active: bool,
    enabled: bool,
    c: StudioColors,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let font = egui::FontId::proportional(11.5);
        let width = ui
            .painter()
            .layout_no_wrap(label.to_string(), font.clone(), c.text)
            .size()
            .x;
        let response = ui.add_sized(
            [width.max(43.0) + 10.0, 47.0],
            egui::Button::new("").selected(active).frame(active),
        );
        if response.hovered() && !active {
            ui.painter()
                .rect_filled(response.rect.shrink(1.0), 4.0, c.surface);
        }
        let tint = if !enabled {
            c.muted.gamma_multiply(0.7)
        } else if active {
            c.accent
        } else {
            c.text
        };
        icon.paint(
            ui,
            egui::pos2(response.rect.center().x, response.rect.top() + 14.0),
            18.0,
            tint,
        );
        ui.painter().text(
            egui::pos2(response.rect.center().x, response.rect.top() + 29.0),
            egui::Align2::CENTER_TOP,
            label,
            font,
            tint,
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        response.on_hover_text(detail)
    })
    .inner
}

const MODEL_CREATE: &[PaletteCommand] = &[
    PaletteCommand::Sketch,
    PaletteCommand::Operation(StudioOperation::Extrude),
    PaletteCommand::Operation(StudioOperation::Revolve),
    PaletteCommand::Operation(StudioOperation::Hole),
    PaletteCommand::Operation(StudioOperation::Box),
    PaletteCommand::Operation(StudioOperation::Cylinder),
];
const MODEL_MODIFY: &[PaletteCommand] = &[
    PaletteCommand::FilletAll,
    PaletteCommand::ChamferAll,
    PaletteCommand::Operation(StudioOperation::Shell),
    PaletteCommand::Operation(StudioOperation::LinearPattern),
    PaletteCommand::Operation(StudioOperation::CircularPattern),
    PaletteCommand::Operation(StudioOperation::Mirror),
];
const MODEL_INSPECT: &[PaletteCommand] = &[
    PaletteCommand::Measure,
    PaletteCommand::Section,
    PaletteCommand::Params,
];
const MODEL_DATA: &[PaletteCommand] = &[PaletteCommand::ImportStep, PaletteCommand::ExportStep];
const PRINT_SETUP: &[PaletteCommand] = &[PaletteCommand::Plate, PaletteCommand::Templates];
const PRINT_CHECK: &[PaletteCommand] = &[
    PaletteCommand::CheckPrint,
    PaletteCommand::Section,
    PaletteCommand::Measure,
];
const PRINT_OUTPUT: &[PaletteCommand] = &[
    PaletteCommand::Export3mf,
    PaletteCommand::ExportStl,
    PaletteCommand::Slice,
];

pub(super) fn sketch_tool_icon(tool: SketchTool) -> Icon {
    match tool {
        SketchTool::Select => Icon::ScanLine,
        SketchTool::Dimension => Icon::Ruler,
        SketchTool::Line => Icon::Minus,
        SketchTool::Rect => Icon::Square,
        SketchTool::Circle => Icon::Circle,
        SketchTool::Arc => Icon::Route,
        SketchTool::Slot => Icon::Slot,
    }
}

impl QcApp {
    pub(super) fn studio_tab(&mut self, tab: StudioTab) {
        if self.studio.tab == tab {
            return;
        }
        self.studio.tab = tab;
        self.studio.body_selected = false;
        self.studio.picked_point = None;
        self.dirty = true;
        self.reset_camera();
    }

    pub(super) fn studio_ribbon(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let c = self.studio.colors();
        let sketching = self.sketch.is_some() && self.operation.is_none();
        let mut action = PanelAction::None;
        ui.horizontal(|ui| {
            if sketching {
                ui.label(egui::RichText::new("Эскиз").strong().color(c.accent));
            } else if ui
                .selectable_label(self.studio.tab == StudioTab::Model, "Модель")
                .clicked()
            {
                self.studio_tab(StudioTab::Model);
            }
            if !sketching
                && self.operation.is_none()
                && ui
                    .selectable_label(self.studio.tab == StudioTab::Print, "3D-печать")
                    .clicked()
            {
                self.studio_tab(StudioTab::Print);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                eyebrow(
                    ui,
                    if self.operation.is_some() {
                        "ПРЕДПРОСМОТР"
                    } else {
                        "РАБОЧАЯ СРЕДА"
                    },
                    c,
                );
            });
        });
        ui.separator();

        egui::ScrollArea::horizontal()
            .id_salt("qc-studio-ribbon")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    if self.operation.is_none() && self.editing_saved_sketch() {
                        let (has_lines, aligning, relation_open, can_preview) = self
                            .sketch
                            .as_ref()
                            .and_then(|session| session.saved_edit.as_ref())
                            .map_or((false, false, false, false), |edit| edit.alignment_state());
                        let can_preview = can_preview
                            || self.sketch().is_some_and(SketchEditor::has_canvas_edits);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if ribbon_button(
                                    ui,
                                    sketch_tool_icon(SketchTool::Select),
                                    "Выбор",
                                    "V · выделить элемент или перетащить свободную вершину",
                                    self.sketch()
                                        .is_some_and(|editor| editor.tool == SketchTool::Select),
                                    true,
                                    c,
                                )
                                .clicked()
                                    && let Some(session) = &mut self.sketch
                                {
                                    session.choose_tool(SketchTool::Select);
                                }
                                if ribbon_button(
                                    ui,
                                    Icon::Ruler,
                                    "Размер",
                                    "D · поставить или изменить размер на эскизе",
                                    self.sketch()
                                        .is_some_and(|s| s.tool == SketchTool::Dimension),
                                    true,
                                    c,
                                )
                                .clicked()
                                    && let Some(session) = &mut self.sketch
                                {
                                    session.choose_tool(SketchTool::Dimension);
                                }
                                if self.sketch.as_ref().is_some_and(SketchSession::has_slot)
                                    && ribbon_button(
                                        ui, Icon::Slot, "Параметры паза",
                                        "Ширина, расстояние между центрами и положение левого центра.",
                                        self.sketch().is_some_and(|e| e.tool == SketchTool::Slot),
                                        true, c,
                                    ).clicked()
                                    && let Some(session) = &mut self.sketch
                                {
                                    session.choose_tool(SketchTool::Slot);
                                }
                                let has_lines = has_lines
                                    && !self.sketch().is_some_and(SketchEditor::has_canvas_edits);
                                if has_lines
                                    && ribbon_button(
                                        ui,
                                        Icon::Minus,
                                        "Выровнять",
                                        "Выровнять отрезок по оси эскиза, не сохраняя ограничение",
                                        aligning,
                                        true,
                                        c,
                                    )
                                    .clicked()
                                {
                                    self.toggle_saved_sketch_alignment(false);
                                }
                                if has_lines
                                    && ribbon_button(
                                        ui,
                                        Icon::Route,
                                        "Связь H/V",
                                        "Добавить постоянную горизонталь или вертикаль",
                                        relation_open,
                                        true,
                                        c,
                                    )
                                    .clicked()
                                {
                                    self.toggle_saved_sketch_alignment(true);
                                }
                                if ribbon_button(
                                    ui,
                                    Icon::Check,
                                    "Предпросмотр правки",
                                    if can_preview {
                                        "Проверить правку на всей детали (Enter)"
                                    } else {
                                        "Сначала рассчитать изменения в 2D"
                                    },
                                    false,
                                    can_preview,
                                    c,
                                )
                                .clicked()
                                {
                                    action = PanelAction::PreviewSavedSketch;
                                }
                                if ribbon_button(
                                    ui,
                                    Icon::Undo2,
                                    "Отменить правку",
                                    "Отбросить черновик, не меняя деталь (Esc)",
                                    false,
                                    true,
                                    c,
                                )
                                .clicked()
                                {
                                    action = PanelAction::SketchCancel;
                                }
                            });
                            eyebrow(ui, "СОХРАНЁННЫЙ ЭСКИЗ", c);
                        });
                    } else if sketching {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let active =
                                    self.sketch.as_ref().map(|session| session.editor.tool);
                                for tool in [
                                    SketchTool::Select,
                                    SketchTool::Line,
                                    SketchTool::Rect,
                                    SketchTool::Circle,
                                    SketchTool::Arc,
                                    SketchTool::Slot,
                                    SketchTool::Dimension,
                                ] {
                                    let hint = if tool == SketchTool::Slot {
                                        "Горизонтальный паз внутри замкнутого контура из отрезков".to_string()
                                    } else {
                                        format!("{} {}", tool.label(), tool.shortcut())
                                    };
                                    if ribbon_button(
                                        ui,
                                        sketch_tool_icon(tool),
                                        tool.label(),
                                        &hint,
                                        active == Some(tool),
                                        true,
                                        c,
                                    )
                                    .clicked()
                                        && let Some(sketch) = self.sketch.as_mut()
                                    {
                                        sketch.choose_tool(tool);
                                    }
                                }
                            });
                            eyebrow(ui, "ГЕОМЕТРИЯ", c);
                        });
                        ui.separator();
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                for command in [
                                    PaletteCommand::Operation(StudioOperation::Extrude),
                                    PaletteCommand::Operation(StudioOperation::Revolve),
                                ] {
                                    if self.studio_ribbon_command(ui, command, c) {
                                        action = Self::palette_panel_action(command);
                                    }
                                }
                                if ribbon_button(
                                    ui,
                                    Icon::Undo2,
                                    "Отменить",
                                    "Отменить действие в эскизе (Ctrl+Z)",
                                    false,
                                    true,
                                    c,
                                )
                                .clicked()
                                    && let Some(sketch) = self.sketch.as_mut()
                                {
                                    sketch.sketch_history(false);
                                }
                            });
                            eyebrow(ui, "КОНТУР → ТЕЛО", c);
                        });
                    } else {
                        let group_list: &[(&str, &[PaletteCommand])] =
                            if self.studio.tab == StudioTab::Model {
                                &[
                                    ("СОЗДАТЬ", MODEL_CREATE),
                                    ("ИЗМЕНИТЬ", MODEL_MODIFY),
                                    ("ПРОВЕРИТЬ", MODEL_INSPECT),
                                    ("ДАННЫЕ", MODEL_DATA),
                                ]
                            } else {
                                &[
                                    ("ПОДГОТОВИТЬ", PRINT_SETUP),
                                    ("ПРОВЕРИТЬ", PRINT_CHECK),
                                    ("ВЫВЕСТИ", PRINT_OUTPUT),
                                ]
                            };
                        for (index, (heading, commands)) in group_list.iter().enumerate() {
                            if index > 0 {
                                ui.separator();
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    for &command in *commands {
                                        if self.studio_ribbon_command(ui, command, c) {
                                            action = Self::palette_panel_action(command);
                                        }
                                    }
                                });
                                eyebrow(ui, heading, c);
                            });
                        }
                    }
                });
            });
        action
    }

    fn studio_ribbon_command(
        &self,
        ui: &mut egui::Ui,
        command: PaletteCommand,
        c: StudioColors,
    ) -> bool {
        let label = match command {
            PaletteCommand::FilletAll => "Скруглить".to_string(),
            PaletteCommand::ChamferAll => "Фаска".to_string(),
            PaletteCommand::ImportStep => "Импорт STEP".to_string(),
            PaletteCommand::ExportStep => "STEP".to_string(),
            PaletteCommand::ExportStl => "STL".to_string(),
            PaletteCommand::Export3mf => "3MF".to_string(),
            PaletteCommand::CheckPrint => "Проверка".to_string(),
            PaletteCommand::Operation(StudioOperation::Box) => "Блок".to_string(),
            PaletteCommand::Operation(StudioOperation::LinearPattern) => "Линейный".to_string(),
            PaletteCommand::Operation(StudioOperation::CircularPattern) => "Круговой".to_string(),
            PaletteCommand::Slice => "Нарезать".to_string(),
            _ => command.label(),
        };
        let enabled = self.studio_command_available(command);
        let description = if enabled {
            command.detail()
        } else if self.operation.is_some() {
            "Завершите или отмените активную операцию."
        } else if self.sketch.as_ref().is_some_and(|s| s.face.is_some())
            && command == PaletteCommand::Operation(StudioOperation::Revolve)
        {
            "Для эскиза на грани доступен выступ наружу, но не вращение."
        } else {
            "Недоступно без нужного тела или операции в истории."
        };
        let active = match command {
            PaletteCommand::Operation(operation) => self
                .operation
                .as_ref()
                .is_some_and(|draft| draft.operation == operation),
            PaletteCommand::FilletAll => self
                .operation
                .as_ref()
                .is_some_and(|draft| draft.operation == StudioOperation::Fillet),
            PaletteCommand::ChamferAll => self
                .operation
                .as_ref()
                .is_some_and(|draft| draft.operation == StudioOperation::Chamfer),
            PaletteCommand::Section => self.section_enabled,
            _ => false,
        };
        ribbon_button(ui, command.icon(), &label, description, active, enabled, c).clicked()
    }

    pub(super) fn studio_quick_actions(&self, ui: &mut egui::Ui) -> PanelAction {
        let c = self.studio.colors();
        let mut action = PanelAction::None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let busy = self.dialog != Dialog::None || self.operation.is_some();
            if ui
                .add_enabled_ui(!busy, |ui| {
                    icon_button(ui, Icon::Search, "Команды   S", false, c)
                })
                .inner
                .on_hover_text("Найти инструмент (S)")
                .clicked()
            {
                action = PanelAction::OpenPalette;
            }
            for (command, label) in [
                (PaletteCommand::Save, "Сохранить (Ctrl+S)"),
                (PaletteCommand::Redo, "Повторить (Ctrl+Y)"),
                (PaletteCommand::Undo, "Отменить (Ctrl+Z)"),
            ] {
                if ui
                    .add_enabled_ui(self.studio_command_available(command), |ui| {
                        icon_only(ui, command.icon(), label, false, c)
                    })
                    .inner
                    .clicked()
                {
                    action = Self::palette_panel_action(command);
                }
            }
            if ui.available_width() > 270.0 {
                let name = self
                    .part
                    .as_ref()
                    .map_or("Без названия", |part| part.name.as_str());
                let name = short_label(name, 25);
                if self.has_unsaved_changes() {
                    ui.colored_label(c.primary, "Не сохранено");
                } else if self.part_path.is_some() {
                    ui.colored_label(c.success, "Локальный файл");
                }
                ui.label(egui::RichText::new(name).color(c.text).strong());
            }
        });
        action
    }

    pub(super) fn studio_project_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let c = self.studio.colors();
        let mut action = PanelAction::None;
        eyebrow(ui, "ПРОЕКТ", c);
        let title = self
            .part
            .as_ref()
            .map_or("Без названия", |part| part.name.as_str());
        ui.label(
            egui::RichText::new(short_label(title, 28))
                .size(17.0)
                .strong(),
        )
        .on_hover_text(title);
        ui.add_space(6.0);
        let sketching = self.sketch.is_some();
        let viewing_plate = self.studio.tab == StudioTab::Print && self.plate_mesh.is_some();
        let mut select_body = false;
        let mut select_feature = None;
        egui::ScrollArea::vertical()
            .id_salt("qc-project-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::CollapsingHeader::new("Корень проекта")
                    .default_open(true)
                    .show(ui, |ui| {
                        if icon_button(
                            ui,
                            Icon::Axis3D,
                            "Начало координат",
                            self.studio.axes_visible,
                            c,
                        )
                        .on_hover_text("Показать или скрыть оси")
                        .clicked()
                        {
                            self.studio.axes_visible = !self.studio.axes_visible;
                        }
                        if viewing_plate {
                            ui.label(format!("Плита: {} деталей", self.plate_len()));
                        }
                        if self.solid().is_some()
                            && !viewing_plate
                            && icon_button(
                                ui,
                                Icon::Box,
                                "Тело детали",
                                self.studio.body_selected,
                                c,
                            )
                            .on_hover_text("Свойства построенного тела")
                            .clicked()
                            && self.operation.is_none()
                        {
                            select_body = true;
                        }
                        if sketching {
                            ui.horizontal(|ui| {
                                icon_button(ui, Icon::SquarePen, "Текущий эскиз", true, c)
                                    .on_hover_text("Контур в редакторе. D — задать размер.");
                                if let Some(session) = self.sketch.as_ref() {
                                    session.sketch_tree_status(ui, c);
                                }
                            });
                        }
                        if let Some(part) = self.part.as_ref() {
                            egui::CollapsingHeader::new(format!(
                                "Операции ({})",
                                part.features.len()
                            ))
                            .default_open(true)
                            .show(ui, |ui| {
                                for (index, feature) in part.features.iter().enumerate() {
                                    let label = format!(
                                        "{:02} {}",
                                        index + 1,
                                        short_label(&feature.display_name(), 20)
                                    );
                                    let active = self.editor.selected == Some(index)
                                        && !self.studio.body_selected;
                                    if icon_button(
                                        ui,
                                        feature_glyph(&feature.kind),
                                        &label,
                                        active,
                                        c,
                                    )
                                    .on_hover_text(feature_params(feature))
                                    .clicked()
                                        && self.operation.is_none()
                                    {
                                        select_feature = Some(index);
                                    }
                                }
                            });
                        } else if !sketching && !viewing_plate {
                            ui.weak("Нет построенной геометрии");
                        }
                    });
                ui.separator();
                eyebrow(ui, "УПРАВЛЕНИЕ", c);
                if self.part.is_some()
                    && icon_button(ui, Icon::SlidersHorizontal, "Параметры проекта", false, c)
                        .clicked()
                {
                    action = PanelAction::ParamsDialog;
                }
                if self.part.is_none() && !sketching {
                    if icon_button(ui, Icon::File, "Открыть файл", false, c).clicked() {
                        action = PanelAction::OpenDialog;
                    }
                    ui.menu_button("Примеры", |ui| {
                        for &name in EXAMPLE_PARTS {
                            if ui.button(name).clicked() {
                                action = PanelAction::OpenExample(name);
                                ui.close();
                            }
                        }
                    });
                }
            });
        if select_body {
            self.select_studio_body(None);
        }
        if let Some(index) = select_feature {
            self.select_studio_feature(index);
        }
        action
    }

    pub(super) fn select_studio_feature(&mut self, index: usize) {
        if self.select_feature(Some(index)).is_ok() {
            self.studio.body_selected = false;
            self.studio.picked_point = None;
            if let Some(probe) = &mut self.face_probe {
                probe.clear_selection();
            }
            self.studio.inspector_visible = true;
        }
    }

    pub(super) fn select_studio_body(&mut self, point: Option<[f32; 3]>) {
        let _ = self.select_feature(None);
        self.studio.body_selected = self.solid().is_some();
        self.studio.picked_point = point;
        self.studio.inspector_visible = true;
    }

    pub(super) fn studio_inspector(&mut self, ui: &mut egui::Ui) -> PanelAction {
        egui::ScrollArea::vertical()
            .id_salt("qc-inspector-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| self.studio_inspector_content(ui))
            .inner
    }

    fn studio_inspector_content(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let c = self.studio.colors();
        if self.operation.is_some() {
            return self.studio_operation_inspector(ui);
        }
        if self.sketch.is_some() {
            return self.studio_sketch_inspector(ui);
        }
        if self.studio.tab == StudioTab::Print {
            eyebrow(ui, "ПОДГОТОВКА К ПЕЧАТИ", c);
            return self.print_panel(ui);
        }

        eyebrow(ui, "ИНСПЕКТОР", c);
        let feature = self.editor.selected.and_then(|index| {
            self.part
                .as_ref()
                .and_then(|part| part.features.get(index))
                .map(|feature| (index, feature.clone()))
        });
        if let Some((index, feature)) = feature {
            ui.heading(feature.display_name());
            ui.colored_label(
                c.accent,
                format!("Шаг {:02}  ·  ID {}", index + 1, feature.id),
            );
            if let Some(FeatureStatus::Error { message }) = self.statuses.get(index) {
                ui.colored_label(c.error, message.as_str());
            }
            ui.separator();
            match &feature.kind {
                kind if kind.exact_profile().is_some() => {
                    let is_built = self
                        .part
                        .as_ref()
                        .is_some_and(|part| index < part.built_count());
                    if feature.enabled && is_built {
                        if icon_button(ui, Icon::ScanLine, "Редактировать эскиз", false, c)
                            .clicked()
                        {
                            return PanelAction::EditSavedSketch;
                        }
                    } else {
                        ui.weak("Включите операцию и переместите откат за неё для правки эскиза.");
                    }
                    ui.add_space(6.0);
                }
                FeatureKind::Extrude { .. } | FeatureKind::SketchExtrude { .. } => {
                    ui.weak("Исходный профиль не относится к точным SketchV1. Доступны параметры операции.");
                }
                FeatureKind::Step { .. } => {
                    ui.weak("Импорт STEP не содержит исходного редактируемого эскиза.");
                }
                _ => {}
            }
            return feature_editor_ui(ui, &mut self.editor, index, &feature);
        }
        ui.heading(if self.stats.is_some() {
            "Тело детали"
        } else {
            "Нет выделения"
        });
        if let Some(stats) = self.stats {
            ui.colored_label(c.accent, "Точное тело OCCT");
            if self.face_probe.as_ref().is_some_and(|p| p.choosing_support) {
                ui.strong("Выберите грань для эскиза");
                ui.weak("Щёлкните внутри видимой грани. Esc — отмена.");
            }
            ui.add_space(6.0);
            let (x, y, z) = stats.size_mm();
            studio_property(ui, "Габарит X", format!("{x:.2} мм"), c);
            studio_property(ui, "Габарит Y", format!("{y:.2} мм"), c);
            studio_property(ui, "Высота Z", format!("{z:.2} мм"), c);
            studio_property(ui, "Объём", format!("{:.3} мм³", stats.volume), c);
            studio_property(ui, "Граней", stats.faces.to_string(), c);
            if self.face_probe_enabled()
                && let Some(probe) = self.face_probe.as_mut().filter(|p| p.edges.is_some())
            {
                let mut edge_mode = probe.edge_mode();
                if ui.checkbox(&mut edge_mode, "Осмотр рёбер").changed() {
                    probe.set_edge_mode(edge_mode);
                    self.studio.picked_point = None;
                }
                if edge_mode {
                    ui.weak("Щёлкните рядом с видимым прямым ребром.");
                }
            }
            if let Some([x, y, z]) = self.studio.picked_point {
                studio_property(
                    ui,
                    "Точка попадания ≈",
                    format!("{x:.2}, {y:.2}, {z:.2}"),
                    c,
                );
            }
            if let Some(edge) = self.fresh_edge_details() {
                ui.separator();
                ui.label("Прямое ребро OCCT");
                studio_property(ui, "Длина ребра", format!("{:.3} мм", edge.length), c);
            }
            if let Some(face) = self.fresh_face_details() {
                ui.separator();
                ui.label("Грань под указателем");
                studio_property(ui, "Поверхность", face.kind.into(), c);
                studio_property(ui, "Площадь грани", format!("{:.3} мм²", face.area), c);
                if let Some(selected) = self.fresh_sketch_face() {
                    ui.label(format!("Опора: {}", selected.support.side.label()));
                    if accent_button(ui, "Эскиз на грани", c).clicked() {
                        return PanelAction::StartFaceSketch;
                    }
                } else if face.kind == "Плоскость" {
                    ui.weak("Привязка поддерживается на гранях одиночного прямоугольного выдавливания XY.");
                }
            }
            if self.studio.body_selected
                && self.studio.picked_point.is_some()
                && self.face_probe_enabled()
                && ui
                    .button("Эскиз на базовой плоскости")
                    .on_hover_text(
                        "Независимый эскиз XY, XZ или YZ без привязки к выбранной грани.",
                    )
                    .clicked()
            {
                return PanelAction::StartPlaneSketch;
            }
            if let Some(part) = &self.part
                && let Some(material) = &part.material
            {
                studio_property(
                    ui,
                    "Материал",
                    material
                        .id
                        .clone()
                        .unwrap_or_else(|| "Пользовательский".into()),
                    c,
                );
            }
            if self.section_enabled {
                ui.separator();
                self.section_controls(ui);
            }
            ui.add_space(8.0);
            ui.weak("Выберите шаг истории для правки.");
            if icon_button(ui, Icon::SlidersHorizontal, "Параметры проекта", false, c).clicked()
            {
                return PanelAction::ParamsDialog;
            }
        } else {
            ui.weak("Создайте эскиз, добавьте примитив или откройте деталь.");
        }
        PanelAction::None
    }

    pub(super) fn studio_timeline(&mut self, ui: &mut egui::Ui) {
        let c = self.studio.colors();
        let mut pending = None;
        ui.horizontal(|ui| {
            eyebrow(ui, "ИСТОРИЯ ПОСТРОЕНИЯ", c);
            if let Some(part) = &self.part {
                ui.weak(format!("{}/{}", part.built_count(), part.features.len()));
                if self.operation.is_none()
                    && self.sketch.is_none()
                    && part.rollback.is_some()
                    && ui.small_button("Построить всё").clicked()
                {
                    pending = Some(TimelineAction::RollbackEnd);
                }
            }
        });
        let Some(part) = self.part.as_ref() else {
            ui.weak("Шаги появятся после первой операции.");
            return;
        };
        ui.add_enabled_ui(self.operation.is_none() && self.sketch.is_none(), |ui| {
            egui::ScrollArea::horizontal().id_salt("qc-timeline-horizontal").auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (index, feature) in part.features.iter().enumerate() {
                        ui.push_id(feature.id, |ui| {
                            if part.rollback == Some(index) {
                                ui.colored_label(c.primary, "│");
                            }
                            if self.rename_edit == Some(index) {
                                let response = ui.add(egui::TextEdit::singleline(&mut self.rename_buffer).id_salt(("qc-rename", index))
                                    .desired_width(140.0).hint_text("Имя операции"));
                                if std::mem::take(&mut self.studio.rename_focus) { response.request_focus(); }
                                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                                    self.rename_edit = None;
                                } else if response.lost_focus() || ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                                    pending = Some(TimelineAction::Rename(index, self.rename_buffer.clone()));
                                    self.rename_edit = None;
                                }
                                return;
                            }
                            let (mark, tint) = match self.statuses.get(index) {
                                Some(FeatureStatus::Error { .. }) => (" !", c.error),
                                Some(FeatureStatus::Blocked) => (" ×", c.muted),
                                Some(FeatureStatus::AfterRollback) => (" ·", c.muted),
                                Some(FeatureStatus::Disabled) => (" ○", c.muted),
                                _ => ("", c.text),
                            };
                            let selected = self.editor.selected == Some(index) && !self.studio.body_selected;
                            let label = format!("{:02} {}{mark}", index + 1, short_label(&feature.display_name(), 23));
                            let glyph = feature_glyph(&feature.kind);
                            let response = ui.add(egui::Button::image_and_text(
                                glyph.image(ui, 14.0, if selected { c.accent } else { tint }),
                                egui::RichText::new(label).color(if selected { c.accent } else { tint }),
                            ).selected(selected)).on_hover_text(format!(
                                "{}\n{}", feature_params(feature), match self.statuses.get(index) {
                                    Some(FeatureStatus::Error { message }) => message.as_str(),
                                    _ => "Правый клик: подавление, откат, переименование и удаление.",
                                },
                            ));
                            if response.clicked() || response.double_clicked() {
                                pending = Some(TimelineAction::Select(index));
                            }
                            response.context_menu(|ui| {
                                if ui.button("Редактировать параметры").clicked() {
                                    pending = Some(TimelineAction::Select(index));
                                    ui.close();
                                }
                                if ui.button("Переименовать…").clicked() {
                                    self.rename_edit = Some(index);
                                    self.rename_buffer = feature.name.clone().unwrap_or_else(|| feature.display_name());
                                    self.studio.rename_focus = true;
                                    ui.close();
                                }
                                if ui.button(if feature.enabled { "Подавить" } else { "Включить" }).clicked() {
                                    pending = Some(TimelineAction::ToggleEnabled(index));
                                    ui.close();
                                }
                                if ui.button("Откатить до этого шага").clicked() {
                                    pending = Some(TimelineAction::RollbackTo(index + 1));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Удалить…").clicked() {
                                    pending = Some(TimelineAction::RequestDelete(index));
                                    ui.close();
                                }
                            });
                        });
                    }
                    if part.rollback == Some(part.features.len()) {
                        ui.colored_label(c.primary, "│");
                    }
                });
            });
        });
        if self.operation.is_none()
            && self.sketch.is_none()
            && let Some(index) = self.confirm_delete
            && let Some(feature) = part.features.get(index)
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Удалить «{}»?", feature.display_name()));
                if ui.button("Да").clicked() {
                    pending = Some(TimelineAction::Delete(index));
                }
                if ui.button("Нет").clicked() {
                    self.confirm_delete = None;
                }
            });
        }
        if let Some(pending) = pending {
            match pending {
                TimelineAction::Select(index) => self.select_studio_feature(index),
                other => self.apply_timeline_action(other),
            }
        }
    }
}

pub(super) fn studio_property(ui: &mut egui::Ui, label: &str, value: String, c: StudioColors) {
    egui::Frame::new()
        .fill(c.surface)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).color(c.muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(value).monospace().color(c.text));
                });
            });
        });
}

pub(super) fn feature_glyph(kind: &FeatureKind) -> Icon {
    match kind {
        FeatureKind::Box { .. } => Icon::Box,
        FeatureKind::Cylinder { .. } => Icon::Layers,
        FeatureKind::Sphere { .. } => Icon::Circle,
        FeatureKind::Cone { .. } => Icon::Triangle,
        FeatureKind::FaceSketchBoss(_)
        | FeatureKind::ThroughAllCut(_)
        | FeatureKind::Extrude { .. }
        | FeatureKind::SketchExtrude { .. } => Icon::ArrowUpFromLine,
        FeatureKind::Revolve { .. } | FeatureKind::Coil { .. } => Icon::Rotate3D,
        FeatureKind::Sweep { .. } => Icon::Route,
        FeatureKind::Loft { .. } | FeatureKind::Rib { .. } => Icon::Layers,
        FeatureKind::Hole { .. } | FeatureKind::Thread { .. } => Icon::CircleDot,
        FeatureKind::FilletAll { .. } | FeatureKind::FilletEdges { .. } => Icon::Radius,
        FeatureKind::ChamferAll { .. } | FeatureKind::ChamferEdges { .. } => Icon::Triangle,
        FeatureKind::Shell { .. } | FeatureKind::Offset { .. } => Icon::SquareDashed,
        FeatureKind::LinearPattern { .. } => Icon::Grid2X2,
        FeatureKind::CircularPattern { .. } => Icon::Orbit,
        FeatureKind::Mirror { .. } => Icon::UnfoldHorizontal,
        FeatureKind::Split { .. } => Icon::Scissors,
        FeatureKind::Step { .. } => Icon::Upload,
        FeatureKind::Text { .. } => Icon::SquarePen,
        FeatureKind::Scale { .. } => Icon::Maximize,
    }
}

pub(super) fn short_label(label: &str, max_chars: usize) -> String {
    if label.chars().count() > max_chars {
        let mut s: String = label.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        label.to_string()
    }
}

impl QcApp {
    pub(super) fn studio_start_canvas(&self, ui: &mut egui::Ui) -> PanelAction {
        let c = self.studio.colors();
        let mut action = PanelAction::None;
        let width = ui.available_width();
        let height = ui.available_height();
        ui.add_space((height * 0.26).clamp(38.0, 160.0));
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("Новый проект")
                    .size(30.0)
                    .strong()
                    .color(c.text),
            );
            ui.add_space(8.0);
            ui.label("Пустой холст. Начните со своего контура или примитива.");
            ui.add_space(12.0);
            if accent_button(ui, "Создать эскиз", c).clicked() {
                action = PanelAction::StartSketch;
            }
            ui.add_space(8.0);
            if icon_button(ui, Icon::File, "Открыть файл", false, c).clicked() {
                action = PanelAction::OpenDialog;
            }
            if width > 320.0 {
                ui.add_space(16.0);
                ui.weak("S — инструменты   ·   Ctrl+O — файл");
            }
        });
        action
    }

    pub(super) fn studio_status(&self, ui: &mut egui::Ui) {
        let c = self.studio.colors();
        ui.horizontal(|ui| {
            dot_label(ui, "Локальный документ", c.success);
            ui.weak("мм");
            ui.separator();
            let (message, color) = match &self.status {
                Status::Empty => ("Готово", c.muted),
                Status::Ok(text) => (text.as_str(), c.muted),
                Status::Error(text) => (text.as_str(), c.error),
            };
            let max_chars = (ui.available_width() / 7.2).max(15.0) as usize;
            ui.label(egui::RichText::new(short_label(message, max_chars)).color(color))
                .on_hover_text(message);
        });
    }
}

pub(super) fn dot_label(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    let (dot, _) = ui.allocate_exact_size(egui::vec2(7.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(dot.center(), 2.5, color);
    ui.label(egui::RichText::new(text).color(color));
}

pub(super) fn studio_mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Add => "Добавить",
        Mode::Cut => "Вычесть",
        Mode::Intersect => "Пересечь",
    }
}

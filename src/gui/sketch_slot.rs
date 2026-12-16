//! Native slot by centers. The pointer only previews the exact capsule;
//! one validated edit installs the four owned curves on confirmation.
use super::*;
use crate::exact_sketch::relations::RelationEdit;
use crate::exact_sketch::{
    Curve, MAX_COORD_MM, MIN_SLOT_MM, SlotAngleEdit, StraightSlot, slot_outline,
};

#[path = "sketch_slot/rotation.rs"]
mod rotation;
use rotation::SlotDrag;

const FIELD_IDS: [&str; 5] = [
    "qc-slot-x",
    "qc-slot-y",
    "qc-slot-s",
    "qc-slot-w",
    "qc-slot-angle",
];
const CENTER: usize = 0;
const SPACING: usize = 2;
const WIDTH: usize = 3;
const ANGLE: usize = 4;

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Left,
    Right([f64; 2]),
    Width([f64; 2], f64, Option<f64>),
    Edit,
}

#[derive(Default)]
pub(super) struct SlotTool {
    phase: Phase,
    fields: [String; 5],
    focus: Option<usize>,
    oriented: bool,
    drag: Option<SlotDrag>,
}

impl SlotTool {
    fn editing(slot: StraightSlot) -> Self {
        Self {
            phase: Phase::Edit,
            fields: [
                slot.left_center[0].to_string(),
                slot.left_center[1].to_string(),
                slot.spacing_mm.to_string(),
                slot.width_mm.to_string(),
                slot.angle_degrees().to_string(),
            ],
            focus: None,
            oriented: slot.orientation.is_some(),
            drag: None,
        }
    }

    fn number(&self, index: usize, name: &str) -> Result<f64, String> {
        self.fields[index]
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && value.abs() <= MAX_COORD_MM)
            .ok_or_else(|| format!("{name}: введите число в мм, например 12,5."))
    }

    fn angle(&self) -> Result<f64, String> {
        let text = self.fields[ANGLE].trim().replace(',', ".");
        let a: f64 = text
            .parse()
            .map_err(|_| "Угол: введите число в градусах.".to_string())?;
        if (-180. ..=180.).contains(&a) {
            Ok(canonical_angle(a))
        } else {
            Err("Введите угол от −180° до 180°.".into())
        }
    }

    fn baseline(&self, slot: StraightSlot) -> bool {
        self.fields == Self::editing(slot).fields
    }
}

fn canonical_angle(deg: f64) -> f64 {
    if deg >= 180. {
        deg - 360.
    } else if deg < -180. {
        deg + 360.
    } else {
        deg
    }
}

fn bearing(origin: [f64; 2], point: [f64; 2]) -> f64 {
    canonical_angle(
        (point[1] - origin[1])
            .atan2(point[0] - origin[0])
            .to_degrees(),
    )
}

fn half_width(first: [f64; 2], point: [f64; 2], angle: Option<f64>) -> f64 {
    if let Some(angle) = angle {
        let (sin, cos) = angle.to_radians().sin_cos();
        ((point[1] - first[1]) * cos - (point[0] - first[0]) * sin).abs()
    } else {
        (point[1] - first[1]).abs()
    }
}

fn size(value: f64, name: &str) -> Result<f64, String> {
    if value.is_finite() && (MIN_SLOT_MM..=MAX_COORD_MM).contains(&value) {
        Ok(value)
    } else {
        Err(format!("{name}: от 0,25 до 1 000 000 мм."))
    }
}

impl SketchSession {
    pub(super) fn enter_slot_tool(&mut self) {
        if self
            .saved_edit
            .as_ref()
            .is_some_and(|edit| edit.auxiliary_open() || edit.has_pending_numbers())
        {
            self.message = Some("Сначала примените или отмените другую правку.".into());
            return;
        }
        let next = if let Some((_, current)) = self.current_slot() {
            SlotTool::editing(current)
        } else {
            if self.saved_edit.is_some() {
                self.message = Some("В сохранённом эскизе можно менять существующий паз. Создавайте паз в новом эскизе.".into());
                return;
            }
            let Ok(profile) = self.editor.build_exact_profile_on(self.plane) else {
                self.message = Some(
                    "Сначала замкните внешний контур из отрезков, затем выберите «Прямой паз»."
                        .into(),
                );
                return;
            };
            let Profile::SketchV1 { sketch } = profile.profile else {
                unreachable!()
            };
            if !sketch.holes.is_empty()
                || !sketch
                    .outer
                    .curves
                    .iter()
                    .all(|c| matches!(c, Curve::Line { .. }))
            {
                self.message = Some(
                    "В этой версии нужен один контур из отрезков без других отверстий.".into(),
                );
                return;
            }
            SlotTool::default()
        };
        self.slot = next;
        self.dimensions = DimensionTool::default();
        self.precision.open = false;
        self.editor.set_tool(SketchTool::Slot);
        self.message = None;
    }

    pub(super) fn check_slot_input(&self) -> Result<(), String> {
        if self.editor.tool != SketchTool::Slot {
            return Ok(());
        }
        if self.slot.drag.is_some() {
            return Err("Завершите поворот паза или нажмите Esc.".into());
        }
        match self.slot.phase {
            Phase::Right(_) | Phase::Width(..) => {
                Err("Завершите создание паза или нажмите Esc.".into())
            }
            Phase::Edit
                if self
                    .current_slot()
                    .is_some_and(|(_, slot)| !self.slot.baseline(slot)) =>
            {
                Err("Подтвердите введённые параметры паза или нажмите Esc.".into())
            }
            _ => Ok(()),
        }
    }

    pub(super) fn undo_slot_click(&mut self) -> bool {
        if self.editor.tool != SketchTool::Slot {
            return false;
        }
        match self.slot.phase {
            Phase::Width(left, _, _) => {
                self.slot.phase = Phase::Right(left);
                self.slot.fields[WIDTH].clear();
            }
            Phase::Right(_) => self.slot = SlotTool::default(),
            _ => return false,
        }
        self.message = None;
        true
    }

    pub(super) fn slot_keys(&mut self, ctx: &egui::Context) -> bool {
        if self.editor.tool != SketchTool::Slot {
            return false;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            ctx.memory_mut(|m| {
                for id in FIELD_IDS {
                    m.surrender_focus(egui::Id::unique(id));
                }
            });
            self.choose_tool(SketchTool::Select);
            return true;
        }
        false
    }

    fn place_left(&mut self, point: [f64; 2]) -> Result<(), String> {
        if !point
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_COORD_MM)
        {
            return Err("Левый центр вне допустимых координат.".into());
        }
        self.slot.phase = Phase::Right(point);
        Ok(())
    }

    fn place_right(
        &mut self,
        left: [f64; 2],
        spacing: f64,
        angle: Option<f64>,
    ) -> Result<(), String> {
        let prompt = if angle.is_some() {
            "Между центрами"
        } else {
            "Правый центр должен быть правее левого"
        };
        let spacing = size(spacing, prompt)?;
        self.slot.phase = Phase::Width(left, spacing, angle);
        Ok(())
    }

    fn place_width(
        &mut self,
        first: [f64; 2],
        spacing: f64,
        width: f64,
        angle: Option<f64>,
    ) -> Result<(), String> {
        let width_mm = size(width, "Ширина")?;
        let edit = if let Some(degrees) = angle {
            RelationEdit::AddOrientedSlot {
                first_center: first,
                spacing_mm: spacing,
                width_mm,
                degrees,
            }
        } else {
            RelationEdit::AddStraightSlot {
                left_center: first,
                spacing_mm: spacing,
                width_mm,
            }
        };
        self.solve_slot(&[edit])?;
        if let Some((_, current)) = self.current_slot() {
            self.slot = SlotTool::editing(current);
        }
        Ok(())
    }

    fn apply_slot_fields(&mut self, requested: SlotAngleEdit) -> Result<(), String> {
        if self.slot.drag.is_some() {
            return Err("Завершите поворот паза или нажмите Esc.".into());
        }
        let (id, before) = self.current_slot().ok_or("Паз не найден.")?;
        let s = size(
            self.slot.number(SPACING, "Между центрами")?,
            "Между центрами",
        )?;
        let w = size(self.slot.number(WIDTH, "Ширина")?, "Ширина")?;
        let axes = self.displayed_axes();
        let center = [
            self.slot.number(CENTER, axes[0])?,
            self.slot.number(CENTER + 1, axes[1])?,
        ];
        let angle = if requested == SlotAngleEdit::Keep
            && before.orientation.is_some()
            && self.slot.fields[ANGLE] != SlotTool::editing(before).fields[ANGLE]
        {
            SlotAngleEdit::Drive(self.slot.angle()?)
        } else {
            requested
        };
        let angle_changed = match angle {
            SlotAngleEdit::Keep => false,
            SlotAngleEdit::Free => !before.angle_is_free(),
            SlotAngleEdit::Drive(degrees) => {
                before.angle_is_free()
                    || before.orientation.is_none()
                    || degrees != before.angle_degrees()
            }
            SlotAngleEdit::Drag(_) => unreachable!("drag is its own transaction"),
        };
        if angle_changed
            || center != before.left_center
            || s != before.spacing_mm
            || w != before.width_mm
        {
            self.solve_slot(&[RelationEdit::UpdateSlot {
                id,
                first_center: center,
                spacing_mm: s,
                width_mm: w,
                angle,
            }])?;
        }
        if let Some((_, current)) = self.current_slot() {
            self.slot = SlotTool::editing(current);
        }
        Ok(())
    }

    fn submit_slot_fields(&mut self) -> Result<(), String> {
        let axes = self.displayed_axes();
        match self.slot.phase {
            Phase::Left => self.place_left([
                self.slot.number(CENTER, axes[0])?,
                self.slot.number(CENTER + 1, axes[1])?,
            ]),
            Phase::Right(left) => {
                let angle = self.slot.oriented.then(|| self.slot.angle()).transpose()?;
                self.place_right(left, self.slot.number(SPACING, "Между центрами")?, angle)
            }
            Phase::Width(left, s, angle) => {
                self.place_width(left, s, self.slot.number(WIDTH, "Ширина")?, angle)
            }
            Phase::Edit => self.apply_slot_fields(SlotAngleEdit::Keep),
        }
    }

    pub(super) fn slot_canvas_click(
        &mut self,
        rect: egui::Rect,
        pos: egui::Pos2,
        world: [f64; 2],
        bypass_snap: bool,
    ) -> bool {
        if matches!(
            self.editor.tool,
            SketchTool::Select | SketchTool::Dimension | SketchTool::Slot
        ) && let Some((_, owner)) = self.current_slot()
            && let Some(label) = self
                .slot_labels(rect, owner)
                .iter()
                .find(|tag| tag.hit.contains(pos))
        {
            self.open_slot_field(label.field);
            return true;
        }
        if self.editor.tool != SketchTool::Slot {
            return false;
        }
        let point = self
            .snap_at(world, bypass_snap)
            .map_or(world, |snap| snap.pos);
        let result = match self.slot.phase {
            Phase::Left => self.place_left(point),
            Phase::Right(left) if self.slot.oriented => self.place_right(
                left,
                point_distance(left, point),
                Some(bearing(left, point)),
            ),
            Phase::Right(left) => self.place_right(left, point[0] - left[0], None),
            Phase::Width(left, s, angle) => {
                self.place_width(left, s, 2.0 * half_width(left, point, angle), angle)
            }
            Phase::Edit => return true,
        };
        self.message = result.err();
        true
    }

    fn open_slot_field(&mut self, field: usize) {
        if self.editor.tool != SketchTool::Slot {
            self.choose_tool(SketchTool::Slot);
        }
        if self.editor.tool == SketchTool::Slot {
            self.slot.focus = Some(field);
        }
    }

    pub(super) fn redirect_owned_slot(&mut self) {
        self.open_slot_field(WIDTH);
        self.message =
            Some("Размеры паза задаются целиком: W — ширина, S — между центрами.".into());
    }

    pub(super) fn slot_label_hit(&self, rect: egui::Rect, pos: egui::Pos2) -> bool {
        self.current_slot().is_some_and(|(_, slot)| {
            self.slot_labels(rect, slot)
                .iter()
                .any(|label| label.hit.contains(pos))
        })
    }

    pub(super) fn slot_hint(&self) -> &'static str {
        match self.slot.phase {
            Phase::Left if self.slot.oriented => "1/3 · Первый центр",
            Phase::Left => "1/3 · Левый центр",
            Phase::Right(_) if self.slot.oriented => "2/3 · Второй центр задаёт направление",
            Phase::Right(_) => "2/3 · Правый центр на горизонтали",
            Phase::Width(..) => "3/3 · Ширина между боковыми кромками",
            Phase::Edit if self.current_slot().is_some_and(|(_, s)| s.angle_is_free()) => {
                "Потяните второй центр, чтобы повернуть паз"
            }
            Phase::Edit => "Щёлкните W или S, чтобы изменить размер паза",
        }
    }

    pub(super) fn slot_inspector(
        &mut self,
        ui: &mut egui::Ui,
        c: workbench::StudioColors,
        keys_active: bool,
    ) -> PanelAction {
        let enter =
            keys_active && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let axes = self.displayed_axes();
        let phase = self.slot.phase;
        let is_edit = matches!(phase, Phase::Edit);
        workbench::eyebrow(ui, "ЭСКИЗ  /  ПАЗ ПО ЦЕНТРАМ", c);
        let current = self.current_slot().map(|(_, s)| s);
        ui.heading(if !is_edit {
            "Создать прямой паз"
        } else if self.slot.oriented {
            "Прямой паз"
        } else {
            "Горизонтальный паз"
        });
        if matches!(phase, Phase::Left | Phase::Right(_))
            && ui
                .checkbox(&mut self.slot.oriented, "Свободный угол")
                .changed()
        {
            self.slot.fields[ANGLE] = "0".into();
            self.message = None;
        }
        ui.weak(match phase {
            Phase::Left if self.slot.oriented => "1/3 · Щёлкните по первому центру внутри контура.",
            Phase::Left => "1/3 · Щёлкните по левому центру внутри контура.",
            Phase::Right(_) if self.slot.oriented => "2/3 · Второй центр задаёт расстояние и начальное направление, но не фиксирует угол.",
            Phase::Right(_) => "2/3 · Поставьте правый центр справа, по горизонтали.",
            Phase::Width(..) => "3/3 · Щёлкните по боковой кромке или введите полную ширину.",
            Phase::Edit if current.is_some_and(StraightSlot::angle_is_free) => "Потяните второй центр вокруг первого или задайте угол числом.",
            Phase::Edit if self.slot.oriented => "Угол задан размером; W, S и координаты первого центра остаются независимыми.",
            Phase::Edit => "Положение задано координатами левого центра. Чтобы повернуть паз, освободите угол.",
        });
        let center = if self.slot.oriented {
            "Первый центр"
        } else {
            "Левый центр"
        };
        let labels = [
            format!("{center} · {}", axes[0]),
            format!("{center} · {}", axes[1]),
            "Между центрами S".into(),
            "Полная ширина W".into(),
            if is_edit {
                "Угол A".into()
            } else {
                "Начальный угол".into()
            },
        ];
        let fields: &[usize] = match phase {
            Phase::Left => &[CENTER, CENTER + 1],
            Phase::Right(_) if self.slot.oriented => &[SPACING, ANGLE],
            Phase::Right(_) => &[SPACING],
            Phase::Width(..) => &[WIDTH],
            Phase::Edit if self.slot.oriented => &[CENTER, CENTER + 1, SPACING, WIDTH, ANGLE],
            Phase::Edit => &[CENTER, CENTER + 1, SPACING, WIDTH],
        };
        egui::Grid::new("qc-slot-grid")
            .num_columns(3)
            .spacing([5.0, 6.0])
            .show(ui, |ui| {
                for &i in fields {
                    ui.label(&labels[i]);
                    let id = egui::Id::unique(FIELD_IDS[i]);
                    let focus = self.slot.focus == Some(i);
                    if focus {
                        use egui::text::{CCursor, CCursorRange};
                        let mut state = egui::text_edit::TextEditState::default();
                        state.cursor.set_char_range(Some(CCursorRange::two(
                            CCursor::new(0),
                            CCursor::new(self.slot.fields[i].chars().count()),
                        )));
                        state.store(ui.ctx(), id);
                    }
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.slot.fields[i])
                            .id(id)
                            .desired_width(75.0)
                            .char_limit(24),
                    );
                    #[cfg(test)]
                    ui.ctx()
                        .data_mut(|data| data.insert_temp(id.with("rect"), field.rect));
                    if focus {
                        field.request_focus();
                        self.slot.focus = None;
                    }
                    if field.changed() {
                        self.message = None;
                    }
                    ui.weak(if i == ANGLE { "°" } else { "мм" });
                    ui.end_row();
                }
            });
        let submit = match phase {
            Phase::Left => "Поставить левый центр",
            Phase::Right(_) => "Задать расстояние S",
            Phase::Width(..) => "Создать паз",
            Phase::Edit => "Проверить параметры в эскизе",
        };
        if workbench::accent_button(ui, submit, c).clicked() || enter {
            self.message = self.submit_slot_fields().err();
        }
        if let Some((_, current)) = self.current_slot() {
            if current.angle_is_free() {
                ui.weak(format!("Свободный угол: {:.2}°", current.angle_degrees()));
                if ui.button("Задать угол").clicked() {
                    self.message = self
                        .slot
                        .angle()
                        .and_then(|angle| self.apply_slot_fields(SlotAngleEdit::Drive(angle)))
                        .err();
                }
            } else if ui.button("Освободить угол").clicked() {
                self.message = if self.slot.baseline(current) {
                    self.apply_slot_fields(SlotAngleEdit::Free).err()
                } else {
                    Some("Сначала подтвердите другие параметры паза.".into())
                };
            }
            ui.weak(format!(
                "Габарит S + W: {} мм",
                current.spacing_mm + current.width_mm
            ));
            self.constraint_badge(ui, c);
        }
        if let Some(message) = &self.message {
            ui.colored_label(c.error, message);
        }
        if is_edit {
            ui.separator();
            let saved = self.saved_edit.is_some();
            let can_preview = !saved || self.editor.has_canvas_edits();
            let preview = if saved {
                "К 3D-предпросмотру паза"
            } else {
                "К предпросмотру"
            };
            if ui
                .add_enabled(can_preview, egui::Button::new(preview))
                .clicked()
            {
                return if saved {
                    PanelAction::PreviewSavedSketch
                } else {
                    PanelAction::BeginOperation(StudioOperation::Extrude)
                };
            }
        }
        if ui.button("К выбору · Esc").clicked() {
            self.choose_tool(SketchTool::Select);
        }
        PanelAction::None
    }

    pub(super) fn draw_slot(
        &self,
        p: &egui::Painter,
        rect: egui::Rect,
        cursor: Option<[f64; 2]>,
        snapped: Option<SnapResult>,
        c: workbench::StudioColors,
    ) {
        if let Some((_, slot)) = self.current_slot() {
            let left = self.to_screen(rect, slot.left_center);
            let right = self.to_screen(rect, slot.right_center());
            paint_axis(p, left, right, egui::Stroke::new(1.0, c.accent));
            if self.editor.tool == SketchTool::Slot && slot.angle_is_free() {
                p.circle_stroke(right, 9., egui::Stroke::new(1.8, c.primary));
            }
            if let Some(angle) = self.slot.drag.as_ref().and_then(SlotDrag::ghost_angle) {
                draw_outline(
                    self,
                    p,
                    rect,
                    (
                        slot.left_center,
                        slot.spacing_mm,
                        slot.width_mm,
                        Some(angle),
                    ),
                    egui::Stroke::new(1.8, c.primary),
                );
            }
            for label in self.slot_labels(rect, slot) {
                let stroke = egui::Stroke::new(1.1, c.accent);
                p.line_segment(label.bar, stroke);
                for [a, b] in label.extensions {
                    p.line_segment([a, b], stroke);
                }
                let sideways = (label.bar[1] - label.bar[0]).normalized();
                let perp = egui::vec2(-sideways.y, sideways.x);
                for i in [0, 1] {
                    let at = label.bar[i];
                    let inward = sideways * if i == 0 { 1.0 } else { -1.0 };
                    for wing in [-1.0, 1.0] {
                        p.line_segment([at, at + inward * 6.0 + perp * (2.5 * wing)], stroke);
                    }
                }
                p.rect_filled(label.hit, 4.0, c.surface);
                p.text(
                    label.hit.center(),
                    egui::Align2::CENTER_CENTER,
                    label.text,
                    egui::FontId::monospace(12.0),
                    c.accent,
                );
            }
            return;
        }
        if self.editor.tool != SketchTool::Slot {
            return;
        }
        let cursor = snapped.map(|s| s.pos).or(cursor);
        let stroke = egui::Stroke::new(
            1.55,
            if self.message.is_some() {
                c.error
            } else {
                c.primary
            },
        );
        match self.slot.phase {
            Phase::Right(left) => {
                let right = cursor.map_or(left, |point| {
                    if self.slot.oriented {
                        point
                    } else {
                        [point[0], left[1]]
                    }
                });
                paint_axis(
                    p,
                    self.to_screen(rect, left),
                    self.to_screen(rect, right),
                    stroke,
                );
            }
            Phase::Width(left, spacing, angle) => {
                let (sin, cos) = angle.unwrap_or(0.).to_radians().sin_cos();
                let right = [left[0] + spacing * cos, left[1] + spacing * sin];
                paint_axis(
                    p,
                    self.to_screen(rect, left),
                    self.to_screen(rect, right),
                    stroke,
                );
                if let Some(r) = cursor.map(|pt| half_width(left, pt, angle)) {
                    draw_outline(self, p, rect, (left, spacing, r * 2., angle), stroke);
                }
            }
            _ => {}
        }
    }

    fn slot_labels(&self, rect: egui::Rect, slot: StraightSlot) -> [SlotLabel; 2] {
        let left = self.to_screen(rect, slot.left_center);
        let right = self.to_screen(rect, slot.right_center());
        let r = (slot.width_mm * 0.5) as f32 * self.px_per_mm;
        if slot.orientation.is_some() {
            let (s, c) = slot.angle_degrees().to_radians().sin_cos();
            let along = egui::vec2(c as f32, -s as f32);
            let normal = along.rot90();
            let span = [left + normal * (r + 20.), right + normal * (r + 20.)];
            let offset = right + along * (r + 20.);
            let width = [offset - normal * r, offset + normal * r];
            let cap = [right - normal * r, right + normal * r];
            let box_at = |bar: [egui::Pos2; 2], shift| {
                let safe = rect.shrink2(egui::vec2(45., 10.));
                let center = bar[0].lerp(bar[1], 0.5) + shift;
                let center = if safe.is_positive() {
                    center.clamp(safe.min, safe.max)
                } else {
                    rect.center()
                };
                egui::Rect::from_center_size(center, egui::vec2(88., 17.))
            };
            return [
                SlotLabel {
                    field: SPACING,
                    text: format!("S {} мм", slot.spacing_mm),
                    bar: span,
                    hit: box_at(span, normal * 11.),
                    extensions: [[left, span[0]], [right, span[1]]],
                },
                SlotLabel {
                    field: WIDTH,
                    text: format!("W {} мм", slot.width_mm),
                    bar: width,
                    hit: box_at(width, along * 48.),
                    extensions: [[cap[0], width[0]], [cap[1], width[1]]],
                },
            ];
        }
        let top = left.y - r;
        let bottom = left.y + r;
        let above = top - 42.0 >= rect.top() || bottom + 42.0 > rect.bottom();
        let y = if above { top - 20.0 } else { bottom + 20.0 };
        let right_room = rect.right() - (right.x + r);
        let left_room = (left.x - r) - rect.left();
        let right_side = right_room >= 114.0 || right_room >= left_room;
        let (x, tangent_x, width_sign) = if right_side {
            (right.x + r + 20.0, right.x, 1.0)
        } else {
            (left.x - r - 20.0, left.x, -1.0)
        };
        let fit_label = |aim: egui::Pos2| {
            let safe = rect.shrink2(egui::vec2(45.0, 10.0));
            if safe.is_positive() {
                aim.clamp(safe.min, safe.max)
            } else {
                rect.center()
            }
        };
        let horizontal = [egui::pos2(left.x, y), egui::pos2(right.x, y)];
        let vertical = [egui::pos2(x, top), egui::pos2(x, bottom)];
        let midpoint = |a: [egui::Pos2; 2]| a[0].lerp(a[1], 0.5);
        [
            SlotLabel {
                field: SPACING,
                text: format!("S {} мм", slot.spacing_mm),
                bar: horizontal,
                hit: egui::Rect::from_center_size(
                    fit_label(
                        midpoint(horizontal) + egui::vec2(0.0, if above { -10.0 } else { 10.0 }),
                    ),
                    egui::vec2(88.0, 17.0),
                ),
                extensions: [[left, horizontal[0]], [right, horizontal[1]]],
            },
            SlotLabel {
                field: WIDTH,
                text: format!("W {} мм", slot.width_mm),
                bar: vertical,
                hit: egui::Rect::from_center_size(
                    fit_label(midpoint(vertical) + egui::vec2(46.0 * width_sign, 0.0)),
                    egui::vec2(88.0, 17.0),
                ),
                extensions: [
                    [egui::pos2(tangent_x, top), vertical[0]],
                    [egui::pos2(tangent_x, bottom), vertical[1]],
                ],
            },
        ]
    }
}

fn draw_outline(
    session: &SketchSession,
    painter: &egui::Painter,
    rect: egui::Rect,
    (first, spacing, width, angle): ([f64; 2], f64, f64, Option<f64>),
    stroke: egui::Stroke,
) {
    let Ok([a, b, t, c, d, u]) = slot_outline(first, spacing, width, angle) else {
        return;
    };
    for pair in [[a, b], [c, d]] {
        painter.line_segment(pair.map(|p| session.to_screen(rect, p)), stroke);
    }
    for [a, t, b] in [[b, t, c], [d, u, a]] {
        if let Ok(points) = arc_polyline(a, t, b, 24) {
            painter.add(egui::Shape::line(
                points
                    .into_iter()
                    .map(|p| session.to_screen(rect, p))
                    .collect(),
                stroke,
            ));
        }
    }
}

struct SlotLabel {
    field: usize,
    text: String,
    bar: [egui::Pos2; 2],
    hit: egui::Rect,
    extensions: [[egui::Pos2; 2]; 2],
}

fn paint_axis(p: &egui::Painter, left: egui::Pos2, right: egui::Pos2, stroke: egui::Stroke) {
    for i in 0..12 {
        p.line_segment(
            [
                left.lerp(right, i as f32 / 12.0),
                left.lerp(right, (i as f32 + 0.55) / 12.0),
            ],
            stroke,
        );
    }
    for center in [left, right] {
        for d in [egui::vec2(4.0, 0.0), egui::vec2(0.0, 4.0)] {
            p.line_segment([center - d, center + d], stroke);
        }
    }
}

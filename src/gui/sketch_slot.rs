//! Native horizontal slot. Pointer placement is a ghost until the exact
//! sketch accepts one typed edit; the four boundary curves are never traced.
use super::*;
use crate::exact_sketch::relations::RelationEdit;
use crate::exact_sketch::{Curve, MAX_COORD_MM, MIN_SLOT_MM, SlotDimension, StraightSlot};

const FIELD_IDS: [&str; 4] = ["qc-slot-x", "qc-slot-y", "qc-slot-s", "qc-slot-w"];
const CENTER: usize = 0;
const SPACING: usize = 2;
const WIDTH: usize = 3;

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Left,
    Right([f64; 2]),
    Width([f64; 2], f64),
    Edit,
}

#[derive(Default)]
pub(super) struct SlotTool {
    phase: Phase,
    fields: [String; 4],
    focus: Option<usize>,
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
            ],
            focus: None,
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

    fn baseline(&self, slot: StraightSlot) -> bool {
        self.fields == Self::editing(slot).fields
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
            Phase::Width(left, _) => {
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

    fn place_right(&mut self, left: [f64; 2], spacing: f64) -> Result<(), String> {
        let spacing = size(spacing, "Правый центр должен быть правее левого")?;
        self.slot.phase = Phase::Width(left, spacing);
        Ok(())
    }

    fn place_width(&mut self, left: [f64; 2], spacing: f64, width: f64) -> Result<(), String> {
        self.solve_slot(&[RelationEdit::AddStraightSlot {
            left_center: left,
            spacing_mm: spacing,
            width_mm: size(width, "Ширина")?,
        }])?;
        if let Some((_, current)) = self.current_slot() {
            self.slot = SlotTool::editing(current);
        }
        Ok(())
    }

    fn apply_slot_fields(&mut self) -> Result<(), String> {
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
        let mut edits = Vec::with_capacity(3);
        if center != before.left_center {
            edits.push(RelationEdit::SetSlotCenter {
                id,
                left_center: center,
            });
        }
        if s != before.spacing_mm {
            edits.push(RelationEdit::SetSlotDimension {
                id,
                dimension: SlotDimension::CenterSpacing,
                mm: s,
            });
        }
        if w != before.width_mm {
            edits.push(RelationEdit::SetSlotDimension {
                id,
                dimension: SlotDimension::Width,
                mm: w,
            });
        }
        self.solve_slot(&edits)?;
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
                self.place_right(left, self.slot.number(SPACING, "Между центрами")?)
            }
            Phase::Width(left, s) => self.place_width(left, s, self.slot.number(WIDTH, "Ширина")?),
            Phase::Edit => self.apply_slot_fields(),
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
            Phase::Right(left) => self.place_right(left, point[0] - left[0]),
            Phase::Width(left, s) => self.place_width(left, s, 2.0 * (point[1] - left[1]).abs()),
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
            Phase::Left => "1/3 · Левый центр",
            Phase::Right(_) => "2/3 · Правый центр на горизонтали",
            Phase::Width(..) => "3/3 · Ширина между боковыми кромками",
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
        ui.heading(if is_edit {
            "Горизонтальный паз"
        } else {
            "Создать прямой паз"
        });
        ui.weak(match phase {
            Phase::Left => "1/3 · Щёлкните по левому центру внутри контура.",
            Phase::Right(_) => "2/3 · Поставьте правый центр справа, по горизонтали.",
            Phase::Width(..) => "3/3 · Щёлкните по боковой кромке или введите полную ширину.",
            Phase::Edit => "Положение задано координатами левого центра. Поворот и перетаскивание паза не поддерживаются.",
        });
        let labels = [
            format!("Левый центр · {}", axes[0]),
            format!("Левый центр · {}", axes[1]),
            "Между центрами S".into(),
            "Полная ширина W".into(),
        ];
        let fields: &[usize] = match phase {
            Phase::Left => &[CENTER, CENTER + 1],
            Phase::Right(_) => &[SPACING],
            Phase::Width(..) => &[WIDTH],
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
                    ui.weak("мм");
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
                let right = cursor.map_or(left, |point| [point[0], left[1]]);
                paint_axis(
                    p,
                    self.to_screen(rect, left),
                    self.to_screen(rect, right),
                    stroke,
                );
            }
            Phase::Width([x, y], spacing) => {
                let right = x + spacing;
                paint_axis(
                    p,
                    self.to_screen(rect, [x, y]),
                    self.to_screen(rect, [right, y]),
                    stroke,
                );
                let Some(r) = cursor
                    .map(|pt| (pt[1] - y).abs())
                    .filter(|&r| r >= MIN_SLOT_MM / 2.0)
                else {
                    return;
                };
                for yy in [y + r, y - r] {
                    p.line_segment(
                        [
                            self.to_screen(rect, [x, yy]),
                            self.to_screen(rect, [right, yy]),
                        ],
                        stroke,
                    );
                }
                for (center, side) in [(x, -1.0), (right, 1.0)] {
                    if let Ok(points) =
                        arc_polyline([center, y - r], [center + side * r, y], [center, y + r], 24)
                    {
                        p.add(egui::Shape::line(
                            points
                                .into_iter()
                                .map(|point| self.to_screen(rect, point))
                                .collect(),
                            stroke,
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    fn slot_labels(&self, rect: egui::Rect, slot: StraightSlot) -> [SlotLabel; 2] {
        let left = self.to_screen(rect, slot.left_center);
        let right = self.to_screen(rect, slot.right_center());
        let r = (slot.width_mm * 0.5) as f32 * self.px_per_mm;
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

//! A single rotational handle; motion is only a ghost until release.
use super::*;
use egui::{Event, PointerButton, Pos2, Rect, Response, Vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SlotDrag {
    id: crate::exact_sketch::relations::RelationId,
    slot: StraightSlot,
    start: Pos2,
    rect: Rect,
    scale: f32,
    pan: Vec2,
    angle: Option<f64>,
}

impl SlotDrag {
    pub(super) fn ghost_angle(&self) -> Option<f64> {
        self.angle
    }
}

impl SketchSession {
    pub(in crate::gui::sketch) fn cancel_slot_drag(&mut self) {
        self.slot.drag = None;
    }

    pub(in crate::gui::sketch) fn slot_drag_captured(&self) -> bool {
        self.slot.drag.is_some()
    }

    pub(in crate::gui::sketch) fn slot_drag_input(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        response: &Response,
        active: bool,
    ) -> bool {
        let previous = self.slot.drag.take();
        if !active
            || self.editor.tool != SketchTool::Slot
            || !matches!(self.slot.phase, Phase::Edit)
        {
            return previous.is_some();
        }
        let (press, release, current, held, cancel) = ui.input(|i| {
            let mut release = None;
            let mut gone = false;
            for event in &i.events {
                match event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        ..
                    } => {
                        release = Some(*pos);
                    }
                    Event::PointerGone
                    | Event::Touch {
                        phase: egui::TouchPhase::Cancel,
                        ..
                    } => {
                        gone = true;
                    }
                    _ => {}
                }
            }
            (
                i.pointer
                    .button_pressed(PointerButton::Primary)
                    .then(|| i.pointer.press_origin())
                    .flatten(),
                release,
                i.pointer.interact_pos(),
                i.pointer.primary_down(),
                !i.focused
                    || i.key_pressed(egui::Key::Escape)
                    || (gone && release.is_none())
                    || i.pointer.secondary_down()
                    || i.pointer.middle_down()
                    || i.multi_touch().is_some()
                    || i.zoom_delta() != 1.,
            )
        });
        if cancel || (previous.is_none() && press.is_none()) {
            return previous.is_some();
        }
        let context = self
            .current_slot()
            .filter(|(_, slot)| slot.angle_is_free() && self.slot.baseline(*slot));
        let Some((id, slot)) = context else {
            return previous.is_some();
        };
        let mut drag = if let Some(drag) = previous {
            if drag.id != id
                || drag.slot != slot
                || drag.rect != rect
                || drag.scale != self.px_per_mm
                || drag.pan != self.pan
            {
                return true;
            }
            drag
        } else {
            let handle = self.to_screen(rect, slot.right_center());
            let Some(start) = press.filter(|at| {
                response.is_pointer_button_down_on()
                    && rect.contains(*at)
                    && at.distance(handle) <= 10.
            }) else {
                return false;
            };
            SlotDrag {
                id,
                slot,
                start,
                rect,
                scale: self.px_per_mm,
                pan: self.pan,
                angle: None,
            }
        };
        let pointer = release.or(current).filter(|p| rect.contains(*p));
        let first = self.to_screen(rect, slot.left_center);
        drag.angle = pointer
            .filter(|p| p.distance(drag.start) > 4. && p.distance(first) > 5.)
            .map(|p| {
                // Measure against the grab point, not against the rim; no snap
                // or angular drift on capture away from the handle center.
                let direction = |p: Pos2| {
                    ((first.y - p.y) as f64)
                        .atan2((p.x - first.x) as f64)
                        .to_degrees()
                };
                canonical_angle(
                    slot.angle_degrees() + canonical_angle(direction(p) - direction(drag.start)),
                )
            });
        if release.is_some() {
            if let Some(degrees) = drag
                .angle
                .filter(|a| (*a - slot.angle_degrees()).abs() > 1.0e-9)
            {
                let edit = RelationEdit::UpdateSlot {
                    id,
                    first_center: slot.left_center,
                    spacing_mm: slot.spacing_mm,
                    width_mm: slot.width_mm,
                    angle: SlotAngleEdit::Drag(degrees),
                };
                self.message = self.solve_slot(&[edit]).err();
                if self.message.is_none()
                    && let Some((_, after)) = self.current_slot()
                {
                    self.slot = SlotTool::editing(after);
                }
            }
        } else if held {
            self.slot.drag = Some(drag);
        }
        true
    }
}

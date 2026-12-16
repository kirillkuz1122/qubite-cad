//! A captured pointer only shows tentative points. Release is the sole
//! place a valid move can enter local sketch history or a saved draft.

use crate::exact_sketch::{
    Anchor, PointId,
    constraints::{AnchorMove, AnchorMoveError, LinearAnchorDrag},
};
use egui::{Event, PointerButton, Pos2, Rect, Response, TouchPhase};

use super::*;

const VERTEX_RADIUS_PX: f32 = 8.0;
const AMBIGUITY_PX: f32 = 0.75;

#[derive(Default)]
pub(super) struct VertexDrag(Stage);

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Armed(Press),
    Moving(Box<Moving>),
    Rejected,
}

struct Press {
    vertex: [f64; 2],
    pointer: Pos2,
    rect: Rect,
    scale: f32,
    plane: SketchPlanePreset,
    entities: Vec<SketchEntity>,
    canonical: Option<Shared<DimensionDraft>>,
}

impl Press {
    fn same_editor(&self, session: &SketchSession) -> bool {
        self.plane == session.plane
            && self.entities == session.editor.entities
            && match (&self.canonical, &session.editor.dimensions) {
                (Some(a), Some(b)) => Shared::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VertexDragInput {
    Unclaimed,
    ToolSwitch,
    Owned,
}

struct Moving {
    press: Press,
    point: PointId,
    base: Shared<DimensionDraft>,
    plan: LinearAnchorDrag,
    /// Indices in the canonical stable-point array, in drawing direction.
    lines: Vec<[usize; 2]>,
    target: [f64; 2],
    ghost_handle: [f64; 2],
    ghost: Option<Vec<SketchEntity>>,
}

impl Moving {
    fn target_at(&self, pos: Pos2) -> [f64; 2] {
        let delta = (pos - self.press.pointer) / self.press.scale;
        let origin = self.plan.origin();
        let free = self.plan.free_axes();
        [
            if free[0] {
                origin[0] + f64::from(delta.x)
            } else {
                origin[0]
            },
            if free[1] {
                origin[1] - f64::from(delta.y)
            } else {
                origin[1]
            },
        ]
    }

    fn line_entities(&self, points: &[Anchor]) -> Vec<SketchEntity> {
        self.lines
            .iter()
            .map(|&[a, b]| SketchEntity::Line {
                p0: points[a].xy,
                p1: points[b].xy,
            })
            .collect()
    }
}

impl VertexDrag {
    pub(super) fn captured(&self) -> bool {
        !matches!(self.0, Stage::Idle)
    }

    pub(super) fn moving(&self) -> bool {
        matches!(self.0, Stage::Moving(_))
    }

    pub(super) fn cancel(&mut self) {
        self.0 = Stage::Idle;
    }

    pub(super) fn ghost(&self) -> Option<&[SketchEntity]> {
        match &self.0 {
            Stage::Moving(drag) => drag.ghost.as_deref(),
            _ => None,
        }
    }

    pub(super) fn hint(&self, axes: [&'static str; 2]) -> Option<([f64; 2], String)> {
        let Stage::Moving(drag) = &self.0 else {
            return None;
        };
        let [a, b] = axes;
        let p = if drag.ghost.is_some() {
            drag.ghost_handle
        } else {
            drag.plan.origin()
        };
        let note = match drag.plan.free_axes() {
            [true, false] => format!("Свободна ось {a}"),
            [false, true] => format!("Свободна ось {b}"),
            _ if drag.ghost.is_some() && point_distance(p, drag.target) > SKETCH_JOIN_TOL => {
                format!("По связям: {a} {:.2} · {b} {:.2} мм", p[0], p[1])
            }
            _ => "Перенос вершины".into(),
        };
        Some((p, note))
    }
}

fn movement_error(error: AnchorMoveError) -> Option<String> {
    Some(match error {
        AnchorMoveError::NoMovement => return None,
        AnchorMoveError::Locked(_) => "Вершина закреплена: нет свободной оси.".into(),
        AnchorMoveError::Unsupported =>
            "Перенос доступен для замкнутого контура из отрезков без отверстий и нелинейных размеров. Для равных отрезков задайте горизонталь или вертикаль.".into(),
        AnchorMoveError::NotVertex(_) => "Не удалось однозначно найти вершину контура.".into(),
        AnchorMoveError::OutsideBounds => "Перенос выходит за пределы координат эскиза.".into(),
        AnchorMoveError::ReversedContour => "Перенос меняет направление обхода контура.".into(),
        AnchorMoveError::InvalidSketch(error) => format!("Перенос нарушает контур: {error}"),
    })
}

impl SketchSession {
    /// Find a straight vertex in the *presented* geometry. Identical
    /// incident endpoints are the same vertex; close but distinct vertices
    /// are not guessed from the pointer's release position.
    fn vertex_handle(&self, rect: Rect, pointer: Pos2) -> Option<[f64; 2]> {
        let vertices = self
            .editor
            .entities
            .iter()
            .flat_map(|entity| match *entity {
                SketchEntity::Line { p0, p1 } => [Some(p0), Some(p1)],
                _ => [None; 2],
            })
            .flatten();
        let distance = |p| self.to_screen(rect, p).distance(pointer);
        let point = vertices
            .clone()
            .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))?;
        let best = distance(point);
        if best > VERTEX_RADIUS_PX
            || vertices
                .filter(|p| point_distance(*p, point) > SKETCH_JOIN_TOL)
                .any(|p| (distance(p) - best).abs() <= AMBIGUITY_PX)
        {
            return None;
        }
        Some(point)
    }

    fn begin_vertex_move(&self, press: Press) -> Result<Moving, Option<String>> {
        if !press.same_editor(self) {
            return Err(Some("Эскиз изменился. Захватите вершину заново.".into()));
        }
        let base = self.vertex_drag_base().map_err(Some)?;
        let mut candidates = base
            .sketch
            .points
            .iter()
            .filter(|p| point_distance(p.xy, press.vertex) <= SKETCH_JOIN_TOL);
        let Some(anchor) = candidates.next().filter(|_| candidates.next().is_none()) else {
            return Err(Some("Не удалось однозначно найти вершину контура.".into()));
        };
        let point = anchor.id;
        let plan = base
            .sketch
            .prepare_anchor_move(point, &self.formula_locks())
            .map_err(movement_error)?;
        let lines = base
            .vertex_drag_lines(&self.editor.entities)
            .ok_or_else(|| Some("Не удалось сопоставить вершины с контуром.".into()))?;
        let target = plan.origin();
        Ok(Moving {
            press,
            point,
            base,
            plan,
            lines,
            target,
            ghost_handle: target,
            ghost: None,
        })
    }

    fn finish_vertex_move(&mut self, drag: &Moving) {
        if !drag.press.same_editor(self) {
            self.message = Some("Эскиз изменился. Захватите вершину заново.".into());
            return;
        }
        let outcome = drag
            .plan
            .apply(drag.target)
            .map_err(movement_error)
            .and_then(|sketch| {
                let entities = drag.line_entities(&sketch.points);
                self.accept_vertex_drag(
                    &drag.base,
                    sketch,
                    entities,
                    AnchorMove {
                        point: drag.point,
                        target_xy: drag.target,
                    },
                )
                .map_err(Some)
            });
        if let Err(message) = outcome {
            self.message = message;
        }
    }

    /// A capture consumes primary input, not camera input. A normal tap
    /// proceeds through existing D-label or entity/anchor selection.
    pub(super) fn vertex_drag_input(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        response: &Response,
        active: bool,
    ) -> VertexDragInput {
        let mut state = core::mem::take(&mut self.vertex_drag.0);
        let was_captured = !matches!(state, Stage::Idle);
        let (
            press,
            release,
            gone,
            secondary,
            tool_switch,
            escape,
            focused,
            modified,
            multitouch,
            touch_cancel,
            latest,
            primary_down,
        ) = ui.input(|i| {
            let release = i.events.iter().rev().find_map(|event| match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } => Some(*pos),
                _ => None,
            });
            (
                i.pointer
                    .button_pressed(PointerButton::Primary)
                    .then(|| i.pointer.press_origin())
                    .flatten(),
                release,
                i.events.iter().any(|e| matches!(e, Event::PointerGone)),
                i.pointer.button_down(PointerButton::Secondary)
                    || i.pointer.button_down(PointerButton::Middle),
                [
                    egui::Key::V,
                    egui::Key::D,
                    egui::Key::L,
                    egui::Key::R,
                    egui::Key::C,
                    egui::Key::A,
                    egui::Key::F,
                ]
                .into_iter()
                .any(|key| i.key_pressed(key)),
                i.key_pressed(egui::Key::Escape),
                i.focused,
                i.modifiers != egui::Modifiers::NONE,
                i.multi_touch().is_some()
                    || i.events
                        .iter()
                        .filter(|e| {
                            matches!(
                                e,
                                Event::Touch {
                                    phase: TouchPhase::Start,
                                    ..
                                }
                            )
                        })
                        .take(2)
                        .count()
                        > usize::from(!was_captured),
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Touch {
                            phase: TouchPhase::Cancel,
                            ..
                        }
                    )
                }),
                i.pointer.latest_pos(),
                i.pointer.button_down(PointerButton::Primary),
            )
        });
        let eligible = active
            && self.editor.tool == SketchTool::Select
            && self.editor.pending.is_empty()
            && !self.precision.open
            && !self
                .saved_edit
                .as_ref()
                .is_some_and(|edit| edit.auxiliary_open() || edit.has_pending_numbers());
        if was_captured && escape {
            self.message = None;
            return VertexDragInput::Owned;
        }
        if !eligible
            || !focused
            || secondary
            || modified
            || multitouch
            || touch_cancel
            || (gone && release.is_none())
        {
            return if was_captured {
                VertexDragInput::Owned
            } else {
                VertexDragInput::Unclaimed
            };
        }
        if was_captured && tool_switch {
            return VertexDragInput::ToolSwitch;
        }
        if matches!(state, Stage::Idle) {
            let Some(pointer) =
                press.filter(|p| rect.contains(*p) && response.is_pointer_button_down_on())
            else {
                return VertexDragInput::Unclaimed;
            };
            if self.vertex_drag_over_label(rect, pointer) || ui.ctx().egui_wants_keyboard_input() {
                return VertexDragInput::Unclaimed;
            }
            let Some(vertex) = self.vertex_handle(rect, pointer) else {
                return VertexDragInput::Unclaimed;
            };
            state = Stage::Armed(Press {
                vertex,
                pointer,
                rect,
                scale: self.px_per_mm,
                plane: self.plane,
                entities: self.editor.entities.clone(),
                canonical: self.editor.dimensions.clone(),
            });
        }
        if let Stage::Armed(press) = state {
            if rect != press.rect || self.px_per_mm != press.scale {
                return VertexDragInput::Owned;
            }
            if response.drag_started_by(PointerButton::Primary)
                || response.dragged_by(PointerButton::Primary)
            {
                state = match self.begin_vertex_move(press) {
                    Ok(drag) => {
                        self.message = None;
                        Stage::Moving(Box::new(drag))
                    }
                    Err(message) => {
                        self.message = message;
                        Stage::Rejected
                    }
                };
            } else {
                if release.is_none() && primary_down {
                    self.vertex_drag.0 = Stage::Armed(press);
                }
                return VertexDragInput::Unclaimed;
            }
        }

        if let Stage::Moving(drag) = &mut state {
            if rect != drag.press.rect || self.px_per_mm != drag.press.scale {
                return VertexDragInput::Owned;
            }
            let Some(pointer) = release.or(latest).filter(|p| rect.contains(*p)) else {
                return VertexDragInput::Owned; // no commit outside the canvas
            };
            let target = drag.target_at(pointer);
            if release.is_some() {
                drag.target = target;
                self.finish_vertex_move(drag);
                return VertexDragInput::Owned;
            }
            if target != drag.target {
                drag.target = target;
                drag.ghost = drag.plan.preview_points(target).ok().map(|points| {
                    // Linked sides may project a pointer onto a diagonal.
                    // Report the actual handle rather than the cursor.
                    drag.ghost_handle = points
                        .iter()
                        .find(|p| p.id == drag.point)
                        .map_or(drag.plan.origin(), |p| p.xy);
                    drag.line_entities(&points)
                });
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if release.is_none() && primary_down {
            self.vertex_drag.0 = state;
        }
        VertexDragInput::Owned
    }
}

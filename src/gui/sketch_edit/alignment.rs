//! Separate one-shot alignment and explicit saved-relation drafts for SketchV1.

use crate::exact_sketch::constraints::{self, Axis, AxisLock, Constraint, ConstraintError};

use super::*;

#[derive(Clone, Copy)]
pub(super) struct StraightLine {
    pub(super) id: CurveId,
    pub(super) points: [PointId; 2],
    pub(super) fields: [usize; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy)]
struct Movement {
    id: PointId,
    before: [f64; 2],
    after: [f64; 2],
}

pub(super) struct Projection {
    movements: Vec<Movement>,
    pub(super) edit: Option<RelationEdit>,
}

impl Projection {
    pub(super) fn coordinate(&self, id: PointId, axis: usize) -> Option<f64> {
        self.movements
            .iter()
            .find(|movement| movement.id == id)
            .map(|movement| movement.after[axis])
    }

    fn moved(&self) -> bool {
        !self.movements.is_empty()
    }
}

pub(super) struct Alignment {
    pub(super) persistent: bool,
    pub(super) line: Option<usize>,
    direction: Direction,
    keep: [bool; 2],
    result: Option<Result<Projection, String>>,
}

#[derive(Default)]
pub(super) struct Interaction {
    pub(super) changed: bool,
    pub(super) calculate: bool,
    pub(super) preview: bool,
    pub(super) close: bool,
}

impl Default for Alignment {
    fn default() -> Self {
        Self {
            persistent: false,
            line: None,
            direction: Direction::Horizontal,
            keep: [false, false],
            result: None,
        }
    }
}

impl Alignment {
    pub(super) fn new(persistent: bool) -> Self {
        Self {
            persistent,
            ..Self::default()
        }
    }

    pub(super) fn select(&mut self, line: usize) -> bool {
        if self.line == Some(line) {
            return false;
        }
        self.line = Some(line);
        self.keep = [false; 2];
        self.result = None;
        true
    }

    pub(super) fn projection(&self) -> Option<&Projection> {
        self.result.as_ref().and_then(|result| result.as_ref().ok())
    }

    pub(super) fn ready(&self) -> bool {
        self.projection()
            .is_some_and(|p| p.moved() || p.edit.is_some())
    }

    pub(super) fn require_projection(&self) -> Result<&Projection, CadError> {
        match &self.result {
            Some(Ok(projection)) if projection.moved() || projection.edit.is_some() => {
                Ok(projection)
            }
            Some(Err(message)) => Err(invalid(message)),
            Some(Ok(_)) => Err(invalid(
                "Отрезок уже выровнен; нет изменений для предпросмотра.",
            )),
            None => Err(invalid("Сначала рассчитайте выравнивание в 2D.")),
        }
    }

    pub(super) fn calculate(
        &mut self,
        draft: Result<ExactSketch, CadError>,
        lines: &[StraightLine],
        axes: [&str; 2],
        locked: &[AxisLock],
    ) {
        self.result = Some(draft.map_err(|error| error.to_string()).and_then(|mut draft| {
            let line = self
                .line
                .and_then(|index| lines.get(index))
                .ok_or("Выберите прямой отрезок.")?;
            let relation = match self.direction {
                Direction::Horizontal => Constraint::Horizontal { line: line.id },
                Direction::Vertical => Constraint::Vertical { line: line.id },
            };
            let edit = self.persistent.then_some(match self.direction {
                Direction::Horizontal => RelationEdit::AddHorizontal(line.id),
                Direction::Vertical => RelationEdit::AddVertical(line.id),
            });
            let mut equations = if let Some(edit) = edit {
                edit.apply(&mut draft).map_err(|error| error.to_string())?;
                draft.relations.as_ref().into_iter()
                    .flat_map(|set| set.items.iter())
                    .map(|saved| saved.equation()).collect::<Vec<_>>()
            } else {
                vec![relation]
            };
            for (endpoint, keep) in self.keep.into_iter().enumerate() {
                if keep {
                    let anchor = draft
                        .points
                        .get(line.fields[endpoint])
                        .filter(|anchor| anchor.id == line.points[endpoint])
                        .ok_or("Конец отрезка больше не найден.")?;
                    equations.push(Constraint::Fixed {
                        point: anchor.id,
                        xy: anchor.xy,
                    });
                }
            }
            let solution = constraints::solve_with_axis_locks(&draft, &equations, locked).map_err(|error| match error {
                ConstraintError::Contradictory {
                    axis,
                    first,
                    first_mm,
                    second,
                    second_mm,
                } => {
                    let axis = axes[if axis == Axis::X { 0 } else { 1 }];
                    format!(
                        "Противоречие: закреплённые точки №{} и №{} имеют разные {axis}: {} и {} мм.",
                        first.0,
                        second.0,
                        display_mm(first_mm),
                        display_mm(second_mm),
                    )
                }
                ConstraintError::InvalidProfile(cause) => {
                    format!("Выравнивание нарушает контур: {cause}")
                }
                other => format!("Не удалось выровнять отрезок: {other}"),
            })?;
            let movements = draft
                .points
                .iter()
                .zip(&solution.sketch.points)
                .filter(|(before, after)| before.xy != after.xy)
                .map(|(before, after)| Movement {
                    id: before.id,
                    before: before.xy,
                    after: after.xy,
                })
                .collect();
            Ok(Projection { movements, edit })
        }));
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut egui::Ui,
        c: workbench::StudioColors,
        lines: &[StraightLine],
        axes: [&str; 2],
        numeric: bool,
    ) -> Interaction {
        let mut next = Interaction::default();
        if self.persistent {
            workbench::eyebrow(ui, "ЭСКИЗ  /  СОХРАНЁННАЯ СВЯЗЬ", c);
            ui.heading("Добавить связь H/V");
            ui.weak("Связь сохранится только после подтверждения. Формулы и принятые связи сохраняются.");
        } else {
            workbench::eyebrow(ui, "ПРАВКА  /  ВЫРАВНИВАНИЕ", c);
            ui.heading("Выровнять отрезок");
            ui.weak("Разовая правка координат. Ограничение не сохраняется.");
        }
        if !numeric && !self.persistent {
            ui.label("Выравнивание доступно только для числового эскиза.");
            ui.weak("Формулы в геометрии или плоскости не заменяются. Числовые поля можно править отдельно.");
            next.close = ui.button("К числовой правке").clicked();
            return next;
        }
        ui.weak("Щёлкните по прямому отрезку на холсте или выберите его в списке.");
        ui.add_space(5.0);
        let mut selected = self.line;
        egui::ComboBox::from_id_salt("qc-saved-sketch-align-line")
            .selected_text(self.line.map_or_else(
                || "Выберите отрезок".into(),
                |index| format!("Отрезок №{}", lines[index].id.0),
            ))
            .show_ui(ui, |ui| {
                for (index, line) in lines.iter().enumerate() {
                    ui.selectable_value(
                        &mut selected,
                        Some(index),
                        format!("Отрезок №{}", line.id.0),
                    );
                }
            });
        if let Some(selected) = selected {
            next.changed |= self.select(selected);
        }
        ui.add_space(5.0);
        let direction_before = self.direction;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.direction, Direction::Horizontal, "Горизонтально");
            ui.selectable_value(&mut self.direction, Direction::Vertical, "Вертикально");
        });
        if self.direction != direction_before {
            self.result = None;
            next.changed = true;
        }
        let axis = match self.direction {
            Direction::Horizontal => 1,
            Direction::Vertical => 0,
        };
        if let Some(line) = self.line.map(|index| lines[index]) {
            ui.weak(format!(
                "Уравнять {} концов. Свободные точки сдвигаются к среднему.",
                axes[axis]
            ));
            ui.label(if self.persistent {
                "Оставить на месте в этой правке:"
            } else {
                "Оставить на месте:"
            });
            let keep_before = self.keep;
            ui.checkbox(&mut self.keep[0], format!("Начало №{}", line.points[0].0));
            ui.checkbox(&mut self.keep[1], format!("Конец №{}", line.points[1].0));
            if self.keep != keep_before {
                self.result = None;
                next.changed = true;
            }
            next.calculate = ui.button("Рассчитать в 2D").clicked();
        }
        if let Some(result) = &self.result {
            ui.add_space(4.0);
            match result {
                Err(message) => {
                    ui.colored_label(c.error, message);
                }
                Ok(projection) => {
                    if projection.moved() {
                        ui.colored_label(c.accent, "Сдвиг точек");
                        egui::ScrollArea::vertical()
                            .id_salt("qc-saved-sketch-movements")
                            .max_height(88.0)
                            .show_rows(ui, 18.0, projection.movements.len(), |ui, range| {
                                for movement in &projection.movements[range] {
                                    ui.monospace(format!(
                                        "№{} · {}: {} → {} мм",
                                        movement.id.0,
                                        axes[axis],
                                        display_mm(movement.before[axis]),
                                        display_mm(movement.after[axis])
                                    ));
                                }
                            });
                        ui.weak("Общие точки меняют и смежные элементы контура.");
                    } else {
                        ui.weak("Отрезок уже выровнен. Координаты не меняются.");
                    }
                    if projection.moved() || projection.edit.is_some() {
                        let label = if self.persistent {
                            "Предпросмотр связи"
                        } else {
                            "К 3D-предпросмотру"
                        };
                        next.preview = workbench::accent_button(ui, label, c).clicked();
                    }
                }
            }
        }
        ui.add_space(4.0);
        next.close = ui.button("К числовой правке").clicked();
        next
    }
}

fn display_mm(value: f64) -> String {
    // Decimal short form for the ordinary case; do not hide tiny movements.
    let text = format!("{value:.6}");
    if text.parse::<f64>() == Ok(0.0) && value != 0.0 {
        format!("{value:.3e}")
    } else {
        text.trim_end_matches('0').trim_end_matches('.').into()
    }
}

pub(in crate::gui) struct LineOverlay {
    pub(super) id: CurveId,
    pub(super) before: [[f64; 2]; 2],
    pub(super) after: [[f64; 2]; 2],
}

impl LineOverlay {
    pub(in crate::gui) fn draw(
        self,
        painter: &egui::Painter,
        at: impl Fn([f64; 2]) -> egui::Pos2,
        c: workbench::StudioColors,
    ) {
        let from = self.before.map(&at);
        let to = self.after.map(at);
        if from != to {
            painter.line_segment(from, egui::Stroke::new(1.0, c.muted));
            for (before, after) in from.into_iter().zip(to) {
                let delta = after - before;
                if delta.length_sq() >= 4.0 {
                    painter.circle_stroke(before, 4.0, egui::Stroke::new(1.0, c.muted));
                    painter.arrow(before, delta, egui::Stroke::new(1.6, c.primary));
                }
            }
        }
        painter.line_segment(to, egui::Stroke::new(3.0, c.primary));
        for point in to {
            painter.circle_stroke(point, 5.0, egui::Stroke::new(1.4, c.primary));
        }
        painter.text(
            to[0].lerp(to[1], 0.5) + egui::vec2(0.0, -8.0),
            egui::Align2::CENTER_BOTTOM,
            format!("№{}", self.id.0),
            egui::FontId::monospace(12.0),
            c.primary,
        );
    }
}

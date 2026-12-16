//! Numeric placement UI, in sketch-local millimeters. This positions anchors;
//! it does not invent persistent relations or imply a geometric solver.

use std::str::FromStr;

use crate::exact_sketch::MAX_COORD_MM;

use super::*;

pub(super) struct PrecisionInput {
    pub(super) open: bool,
    pub(super) focus_next: bool,
    point: [String; 2],
    size: [String; 2],
    radius: String,
}

impl Default for PrecisionInput {
    fn default() -> Self {
        Self {
            open: false,
            focus_next: false,
            point: ["0".into(), "0".into()],
            size: ["30".into(), "20".into()],
            radius: "5".into(),
        }
    }
}

fn millimeters(raw: &str, name: &str) -> Result<f64, String> {
    let v = f64::from_str(&raw.trim().replace(',', "."))
        .map_err(|_| format!("{name}: введите число в миллиметрах"))?;
    if v.is_finite() && v.abs() <= MAX_COORD_MM {
        Ok(v)
    } else {
        Err(format!(
            "{name}: допустимы значения от −{MAX_COORD_MM} до {MAX_COORD_MM} мм"
        ))
    }
}

impl SketchSession {
    pub(super) fn numeric_placement(&self) -> Result<[f64; 2], String> {
        let names = self.plane.names();
        match (self.editor.tool, self.editor.pending.first().copied()) {
            (SketchTool::Circle, Some([x, y])) => {
                let radius = millimeters(&self.precision.radius, "Радиус")?;
                if radius <= 0.0 {
                    return Err("Радиус должен быть положительным".into());
                }
                Ok([x + radius, y])
            }
            (SketchTool::Rect, Some([x, y])) => Ok([
                x + millimeters(&self.precision.size[0], "Ширина")?,
                y + millimeters(&self.precision.size[1], "Высота")?,
            ]),
            _ => Ok([
                millimeters(&self.precision.point[0], names[0])?,
                millimeters(&self.precision.point[1], names[1])?,
            ]),
        }
    }

    pub(super) fn precision_ui(&mut self, ui: &mut egui::Ui, colors: workbench::StudioColors) {
        if matches!(
            self.editor.tool,
            SketchTool::Select | SketchTool::Dimension | SketchTool::Slot
        ) {
            return;
        }
        let title = "Точный ввод  P";
        if ui.selectable_label(self.precision.open, title).clicked() {
            self.precision.open = !self.precision.open;
            self.precision.focus_next = self.precision.open;
        }
        if !self.precision.open {
            return;
        }

        let anchor = self.editor.pending.first().copied();
        let rectangle = self.editor.tool == SketchTool::Rect && anchor.is_some();
        let circle = self.editor.tool == SketchTool::Circle && anchor.is_some();
        let names = self.plane.names();
        let first = if circle {
            "Радиус"
        } else if rectangle {
            "Ширина"
        } else {
            names[0]
        };
        let second = if rectangle { "Высота" } else { names[1] };
        let field = |ui: &mut egui::Ui, id: &str, text: &mut String, label: &str| {
            ui.label(label);
            let input = ui.add(
                egui::TextEdit::singleline(text)
                    .id(egui::Id::unique(id))
                    .desired_width(80.0)
                    .min_size(egui::vec2(76.0, 0.0))
                    .char_limit(24),
            );
            ui.weak("мм");
            ui.end_row();
            input
        };
        let mut focus = None;
        egui::Grid::new("qc-sketch-precision")
            .num_columns(3)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                let input1 = if circle {
                    &mut self.precision.radius
                } else if rectangle {
                    &mut self.precision.size[0]
                } else {
                    &mut self.precision.point[0]
                };
                focus = Some(field(ui, "qc-sketch-numeric-first", input1, first));
                if !circle {
                    let input2 = if rectangle {
                        &mut self.precision.size[1]
                    } else {
                        &mut self.precision.point[1]
                    };
                    field(ui, "qc-sketch-numeric-second", input2, second);
                }
            });
        if std::mem::take(&mut self.precision.focus_next)
            && let Some(input) = focus
        {
            input.request_focus();
        }
        if rectangle {
            ui.weak("Знак задаёт направление от первого угла.");
        }
        let label = if rectangle {
            "Создать по размеру"
        } else if circle {
            "Задать радиус"
        } else {
            "Поставить точку"
        };
        if workbench::accent_button(ui, label, colors).clicked() {
            self.message = self
                .numeric_placement()
                .and_then(|point| self.editor.click_at(point))
                .err();
        }
    }
}

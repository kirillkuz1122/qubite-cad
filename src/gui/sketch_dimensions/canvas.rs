//! Screen-space dimensions: witness lines are projected onto sketch-local
//! X/Y or align to the selected edge, with radial diameter leaders and
//! angle arcs. The same layout drives both painting and hit-testing.

use super::*;
use angular::{AngleArc, MIN_ARC_RADIUS};
use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use workbench::StudioColors;

fn measured(target: Target, value: f64) -> String {
    let formatted = format!("{value:.3}");
    let number = formatted.trim_end_matches('0').trim_end_matches('.');
    let prefix = match target {
        Target::Diameter(_) => "Ø ",
        Target::Length(_) => "L ",
        _ => "",
    };
    let body = if number.parse::<f64>().ok() == Some(value) {
        number.to_owned()
    } else if number == "0" {
        value.to_string()
    } else {
        format!("≈{number}")
    };
    let separator = if target.is_angle() { "" } else { " " };
    format!("{prefix}{body}{separator}{}", target.unit())
}

fn fit_label(rect: Rect, pos: Pos2, size: Vec2) -> Pos2 {
    let margin = size / 2.0 + vec2(5.0, 7.0);
    let area = Rect::from_min_max(
        rect.min + margin + vec2(0.0, 46.0),
        rect.max - margin - vec2(0.0, 18.0),
    );
    if area.is_positive() {
        area.clamp(pos)
    } else {
        rect.center()
    }
}

fn lock(painter: &Painter, pos: Pos2, color: Color32) {
    let stroke = Stroke::new(1.35, color);
    painter.rect_stroke(
        Rect::from_center_size(pos - vec2(0.0, 3.0), vec2(6.0, 8.0)),
        3.0,
        stroke,
        egui::StrokeKind::Middle,
    );
    painter.rect_filled(
        Rect::from_center_size(pos + vec2(0.0, 2.0), vec2(10.0, 7.0)),
        1.5,
        color,
    );
}

pub(super) fn arrow(painter: &Painter, tip: Pos2, towards: Pos2, color: Color32) {
    let u = (towards - tip).normalized();
    let tail = tip + 7.0 * u;
    painter.add(egui::Shape::convex_polygon(
        vec![tip, tail + 2.6 * u.rot90(), tail - 2.6 * u.rot90()],
        color,
        Stroke::NONE,
    ));
}

enum Witness {
    Span {
        anchors: [Pos2; 2],
        tips: [Pos2; 2],
        diameter: bool,
    },
    Angle(AngleArc),
}

struct Callout {
    witness: Witness,
    label: Rect,
    text: String,
}

impl Callout {
    fn draw_lines(&self, painter: &Painter, c: StudioColors, active: bool) {
        let color = if active { c.primary } else { c.accent };
        let stroke = Stroke::new(1.0, color.gamma_multiply(0.86));
        let at = self.label.center();
        let (anchors, tips, diameter) = match &self.witness {
            Witness::Angle(arc) => return arc.draw(painter, stroke, color, self.label),
            Witness::Span {
                anchors,
                tips,
                diameter,
            } => (*anchors, *tips, *diameter),
        };
        let [a, b] = tips;
        if diameter {
            painter.line_segment([a, b], stroke);
            painter.line_segment([b, at], stroke);
        } else {
            for (&p, &tip) in anchors.iter().zip(&tips) {
                let direction = (tip - p).normalized();
                if tip.distance(p) > 3.0 {
                    painter.line_segment([p + 4.0 * direction, tip + 5.0 * direction], stroke);
                }
            }
            let direction = (b - a).normalized();
            let t = (at - a).dot(direction);
            let p = a + t * direction;
            let end = if t < 0.0 { a } else { b };
            painter.line_segment([a, b], stroke);
            if t < 0.0 || t > b.distance(a) {
                painter.line_segment([end, p], stroke);
            }
            if p.distance(at) > 1.0 {
                painter.line_segment([p, at], stroke);
            }
        }
        if a.distance(b) >= 18.0 {
            arrow(painter, a, b, color);
            arrow(painter, b, a, color);
        } else {
            for (tip, other) in [(a, b), (b, a)] {
                let outside = tip + (tip - other).normalized() * 13.0;
                painter.line_segment([tip, outside], stroke);
                arrow(painter, tip, outside, color);
            }
        }
    }

    fn draw_text(&self, painter: &Painter, c: StudioColors, active: bool) {
        let color = if active { c.primary } else { c.accent };
        let at = self.label.center();
        painter.rect_filled(self.label, 4.0, c.panel);
        painter.rect_stroke(
            self.label,
            4.0,
            Stroke::new(1.0, if active { color } else { c.border }),
            egui::StrokeKind::Inside,
        );
        painter.text(
            at,
            egui::Align2::CENTER_CENTER,
            &self.text,
            egui::FontId::monospace(13.0),
            color,
        );
    }
}

impl SketchSession {
    pub(in crate::gui) fn sketch_tree_status(&self, ui: &mut egui::Ui, c: StudioColors) {
        if let Some(model) = self.visible_model()
            && model.state.degrees_of_freedom == 0
            && self.constraint_caption().is_some()
        {
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
            lock(ui.painter(), rect.center(), c.success);
            response.on_hover_text("Эскиз полностью определён: положение и размеры закреплены.");
        }
    }

    fn anchors(&self, rect: Rect, target: Target) -> [Pos2; 2] {
        let model = self
            .model()
            .expect("a dimension requires a prepared profile");
        model
            .endpoints(target)
            .map(|id| self.to_screen(rect, model.points[&id]))
    }

    pub(super) fn default_offset(&self, rect: Rect, target: Target) -> Placement {
        if let Target::Angle(corner) = target {
            let [a, o, b] = self.corner_screen(rect, corner);
            return Placement::Arc((0.50 * a.distance(o).min(b.distance(o))).clamp(52.0, 98.0));
        }
        Placement::Offset(self.default_linear_offset(rect, target))
    }

    fn default_linear_offset(&self, rect: Rect, target: Target) -> Vec2 {
        let [a, b] = self.anchors(rect, target);
        let mid = a.lerp(b, 0.5);
        let model = self.model().unwrap();
        let center = self.to_screen(rect, model.center);
        let inset = matches!(target, Target::Points(..));
        match target {
            Target::Span(_, Axis::X) | Target::Points(_, _, Axis::X) => {
                let shift = (a.y - b.y).abs() / 2.0 + if inset { 37.0 } else { 68.0 };
                vec2(0.0, if mid.y < center.y { -shift } else { shift })
            }
            Target::Span(_, Axis::Y) | Target::Points(_, _, Axis::Y) => {
                let shift = (a.x - b.x).abs() / 2.0 + if inset { 42.0 } else { 88.0 };
                vec2(if mid.x < center.x { -shift } else { shift }, 0.0)
            }
            Target::Diameter(_) => vec2(if mid.x < center.x { -66.0 } else { 66.0 }, -45.0),
            Target::Length(_) => {
                let normal = model.aligned_tangent(target).unwrap().rot90();
                let side = if (mid - center).dot(normal) < 0.0 {
                    -1.0
                } else {
                    1.0
                };
                normal * (62.0 * side)
            }
            Target::Angle(_) => unreachable!("angles use a radial placement"),
        }
    }

    pub(super) fn label_offset(&self, rect: Rect, target: Target, pos: Option<Pos2>) -> Placement {
        let Some(pos) = pos else {
            return self.default_offset(rect, target);
        };
        if let Target::Angle(corner) = target {
            let [_, center, _] = self.corner_screen(rect, corner);
            return Placement::Arc(pos.distance(center).max(MIN_ARC_RADIUS));
        }
        let [a, b] = self.anchors(rect, target);
        let mut offset = pos - a.lerp(b, 0.5);
        match target {
            Target::Span(_, Axis::X) | Target::Points(_, _, Axis::X) => {
                if offset.x.abs() < 14.0 {
                    offset.x = 0.0;
                }
                if offset.y.abs() < 12.0 {
                    offset.y = self.default_linear_offset(rect, target).y;
                }
            }
            Target::Span(_, Axis::Y) | Target::Points(_, _, Axis::Y) => {
                if offset.y.abs() < 14.0 {
                    offset.y = 0.0;
                }
                if offset.x.abs() < 22.0 {
                    offset.x = self.default_linear_offset(rect, target).x;
                }
            }
            Target::Length(_) => {
                let tangent = self.model().unwrap().aligned_tangent(target).unwrap();
                let normal = tangent.rot90();
                let along = offset.dot(tangent);
                let away = offset.dot(normal);
                let default = self.default_linear_offset(rect, target).dot(normal);
                let away =
                    away.abs()
                        .max(26.0)
                        .copysign(if away.abs() < 1.0 { default } else { away });
                offset = normal * away + tangent * if along.abs() < 14.0 { 0.0 } else { along };
            }
            Target::Diameter(_) => {
                if offset.length_sq() < 1.0 {
                    offset = self.default_linear_offset(rect, target);
                }
            }
            Target::Angle(_) => unreachable!("angles use a radial placement"),
        }
        Placement::Offset(offset)
    }

    fn layout_dimension(
        &self,
        rect: Rect,
        target: Target,
        value: f64,
        placement: Placement,
    ) -> Callout {
        let text = measured(target, value);
        let size = vec2(16.0 + text.chars().count() as f32 * 8.0, 23.0);
        if let Target::Angle(corner) = target {
            let Placement::Arc(radius) = placement else {
                unreachable!("angle layout uses a radius")
            };
            let arc = self.angle_arc(rect, corner, radius);
            let [a, o, b] = self.corner_screen(rect, corner);
            let mut at = arc.label_anchor();
            if rect.contains(o) || rect.contains(a) || rect.contains(b) {
                at = fit_label(rect, at, size);
            }
            return Callout {
                witness: Witness::Angle(arc),
                label: Rect::from_center_size(at, size),
                text,
            };
        }
        let Placement::Offset(offset) = placement else {
            unreachable!("linear layout needs an offset")
        };
        let [a, b] = self.anchors(rect, target);
        let mid = a.lerp(b, 0.5);
        let mut at = mid + offset;
        let diameter = matches!(target, Target::Diameter(_));
        if diameter {
            let length = offset
                .length()
                .max(value as f32 * self.px_per_mm * 0.5 + size.x / 2.0 + 12.0);
            at = mid + offset.normalized() * length;
        }
        if rect.contains(mid) || rect.contains(a) || rect.contains(b) {
            at = fit_label(rect, at, size);
        }
        let tips = match target {
            Target::Span(_, Axis::X) | Target::Points(_, _, Axis::X) => {
                [pos2(a.x, at.y), pos2(b.x, at.y)]
            }
            Target::Span(_, Axis::Y) | Target::Points(_, _, Axis::Y) => {
                [pos2(at.x, a.y), pos2(at.x, b.y)]
            }
            Target::Length(_) => {
                let normal = self
                    .model()
                    .unwrap()
                    .aligned_tangent(target)
                    .unwrap()
                    .rot90();
                let displacement = normal * (at - mid).dot(normal);
                [a + displacement, b + displacement]
            }
            Target::Diameter(_) => {
                let r = (at - mid).normalized() * (value as f32 * self.px_per_mm * 0.5);
                [mid - r, mid + r]
            }
            Target::Angle(_) => unreachable!("angles use a radial placement"),
        };
        Callout {
            witness: Witness::Span {
                anchors: [a, b],
                tips,
                diameter,
            },
            label: Rect::from_center_size(at, size),
            text,
        }
    }

    fn arranged_labels(&self, rect: Rect) -> Vec<(Driver, Placement, Callout)> {
        let mut arranged: Vec<(Driver, Placement, Callout)> = Vec::new();
        if let Some(model) = self.visible_model() {
            for driver in model.drivers() {
                let mut offset = model
                    .placed_label_offset(driver, self.px_per_mm)
                    .unwrap_or_else(|| self.default_offset(rect, driver.target));
                let mut label = self.layout_dimension(rect, driver.target, driver.value, offset);
                // Prefer the outside of the profile; on reopen or a small screen
                // separate colliding labels instead of drawing values on top.
                let original = offset;
                for step in 1..=10 {
                    if !arranged
                        .iter()
                        .any(|(_, _, other)| other.label.expand(2.0).intersects(label.label))
                    {
                        break;
                    }
                    let row = ((step + 1) / 2) as f32 * if step % 2 == 0 { 1.0 } else { -1.0 };
                    offset = match original {
                        Placement::Arc(radius) => {
                            Placement::Arc((radius + 28.0 * row).max(MIN_ARC_RADIUS))
                        }
                        Placement::Offset(offset) => Placement::Offset(
                            offset
                                + match driver.target {
                                    Target::Span(_, Axis::X) | Target::Points(_, _, Axis::X) => {
                                        vec2((label.label.width() + 9.0) * row, 0.0)
                                    }
                                    Target::Length(_) => {
                                        let tangent = model.aligned_tangent(driver.target).unwrap();
                                        let width = tangent.x.abs() * label.label.width()
                                            + tangent.y.abs() * label.label.height();
                                        tangent * ((width + 9.0) * row)
                                    }
                                    _ => vec2(0.0, 30.0 * row),
                                },
                        ),
                    };
                    label = self.layout_dimension(rect, driver.target, driver.value, offset);
                }
                arranged.push((driver, offset, label));
            }
        }
        arranged
    }

    pub(super) fn label_at(&self, rect: Rect, at: Pos2) -> Option<(Driver, Placement)> {
        self.arranged_labels(rect)
            .into_iter()
            .rev()
            .find_map(|(driver, offset, callout)| {
                callout
                    .label
                    .expand(3.0)
                    .contains(at)
                    .then_some((driver, offset))
            })
    }

    pub(super) fn field_position(&self, rect: Rect, field: &EditField) -> Pos2 {
        let mm = self.model().unwrap().measure(field.target);
        let label = self.layout_dimension(rect, field.target, mm, field.placement);
        fit_label(rect, label.label.center(), vec2(152.0, 34.0))
    }

    pub(in crate::gui::sketch) fn draw_dimensions(
        &self,
        painter: &Painter,
        rect: Rect,
        hover: Option<Pos2>,
        c: StudioColors,
    ) {
        let Some(model) = self.visible_model() else {
            return;
        };
        for &id in &model.state.locked_curves {
            if let Curve::Line { start, end, .. } = model.curves[&id] {
                let a = self.to_screen(rect, model.points[&start]);
                let b = self.to_screen(rect, model.points[&end]);
                if a.distance(b) > 44.0 {
                    lock(
                        painter,
                        a.lerp(b, 0.5) + (b - a).normalized().rot90() * 12.0,
                        c.success,
                    );
                }
            }
        }
        for &relation in model.relations() {
            if let Relation::Fixed { point, .. } = relation {
                let p = self.to_screen(rect, model.points[&point]);
                painter.rect_stroke(
                    Rect::from_center_size(p, Vec2::splat(11.0)),
                    2.0,
                    Stroke::new(1.5, c.success),
                    egui::StrokeKind::Middle,
                );
            }
        }
        let point_marker = |id| {
            painter.circle_stroke(
                self.to_screen(rect, model.points[&id]),
                6.0,
                Stroke::new(2.0, c.primary),
            );
        };
        let curve_marker = |id| match model.curves[&id] {
            Curve::Line { start, end, .. } => {
                painter.line_segment(
                    [start, end].map(|p| self.to_screen(rect, model.points[&p])),
                    Stroke::new(3.0, c.primary),
                );
            }
            Curve::Circle { center, radius, .. } => {
                painter.circle_stroke(
                    self.to_screen(rect, model.points[&center]),
                    radius as f32 * self.px_per_mm,
                    Stroke::new(3.0, c.primary),
                );
            }
            Curve::Arc { .. } => {}
        };
        let mut angle_hint = None;
        if self.editor.tool == SketchTool::Dimension {
            match self.dimensions.phase {
                Phase::FirstPoint(a) => point_marker(a),
                Phase::Place(Reference::Pair(a, b, _)) => {
                    point_marker(a);
                    point_marker(b);
                }
                Phase::AngleSecond(id)
                | Phase::Place(
                    Reference::Curve(id) | Reference::Projection(id) | Reference::Length(id),
                ) => curve_marker(id),
                Phase::Place(Reference::Angle(corner)) => {
                    for line in corner.lines() {
                        curve_marker(line);
                    }
                    point_marker(corner.vertex());
                }
                _ => {}
            }
            if let Some(pos) = hover {
                let world = self.to_world(rect, pos);
                let unit = 1.0 / f64::from(self.px_per_mm);
                let candidate = match self.dimensions.phase {
                    Phase::AngleSecond(first) => model
                        .angle_candidate(first, world, unit, true)
                        .and_then(|id| model.corner_pair(first, id).ok()),
                    Phase::Place(Reference::Curve(first)) => {
                        model.inferred_corner(first, world, unit)
                    }
                    _ => None,
                };
                if let Some(corner) = candidate {
                    angle_hint = Some(pos);
                    for line in corner.lines() {
                        curve_marker(line);
                    }
                    point_marker(corner.vertex());
                    painter
                        .ctx()
                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if matches!(
                    self.dimensions.phase,
                    Phase::Pick | Phase::FirstPoint(_) | Phase::Fix
                ) && let Some(id) = model.near_point(world, 7.0 * unit)
                {
                    point_marker(id);
                    painter
                        .ctx()
                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                } else if matches!(self.dimensions.phase, Phase::Pick)
                    && let Some(id) = model.near_curve(world, SNAP_TOLERANCE_PX * unit)
                {
                    curve_marker(id);
                    painter
                        .ctx()
                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        }
        // Paint all extension lines first so a nearby dimension cannot
        // strike through another dimension's value.
        let labels = self.arranged_labels(rect);
        let visible = |driver: &Driver| !matches!(&self.dimensions.phase, Phase::Input(input) if input.existing == Some(driver.id));
        let hot = |driver: &Driver, callout: &Callout| {
            self.dimensions.hovered == Some(driver.id)
                || (matches!(self.dimensions.phase, Phase::Pick)
                    && hover.is_some_and(|p| callout.label.expand(3.0).contains(p)))
        };
        for (driver, _, callout) in &labels {
            if visible(driver) {
                callout.draw_lines(painter, c, hot(driver, callout));
            }
        }
        if let Phase::Input(field) = &self.dimensions.phase {
            self.layout_dimension(
                rect,
                field.target,
                model.measure(field.target),
                field.placement,
            )
            .draw_lines(painter, c, true);
        }
        for (driver, _, callout) in &labels {
            if !visible(driver) {
                continue;
            }
            let active = hot(driver, callout);
            if active {
                painter
                    .ctx()
                    .set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            callout.draw_text(painter, c, active);
        }
        if let Some(pos) = angle_hint {
            // A hover advertises the second click, not a staged angular
            // dimension. Direct typing still places the selected projection.
            let size = vec2(160.0, 22.0);
            let at = fit_label(rect, pos + vec2(86.0, -17.0), size);
            painter.rect_filled(Rect::from_center_size(at, size), 4.0, c.panel);
            painter.text(
                at,
                egui::Align2::CENTER_CENTER,
                "Щёлкните для угла",
                egui::FontId::proportional(12.0),
                c.accent,
            );
        } else if let Phase::Place(reference) = self.dimensions.phase
            && let Some(pos) = hover
        {
            let target = model.positioning(reference, self.to_world(rect, pos));
            let callout = self.layout_dimension(
                rect,
                target,
                model.measure(target),
                self.label_offset(rect, target, Some(pos)),
            );
            callout.draw_lines(painter, c, true);
            callout.draw_text(painter, c, true);
        }
    }
}

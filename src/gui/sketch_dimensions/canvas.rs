//! Screen-space dimensions: witness lines are projected onto sketch-local
//! X/Y or align to the selected edge, with radius/diameter leaders and
//! angle arcs. The same layout drives both painting and hit-testing.

use super::*;
use angular::{AngleArc, MIN_ARC_RADIUS};
use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use workbench::StudioColors;

pub(super) fn measured(target: Target, value: f64) -> String {
    let formatted = format!("{value:.3}");
    let number = formatted.trim_end_matches('0').trim_end_matches('.');
    let prefix = match target {
        Target::Diameter(_) => "Ø ",
        Target::ArcRadius(_) => "R ",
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

impl ArcDraft {
    fn point_on_sweep(&self, fraction: f64) -> [f64; 2] {
        let arc = &self.geometry;
        let theta = arc.start_angle + fraction * arc.sweep;
        [
            arc.center[0] + arc.radius * theta.cos(),
            arc.center[1] + arc.radius * theta.sin(),
        ]
    }

    /// Snap the witness ray to the displayed sweep, never to the invisible
    /// remainder of the circle. Prefer an interior point over an end anchor.
    fn radius_touch(&self, world: [f64; 2]) -> [f64; 2] {
        let arc = &self.geometry;
        let [x, y] = arc.center;
        let dx = world[0] - x;
        let dy = world[1] - y;
        let theta = if dx.hypot(dy) > 1e-9 {
            dy.atan2(dx)
        } else {
            (self.through[1] - y).atan2(self.through[0] - x)
        };
        let angle = if arc.contains_angle(theta) {
            theta
        } else {
            let start = arc.start_angle;
            let end = start + arc.sweep;
            let fraction = if (start - theta).cos() >= (end - theta).cos() {
                0.08
            } else {
                0.92
            };
            start + arc.sweep * fraction
        };
        [x + arc.radius * angle.cos(), y + arc.radius * angle.sin()]
    }
}

enum Witness {
    Span {
        anchors: [Pos2; 2],
        tips: [Pos2; 2],
        diameter: bool,
    },
    Angle(AngleArc),
    Radius {
        center: Pos2,
        touch: Pos2,
    },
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
            Witness::Radius { center, touch } => {
                let radial = (*touch - *center).normalized();
                painter.line_segment(
                    [*center, *touch],
                    Stroke::new(1.0, color.gamma_multiply(0.57)),
                );
                for axis in [vec2(1.0, 0.0), vec2(0.0, 1.0)] {
                    painter.line_segment([*center - 3.5 * axis, *center + 3.5 * axis], stroke);
                }
                if !self.label.contains(*touch) {
                    painter.line_segment([*touch, at], stroke);
                }
                let sign = if (at - *touch).dot(radial) >= 0.0 {
                    1.0
                } else {
                    -1.0
                };
                arrow(painter, *touch, *touch + 12.0 * sign * radial, color);
                return;
            }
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
            && model.sketch.straight_slot().is_none()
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
        if let Target::ArcRadius(id) = target {
            let arc = &self.model().unwrap().arcs[&id];
            let center = self.to_screen(rect, arc.geometry.center);
            let through = self.to_screen(rect, arc.through);
            // Prefer a flank instead of the bisector so the R leader does
            // not cover a separate dimension to the through point.
            let tip = [0.35, 0.65]
                .map(|f| self.to_screen(rect, arc.point_on_sweep(f)))
                .into_iter()
                .max_by(|a, b| a.x.total_cmp(&b.x).then_with(|| b.y.total_cmp(&a.y)))
                .unwrap();
            return Placement::Offset(tip + (tip - center).normalized() * 55.0 - through);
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
            Target::Angle(_) | Target::ArcRadius(_) => unreachable!("use the radial placement"),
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
        if let Target::ArcRadius(id) = target {
            let through = self.to_screen(rect, self.model().unwrap().arcs[&id].through);
            let offset = pos - through;
            return if offset.length() < 14.0 {
                self.default_offset(rect, target)
            } else {
                Placement::Offset(offset)
            };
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
            Target::Angle(_) | Target::ArcRadius(_) => unreachable!("use the radial placement"),
        }
        Placement::Offset(offset)
    }

    fn layout_dimension(
        &self,
        rect: Rect,
        target: Target,
        value: f64,
        placement: Placement,
        reference: bool,
    ) -> Callout {
        let text = measured(target, value);
        let text = if reference { format!("({text})") } else { text };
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
            unreachable!("offset required for the callout")
        };
        if let Target::ArcRadius(id) = target {
            let arc = &self.model().unwrap().arcs[&id];
            let through = self.to_screen(rect, arc.through);
            let center = self.to_screen(rect, arc.geometry.center);
            let mut at = through + offset;
            if rect.contains(through) || rect.contains(center) {
                at = fit_label(rect, at, size);
            }
            let touch = self.to_screen(rect, arc.radius_touch(self.to_world(rect, at)));
            return Callout {
                witness: Witness::Radius { center, touch },
                label: Rect::from_center_size(at, size),
                text,
            };
        }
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
            Target::Angle(_) | Target::ArcRadius(_) => unreachable!("use the radial placement"),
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

    fn arranged_labels(&self, rect: Rect) -> Vec<(Driver, Placement, Callout, bool)> {
        let mut arranged: Vec<(Driver, Placement, Callout, bool)> = Vec::new();
        if let Some(model) = self.visible_model() {
            for (driver, reference) in model
                .drivers()
                .map(|d| (d, false))
                .chain(model.reference_labels().map(|d| (d, true)))
            {
                let mut offset = model
                    .placed_label_offset(driver, self.px_per_mm)
                    .unwrap_or_else(|| self.default_offset(rect, driver.target));
                let mut label =
                    self.layout_dimension(rect, driver.target, driver.value, offset, reference);
                // Prefer the outside of the profile; on reopen or a small screen
                // separate colliding labels instead of drawing values on top.
                let original = offset;
                for step in 1..=10 {
                    if !arranged
                        .iter()
                        .any(|(_, _, other, _)| other.label.expand(2.0).intersects(label.label))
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
                    label =
                        self.layout_dimension(rect, driver.target, driver.value, offset, reference);
                }
                arranged.push((driver, offset, label, reference));
            }
        }
        arranged
    }

    pub(super) fn label_at(&self, rect: Rect, at: Pos2) -> Option<(Driver, Placement, bool)> {
        self.arranged_labels(rect).into_iter().rev().find_map(
            |(driver, offset, callout, reference)| {
                callout
                    .label
                    .expand(3.0)
                    .contains(at)
                    .then_some((driver, offset, reference))
            },
        )
    }

    pub(super) fn field_position(&self, rect: Rect, field: &EditField) -> Pos2 {
        let mm = self.model().unwrap().measure(field.target);
        let label = self.layout_dimension(rect, field.target, mm, field.placement, false);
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
        // The legacy horizontal tool still uses its original indicators.
        // For an oriented slot, status already excludes every moving curve.
        let legacy_slot = model
            .sketch
            .straight_slot()
            .map(|(_, slot)| slot)
            .filter(|slot| slot.orientation.is_none());
        for &id in &model.state.locked_curves {
            if legacy_slot.is_some_and(|owner| owner.owns_curve(id)) {
                continue;
            }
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
            } else if let Some(arc) = model.arcs.get(&id).map(|a| &a.geometry)
                && arc.radius * arc.sweep.abs() * f64::from(self.px_per_mm) > 44.
            {
                // Put the badge next to the actual sweep, not the invisible
                // complementary circle or the radius callout at its midpoint.
                let theta = arc.start_angle + arc.sweep * 0.34;
                let (sin, cos) = theta.sin_cos();
                let [x, y] = arc.center;
                let edge = self.to_screen(rect, [x + arc.radius * cos, y + arc.radius * sin]);
                let center = self.to_screen(rect, [x, y]);
                lock(
                    painter,
                    edge + (edge - center).normalized() * 12.,
                    c.success,
                );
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
            Curve::Arc {
                start,
                through,
                end,
                ..
            } => {
                if let Ok(points) = arc_polyline(
                    model.points[&start],
                    model.points[&through],
                    model.points[&end],
                    ARC_DISPLAY_SEGMENTS,
                ) {
                    painter.add(egui::Shape::line(
                        points
                            .into_iter()
                            .map(|p| self.to_screen(rect, p))
                            .collect(),
                        Stroke::new(3.0, c.primary),
                    ));
                }
            }
        };
        // Matched ticks belong to the geometry, not to a numeric dimension.
        // Hovering the selected link in the panel reveals its exact pair.
        for &relation in model.relations() {
            if let Relation::EqualLength { id, first, second } = relation {
                let picked = matches!(self.dimensions.phase,
                    Phase::Place(Reference::Curve(line) | Reference::Projection(line) | Reference::Length(line))
                    if line == first || line == second);
                for line in [first, second] {
                    if self.dimensions.hovered == Some(id)
                        || (picked && self.dimensions.hovered.is_none())
                    {
                        curve_marker(line);
                    }
                    if let Curve::Line { start, end, .. } = model.curves[&line] {
                        let [a, b] = [start, end].map(|p| self.to_screen(rect, model.points[&p]));
                        if a.distance(b) > 44. {
                            let axis = (b - a).normalized();
                            let normal = axis.rot90() * 4.5;
                            for d in [-2., 2.] {
                                let pos = a.lerp(b, 0.35) + axis * d;
                                painter.line_segment(
                                    [pos - normal, pos + normal],
                                    Stroke::new(1.6, c.accent),
                                );
                            }
                        }
                    }
                }
            }
            if let Relation::LineArcTangent {
                id,
                line,
                arc,
                vertex,
                ..
            } = relation
                && let Curve::Line { start, end, .. } = model.curves[&line]
            {
                if self.dimensions.hovered == Some(id) {
                    curve_marker(line);
                    curve_marker(arc);
                }
                let tip = if start == vertex { end } else { start };
                let [a, b] = [vertex, tip].map(|p| self.to_screen(rect, model.points[&p]));
                if a.distance(b) > 33. {
                    let along = (b - a).normalized();
                    let edge = a + along * 17.;
                    let stroke = Stroke::new(1.6, c.accent);
                    painter.circle_stroke(edge + along.rot90() * 5., 4., stroke);
                    painter.line_segment([edge - along * 6., edge + along * 6.], stroke);
                }
            }
        }
        let mut angle_hint = None;
        if self.editor.tool == SketchTool::Dimension {
            match self.dimensions.phase {
                Phase::FirstPoint(a) => point_marker(a),
                Phase::Place(Reference::Pair(a, b, _)) => {
                    point_marker(a);
                    point_marker(b);
                }
                Phase::EqualSecond(id)
                | Phase::TangentSecond(id)
                | Phase::AngleSecond(id)
                | Phase::Place(
                    Reference::Curve(id)
                    | Reference::Projection(id)
                    | Reference::Length(id)
                    | Reference::MeasuredLength(id),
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
                if let Phase::EqualSecond(first) = self.dimensions.phase
                    && let Some(second) = model.equal_candidate(first, world, unit)
                {
                    curve_marker(second);
                    painter
                        .ctx()
                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if let Phase::TangentSecond(line) = self.dimensions.phase
                    && let Some((arc, vertex)) = model.tangent_candidate(line, world, unit)
                {
                    curve_marker(arc);
                    point_marker(vertex);
                    painter
                        .ctx()
                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                }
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
        for (driver, _, callout, _) in &labels {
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
                false,
            )
            .draw_lines(painter, c, true);
        }
        for (driver, _, callout, _) in &labels {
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
                matches!(reference, Reference::MeasuredLength(_)),
            );
            callout.draw_lines(painter, c, true);
            callout.draw_text(painter, c, true);
        }
    }
}

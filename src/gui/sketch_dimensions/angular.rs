//! Screen-space angular callouts. The mouse sets the radius, never the
//! sign or sector. World-local rays are used to avoid guessing sign from
//! rounded screen vertices.

use super::*;
use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2, vec2};

pub(super) const MIN_ARC_RADIUS: f32 = 34.0;

pub(super) struct AngleArc {
    center: Pos2,
    headings: [f32; 2],
    sweep: f32,
    ray_tips: [Pos2; 2],
    radius: f32,
}

fn direction(heading: f32) -> Vec2 {
    vec2(heading.cos(), heading.sin())
}

impl AngleArc {
    fn at(&self, part: f32) -> Pos2 {
        self.center + self.radius * direction(self.headings[0] + part * self.sweep)
    }

    pub(super) fn label_anchor(&self) -> Pos2 {
        self.at(0.5)
    }

    pub(super) fn draw(&self, painter: &Painter, stroke: Stroke, color: Color32, label: Rect) {
        let arc_length = self.radius * self.sweep.abs();
        let n = (arc_length / 6.0).ceil().clamp(8.0, 96.0) as usize;
        painter.add(egui::Shape::line(
            (0..=n).map(|i| self.at(i as f32 / n as f32)).collect(),
            stroke,
        ));
        // A short tick if the rays are already visible, or a real radial
        // extension if the chosen arc lies past the end of a short ray.
        for i in 0..2 {
            let unit = direction(self.headings[i]);
            let tip = self.at(i as f32);
            let start = (self.radius - 7.0).min(self.ray_tips[i].distance(self.center) + 4.0);
            painter.line_segment([self.center + start * unit, tip + 7.0 * unit], stroke);
            let inward = unit.rot90() * self.sweep.signum() * if i == 0 { 1.0 } else { -1.0 };
            let toward = if arc_length >= 18.0 {
                tip + 12.0 * inward
            } else {
                let outside = tip - 13.0 * inward;
                painter.line_segment([tip, outside], stroke);
                outside
            };
            super::canvas::arrow(painter, tip, toward, color);
        }
        if !label.expand(1.0).contains(self.label_anchor()) {
            painter.line_segment([self.label_anchor(), label.center()], stroke);
        }
    }
}

impl SketchSession {
    pub(super) fn corner_screen(&self, rect: Rect, corner: StraightCorner) -> [Pos2; 3] {
        let model = self.model().expect("an angle requires a prepared profile");
        corner
            .points()
            .map(|id| self.to_screen(rect, model.points[&id]))
    }

    pub(super) fn angle_arc(&self, rect: Rect, corner: StraightCorner, radius: f32) -> AngleArc {
        let model = self.model().expect("an angle requires a prepared profile");
        let [a, o, b] = corner.points().map(|id| model.points[&id]);
        // Sketch Y grows upward, screen Y downward.
        let [u, v] = [a, b].map(|p| [p[0] - o[0], o[1] - p[1]]);
        let heading = u[1].atan2(u[0]);
        let sweep = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]);
        let [a, center, b] = self.corner_screen(rect, corner);
        AngleArc {
            center,
            headings: [heading as f32, (heading + sweep) as f32],
            sweep: sweep as f32,
            ray_tips: [a, b],
            radius: radius.clamp(MIN_ARC_RADIUS, rect.size().length().max(MIN_ARC_RADIUS)),
        }
    }
}

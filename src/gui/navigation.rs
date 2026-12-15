//! Жесты только над 3D-вьюпортом. Отмена возвращает камеру, а не модель.

use super::*;
use glam::Vec3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Motion {
    Orbit,
    Pan,
    Touch,
}

#[derive(Clone, Copy)]
pub(super) struct ViewDrag {
    before: Camera,
    mode: Motion,
    cancelled: bool,
}

impl ViewDrag {
    fn new(camera: Camera, mode: Motion) -> Self {
        Self {
            before: camera,
            mode,
            cancelled: false,
        }
    }

    fn cancel(&mut self, camera: &mut Camera) {
        *camera = self.before;
        self.cancelled = true;
    }

    fn apply(&self, camera: &mut Camera, delta: egui::Vec2, height: f32, zoom: f32) {
        if self.cancelled {
            return;
        }
        match self.mode {
            Motion::Orbit if delta != egui::Vec2::ZERO => {
                camera.orbit(-delta.x * ORBIT_SPEED, delta.y * ORBIT_SPEED);
            }
            Motion::Pan | Motion::Touch if delta != egui::Vec2::ZERO => {
                pan_camera(camera, delta, height);
            }
            _ => {}
        }
        if zoom.is_finite() && zoom > 0. && zoom != 1. {
            camera.zoom(zoom.clamp(0.5, 2.).recip());
        }
    }
}

fn pan_camera(camera: &mut Camera, delta: egui::Vec2, height: f32) {
    if !delta.is_finite() || !height.is_finite() || height < 1. {
        return;
    }
    let eye = Vec3::from_array(camera.eye);
    let target = Vec3::from_array(camera.target);
    let Some(forward) = (target - eye).try_normalize() else {
        return;
    };
    let Some(right) = forward.cross(Vec3::from_array(camera.up)).try_normalize() else {
        return;
    };
    let up = right.cross(forward);
    let units_per_point = 2. * eye.distance(target) * (camera.fov_y / 2.).tan() / height;
    let offset = (-right * delta.x + up * delta.y) * units_per_point;
    if offset.is_finite() {
        camera.eye = (eye + offset).to_array();
        camera.target = (target + offset).to_array();
    }
}

impl QcApp {
    pub(super) fn viewport_navigation(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        response: &egui::Response,
    ) {
        // Не перехватываем Escape и прокрутку у диалога, палитры или панели.
        if self.dialog != Dialog::None || self.palette_open {
            self.viewport_drag = None;
            return;
        }
        let before = self.camera;
        let (touch, shift, pointer_down, scroll, pinch) = ui.input(|input| {
            (
                input.multi_touch(),
                input.modifiers.shift,
                input.pointer.any_down(),
                input.smooth_scroll_delta(),
                input.zoom_delta(),
            )
        });
        let primary = egui::PointerButton::Primary;
        let middle = egui::PointerButton::Middle;
        let touch_here = touch.filter(|t| rect.contains(t.start_pos));

        // egui может снять захват при Escape до того, как Response вернёт
        // dragged=false. Сначала обрабатываем отмену своего активного жеста.
        if let Some(active) = &mut self.viewport_drag
            && ui.input_mut(|input| {
                let pressed = input.raw.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Escape,
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                });
                if pressed {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                }
                pressed
            })
        {
            active.cancel(&mut self.camera);
            self.dirty |= self.camera != before;
            return;
        }

        if self.viewport_drag.is_some_and(|active| {
            if active.cancelled || active.mode == Motion::Touch {
                // На выходе с жеста двумя пальцами не начинаем внезапно орбиту,
                // когда один из пальцев уже поднят, а другой всё ещё на холсте.
                touch_here.is_none() && !pointer_down
            } else {
                !response.dragged_by(primary) && !response.dragged_by(middle)
            }
        }) {
            self.viewport_drag = None;
        }
        if touch_here.is_some() {
            match &mut self.viewport_drag {
                Some(active) => active.mode = Motion::Touch,
                None => self.viewport_drag = Some(ViewDrag::new(self.camera, Motion::Touch)),
            }
        } else if self.viewport_drag.is_none() && touch.is_none() && response.drag_started() {
            let mode = if response.dragged_by(middle) || (shift && response.dragged_by(primary)) {
                Some(Motion::Pan)
            } else if response.dragged_by(primary) {
                Some(Motion::Orbit)
            } else {
                None
            };
            self.viewport_drag = mode.map(|mode| ViewDrag::new(self.camera, mode));
        }

        if let Some(active) = &mut self.viewport_drag {
            if active.mode == Motion::Touch {
                if let Some(touch) = touch_here {
                    active.apply(
                        &mut self.camera,
                        touch.translation_delta,
                        rect.height(),
                        touch.zoom_delta,
                    );
                }
            } else {
                active.apply(&mut self.camera, response.drag_delta(), rect.height(), 1.);
            }
        } else if response.hovered() && touch.is_none() {
            if pinch != 1. && pinch.is_finite() && pinch > 0. {
                self.camera.zoom(pinch.clamp(0.5, 2.).recip());
            } else if scroll.y != 0. {
                self.camera.zoom((-scroll.y * ZOOM_SPEED).exp());
            }
        }
        self.dirty |= self.camera != before;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_events_are_local_and_escape_cancels_drag() {
        let ctx = egui::Context::default();
        let mut app = QcApp::new(None);
        app.new_part().unwrap();
        let baseline = app.camera;
        let render = |app: &mut QcApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1024., 700.),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.draw(ui));
            out.textures_delta.clear();
        };
        let start = egui::pos2(675., 260.);
        let moved = egui::pos2(735., 305.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        render(&mut app, vec![]);
        render(
            &mut app,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        render(&mut app, vec![egui::Event::PointerMoved(moved)]);
        assert_ne!(app.camera.eye, baseline.eye);
        render(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.camera, baseline);
        let release_pos = egui::pos2(760., 330.);
        render(&mut app, vec![egui::Event::PointerMoved(release_pos)]);
        assert_eq!(app.camera, baseline);
        render(&mut app, vec![button(release_pos, false)]);

        // Масштаб из наведения на боковую панель не трогает камеру.
        render(
            &mut app,
            vec![
                egui::Event::PointerMoved(egui::pos2(66., 230.)),
                egui::Event::Zoom(1.25),
            ],
        );
        assert_eq!(app.camera, baseline);
        render(
            &mut app,
            vec![egui::Event::PointerMoved(moved), egui::Event::Zoom(1.25)],
        );
        assert_ne!(app.camera.eye, baseline.eye);
        assert_eq!(app.camera.target, baseline.target);
    }

    #[test]
    fn pan_preserves_camera_orientation_and_escape_restores_the_original() {
        let baseline = Camera::new();
        let mut camera = baseline;
        let mut drag = ViewDrag::new(baseline, Motion::Pan);
        drag.apply(&mut camera, egui::vec2(36., -20.), 480., 1.);
        assert_ne!(camera.target, baseline.target);
        let direction = |c: Camera| Vec3::from_array(c.eye) - Vec3::from_array(c.target);
        assert!(direction(camera).distance(direction(baseline)) < 1e-5);
        drag.cancel(&mut camera);
        assert_eq!(camera, baseline);
        drag.apply(&mut camera, egui::vec2(40., 10.), 480., 1.);
        assert_eq!(
            camera, baseline,
            "отменённый жест не возобновляется до отпускания"
        );
    }

    #[test]
    fn orbit_keeps_target_and_pinch_zoom_changes_only_distance() {
        let baseline = Camera::new();
        let mut camera = baseline;
        let orbit = ViewDrag::new(camera, Motion::Orbit);
        orbit.apply(&mut camera, egui::vec2(30., 10.), 480., 1.);
        assert_eq!(camera.target, baseline.target);
        assert_ne!(camera.eye, baseline.eye);
        let dist = |c: Camera| Vec3::from_array(c.eye).distance(Vec3::from_array(c.target));
        let before = dist(camera);
        ViewDrag::new(camera, Motion::Touch).apply(&mut camera, egui::Vec2::ZERO, 480., 1.25);
        assert!((dist(camera) - before / 1.25).abs() < 1e-5);
        assert_eq!(camera.target, baseline.target);
    }
}

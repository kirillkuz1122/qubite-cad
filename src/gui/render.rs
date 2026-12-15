//! Рендер 3D-вьюпорта: отрисовка кадра, целевой размер таргета
//! и допуск тесселяции.

use super::{frame_pacer::FrameDecision, *};

impl QcApp {
    pub(crate) fn viewport_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        if self.part.is_none() && self.plate_mesh.is_none() {
            return self.start_screen(ui);
        }

        if self.plate_mesh.is_some() {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "Плита: {} дет. на столе {:.0}×{:.0} мм",
                    self.plate_len(),
                    self.plate_bed.0,
                    self.plate_bed.1
                ));
            });
        } else {
            ui.horizontal(|ui| self.section_controls(ui));
        }
        let mut action = PanelAction::None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Вписать (F)").clicked() {
                action = PanelAction::ResetCamera;
            }
            ui.weak("ЛКМ — орбита · СКМ / Shift+ЛКМ — пан · колесо / щипок — зум");
        });
        ui.separator();

        let available = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return PanelAction::None;
        }

        let response = response.on_hover_cursor(egui::CursorIcon::Grab);
        if response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        self.viewport_navigation(ui, rect, &response);

        self.render_if_needed(ui.ctx(), rect);

        match &self.texture {
            Some(texture) => {
                ui.painter()
                    .image(texture.id(), rect, FULL_UV, egui::Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    egui::Color32::from_rgb(16, 20, 28),
                );
                let message = if self.mesh.is_some() || self.plate_mesh.is_some() {
                    "Рендер вьюпорта недоступен: нет wgpu-адаптера (Vulkan/GL)"
                } else {
                    "Загрузите деталь, чтобы увидеть 3D-вьюпорт"
                };
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    message,
                    egui::FontId::proportional(15.0),
                    egui::Color32::from_gray(150),
                );
            }
        }
        action
    }
}

impl QcApp {
    /// Считает кадр, если он помечен грязным, и заливает его в единственную
    /// текстуру. Троттлит рендер по времени, чтобы software-растеризация не
    /// блокировала UI на каждом кадре egui.
    fn render_if_needed(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if self.mesh.is_none() && self.plate_mesh.is_none() {
            self.dirty = false;
        }
        match self.frame_pacer.decision(self.dirty, Instant::now()) {
            FrameDecision::Idle => return,
            FrameDecision::Wait(delay) => {
                ctx.request_repaint_after(delay);
                return;
            }
            FrameDecision::Render => {}
        }

        let size = target_size(rect, ctx.pixels_per_point());
        if self.renderer.is_none() || self.view_size != size {
            let attempted = Instant::now();
            match OffscreenRenderer::new(size.0, size.1) {
                Ok(renderer) => {
                    self.renderer = Some(renderer);
                    self.view_size = size;
                }
                Err(err) => {
                    self.frame_pacer.record(attempted, Instant::now());
                    self.status = Status::Error(format!("вьюпорт не смог создать рендерер: {err}"));
                    self.dirty = false;
                    return;
                }
            }
        }

        let mesh = if let Some(plate_mesh) = self.plate_mesh.as_ref() {
            Some(plate_mesh)
        } else if self.section_enabled {
            self.section_mesh
                .as_ref()
                .filter(|mesh| !mesh.is_empty())
                .or(self.mesh.as_ref())
        } else {
            self.mesh.as_ref()
        };
        let Some(mesh) = mesh else {
            self.dirty = false;
            return;
        };
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };

        let started = Instant::now();
        match renderer.render(mesh, &self.camera) {
            Ok(pixels) => {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [size.0 as usize, size.1 as usize],
                    &pixels,
                );
                match self.texture.as_mut() {
                    Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                    None => {
                        self.texture = Some(ctx.load_texture(
                            "qc-viewport",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
                let finished = Instant::now();
                self.last_frame = Some(finished.saturating_duration_since(started));
                self.frame_pacer.record(started, finished);
                self.dirty = false;
            }
            Err(err) => {
                self.frame_pacer.record(started, Instant::now());
                self.status = Status::Error(format!("рендер кадра: {err}"));
                self.dirty = false;
            }
        }
    }
}

/// Допуск тесселяции, зависящий от размера детали: 0.2% диагонали габарита,
/// но не меньше [`DEFAULT_TESSELLATION`] и не больше 2 мм. Иначе 0.05 мм на
/// крупном корпусе даёт миллионы треугольников и software-рендер умирает.
pub(crate) fn tessellation_for(bbox: ([f32; 3], [f32; 3])) -> f64 {
    let (min, max) = bbox;
    let dx = (max[0] - min[0]) as f64;
    let dy = (max[1] - min[1]) as f64;
    let dz = (max[2] - min[2]) as f64;
    let diagonal = (dx * dx + dy * dy + dz * dz).sqrt();
    (diagonal * 0.002).clamp(DEFAULT_TESSELLATION, 2.0)
}

/// Целевой размер offscreen-таргета по свободному прямоугольнику вьюпорта:
/// сохраняет пропорции, квантует стороны до [`SIZE_STEP`], зажимает в
/// [`MIN_SIDE`]..[`MAX_SIDE`].
pub(crate) fn target_size(rect: egui::Rect, pixels_per_point: f32) -> (u32, u32) {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let aspect = (rect.width() / rect.height().max(1.0)).clamp(0.15, 6.0);
    let width_px = (rect.width() * ppp).clamp(MIN_SIDE as f32, MAX_SIDE as f32);
    let width = quantize(width_px);
    let height = quantize((width as f32 / aspect).clamp(MIN_SIDE as f32, MAX_SIDE as f32));
    (width, height)
}

/// Квантует сторону до шага [`SIZE_STEP`] в пределах [`MIN_SIDE`]..[`MAX_SIDE`].
pub(crate) fn quantize(value: f32) -> u32 {
    let value = if value.is_finite() {
        value.clamp(MIN_SIDE as f32, MAX_SIDE as f32)
    } else {
        MAX_SIDE as f32
    };
    let steps = (value / SIZE_STEP as f32).round().max(1.0) as u32;
    (steps * SIZE_STEP).clamp(MIN_SIDE, MAX_SIDE)
}

#[cfg(test)]
#[path = "pacing_probe.rs"]
mod pacing_probe;

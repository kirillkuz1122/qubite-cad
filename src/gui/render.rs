//! Рендер 3D-вьюпорта: отрисовка кадра, целевой размер таргета
//! и допуск тесселяции.

use super::{direct_viewport::Present, *};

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
        ui.separator();

        let available = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return PanelAction::None;
        }

        // Орбита: ЛКМ-перетаскивание. `drag_delta` — смещение за последний
        // кадр, поэтому приращение сразу уходит в Camera::orbit.
        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.drag_delta();
            if delta.x != 0.0 || delta.y != 0.0 {
                self.camera
                    .orbit(-delta.x * ORBIT_SPEED, delta.y * ORBIT_SPEED);
                self.dirty = true;
            }
        }

        // Зум: колесо, только когда курсор над вьюпортом.
        if response.hovered() {
            let scroll = ui.input(|state| state.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom((-scroll * ZOOM_SPEED).exp());
                self.dirty = true;
            }
        }

        self.render_if_needed(ui.ctx(), rect);

        let id = self
            .direct_viewport
            .as_ref()
            .and_then(direct_viewport::DirectViewport::id)
            .or_else(|| self.texture.as_ref().map(egui::TextureHandle::id));
        match id {
            Some(id) => {
                ui.painter().image(id, rect, FULL_UV, egui::Color32::WHITE);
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
        let hint = if self.plate_mesh.is_some() {
            "Плита: ЛКМ — орбита · колесо — зум · F — вписать"
        } else {
            "ЛКМ — орбита · колесо — зум · F — вписать деталь"
        };
        ui.painter().text(
            rect.left_bottom() + egui::vec2(10.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            hint,
            egui::FontId::proportional(12.0),
            egui::Color32::from_gray(150),
        );
        PanelAction::None
    }
}

impl QcApp {
    /// Считает кадр, если он помечен грязным, и заливает его в единственную
    /// текстуру. Троттлит рендер по времени, чтобы software-растеризация не
    /// блокировала UI на каждом кадре egui.
    fn render_if_needed(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if self.mesh.is_none() && self.plate_mesh.is_none() {
            self.dirty = false;
            return;
        }
        let size = target_size(rect, ctx.pixels_per_point());
        let resized = self.view_size != (0, 0) && self.view_size != size;
        if !self.dirty && !resized {
            return;
        }
        self.dirty = true;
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
        if let Some(viewport) = &mut self.direct_viewport {
            match viewport.present(mesh, &self.camera, size) {
                Ok(Present::Submitted(cpu)) => {
                    self.last_frame = Some(cpu);
                    self.view_size = size;
                    self.dirty = false;
                    return;
                }
                Ok(Present::Wait(delay)) => {
                    ctx.request_repaint_after(delay);
                    return;
                }
                Err(error) => {
                    eprintln!("Qubite CAD: прямой вывод вьюпорта недоступен: {error}");
                    self.direct_viewport = None;
                    self.view_size = (0, 0);
                }
            }
        }
        // Headless/unsupported adapter: retain the legacy CPU readback path.
        if let Some(last) = self.last_render_at {
            let elapsed = last.elapsed();
            if elapsed < MIN_RENDER_INTERVAL {
                ctx.request_repaint_after(MIN_RENDER_INTERVAL - elapsed);
                return;
            }
        }

        if self.renderer.is_none() || self.view_size != size {
            match OffscreenRenderer::new(size.0, size.1) {
                Ok(renderer) => {
                    self.renderer = Some(renderer);
                    self.view_size = size;
                }
                Err(err) => {
                    self.status = Status::Error(format!("вьюпорт не смог создать рендерер: {err}"));
                    self.dirty = false;
                    return;
                }
            }
        }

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
                self.last_frame = Some(started.elapsed());
                self.last_render_at = Some(Instant::now());
                self.dirty = false;
            }
            Err(err) => {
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

//! Рендер 3D-вьюпорта: отрисовка кадра, целевой размер таргета
//! и допуск тесселяции.

use super::{direct_viewport::Present, *};

use glam::Vec3;
use studio_icons::Icon;
use workbench::{StudioColors, icon_only};

impl QcApp {
    pub(crate) fn viewport_panel(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let preview = self
            .operation
            .as_ref()
            .and_then(OperationDraft::preview_mesh)
            .is_some();
        let show_plate = self.studio.tab == StudioTab::Print && self.plate_mesh.is_some();
        if self.part.is_none()
            && self.assembly.is_none()
            && !show_plate
            && !preview
            && self.operation.is_none()
        {
            self.frame_camera = None;
            return self.studio_start_canvas(ui);
        }

        let colors = self.studio.colors();
        let (rect, response) =
            ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return PanelAction::None;
        }
        let interactive =
            self.dialog == Dialog::None && !self.palette_open && self.pending_unsaved.is_none();
        let (shift, alt) = ui.input(|input| (input.modifiers.shift, input.modifiers.alt));
        let drag = response.drag_delta();
        if interactive {
            if let Some(touch) = ui
                .input(|input| input.multi_touch())
                .filter(|touch| rect.contains(touch.start_pos))
            {
                if touch.translation_delta != egui::Vec2::ZERO {
                    pan_camera(&mut self.camera, touch.translation_delta, rect.height());
                    self.dirty = true;
                }
                if (touch.zoom_delta - 1.0).abs() > 0.0001 {
                    zoom_camera(
                        &mut self.camera,
                        rect,
                        touch.center_pos,
                        touch.zoom_delta.recip(),
                    );
                    self.dirty = true;
                }
            } else {
                if drag != egui::Vec2::ZERO {
                    if response.dragged_by(egui::PointerButton::Middle)
                        || ((shift || self.studio.pan_mode)
                            && response.dragged_by(egui::PointerButton::Primary))
                    {
                        pan_camera(&mut self.camera, drag, rect.height());
                        self.dirty = true;
                    } else if response.dragged_by(egui::PointerButton::Secondary)
                        || (alt && response.dragged_by(egui::PointerButton::Primary))
                    {
                        self.camera.up = [0.0, 0.0, 1.0];
                        self.camera
                            .orbit(-drag.x * ORBIT_SPEED, drag.y * ORBIT_SPEED);
                        self.studio.view = None;
                        self.dirty = true;
                    }
                }
                if let Some(cursor) = response.hover_pos() {
                    let (scroll, scale) =
                        ui.input(|input| (input.smooth_scroll_delta.y, input.zoom_delta()));
                    if (scale - 1.0).abs() > 0.0001 || scroll != 0.0 {
                        let factor = if (scale - 1.0).abs() > 0.0001 {
                            scale.recip()
                        } else {
                            (-scroll * ZOOM_SPEED).exp()
                        };
                        zoom_camera(&mut self.camera, rect, cursor, factor);
                        self.dirty = true;
                    }
                }
                if self.assembly.is_none()
                    && !preview
                    && self.operation.is_none()
                    && !show_plate
                    && !shift
                    && !alt
                    && !self.studio.pan_mode
                    && response.clicked_by(egui::PointerButton::Primary)
                    && let Some(point) = response.interact_pointer_pos()
                {
                    self.viewport_primary_click(
                        rect,
                        target_size(rect, ui.ctx().pixels_per_point()),
                        point,
                    );
                }
            }
        }

        self.render_if_needed(ui.ctx(), rect);
        let frame_id = self
            .direct_viewport
            .as_ref()
            .and_then(direct_viewport::DirectViewport::id)
            .or_else(|| self.texture.as_ref().map(egui::TextureHandle::id));
        if let Some(id) = frame_id.filter(|_| self.frame_camera.is_some()) {
            ui.painter().image(id, rect, FULL_UV, egui::Color32::WHITE);
        } else {
            ui.painter().rect_filled(rect, 0.0, colors.canvas);
            let message = if self.mesh.is_some() || preview || show_plate {
                "3D-вьюпорт: нет готового кадра"
            } else {
                "Тело ещё не построено"
            };
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                message,
                egui::FontId::proportional(14.0),
                colors.muted,
            );
        }

        let mut action = PanelAction::None;
        if !preview && self.operation.is_none() {
            response.context_menu(|ui| {
                if ui.button("Вписать (F)").clicked() {
                    action = PanelAction::ResetCamera;
                    ui.close();
                }
                if !show_plate && self.solid().is_some() && ui.button("Свойства тела").clicked()
                {
                    action = PanelAction::ShowMeasure;
                    ui.close();
                }
            });
        }
        let cam = self.frame_camera.unwrap_or(self.camera);
        let aspect = self.studio_frame_aspect(rect);
        let painter = ui.painter().with_clip_rect(rect);
        if self.studio.axes_visible {
            paint_axis_badge(&painter, rect, cam, colors);
        }
        if self.studio.body_selected && !show_plate && !preview {
            painter.rect_stroke(
                rect.shrink(1.0),
                0.0,
                egui::Stroke::new(1.0, colors.accent.gamma_multiply(0.7)),
                egui::StrokeKind::Inside,
            );
            if let Some(face) = self.fresh_sketch_face()
                && let [Some(a), Some(b), Some(c), Some(d)] = face
                    .world_corners()
                    .map(|world| screen_point(cam, rect, aspect, world))
            {
                painter.add(egui::Shape::convex_polygon(
                    vec![a, b, c, d],
                    colors.accent.gamma_multiply(0.13),
                    egui::Stroke::new(1.5, colors.accent),
                ));
                painter.circle_filled(a, 3., colors.accent);
            }
            if let Some(point) = self
                .studio
                .picked_point
                .and_then(|point| screen_point(cam, rect, aspect, point))
            {
                painter.circle_stroke(point, 5.0, egui::Stroke::new(1.5, colors.accent));
                painter.circle_filled(point, 2.0, colors.accent);
            }
        }

        if let Some((lo, hi)) = self
            .assembly
            .as_ref()
            .and_then(assembly::AssemblyWorkspace::selected_bounds)
            && self.frame_camera.is_some()
        {
            let corners: Vec<_> = (0..8)
                .map(|mask| {
                    let p =
                        std::array::from_fn(|i| if mask & (1 << i) == 0 { lo[i] } else { hi[i] });
                    screen_point(cam, rect, aspect, p)
                })
                .collect();
            for a in 0..8 {
                for j in [1, 2, 4] {
                    let b = a ^ j;
                    if a < b
                        && let (Some(a), Some(b)) = (corners[a], corners[b])
                    {
                        painter.line_segment([a, b], egui::Stroke::new(1.3, colors.accent));
                    }
                }
            }
        }

        let label = if self.operation.is_some() {
            if preview {
                "ПРЕДПРОСМОТР · НЕ СОХРАНЁН".to_string()
            } else {
                "ИЗМЕНЕНИЕ ПАРАМЕТРОВ".to_string()
            }
        } else if show_plate {
            format!("ПЛИТА  ·  {} ДЕТ.", self.plate_len())
        } else {
            "ПЕРСПЕКТИВА  ·  мм".to_string()
        };
        let badge = egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(12.0, 12.0),
            egui::vec2(210.0, 25.0),
        );
        painter.rect_filled(badge, 4.0, colors.panel);
        painter.text(
            badge.left_center() + egui::vec2(7.0, 0.0),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::monospace(11.0),
            if preview {
                colors.primary
            } else {
                colors.muted
            },
        );

        let dock = egui::Rect::from_center_size(
            rect.center_bottom() + egui::vec2(0.0, -23.0),
            egui::vec2(145.0, 31.0),
        );
        let view_dock = egui::Rect::from_min_size(
            rect.right_top() + egui::vec2(-102.0, 12.0),
            egui::vec2(90.0, 28.0),
        );
        if rect.width() > 330.0 {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("qc-view-selector")
                    .max_rect(view_dock),
                |ui| {
                    egui::ComboBox::from_id_salt("qc-standard-views")
                        .width(58.0)
                        .selected_text(self.studio.view.map_or("Свободный", |view| {
                            match view {
                                ViewPreset::Iso => "ISO",
                                ViewPreset::Front => "Спереди",
                                ViewPreset::Top => "Сверху",
                                ViewPreset::Right => "Справа",
                            }
                        }))
                        .show_ui(ui, |ui| {
                            for view in [
                                ViewPreset::Iso,
                                ViewPreset::Front,
                                ViewPreset::Top,
                                ViewPreset::Right,
                            ] {
                                if ui
                                    .selectable_label(self.studio.view == Some(view), view.label())
                                    .clicked()
                                {
                                    action = PanelAction::SetView(view);
                                }
                            }
                        });
                },
            );
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("qc-view-dock")
                .max_rect(dock),
            |ui| {
                egui::Frame::new()
                    .corner_radius(5.0)
                    .fill(colors.panel)
                    .inner_margin(3)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if icon_only(
                                ui,
                                Icon::Orbit,
                                "Изометрия (ПКМ или Alt+ЛКМ вращают)",
                                false,
                                colors,
                            )
                            .clicked()
                            {
                                action = PanelAction::SetView(ViewPreset::Iso);
                            }
                            if icon_only(
                                ui,
                                Icon::Hand,
                                "Панорама: ЛКМ в этом режиме (также СКМ или Shift+ЛКМ)",
                                self.studio.pan_mode,
                                colors,
                            )
                            .clicked()
                            {
                                self.studio.pan_mode = !self.studio.pan_mode;
                            }
                            if icon_only(ui, Icon::ZoomIn, "Приблизить", false, colors).clicked()
                            {
                                zoom_camera(&mut self.camera, rect, rect.center(), 0.8);
                                self.dirty = true;
                            }
                            if icon_only(ui, Icon::Maximize, "Вписать (F)", false, colors).clicked()
                            {
                                action = PanelAction::ResetCamera;
                            }
                        });
                    });
            },
        );
        action
    }

    fn studio_frame_aspect(&self, rect: egui::Rect) -> f32 {
        if self.view_size.0 > 0 && self.view_size.1 > 0 {
            self.view_size.0 as f32 / self.view_size.1 as f32
        } else {
            rect.width() / rect.height().max(1.0)
        }
    }

    fn viewport_primary_click(&mut self, rect: egui::Rect, size: (u32, u32), point: egui::Pos2) {
        let eligible = self.face_probe_enabled()
            && !self.dirty
            && self.view_size == size
            && self.frame_camera == Some(self.camera);
        if !eligible {
            self.invalidate_face_probe();
        }
        if self.face_probe_enabled()
            && self
                .face_probe
                .as_ref()
                .is_some_and(face_probe::FaceProbe::edge_mode)
        {
            let details = eligible
                .then(|| self.pick_studio_edge(rect, point))
                .flatten();
            if let Some(probe) = &mut self.face_probe {
                probe.select_edge(details);
            }
            self.select_studio_body(details.map(|edge| edge.point));
            return;
        }
        let hit = self.frame_camera.and_then(|camera| {
            let mesh = if self.section_enabled {
                self.section_mesh.as_ref()?
            } else {
                self.mesh.as_ref()?
            };
            let probe = self
                .face_probe
                .as_ref()
                .filter(|probe| eligible && probe.presented);
            mesh_hit(
                mesh,
                camera,
                rect,
                self.studio_frame_aspect(rect),
                point,
                probe.map(|probe| |triangle| probe.slot_at(triangle)),
            )
        });
        if let Some(probe) = &mut self.face_probe {
            probe.select(hit.as_ref().and_then(|h| h.face_slot));
        }
        if let Some(hit) = hit {
            self.select_studio_body(Some(hit.point));
            if self.face_probe.as_ref().is_some_and(|p| p.choosing_support) {
                if self.fresh_sketch_face().is_some() {
                    self.start_face_sketch();
                } else {
                    self.status = Status::Error(
                        "Неоднозначная или устаревшая грань. Щёлкните внутри видимой грани.".into(),
                    );
                }
            }
        } else {
            self.studio.body_selected = false;
            self.studio.picked_point = None;
        }
    }

    fn pick_studio_edge(
        &self,
        rect: egui::Rect,
        point: egui::Pos2,
    ) -> Option<edge_probe::EdgeDetails> {
        let probe = self.face_probe.as_ref().filter(|probe| probe.presented)?;
        let edges = probe.edges.as_ref()?;
        let camera = self.frame_camera?;
        let aspect = self.studio_frame_aspect(rect);
        let mesh = self.mesh.as_ref()?;
        edges.pick(
            probe.snapshot(),
            camera,
            rect,
            aspect,
            point,
            |screen, world, faces| {
                let slot_at = |triangle| {
                    probe
                        .slot_at(triangle)
                        .filter(|slot| *slot < u64::BITS && faces & (1u64 << *slot) != 0)
                        .map(|_| 0)
                };
                let Some(hit) = mesh_hit(mesh, camera, rect, aspect, screen, Some(slot_at)) else {
                    return false;
                };
                // Besides checking ray depth, require the nearest visible triangle(s)
                // to come from this edge's actual adjacent OCCT face(s).
                let scale = world
                    .abs()
                    .max_element()
                    .max(Vec3::from_array(camera.eye).abs().max_element())
                    .max(1.0);
                let eps = 32.0 * f32::EPSILON * scale;
                eps <= 0.01
                    && hit.face_slot == Some(0)
                    && Vec3::from_array(hit.point).distance(world) <= eps
            },
        )
    }

    fn mark_face_probe_presented(&mut self, probe_frame: bool) {
        if let Some(probe) = &mut self.face_probe {
            probe.presented = probe_frame;
        }
    }
}

fn pan_camera(camera: &mut Camera, delta: egui::Vec2, height: f32) {
    if !delta.is_finite() {
        return;
    }
    let from = Vec3::from_array(camera.eye);
    let at = Vec3::from_array(camera.target);
    let forward = (at - from).normalize_or_zero();
    let right = forward
        .cross(Vec3::from_array(camera.up))
        .normalize_or_zero();
    let up = right.cross(forward).normalize_or_zero();
    let scale = 2.0 * (camera.fov_y * 0.5).tan() * from.distance(at) / height.max(1.0);
    let movement = (-delta.x * right + delta.y * up) * scale;
    camera.eye = (from + movement).to_array();
    camera.target = (at + movement).to_array();
}

fn zoom_camera(camera: &mut Camera, rect: egui::Rect, cursor: egui::Pos2, factor: f32) {
    if !factor.is_finite() {
        return;
    }
    let factor = factor.clamp(0.4, 2.5);
    let old_dist = Vec3::from_array(camera.eye).distance(Vec3::from_array(camera.target));
    camera.zoom(factor);
    let dist = Vec3::from_array(camera.eye).distance(Vec3::from_array(camera.target));
    if dist > 0.0 && old_dist > 0.0 {
        pan_camera(
            camera,
            (rect.center() - cursor) * (old_dist / dist - 1.0),
            rect.height(),
        );
        camera.near = camera.near.min((dist * 0.02).max(0.0001));
        camera.far = camera.far.max(dist * 6.0);
    }
}

fn screen_point(
    camera: Camera,
    rect: egui::Rect,
    aspect: f32,
    point: [f32; 3],
) -> Option<egui::Pos2> {
    let v = camera
        .view_proj(aspect)
        .project_point3(Vec3::from_array(point));
    if v.is_finite() && (0.0..=1.0).contains(&v.z) && v.x.abs() <= 1.0 && v.y.abs() <= 1.0 {
        Some(egui::pos2(
            rect.center().x + v.x * rect.width() * 0.5,
            rect.center().y - v.y * rect.height() * 0.5,
        ))
    } else {
        None
    }
}

struct MeshHit {
    point: [f32; 3],
    face_slot: Option<u32>,
}

fn mesh_hit(
    mesh: &MeshData,
    camera: Camera,
    rect: egui::Rect,
    aspect: f32,
    point: egui::Pos2,
    face_slot: Option<impl Fn(usize) -> Option<u32>>,
) -> Option<MeshHit> {
    if mesh.is_empty() || !rect.contains(point) {
        return None;
    }
    let inverse = camera.view_proj(aspect).inverse();
    let ndc = Vec3::new(
        (point.x - rect.center().x) * 2.0 / rect.width(),
        (rect.center().y - point.y) * 2.0 / rect.height(),
        0.0,
    );
    let origin = inverse.project_point3(ndc);
    let view_ray = inverse.project_point3(ndc.with_z(1.0)) - origin;
    let far = view_ray.length();
    let direction = view_ray.normalize_or_zero();
    if !origin.is_finite() || direction == Vec3::ZERO || !direction.is_finite() {
        return None;
    }
    let intersections = || {
        mesh.indices
            .as_chunks::<3>()
            .0
            .iter()
            .enumerate()
            .filter_map(|(triangle, ids)| {
                let (Some(a), Some(b), Some(c)) = (
                    mesh.positions.get(ids[0] as usize),
                    mesh.positions.get(ids[1] as usize),
                    mesh.positions.get(ids[2] as usize),
                ) else {
                    return None;
                };
                let a = Vec3::from_array(*a);
                let u = Vec3::from_array(*b) - a;
                let v = Vec3::from_array(*c) - a;
                let h = direction.cross(v);
                let det = u.dot(h);
                if det.abs() <= 1e-8 * u.length() * v.length() {
                    return None;
                }
                let rel = origin - a;
                let s = rel.dot(h) / det;
                if !(0.0..=1.0).contains(&s) {
                    return None;
                }
                let k = rel.cross(u);
                let t = direction.dot(k) / det;
                if t < 0.0 || t + s > 1.0 {
                    return None;
                }
                let hit = v.dot(k) / det;
                (hit > 0.0 && hit <= far).then_some((triangle, hit))
            })
    };
    let (nearest, distance) = intersections().min_by(|a, b| a.1.total_cmp(&b.1))?;
    // Only a face request needs a second pass. Reduce co-depth candidates
    // directly to one face slot: O(n) time and O(1) scratch storage even
    // for coincident meshes. Unknown and different slots are ambiguous.
    let face_slot = face_slot.and_then(|slot_at| {
        let expected = slot_at(nearest)?;
        let tolerance = 8.0 * f32::EPSILON * distance.max(1.0);
        intersections()
            .all(|(triangle, hit)| {
                hit > distance + tolerance || slot_at(triangle) == Some(expected)
            })
            .then_some(expected)
    });
    Some(MeshHit {
        point: (origin + direction * distance).to_array(),
        face_slot,
    })
}

fn paint_axis_badge(painter: &egui::Painter, rect: egui::Rect, camera: Camera, c: StudioColors) {
    let base = rect.left_bottom() + egui::vec2(40.0, -38.0);
    let forward =
        (Vec3::from_array(camera.target) - Vec3::from_array(camera.eye)).normalize_or_zero();
    let right = forward
        .cross(Vec3::from_array(camera.up))
        .normalize_or_zero();
    let up = right.cross(forward).normalize_or_zero();
    for (name, axis, color) in [
        ("X", Vec3::X, c.error),
        ("Y", Vec3::Y, c.success),
        ("Z", Vec3::Z, c.accent),
    ] {
        let d = egui::vec2(right.dot(axis), -up.dot(axis));
        if d.length_sq() < 0.035 {
            continue;
        }
        let end = base + d * 20.0;
        painter.line_segment([base, end], egui::Stroke::new(1.2, color));
        painter.text(
            end + d.normalized() * 8.0,
            egui::Align2::CENTER_CENTER,
            name,
            egui::FontId::monospace(11.0),
            color,
        );
    }
}

impl QcApp {
    /// Submit the workbench's active mesh to the direct renderer. Keep the
    /// last presented camera/size for ray picking while the GPU is busy.
    fn render_if_needed(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        let probe_frame = self.face_probe_enabled() && self.face_probe.is_some();
        let size = target_size(rect, ctx.pixels_per_point());
        let probe_ready = self.face_probe.as_ref().is_some_and(|p| p.presented);
        if self.dirty
            || self.view_size != size
            || self.frame_camera != Some(self.camera)
            || !probe_frame
        {
            self.invalidate_face_probe();
        }
        let mesh = if let Some(preview) = self
            .operation
            .as_ref()
            .and_then(OperationDraft::preview_mesh)
        {
            Some(preview)
        } else if self.studio.tab == StudioTab::Print && self.plate_mesh.is_some() {
            self.plate_mesh.as_ref()
        } else if self.section_enabled {
            // An empty section intentionally hides the old frame instead of
            // falling back to an unclipped model.
            self.section_mesh.as_ref()
        } else {
            self.mesh.as_ref()
        };
        let Some(mesh) = mesh.filter(|mesh| !mesh.is_empty()) else {
            self.frame_camera = None;
            self.dirty = false;
            return;
        };

        if !self.dirty
            && self.view_size == size
            && self.frame_camera == Some(self.camera)
            && (!probe_frame || probe_ready)
        {
            return;
        }
        if let Some(probe) = &mut self.face_probe {
            probe.invalidate();
        }
        self.dirty = true;
        if let Some(viewport) = &mut self.direct_viewport {
            match viewport.present(mesh, &self.camera, size) {
                Ok(Present::Submitted(cpu)) => {
                    self.last_frame = Some(cpu);
                    self.frame_camera = Some(self.camera);
                    self.view_size = size;
                    self.dirty = false;
                    self.mark_face_probe_presented(probe_frame);
                    return;
                }
                Ok(Present::Wait(delay)) => {
                    ctx.request_repaint_after(delay);
                    return;
                }
                Err(error) => {
                    eprintln!("Qubite CAD: прямой вывод вьюпорта недоступен: {error}");
                    self.direct_viewport = None;
                    self.frame_camera = None;
                    self.view_size = (0, 0);
                }
            }
        }

        // Headless and unsupported native adapter: preserve readback fallback.
        if let Some(last) = self.last_render_at {
            let elapsed = last.elapsed();
            if elapsed < MIN_RENDER_INTERVAL {
                ctx.request_repaint_after(MIN_RENDER_INTERVAL - elapsed);
                return;
            }
        }
        if self
            .renderer
            .as_ref()
            .is_none_or(|renderer| renderer.size() != size)
        {
            match OffscreenRenderer::new(size.0, size.1) {
                Ok(renderer) => self.renderer = Some(renderer),
                Err(err) => {
                    self.status = Status::Error(format!("вьюпорт не смог создать рендерер: {err}"));
                    self.frame_camera = None;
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
                self.frame_camera = Some(self.camera);
                self.view_size = size;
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
                self.mark_face_probe_presented(probe_frame);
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

#[cfg(test)]
mod face_probe_tests {
    use super::*;
    use std::f64::consts::PI;

    fn model() -> QcApp {
        let mut app = QcApp::new(None);
        app.load_part_str(
            r#"{
              "schema_version":2,"name":"Blind bore","units":"mm",
              "parameters":{"width":10},
              "features":[
                {"id":1,"type":"box","size":["width",8,10]},
                {"id":2,"type":"hole","radius":1.5,"depth":3,"at":[0,0,6]}
              ]
            }"#,
        )
        .unwrap();
        app.camera.eye = [3.0, 0.3, 35.0];
        app.camera.target = [3.0, 0.3, 0.0];
        app.camera.up = [0.0, 1.0, 0.0];
        assert!(app.face_probe_enabled());
        app
    }

    fn assert_top_face(app: &QcApp) {
        let face = app.fresh_face_details().expect("visible exact top face");
        assert_eq!(face.kind, "Плоскость");
        // The hidden underside measures 80 mm², unlike the visible blind-bore rim.
        assert!((face.area - (80.0 - PI * 1.5_f64.powi(2))).abs() < 1e-6);
        assert!((app.studio.picked_point.unwrap()[2] - 5.0).abs() < 1e-3);
    }

    #[test]
    fn part_face_probe_maps_the_visible_triangle_and_rejects_stale_frames() {
        let mut app = model();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(512.0, 384.0));
        let size = target_size(rect, 1.0);
        // Exercise the same input path with real OCCT tessellation, independently
        // of a machine's ability to present the native WGPU frame.
        let make_frame = |app: &mut QcApp| {
            app.frame_camera = Some(app.camera);
            app.view_size = size;
            app.dirty = false;
            app.mark_face_probe_presented(true);
        };
        make_frame(&mut app);
        app.viewport_primary_click(rect, size, rect.center());
        assert_top_face(&app);

        app.camera.orbit(0.1, 0.0);
        app.viewport_primary_click(rect, size, rect.center());
        assert!(app.fresh_face_details().is_none());
        assert!(!app.face_probe.as_ref().unwrap().presented);
        app.camera.eye = [3.0, 0.3, 35.0];
        make_frame(&mut app);
        app.viewport_primary_click(rect, (size.0 - 1, size.1), rect.center());
        assert!(app.fresh_face_details().is_none());

        make_frame(&mut app);
        app.viewport_primary_click(rect, size, rect.center());
        assert_top_face(&app);
        app.set_section_enabled(true);
        app.viewport_primary_click(rect, size, rect.center());
        assert!(app.fresh_face_details().is_none());
        assert!(!app.face_probe.as_ref().unwrap().presented);
        app.set_section_enabled(false);

        make_frame(&mut app);
        app.studio.tab = StudioTab::Print;
        app.viewport_primary_click(rect, size, rect.center());
        assert!(app.fresh_face_details().is_none());
        app.studio.tab = StudioTab::Model;
        make_frame(&mut app);
        app.viewport_primary_click(rect, size, rect.center());
        assert_top_face(&app);

        app.set_parameter("width", "12").unwrap();
        assert!(!app.face_probe.as_ref().unwrap().presented);
        app.viewport_primary_click(rect, size, rect.center());
        assert!(app.fresh_face_details().is_none());
        make_frame(&mut app);
        app.viewport_primary_click(rect, size, rect.center());
        let next = app.fresh_face_details().unwrap();
        assert!((next.area - (96.0 - PI * 1.5_f64.powi(2))).abs() < 1e-6);
    }

    #[test]
    fn overlapping_triangles_refuse_ambiguous_faces_but_a_nearer_face_wins() {
        let mut mesh = MeshData {
            positions: vec![[-2.0, -2.0, 0.0], [2.0, -2.0, 0.0], [0.0, 2.0, 0.0]],
            normals: Vec::new(),
            indices: [0, 1, 2].repeat(4096),
        };
        let mut camera = Camera::new();
        camera.eye = [0.0, 0.0, 20.0];
        camera.target = [0.0; 3];
        camera.up = [0.0, 1.0, 0.0];
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(512.0, 384.0));
        let click = |mesh: &MeshData, slots: Option<fn(usize) -> Option<u32>>| {
            mesh_hit(mesh, camera, rect, 4.0 / 3.0, rect.center(), slots).unwrap()
        };
        let body_only = click(&mesh, None);
        let same_face = click(&mesh, Some(|_| Some(1)));
        assert_eq!(same_face.face_slot, Some(1));
        assert_eq!(same_face.point, body_only.point);
        let different_faces = click(&mesh, Some(|triangle| Some((triangle % 2) as u32)));
        assert_eq!(different_faces.face_slot, None);
        assert_eq!(different_faces.point, body_only.point);
        let missing = click(&mesh, Some(|triangle| (triangle != 4095).then_some(1)));
        assert_eq!(missing.face_slot, None);

        mesh.positions
            .extend([[-2.0, -2.0, 1.0], [2.0, -2.0, 1.0], [0.0, 2.0, 1.0]]);
        mesh.indices.extend([3, 4, 5]);
        let nearer = click(
            &mesh,
            Some(|triangle| {
                Some(if triangle == 4096 {
                    2
                } else {
                    (triangle % 2) as u32
                })
            }),
        );
        assert_eq!(nearer.face_slot, Some(2));
        assert!((nearer.point[2] - 1.0).abs() < 1e-4);
    }

    fn box_model() -> QcApp {
        let mut app = QcApp::new(None);
        app.load_part_str(
            r#"{
            "schema_version":2, "name":"Bracket blank", "units":"mm",
            "features":[{"id":1,"type":"box","size":[12,8,10]}]
        }"#,
        )
        .unwrap();
        let probe = app.face_probe.as_mut().unwrap();
        assert!(probe.edges.is_some());
        probe.set_edge_mode(true);
        app.camera.eye = [35.0, 25.0, 30.0];
        app.camera.target = [0.0; 3];
        app.camera.up = [0.0, 0.0, 1.0];
        app
    }

    #[test]
    fn box_edge_probe_uses_visible_brep_not_mesh_seams_or_back_edges() {
        let mut app = box_model();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
        let size = target_size(rect, 1.0);
        let aspect = size.0 as f32 / size.1 as f32;
        let present = |app: &mut QcApp| {
            app.frame_camera = Some(app.camera);
            app.view_size = size;
            app.dirty = false;
            app.mark_face_probe_presented(true);
        };
        present(&mut app);
        let visible = screen_point(app.camera, rect, aspect, [6.0, 0.0, 5.0]).unwrap();
        let vertex = screen_point(app.camera, rect, aspect, [6.0, 4.0, 5.0]).unwrap();
        let probe = app.face_probe.as_ref().unwrap();
        assert!(
            probe
                .edges
                .as_ref()
                .unwrap()
                .pick(
                    probe.snapshot(),
                    app.camera,
                    rect,
                    aspect,
                    vertex,
                    |_, _, _| true,
                )
                .is_none(),
            "coincident projected edges at a vertex are ambiguous"
        );
        app.viewport_primary_click(rect, size, visible);
        let picked = app.fresh_edge_details().expect("visible exact B-rep edge");
        assert!((picked.length - 8.0).abs() < 1e-8);
        assert!(app.fresh_face_details().is_none());

        // The same old screen coordinate cannot be used after the view changes
        // until a matching model frame is presented.
        app.camera.eye = [0.0, 0.0, 30.0];
        app.camera.up = [0.0, 1.0, 0.0];
        app.viewport_primary_click(rect, size, visible);
        assert!(app.fresh_edge_details().is_none());
        assert!(!app.face_probe.as_ref().unwrap().presented);
        present(&mut app);

        let back = screen_point(app.camera, rect, aspect, [6.0, 0.0, -5.0]).unwrap();
        let probe = app.face_probe.as_ref().unwrap();
        let unobstructed = probe
            .edges
            .as_ref()
            .unwrap()
            .pick(
                probe.snapshot(),
                app.camera,
                rect,
                aspect,
                back,
                |_, _, _| true,
            )
            .expect("back edge is a screen candidate before the depth test");
        assert!((unobstructed.point[2] + 5.0).abs() < 1e-4);
        app.viewport_primary_click(rect, size, back);
        assert!(
            app.fresh_edge_details().is_none(),
            "nearest real edge is occluded by top face"
        );

        let middle = rect.center();
        assert!(
            mesh_hit(
                app.mesh.as_ref().unwrap(),
                app.camera,
                rect,
                aspect,
                middle,
                None::<fn(usize) -> Option<u32>>
            )
            .is_some()
        );
        app.viewport_primary_click(rect, size, middle);
        assert!(
            app.fresh_edge_details().is_none(),
            "triangulation diagonal is not a B-rep edge"
        );

        app.set_section_enabled(true);
        app.viewport_primary_click(rect, size, back);
        assert!(app.fresh_edge_details().is_none());
        assert!(
            model().face_probe.as_ref().unwrap().edges.is_none(),
            "multi-feature bore stays face-only"
        );
    }

    fn located_rectangle_model() -> QcApp {
        let mut file: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/located-rectangular-extrusion.json"
        ))
        .unwrap();
        file["features"][0]["profile"]["sketch"]["relations"] = serde_json::json!({
            "version": 1,
            "next_relation_id": 4,
            "items": [
                {"id": 1, "type": "fixed", "point": 1, "xy": [0.0, 0.0]},
                {"id": 2, "type": "horizontal", "line": 1},
                {"id": 3, "type": "vertical", "line": 2}
            ]
        });
        let mut app = QcApp::new(None);
        app.load_part_str(&file.to_string()).unwrap();
        app.camera.eye = [35.0, 23.0, 29.0];
        app.camera.target = [4.5, 3.0, 1.0];
        app.camera.up = [0.0, 0.0, 1.0];
        app
    }

    #[test]
    fn rectangular_caps_ignore_shared_ids_and_located_edges_refuse_hidden_or_stale_hits() {
        let mut app = located_rectangle_model();
        let before = app.part.as_ref().unwrap().to_json().unwrap();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
        let size = target_size(rect, 1.0);
        let aspect = size.0 as f32 / size.1 as f32;
        let present = |app: &mut QcApp| {
            app.frame_camera = Some(app.camera);
            app.view_size = size;
            app.dirty = false;
            app.mark_face_probe_presented(true);
        };
        // Same raw TShape ID, different real mesh cap positions.
        {
            let solid = app.solid().unwrap();
            let mut caps = solid
                .iter_face()
                .filter(|face| face.center().z == 0.0 || face.center().z == 2.0);
            assert_eq!(caps.next().unwrap().id(), caps.next().unwrap().id());
        }
        for (eye_z, cap_z) in [(16.0, 2.0), (-16.0, 0.0)] {
            app.camera.eye = [4.5, 3.0, eye_z];
            app.camera.up = [0.0, 1.0, 0.0];
            present(&mut app);
            app.viewport_primary_click(rect, size, rect.center());
            let face = app.fresh_face_details().expect("located cap");
            assert_eq!(face.kind, "Плоскость");
            assert!((face.area - 54.0).abs() < 1e-8);
            assert!((app.studio.picked_point.unwrap()[2] - cap_z).abs() < 1e-3);
        }

        let probe = app.face_probe.as_mut().unwrap();
        assert!(probe.edges.is_some());
        probe.set_edge_mode(true);
        app.camera.eye = [35.0, 23.0, 29.0];
        app.camera.up = [0.0, 0.0, 1.0];
        present(&mut app);
        let front = screen_point(app.camera, rect, aspect, [9.0, 3.0, 2.0]).unwrap();
        app.viewport_primary_click(rect, size, front);
        let edge = app.fresh_edge_details().expect("located top edge");
        assert!((edge.length - 6.0).abs() < 1e-8);
        assert!((edge.point[2] - 2.0).abs() < 1e-4);

        app.camera.eye = [4.5, 3.0, 16.0];
        app.camera.up = [0.0, 1.0, 0.0];
        app.viewport_primary_click(rect, size, front);
        assert!(app.fresh_edge_details().is_none());
        assert!(!app.face_probe.as_ref().unwrap().presented);
        present(&mut app);

        let back = screen_point(app.camera, rect, aspect, [9.0, 3.0, 0.0]).unwrap();
        let probe = app.face_probe.as_ref().unwrap();
        let geom = probe
            .edges
            .as_ref()
            .unwrap()
            .pick(
                probe.snapshot(),
                app.camera,
                rect,
                aspect,
                back,
                |_, _, _| true,
            )
            .expect("located edge is a screen candidate before the depth check");
        assert!(geom.point[2].abs() < 1e-4);
        app.viewport_primary_click(rect, size, back);
        assert!(
            app.fresh_edge_details().is_none(),
            "bottom edge is hidden by the top cap"
        );
        assert_eq!(app.part.as_ref().unwrap().to_json().unwrap(), before);

        app.load_part_str(include_str!(
            "../../examples/parts/controller-cover-exact.json"
        ))
        .unwrap();
        assert!(app.face_probe.as_ref().unwrap().edges.is_none());
    }

    #[test]
    fn workbench_face_boss_refuses_stale_pick_cut_unsupported_body_and_stale_draft() {
        use crate::part::PrismSide;
        let mut app = located_rectangle_model();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640., 480.));
        let size = target_size(rect, 1.);
        let present = |app: &mut QcApp| {
            app.frame_camera = Some(app.camera);
            app.view_size = size;
            app.dirty = false;
            app.mark_face_probe_presented(true);
        };
        app.camera.eye = [4.5, 3., 16.];
        app.camera.up = [0., 1., 0.];
        present(&mut app);
        app.viewport_primary_click(rect, size, rect.center());
        assert_eq!(
            app.fresh_sketch_face().unwrap().support.side,
            PrismSide::ZMax
        );
        app.camera.eye = [4.5, 3., -16.];
        app.start_face_sketch();
        assert!(
            !app.is_sketch_mode(),
            "stale pick must not silently open XY"
        );
        present(&mut app);
        app.start_sketch();
        app.choose_sketch_face(); // the command-first route, not a preselected face
        assert!(!app.is_sketch_mode());
        present(&mut app);
        app.viewport_primary_click(rect, size, rect.center());
        let face = app.sketch.as_ref().unwrap().face.unwrap();
        assert_eq!(face.support.side, PrismSide::ZMin);
        assert_eq!(face.outline[2], [9., 6.]);
        let before = app.part().unwrap().to_json().unwrap();
        let undo = app.undo_count();
        app.sketch_editor_mut()
            .unwrap()
            .add_circle([4., 3.], 1.)
            .unwrap();
        assert!(!app.studio_command_available(PaletteCommand::Operation(StudioOperation::Revolve)));
        for other in [
            StudioOperation::Revolve,
            StudioOperation::Hole,
            StudioOperation::Box,
        ] {
            app.start_studio_operation(other);
            assert!(app.operation.is_none());
            assert!(app.is_sketch_mode());
        }
        app.sketch_editor_mut().unwrap().mode = Mode::Cut;
        assert!(app.finish_sketch().is_err());
        assert_eq!(app.undo_count(), undo);
        assert_eq!(app.part().unwrap().to_json().unwrap(), before);
        app.sketch_editor_mut().unwrap().mode = Mode::Add;
        app.set_feature_param(0, "height", 3.).unwrap(); // edit the source while the sketch is open
        let now = app.part().unwrap().to_json().unwrap();
        assert!(app.finish_sketch().is_err());
        app.start_studio_operation(StudioOperation::Extrude);
        assert!(app.operation.is_none());
        assert_eq!(app.part().unwrap().to_json().unwrap(), now);
        app.cancel_sketch();
        app.load_part_str(include_str!(
            "../../examples/parts/controller-cover-exact.json"
        ))
        .unwrap();
        assert!(!app.face_probe.as_ref().unwrap().supports_face_sketch());
        app.start_face_sketch();
        assert!(!app.is_sketch_mode());
    }

    #[test]
    fn presented_viewport_reports_located_rectangle_edge_length_from_egui_input() {
        let mut app = located_rectangle_model();
        let before = app.part.as_ref().unwrap().to_json().unwrap();
        app.face_probe.as_mut().unwrap().set_edge_mode(true);
        if click_presented_viewport(&mut app, Some([9.0, 3.0, 2.0])) {
            let edge = app
                .fresh_edge_details()
                .expect("real viewport selects located edge");
            assert!((edge.length - 6.0).abs() < 1e-8);
        }
        assert_eq!(app.part.as_ref().unwrap().to_json().unwrap(), before);
    }

    fn click_presented_viewport(app: &mut QcApp, target: Option<[f32; 3]>) -> bool {
        use egui::{Event, Modifiers, PointerButton, RawInput};

        let ctx = egui::Context::default();
        let mut view = egui::Rect::NOTHING;
        let mut pass = |app: &mut QcApp, events: Vec<Event>| {
            let frame = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(frame, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view = ui.available_rect_before_wrap();
                    app.viewport_panel(ui);
                });
            });
            out.textures_delta.clear();
            view
        };
        let view = pass(app, vec![]);
        if !app.face_probe.as_ref().unwrap().presented {
            assert_ne!(
                std::env::var("QUBITE_CAD_REQUIRE_WGPU_TEST").as_deref(),
                Ok("1"),
                "CI must present a real WGPU frame for the native probe test"
            );
            return false;
        }
        let center = target.map_or_else(
            || view.center(),
            |point| screen_point(app.camera, view, app.studio_frame_aspect(view), point).unwrap(),
        );
        let button = |pressed| Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        pass(app, vec![Event::PointerMoved(center), button(true)]);
        pass(app, vec![button(false)]);
        true
    }

    #[test]
    fn presented_viewport_accepts_a_real_egui_pointer_click() {
        let mut app = model();
        if click_presented_viewport(&mut app, None) {
            assert_top_face(&app);
        }
    }

    #[test]
    fn presented_viewport_reports_exact_edge_length_from_egui_input() {
        let mut app = box_model();
        if click_presented_viewport(&mut app, Some([6.0, 0.0, 5.0])) {
            let edge = app
                .fresh_edge_details()
                .expect("visible edge selected through the rendered viewport");
            assert!((edge.length - 8.0).abs() < 1e-8);
        }
    }
}

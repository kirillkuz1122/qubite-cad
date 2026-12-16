//! Exercises QcApp through the same egui draw/dispatch loop as the desktop window.
//! Explicit screenshot mode composites the real paint list via egui-wgpu.

use std::{path::PathBuf, sync::mpsc};

use eframe::egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use egui::{
    Color32, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape,
};

use super::*;

struct WorkbenchTest {
    app: QcApp,
    ctx: egui::Context,
    full: FullOutput,
    width: u32,
    height: u32,
    proof: Option<Proof>,
}

impl WorkbenchTest {
    fn new(width: u32, height: u32, proof: Option<Proof>) -> Self {
        let mut test = Self {
            app: QcApp::new(None),
            ctx: egui::Context::default(),
            full: FullOutput::default(),
            width,
            height,
            proof,
        };
        test.app.studio.appearance = StudioAppearance::Dark;
        test.app.pending_restore = None;
        test.idle();
        test
    }

    fn pass(&mut self, events: Vec<Event>) {
        self.full = self.ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(self.width as f32, self.height as f32),
                )),
                events,
                ..Default::default()
            },
            |ui| self.app.draw(ui),
        );
        if let Some(proof) = self.proof.as_mut() {
            for (id, deltas) in &self.full.textures_delta.set {
                for delta in deltas {
                    proof
                        .renderer
                        .update_texture(&proof.device, &proof.queue, *id, delta);
                }
            }
            for id in &self.full.textures_delta.free {
                proof.renderer.free_texture(id);
            }
        }
        self.full.textures_delta.clear();
    }

    fn idle(&mut self) {
        self.pass(vec![]);
        self.pass(vec![]);
    }

    fn key(&mut self, key: Key, mods: Modifiers) {
        let event = |pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: mods,
        };
        self.pass(vec![Event::ModifiersChanged(mods), event(true)]);
        self.pass(vec![event(false), Event::ModifiersChanged(Modifiers::NONE)]);
        self.idle();
    }

    fn click(&mut self, at: Pos2) {
        self.pass(vec![Event::PointerMoved(at)]);
        let event = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.pass(vec![event(true)]);
        self.pass(vec![event(false)]);
        self.idle();
    }

    fn contains(&self, label: &str) -> bool {
        self.text_point(label).is_some()
    }

    fn text_point(&self, label: &str) -> Option<Pos2> {
        fn find(shape: &Shape, label: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                Shape::Vec(inner) => inner.iter().find_map(|shape| find(shape, label)),
                _ => None,
            }
        }
        self.full
            .shapes
            .iter()
            .filter_map(|clip| find(&clip.shape, label).filter(|pos| clip.clip_rect.contains(*pos)))
            .next_back()
    }

    fn click_text(&mut self, label: &str) {
        let at = self
            .text_point(label)
            .unwrap_or_else(|| panic!("missing visible label {label:?}"));
        self.click(at);
    }

    fn sketch_canvas(&self) -> Rect {
        let expected = self.app.studio.colors().canvas;
        fn find(shape: &Shape, expected: Color32) -> Option<Rect> {
            match shape {
                Shape::Rect(r)
                    if r.fill == expected && r.rect.width() > 200.0 && r.rect.height() > 170.0 =>
                {
                    Some(r.rect)
                }
                Shape::Vec(inner) => inner.iter().find_map(|shape| find(shape, expected)),
                _ => None,
            }
        }
        self.full
            .shapes
            .iter()
            .rev()
            .find_map(|clip| find(&clip.shape, expected))
            .expect("real sketch canvas rectangle")
    }

    fn shot(&mut self, dir: Option<&Path>, name: &str) {
        if let (Some(proof), Some(dir)) = (&mut self.proof, dir) {
            proof.save(
                &self.ctx,
                &self.full,
                self.width,
                self.height,
                &dir.join(format!("{name}.png")),
            );
        }
    }

    fn real_workflow(&mut self, export_dir: Option<&Path>) {
        self.shot(export_dir, "01-workbench");
        self.click_text("Создать эскиз");
        assert!(
            self.app.is_sketch_mode(),
            "native blank start enters free sketch"
        );
        self.key(Key::R, Modifiers::NONE);
        let center = self.sketch_canvas().center();
        self.click(center + egui::vec2(-90.0, -72.0));
        self.click(center + egui::vec2(98.0, 68.0));
        assert_eq!(
            self.app.sketch().unwrap().entities.len(),
            4,
            "real canvas creates the rectangle"
        );
        self.shot(export_dir, "02-sketch");

        self.key(Key::E, Modifiers::NONE);
        assert!(
            self.app
                .operation
                .as_ref()
                .and_then(OperationDraft::preview_mesh)
                .is_some()
        );
        assert!(self.app.part().is_none(), "E stages geometry only");
        std::thread::sleep(Duration::from_millis(220));
        self.idle();
        self.shot(export_dir, "03-preview");
        self.click_text("Применить");
        assert_eq!(self.app.part().unwrap().features.len(), 1);
        assert!(!self.app.is_sketch_mode());
        let before_hole = self.app.volume().unwrap();

        self.key(Key::S, Modifiers::NONE);
        assert!(
            self.app.palette_open,
            "S activates the common command palette"
        );
        self.pass(vec![Event::Text("solid.hole".to_string())]);
        self.idle();
        assert_eq!(self.app.palette_query, "solid.hole");
        assert!(self.contains("Отверстие"));
        self.shot(export_dir, "04-command-palette");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(!self.app.palette_open);
        assert!(
            self.app
                .operation
                .as_ref()
                .and_then(OperationDraft::preview_mesh)
                .is_some()
        );
        self.click_text("Применить");
        let cut = self.app.volume().unwrap();
        assert!(cut < before_hole, "native command removes material");
        assert_eq!(self.app.part().unwrap().features.len(), 2);

        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().features.len(), 1);
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().features.len(), 2);
        assert!((self.app.volume().unwrap() - cut).abs() < 1e-8);
        self.click_text("Тело детали");
        self.shot(export_dir, "05-model-inspector");

        if let Some(dir) = export_dir {
            let path = dir.join("workbench-part.json");
            self.key(Key::S, Modifiers::COMMAND);
            assert_eq!(self.app.dialog, Dialog::SaveAs);
            self.app.save_as_path = path.to_string_lossy().to_string();
            self.click_text("Сохранить");
            let saved = Part::from_file(&path).unwrap();
            assert_eq!(saved.features.len(), 2);
            let out = dir.join("workbench-part.3mf");
            self.app.threemf_path = out.to_string_lossy().to_string();
            self.key(Key::S, Modifiers::NONE);
            self.pass(vec![Event::Text("export.3mf".into())]);
            self.key(Key::Enter, Modifiers::NONE);
            assert_eq!(self.app.dialog, Dialog::Export3mf);
            self.click_text("Экспортировать");
            let bytes = std::fs::read(out).unwrap();
            assert!(bytes.starts_with(b"PK\x03\x04") && bytes.len() > 512);
        }
    }
}

struct Proof {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
}

impl Proof {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
    fn new() -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
            .into_iter()
            .next()
            .expect("the explicit screenshot test needs a wgpu adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let renderer = Renderer::new(&device, Self::FORMAT, RendererOptions::default());
        Self {
            device,
            queue,
            renderer,
        }
    }

    fn save(
        &mut self,
        ctx: &egui::Context,
        frame: &FullOutput,
        width: u32,
        height: u32,
        path: &Path,
    ) {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Qubite CAD proof"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let stride = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Qubite CAD proof readback"),
            size: u64::from(stride) * u64::from(height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let primitives = ctx.tessellate(frame.shapes.clone(), frame.pixels_per_point);
        let screen = ScreenDescriptor {
            size_in_pixels: [width, height],
            pixels_per_point: frame.pixels_per_point,
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let queued = self.renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &primitives,
            &screen,
        );
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.renderer
                .render(&mut pass.forget_lifetime(), &primitives, &screen);
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(height),
                },
            },
            size,
        );
        self.queue
            .submit(queued.into_iter().chain([encoder.finish()]));
        let mapped = buffer.slice(..);
        let (tx, rx) = mpsc::channel();
        mapped.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let path = std::fs::File::create(path).unwrap();
        let mut png = png::Encoder::new(path, width, height);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        let mut png = png.write_header().unwrap();
        let bytes: Vec<_> = mapped
            .get_mapped_range()
            .unwrap()
            .chunks_exact(stride as usize)
            .flat_map(|row| row[..width as usize * 4].iter().copied())
            .collect();
        png.write_image_data(&bytes).unwrap();
    }
}

#[test]
fn workbench_real_pointer_and_keyboard_flow() {
    WorkbenchTest::new(1200, 800, None).real_workflow(None);
}

#[test]
#[ignore = "explicit screenshot and export proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_screenshots_and_exports() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output path"));
    std::fs::create_dir_all(&dir).unwrap();
    WorkbenchTest::new(1440, 900, Some(Proof::new())).real_workflow(Some(&dir));
}

struct GuardFixture(PathBuf);

impl GuardFixture {
    fn new() -> Self {
        let dir = atomic::unique_temp_path(&std::env::temp_dir().join("qubite-studio-data-guard"));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn cube(&self) -> PathBuf {
        let target = self.path("original.json");
        fs::write(&target, include_str!("../../examples/parts/cube.json")).unwrap();
        target
    }

    fn load(&self, test: &mut WorkbenchTest) -> PathBuf {
        let path = self.cube();
        test.app.set_recent_path(self.path("recent.json"));
        test.app.load_part(&path).unwrap();
        test.idle();
        path
    }
}

impl Drop for GuardFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn file_volume(path: &Path) -> f64 {
    Part::from_file(path).unwrap().evaluate().unwrap().volume()
}

#[test]
fn workbench_f5_guards_dirty_document_and_uses_only_bound_path() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1200, 800, None);
    let path = dir.load(&mut test);
    let initial = test.app.volume().unwrap();
    let other_path = dir.path("unconfirmed-open-path.json");
    fs::write(
        &other_path,
        include_str!("../../examples/parts/flange.json"),
    )
    .unwrap();
    test.app.path_input = other_path.display().to_string();
    test.app.set_feature_param(0, "size_z", 35.0).unwrap();
    let edited = test.app.volume().unwrap();
    assert!((initial - edited).abs() > 1.0);

    test.key(Key::F5, Modifiers::NONE);
    assert!(
        test.app
            .pending_unsaved()
            .unwrap()
            .contains("original.json")
    );
    test.click_text("Отмена");
    assert_eq!(test.app.volume(), Some(edited));
    assert!(test.app.has_unsaved_changes());
    assert!((file_volume(&path) - initial).abs() < 1e-8);

    test.key(Key::F5, Modifiers::NONE);
    test.click_text("Не сохранять");
    assert_eq!(test.app.part_path.as_deref(), Some(path.as_path()));
    assert!((test.app.volume().unwrap() - initial).abs() < 1e-8);
    assert!(!test.app.has_unsaved_changes());

    test.app.set_feature_param(0, "size_z", 40.0).unwrap();
    let edited = test.app.volume().unwrap();
    test.key(Key::F5, Modifiers::NONE);
    test.click_text("Сохранить и перезагрузить");
    assert!(test.app.pending_unsaved().is_none());
    assert!(!test.app.has_unsaved_changes());
    assert!((file_volume(&path) - edited).abs() < 1e-8);
}

#[test]
fn workbench_cancelled_save_as_cannot_retarget_ctrl_s_or_replace_a_file() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1200, 800, None);
    let original = dir.load(&mut test);
    let unrelated = dir.path("unrelated.json");
    fs::write(&unrelated, b"unrelated user content").unwrap();
    let copy = dir.path("copy.json");
    test.app.set_feature_param(0, "size_z", 33.0).unwrap();
    let edited = test.app.volume().unwrap();

    test.app.run_action(PanelAction::SaveAsDialog, &test.ctx);
    test.app.save_as_path = copy.display().to_string();
    test.idle();
    test.click_text("Отмена");
    assert!(!copy.exists());
    assert!(test.app.has_unsaved_changes());
    assert_eq!(test.app.part_path.as_deref(), Some(original.as_path()));

    test.app.run_action(PanelAction::SaveAsDialog, &test.ctx);
    test.app.save_as_path = unrelated.display().to_string();
    test.idle();
    test.click_text("Сохранить");
    assert_eq!(test.app.dialog, Dialog::OverwriteSaveAs);
    assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated user content");
    test.click_text("Отмена");
    assert!(test.app.has_unsaved_changes());

    test.key(Key::S, Modifiers::COMMAND);
    assert!(!test.app.has_unsaved_changes());
    assert!(!copy.exists());
    assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated user content");
    assert!((file_volume(&original) - edited).abs() < 1e-8);

    test.app.run_action(PanelAction::SaveAsDialog, &test.ctx);
    test.app.save_as_path = copy.display().to_string();
    test.idle();
    test.click_text("Сохранить");
    assert_eq!(test.app.dialog, Dialog::None);
    assert_eq!(test.app.part_path.as_deref(), Some(copy.as_path()));
    assert!((file_volume(&copy) - edited).abs() < 1e-8);
    test.app.set_feature_param(0, "size_z", 44.0).unwrap();
    let next = test.app.volume().unwrap();
    test.key(Key::S, Modifiers::COMMAND);
    assert!((file_volume(&copy) - next).abs() < 1e-8);
    assert!((file_volume(&original) - edited).abs() < 1e-8);
}

#[test]
fn workbench_import_and_templates_wait_and_failed_import_preserves_dirty_model() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1200, 850, None);
    let original = dir.load(&mut test);
    let initial = test.app.volume().unwrap();
    let source = dir.path("source.step");
    test.app.export_step(&source).unwrap();
    let bad = dir.path("not-a-step.step");
    fs::write(&bad, b"this is not a STEP document").unwrap();
    test.app.set_feature_param(0, "size_z", 37.0).unwrap();
    let edited = test.app.volume().unwrap();

    test.app
        .run_action(PanelAction::ImportStepDialog, &test.ctx);
    test.app.import_path = bad.display().to_string();
    test.idle();
    test.click_text("Импортировать");
    assert!(
        test.app
            .pending_unsaved()
            .unwrap()
            .contains("not-a-step.step")
    );
    assert_eq!(test.app.volume(), Some(edited));
    test.click_text("Не сохранять");
    assert!(matches!(test.app.status, Status::Error(_)));
    assert_eq!(test.app.part_path.as_deref(), Some(original.as_path()));
    assert!(test.app.has_unsaved_changes());
    assert_eq!(test.app.volume(), Some(edited));
    assert!((file_volume(&original) - initial).abs() < 1e-8);

    let template_dir = dir.path("templates");
    test.app.set_template_output_dir(template_dir.clone());
    test.app.set_templates_directory(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/templates"),
    );
    test.app.run_action(PanelAction::TemplatesDialog, &test.ctx);
    test.idle();
    test.click_text("Создать");
    assert!(test.app.pending_unsaved().unwrap().contains("шаблона"));
    assert!(!template_dir.exists());
    test.click_text("Отмена");
    assert!(!template_dir.exists());
    assert_eq!(test.app.volume(), Some(edited));

    test.click_text("Создать");
    test.click_text("Сохранить и создать");
    assert_eq!(test.app.dialog, Dialog::None);
    assert!(template_dir.is_dir());
    assert!(!test.app.has_unsaved_changes());
    assert!((file_volume(&original) - edited).abs() < 1e-8);
    assert!(
        test.app
            .part_path
            .as_ref()
            .unwrap()
            .starts_with(&template_dir)
    );

    test.app
        .run_action(PanelAction::ImportStepDialog, &test.ctx);
    test.app.import_path = source.display().to_string();
    test.idle();
    test.click_text("Импортировать");
    assert!(test.app.has_unsaved_changes());
    assert!(test.app.part_path.is_none());
    assert_ne!(Path::new(&test.app.step_path), source.as_path());
    assert!((test.app.volume().unwrap() - initial).abs() < 1e-6);
}

#[test]
fn workbench_untitled_save_before_replacement_requires_a_real_path() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1200, 800, None);
    let target = dir.cube();
    let output = dir.path("named-untitled.json");
    test.app.set_recent_path(dir.path("recent.json"));
    test.app.new_part().unwrap();
    test.app.request_open(&target).unwrap();
    test.idle();
    test.click_text("Сохранить и открыть");
    assert_eq!(test.app.dialog, Dialog::SaveAs);
    test.app.save_as_path = output.display().to_string();
    test.click_text("Отмена");
    assert!(test.app.pending_unsaved().is_some());
    assert!(test.app.has_unsaved_changes());
    assert!(!output.exists());

    test.click_text("Сохранить и открыть");
    test.app.save_as_path = output.display().to_string();
    test.click_text("Сохранить");
    assert!(output.is_file());
    assert!(test.app.pending_unsaved().is_none());
    assert_eq!(test.app.part_path.as_deref(), Some(target.as_path()));
    assert!(!test.app.has_unsaved_changes());
}

#[test]
fn workbench_save_as_keeps_relative_step_reference_when_model_moves() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1200, 800, None);
    dir.load(&mut test);
    let source_dir = dir.path("original-folder/assets");
    fs::create_dir_all(&source_dir).unwrap();
    let source = source_dir.join("body.step");
    test.app.export_step(&source).unwrap();
    let original_doc = dir.path("original-folder/imported.json");
    let model = crate::template::build_part(
        "Деталь со ссылкой",
        vec![FeatureKind::Step {
            path: "assets/body.step".into(),
            at: [0.0; 3],
            scale: None,
            mode: Mode::Add,
        }],
    );
    fs::write(&original_doc, model.to_json().unwrap()).unwrap();
    test.app.load_part(&original_doc).unwrap();
    let original_volume = file_volume(&original_doc);
    let copy = dir.path("new-folder/deep/copy.json");

    test.app.run_action(PanelAction::SaveAsDialog, &test.ctx);
    test.app.save_as_path = copy.display().to_string();
    test.idle();
    test.click_text("Сохранить");
    assert!((file_volume(&copy) - original_volume).abs() < 1e-8);
    let restored = Part::from_file(&copy).unwrap();
    let FeatureKind::Step { path, .. } = &restored.features[0].kind else {
        panic!("expected STEP reference");
    };
    assert!(Path::new(path).is_relative());
    assert_eq!(
        fs::canonicalize(copy.parent().unwrap().join(path)).unwrap(),
        source
    );
}

#[test]
fn workbench_failed_prefix_is_viewable_but_never_exported_or_sliced() {
    let dir = GuardFixture::new();
    let ctx = egui::Context::default();
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.path("recent.json"));
    let missing = dir.path("missing-additive-component.step");
    app.load_part_str(
        &serde_json::json!({
            "schema_version": 2, "name": "Продолжить правку", "units": "mm",
            "next_feature_id": 3,
            "features": [
                {"id": 1, "name":"body", "type":"box", "size":[20,20,20], "mode":"add"},
                {"id": 2, "name":"missing component", "type":"step", "path": missing,
                 "at":[0,0,0], "mode":"add"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    assert!(app.solid().is_some());
    assert_eq!(app.failed_at, Some(1));

    let step = dir.path("part.step");
    let stl = dir.path("part.stl");
    let three_mf = dir.path("part.3mf");
    let gcode = dir.path("part.gcode");
    fs::write(&three_mf, b"existing print file").unwrap();
    app.step_path = step.display().to_string();
    app.stl_path = stl.display().to_string();
    app.threemf_path = three_mf.display().to_string();
    app.slice_output = gcode.display().to_string();
    assert!(app.export_step(&step).is_err());
    assert!(app.export_stl(&stl).is_err());
    for operation in [
        PanelAction::ExportStep,
        PanelAction::ExportStl,
        PanelAction::Export3mf,
        PanelAction::Slice,
    ] {
        app.run_action(operation, &ctx);
        assert!(
            matches!(&app.status, Status::Error(error) if error.contains("не построена полностью"))
        );
    }
    app.run_action(PanelAction::CheckPrint, &ctx);
    assert!(app.check_report.contains("не построена полностью"));
    assert!(!app.check_report.contains("Вердикт: OK"));
    assert!(app.slice_rx.is_none());
    assert!(!gcode.exists());
    assert!(!step.exists());
    assert!(!stl.exists());
    assert_eq!(fs::read(&three_mf).unwrap(), b"existing print file");

    // Невалидную историю можно сохранить для правки. Намеренный rollback
    // до исправной фичи, в отличие от ошибки, оставляет экспорт доступным.
    let json = dir.path("model.json");
    app.save_part(&json).unwrap();
    assert_eq!(Part::from_file(&json).unwrap().features.len(), 2);
    app.apply_history(HistoryCommand::SetRollback { built: 1 })
        .unwrap();
    assert!(app.failed_at.is_none());
    app.export_step(&step).unwrap();
    app.export_stl(&stl).unwrap();
    assert!(step.is_file() && stl.is_file());
}

impl WorkbenchTest {
    fn click_sketch(&mut self, world: [f64; 2]) {
        let target = self
            .app
            .sketch
            .as_ref()
            .unwrap()
            .to_screen(self.sketch_canvas(), world);
        self.click(target);
    }

    fn set_numeric_text(&mut self, id: &str, value: &str) {
        let input = self
            .ctx
            .read_response(egui::Id::unique(id))
            .expect("visible numeric input");
        self.click(input.rect.center());
        self.key(Key::A, Modifiers::COMMAND);
        self.pass(vec![Event::Text(value.into())]);
        self.idle();
    }

    fn exact_sketch_workflow(&mut self, export: &Path, screenshots: bool) {
        use crate::exact_sketch::Curve;

        self.click_text("Создать эскиз");
        assert!(self.app.is_sketch_mode());
        assert!(self.contains("0, 0"));
        self.click_text("XY");
        self.click_text("XZ");
        assert_eq!(
            self.app.sketch.as_ref().unwrap().plane,
            SketchPlanePreset::Xz
        );

        self.key(Key::R, Modifiers::NONE);
        self.click_sketch([-27.0, -19.0]);
        self.key(Key::P, Modifiers::NONE);
        self.set_numeric_text("qc-sketch-numeric-first", "18,25");
        self.set_numeric_text("qc-sketch-numeric-second", "8.5");
        self.shot(screenshots.then_some(export), "01-typed-rectangle");
        self.click_text("Создать по размеру");
        let editor = self.app.sketch().unwrap();
        assert_eq!(editor.counts(), (4, 0, 0));
        assert!(matches!(editor.entities[0], SketchEntity::Line { p0, p1 }
            if p0 == [-27.0, -19.0] && p1 == [-8.75, -19.0]));
        assert!(matches!(editor.entities[1], SketchEntity::Line { p1, .. }
            if p1 == [-8.75, -10.5]));

        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.app.sketch().unwrap().entities.is_empty());
        self.key(Key::L, Modifiers::NONE);
        self.click_sketch([-20.0, 0.0]);
        self.click_sketch([20.0, 0.0]);
        self.key(Key::E, Modifiers::NONE);
        assert!(self.app.operation.is_none());
        assert!(
            matches!(self.app.status(), Status::Error(message) if message.contains("не замкнут"))
        );
        self.key(Key::A, Modifiers::NONE);
        self.click_sketch([20.0, 0.0]);
        self.click_sketch([0.0, 20.0]);
        self.click_sketch([-20.0, 0.0]);
        self.key(Key::C, Modifiers::NONE);
        self.click_sketch([0.0, 7.0]);
        self.set_numeric_text("qc-sketch-numeric-first", "3.25");
        self.click_text("Задать радиус");
        assert_eq!(self.app.sketch().unwrap().counts(), (1, 1, 1));
        assert!(self.contains("0, 0"));
        assert!(
            !matches!(self.app.status(), Status::Error(_)),
            "prior open-loop error should clear"
        );
        self.key(Key::F, Modifiers::NONE);
        self.shot(screenshots.then_some(export), "02-exact-arc-and-hole");

        let camera_eye = self.app.camera.eye;
        self.key(Key::E, Modifiers::NONE);
        assert!(
            self.app
                .operation
                .as_ref()
                .and_then(OperationDraft::preview_mesh)
                .is_some(),
            "OCCT preview did not build: {:?}",
            self.app.status()
        );
        assert!(
            self.app.part().is_none(),
            "preview cannot commit a document"
        );
        std::thread::sleep(Duration::from_millis(180));
        self.idle();
        self.shot(screenshots.then_some(export), "03-extrusion-xz-preview");

        self.key(Key::Escape, Modifiers::NONE);
        assert!(self.app.operation.is_none());
        assert_eq!(self.app.camera.eye, camera_eye);
        assert_eq!(self.app.sketch().unwrap().counts(), (1, 1, 1));
        self.key(Key::E, Modifiers::NONE);
        self.click_text("Применить");
        assert!(!self.app.is_sketch_mode());
        let expected_area = std::f64::consts::PI * (20.0_f64.powi(2) / 2.0 - 3.25_f64.powi(2));
        let volume = self.app.volume().unwrap();
        assert!((volume - expected_area * 5.0).abs() < 1e-6);
        let FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            ..
        } = &self.app.part().unwrap().features[0].kind
        else {
            panic!("native extrusion must persist the actual sketch, not a polyline");
        };
        assert_eq!(sketch.plane.unwrap().normal, [0.0, -1.0, 0.0]);
        assert_eq!(sketch.outer.curves.len(), 2);
        assert!(
            sketch
                .outer
                .curves
                .iter()
                .any(|curve| matches!(curve, Curve::Arc { .. }))
        );
        assert!(
            matches!(sketch.holes[0].curves.as_slice(), [Curve::Circle { radius, .. }]
            if (*radius - 3.25).abs() < 1e-12)
        );

        // Edit the actual workbench extrusion and preserve the original sketch.
        assert!(self.contains("Плоскость эскиза"));
        self.set_numeric_text("qc-feature-extrude-height", "6.5");
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - expected_area * 6.5).abs() < 1e-6);
        self.key(Key::Z, Modifiers::COMMAND);
        assert!((self.app.volume().unwrap() - volume).abs() < 1e-8);
        self.key(Key::Y, Modifiers::COMMAND);
        assert!((self.app.volume().unwrap() - expected_area * 6.5).abs() < 1e-6);
        self.shot(screenshots.then_some(export), "04-editable-exact-feature");

        self.key(Key::S, Modifiers::COMMAND);
        let json = export.join("exact-sketch-part.json");
        assert_eq!(self.app.dialog, Dialog::SaveAs);
        self.app.save_as_path = json.display().to_string();
        self.click_text("Сохранить");
        let round_trip = Part::from_file(&json).unwrap();
        let exported_volume = round_trip.evaluate().unwrap().volume();
        assert!((exported_volume - expected_area * 6.5).abs() < 1e-6);

        self.key(Key::S, Modifiers::NONE);
        self.pass(vec![Event::Text("export.step".into())]);
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(self.app.dialog, Dialog::ExportStep);
        self.click_text("Экспортировать");
        let step = export.join("exact-sketch-part.step");
        let solid = crate::io::read_step(&mut fs::File::open(step).unwrap()).unwrap();
        assert_eq!(solid.len(), 1);
        assert!((solid[0].volume() - exported_volume).abs() < 1e-6);
        let [lo, hi] = solid[0].bounding_box();
        assert!((hi.x - lo.x - 40.0).abs() < 1e-6);
        assert!((lo.y + 6.5).abs() < 1e-6 && hi.y.abs() < 1e-6);
        assert!((hi.z - lo.z - 20.0).abs() < 1e-6);

        self.key(Key::S, Modifiers::NONE);
        self.pass(vec![Event::Text("export.3mf".into())]);
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(self.app.dialog, Dialog::Export3mf);
        self.click_text("Экспортировать");
        let bytes = fs::read(export.join("exact-sketch-part.3mf")).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04") && bytes.len() > 512);
    }
}

#[test]
fn workbench_exact_arc_hole_and_typed_dimensions_from_native_input() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.app.set_recent_path(dir.path("recent.json"));
    test.exact_sketch_workflow(&dir.0, false);
}

#[test]
#[ignore = "explicit exact desktop sketch proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_exact_sketch_screenshots_and_exports() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output path"));
    fs::create_dir_all(&dir).unwrap();
    let mut test = WorkbenchTest::new(1440, 900, Some(Proof::new()));
    test.app.set_recent_path(dir.join("recent.json"));
    test.exact_sketch_workflow(&dir, true);
}

#[test]
fn workbench_curved_revolve_retains_labeled_approximate_route() {
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.click_text("Создать эскиз");
    test.key(Key::L, Modifiers::NONE);
    test.click_sketch([14.0, 0.0]);
    test.click_sketch([30.0, 0.0]);
    test.key(Key::A, Modifiers::NONE);
    test.click_sketch([30.0, 0.0]);
    test.click_sketch([22.0, 8.0]);
    test.click_sketch([14.0, 0.0]);
    assert_eq!(test.app.sketch().unwrap().counts(), (1, 0, 1));
    test.click_text("Вращение");
    assert!(test.contains("Приближённое вращение"));
    assert!(
        test.app
            .operation
            .as_ref()
            .and_then(OperationDraft::preview_mesh)
            .is_some()
    );
    test.key(Key::Enter, Modifiers::NONE);
    assert!(
        test.app.part().is_none(),
        "bare Enter must not commit an approximation"
    );
    assert!(test.app.operation.is_some());
    test.click_text("Применить приближённо");
    let feature = &test.app.part().unwrap().features[0];
    assert!(feature.display_name().contains("прибл."));
    assert!(
        matches!(&feature.kind, FeatureKind::Revolve { profile: Profile::Polygon { points }, .. }
        if points.len() == ARC_SEGMENTS + 1)
    );
    assert!(test.app.volume().unwrap() > 0.0);
}

fn save_exact_sketch_for_reopening(path: &Path) {
    // IDs intentionally don't match vector positions. Plane, height and one
    // anchor coordinate use expressions, next_feature_id is not contiguous.
    let json = serde_json::json!({
        "schema_version": 2, "name": "Пластина", "units":"mm", "next_feature_id": 75,
        "parameters": {"hole_y":7.0,"thick":6.5,"plane_x":3.0},
        "features": [{
            "id":52,"name":"Контур","type":"extrude","mode":"add","height":"thick",
            "at":[0.0,0.0,0.0],
            "profile": {"type":"sketch_v1","sketch":{
                "plane":{"origin":["plane_x",0.0,0.0],"normal":[0.0,-1.0,0.0],"x_axis":[1.0,0.0,0.0]},
                "points":[{"id":11,"xy":[-20.0,0.0]},{"id":23,"xy":[20.0,0.0]},
                          {"id":37,"xy":[0.0,20.0]},{"id":41,"xy":[0.0,"hole_y"]}],
                "outer":{"id":31,"curves":[{"id":71,"type":"line","start":11,"end":23},
                                             {"id":83,"type":"arc","start":23,"through":37,"end":11}]},
                "holes":[{"id":117,"curves":[{"id":171,"type":"circle","center":41,"radius":3.25}]}]
            }}
        }]
    });
    let mut original_instance = QcApp::new(None);
    original_instance.set_recent_path(path.with_extension("recent.json"));
    original_instance.load_part_str(&json.to_string()).unwrap();
    assert!(
        original_instance.volume().is_some(),
        "{:?}",
        original_instance.status()
    );
    original_instance.save_part(path).unwrap();
    // The authoring instance is dropped. A different workbench opens disk.
}

impl WorkbenchTest {
    fn open_history_sketch(&mut self) {
        self.click_text("01 Контур");
        self.click_text("Редактировать эскиз");
        assert!(self.app.editing_saved_sketch());
        assert!(self.contains("Правка эскиза"));
        assert!(
            !self.contains("Окружность"),
            "creation tools do not apply to a saved profile"
        );
    }

    fn set_staged_hole_radius(&mut self, value: &str) {
        self.click_sketch([0.0, 7.0]);
        assert!(self.contains("Точка №41"));
        assert!(self.contains("hole_y = 7"));
        assert!(
            self.ctx
                .read_response(egui::Id::unique("qc-saved-sketch-second"))
                .is_none(),
            "a formula coordinate must not become an editable numeric field"
        );
        self.set_numeric_text("qc-saved-sketch-first", "-0,5");
        self.click_text("Точка №41");
        self.click_text("Радиус окружности №171");
        self.set_numeric_text("qc-saved-sketch-first", value);
    }

    fn reopen_saved_sketch_workflow(&mut self, directory: &Path, screenshots: bool) {
        let path = directory.join("editable-history-sketch.json");
        save_exact_sketch_for_reopening(&path);
        let before_disk = fs::read(&path).unwrap();
        self.app
            .set_recent_path(directory.join("reopen-recent.json"));
        self.app.load_part(&path).unwrap();
        self.idle();

        let original = self.app.part().unwrap().to_value().unwrap();
        let initial_volume = self.app.volume().unwrap();
        let original_camera = self.app.camera.eye;
        self.app.studio.picked_point = Some([3.0, 0.0, 0.0]);
        self.open_history_sketch();
        assert!(self.app.studio.picked_point.is_none());
        assert!(self.app.fresh_face_details().is_none());

        // Bad geometry is rejected by the full OCCT precondition, not applied
        // or auto-saved, and the draft remains available for correction.
        self.set_staged_hole_radius("30");
        self.click_text("К предпросмотру правки");
        assert!(self.app.operation.is_some());
        assert!(
            self.app
                .operation
                .as_ref()
                .and_then(OperationDraft::preview_mesh)
                .is_none()
        );
        assert!(!self.contains("Применить к эскизу"));
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        assert_eq!(fs::read(&path).unwrap(), before_disk);

        self.click_text("Назад к эскизу");
        self.set_numeric_text("qc-saved-sketch-first", "4.5");
        self.shot(
            screenshots.then_some(directory),
            "01-saved-sketch-numeric-edit",
        );
        self.click_text("К предпросмотру правки");
        assert!(
            self.app
                .operation
                .as_ref()
                .and_then(OperationDraft::preview_mesh)
                .is_some()
        );
        assert!(self.app.fresh_face_details().is_none());
        assert_eq!(self.app.volume(), Some(initial_volume));
        assert!(!self.app.has_unsaved_changes());
        self.shot(
            screenshots.then_some(directory),
            "02-saved-sketch-valid-preview",
        );
        self.click_text("Назад к эскизу");
        self.click_text("Отменить правку");
        assert_eq!(self.app.camera.eye, original_camera);
        assert!(!self.app.is_sketch_mode());
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        assert_eq!(fs::read(&path).unwrap(), before_disk);

        self.open_history_sketch();
        assert!(
            self.app
                .sketch()
                .unwrap()
                .entities
                .iter()
                .any(|entity| matches!(entity,
            SketchEntity::Circle { radius, .. } if (*radius - 3.25).abs() < 1e-12))
        );
        self.set_staged_hole_radius("4.5");
        self.click_text("К предпросмотру правки");
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        self.click_text("Применить к эскизу");

        let mut expected = original.clone();
        let anchor = "/features/0/profile/sketch/points/3/xy/0";
        let radius = "/features/0/profile/sketch/holes/0/curves/0/radius";
        *expected.pointer_mut(anchor).unwrap() = serde_json::json!(-0.5);
        *expected.pointer_mut(radius).unwrap() = serde_json::json!(4.5);
        assert_eq!(
            self.app.part().unwrap().to_value().unwrap(),
            expected,
            "only the requested literals may change: feature, curve, point and plane data are retained"
        );
        assert_eq!(self.app.part_path.as_deref(), Some(path.as_path()));
        assert!(self.app.has_unsaved_changes());
        assert_eq!(self.app.selected_feature(), Some(0));
        assert_eq!(self.app.part().unwrap().features[0].id, 52);
        assert_eq!(self.app.part().unwrap().features.len(), 1);
        let expected_volume = std::f64::consts::PI * (200.0 - 20.25) * 6.5;
        assert!((self.app.volume().unwrap() - expected_volume).abs() < 1e-6);
        self.shot(
            screenshots.then_some(directory),
            "03-saved-sketch-updated-history",
        );

        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        assert!((self.app.volume().unwrap() - initial_volume).abs() < 1e-8);
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), expected);
        self.key(Key::S, Modifiers::COMMAND);
        let mut reopened = QcApp::new(None);
        reopened.set_recent_path(directory.join("restart-recent.json"));
        reopened.load_part(&path).unwrap();
        assert_eq!(reopened.part().unwrap().to_value().unwrap(), expected);
        assert!((reopened.volume().unwrap() - expected_volume).abs() < 1e-6);
        let mut part = reopened.part().unwrap().clone();
        let mut params = part.parameters.clone();
        params.insert("hole_y".into(), ParamValue::Number(8.0));
        part.set_parameters(params).unwrap();
        let FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            ..
        } = &part.features[0].kind
        else {
            panic!("saved profile must remain analytic")
        };
        assert_eq!(sketch.points[3].xy, [-0.5, 8.0]);
        assert!(matches!(
            sketch.holes[0].curves[0],
            crate::exact_sketch::Curve::Circle { radius: 4.5, .. }
        ));
        assert!((part.evaluate().unwrap().volume() - expected_volume).abs() < 1e-6);

        self.key(Key::S, Modifiers::NONE);
        self.pass(vec![Event::Text("export.step".into())]);
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(self.app.dialog, Dialog::ExportStep);
        self.click_text("Экспортировать");
        let solids = crate::io::read_step(
            &mut fs::File::open(directory.join("editable-history-sketch.step")).unwrap(),
        )
        .unwrap();
        assert_eq!(solids.len(), 1);
        assert!((solids[0].volume() - expected_volume).abs() < 1e-6);
    }
}

#[test]
fn workbench_saved_sketch_changes_only_numeric_literals_with_real_history() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1200, 850, None).reopen_saved_sketch_workflow(&dir.0, false);
}

#[test]
#[ignore = "explicit screenshot and export proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_saved_sketch_reopen_screenshots_and_exports() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output path"));
    fs::create_dir_all(&dir).unwrap();
    WorkbenchTest::new(1440, 900, Some(Proof::new())).reopen_saved_sketch_workflow(&dir, true);
}

#[test]
fn workbench_saved_sketch_rejects_failure_in_a_later_history_step() {
    let dir = GuardFixture::new();
    let path = dir.path("history-dependent-sketch.json");
    save_exact_sketch_for_reopening(&path);
    let mut before = Part::from_file(&path).unwrap();
    // Starts entirely in solid material, then falls entirely inside the
    // enlarged opening. The target edit succeeds, this dependent step fails.
    let at = before.features.len();
    history::stage(
        &mut before,
        HistoryCommand::Add {
            at,
            kind: FeatureKind::Box {
                size: [0.2; 3],
                at: [7.0, -3.0, 7.0],
                mode: Mode::Intersect,
            },
        },
    )
    .unwrap();
    fs::write(&path, before.to_json().unwrap()).unwrap();
    let initial = before.evaluate().unwrap().volume();
    assert!(initial > 0.0);
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.app.set_recent_path(dir.path("dependency-recent.json"));
    test.app.load_part(&path).unwrap();
    test.idle();
    test.open_history_sketch();
    test.set_staged_hole_radius("5.5");
    test.click_text("К предпросмотру правки");
    assert!(test.contains("Предпросмотр правки"));
    assert!(
        test.app
            .operation
            .as_ref()
            .and_then(OperationDraft::preview_mesh)
            .is_none()
    );
    assert!(!test.contains("Применить к эскизу"));
    assert_eq!(
        test.app.part().unwrap().to_value().unwrap(),
        before.to_value().unwrap()
    );
    assert!((test.app.volume().unwrap() - initial).abs() < 1e-8);
    assert!(!test.app.has_unsaved_changes());
}

#[test]
fn workbench_legacy_extrude_does_not_offer_saved_exact_sketch_edit() {
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.app
        .load_part_str(
            r#"{
        "schema_version":2,"name":"Старый профиль","units":"mm","next_feature_id":8,
        "features":[{"id":7,"name":"Старое выдавливание","type":"extrude","mode":"add","height":3,
          "profile":{"type":"polygon","points":[[-5,-5],[5,-5],[5,5],[-5,5]]}}]
    }"#,
        )
        .unwrap();
    test.idle();
    assert!(!test.contains("Редактировать эскиз"));
    assert!(
        test.contains(
            "Исходный профиль не относится к точным SketchV1. Доступны параметры операции."
        )
    );
    assert!(test.contains("Высота, мм"));
}

#[test]
fn workbench_saved_sketch_edit_roundtrips_an_actual_browser_part_document() {
    use crate::document::Document;

    let fixture = GuardFixture::new();
    let path = fixture.path("browser-edit.qcad.json");
    // Actual browser-generated geometry, with non-default wrapper fields
    // and formulas added here to prove they survive native sketch editing.
    let mut source: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/browser-circle-edit.qcad.json"
    ))
    .unwrap();
    source["name"] = serde_json::json!("Контроль обмена");
    source["root"] = serde_json::json!(7);
    source["next_component_id"] = serde_json::json!(19);
    source["next_instance_id"] = serde_json::json!(11);
    source["parameters"] = serde_json::json!({"project_note":"2+2"});
    source["components"][0]["id"] = serde_json::json!(7);
    source["components"][0]["name"] = serde_json::json!("Исходный компонент");
    let part = &mut source["components"][0]["body"]["part"];
    part["parameters"] = serde_json::json!({"thick":5.0,"hole_y":-2.0});
    part["features"][0]["height"] = serde_json::json!("thick");
    part["features"][0]["profile"]["sketch"]["points"][0]["xy"][1] = serde_json::json!("hole_y");
    fs::write(&path, serde_json::to_string(&source).unwrap()).unwrap();
    let before_disk = fs::read(&path).unwrap();
    let (wrapped_before, _) = Document::open_project(&path).unwrap();
    let before: serde_json::Value =
        serde_json::from_str(&wrapped_before.to_json().unwrap()).unwrap();

    let mut test = WorkbenchTest::new(1200, 850, None);
    test.app.set_recent_path(fixture.path("recent.json"));
    test.app.load_part(&path).unwrap();
    test.idle();
    let source_volume = test.app.volume().unwrap();
    test.click_text("01 Эскиз");
    test.click_text("Редактировать эскиз");
    test.click_sketch([7.0, -2.0]);
    assert!(test.contains("hole_y = -2"));
    test.set_numeric_text("qc-saved-sketch-first", "8,25");
    test.click_text("Точка №1");
    test.click_text("Радиус окружности №1");
    test.set_numeric_text("qc-saved-sketch-first", "7.25");
    test.click_text("К предпросмотру правки");
    assert!(
        test.app
            .operation
            .as_ref()
            .and_then(OperationDraft::preview_mesh)
            .is_some()
    );
    assert_eq!(test.app.volume(), Some(source_volume));
    assert_eq!(fs::read(&path).unwrap(), before_disk);

    test.click_text("Применить к эскизу");
    assert!(test.app.has_unsaved_changes());
    assert_eq!(test.app.part_path.as_deref(), Some(path.as_path()));
    let final_volume = (56.0 * 30.0 - std::f64::consts::PI * 7.25_f64.powi(2)) * 5.0;
    assert!((test.app.volume().unwrap() - final_volume).abs() < 1e-6);
    assert_eq!(fs::read(&path).unwrap(), before_disk);
    test.key(Key::S, Modifiers::COMMAND);
    assert!(!test.app.has_unsaved_changes(), "{:?}", test.app.status());

    let (wrapped_after, _) = Document::open_project(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&wrapped_after.to_json().unwrap()).unwrap();
    let mut expected = before;
    let sketch = &mut expected["components"][0]["body"]["part"]["features"][0]["profile"]["sketch"];
    sketch["points"][0]["xy"][0] = serde_json::json!(8.25);
    sketch["holes"][0]["curves"][0]["radius"] = serde_json::json!(7.25);
    assert_eq!(
        saved, expected,
        "wrapper, counters, all IDs, plane and formulas are unchanged"
    );

    let mut reopened = QcApp::new(None);
    reopened.set_recent_path(fixture.path("reopened-recent.json"));
    reopened.load_part(&path).unwrap();
    assert_eq!(reopened.part().unwrap().features[0].id, 1);
    assert!((reopened.volume().unwrap() - final_volume).abs() < 1e-6);
    reopened.set_parameter("thick", "7").unwrap();
    assert!((reopened.volume().unwrap() - final_volume / 5.0 * 7.0).abs() < 1e-6);
}

#[path = "sketch_edit/alignment_test.rs"]
mod alignment;

#[path = "sketch_edit/relations_test.rs"]
mod relation_authoring;

#[path = "sketch_dimensions/test.rs"]
mod dimensions;

#[path = "sketch_slot_test.rs"]
mod straight_slot;

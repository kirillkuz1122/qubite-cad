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
            self.app.save_path = path.to_string_lossy().to_string();
            self.key(Key::S, Modifiers::COMMAND);
            assert_eq!(self.app.dialog, Dialog::SaveAs);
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

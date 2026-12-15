//! Headless tests composite both routes through the actual egui WGPU renderer.
use std::sync::mpsc;

use eframe::egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use egui::epaint::{ClippedPrimitive, ImageDelta, Primitive, mutex::RwLock};

use super::*;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const LEGACY_ID: egui::TextureId = egui::TextureId::Managed(1000);

fn test_state() -> Option<RenderState> {
    test_state_with_limits(wgpu::Limits::default())
}

fn test_state_with_limits(required_limits: wgpu::Limits) -> Option<RenderState> {
    let descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    let instance = wgpu::Instance::new(descriptor);
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    let Some(adapter) = adapters.first().cloned() else {
        assert_ne!(
            std::env::var("QUBITE_CAD_REQUIRE_WGPU_TEST").as_deref(),
            Ok("1"),
            "CI requires an actual wgpu adapter for the native viewport tests"
        );
        return None;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("direct-viewport-probe"),
        required_limits,
        ..Default::default()
    }))
    .expect("request test device");
    let renderer = Arc::new(RwLock::new(Renderer::new(
        &device,
        FORMAT,
        RendererOptions {
            dithering: false,
            ..Default::default()
        },
    )));
    Some(RenderState {
        adapter,
        available_adapters: adapters,
        instance,
        device,
        queue,
        target_format: FORMAT,
        renderer,
    })
}

fn fixture() -> (MeshData, Camera) {
    let part =
        crate::part::Part::from_json(include_str!("../../examples/parts/flange_rounded.json"))
            .expect("fixture");
    let solid = part.evaluate().expect("build");
    let [min, max] = solid.bounding_box();
    let mut camera = Camera::new();
    camera.fit((
        [min.x as f32, min.y as f32, min.z as f32],
        [max.x as f32, max.y as f32, max.z as f32],
    ));
    (MeshData::from_solid(&solid, 0.1).expect("mesh"), camera)
}

fn screen(state: &RenderState, size: (u32, u32)) -> wgpu::Texture {
    state.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("egui-test-screen"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn legacy_upload(
    state: &RenderState,
    old: &mut OffscreenRenderer,
    mesh: &MeshData,
    camera: &Camera,
) {
    let bytes = old.render(mesh, camera).expect("old readback");
    let (w, h) = old.size();
    let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &bytes);
    state.renderer.write().update_texture(
        &state.device,
        &state.queue,
        LEGACY_ID,
        &ImageDelta::full(image, egui::TextureOptions::LINEAR),
    );
}

fn paint(state: &RenderState, output: &wgpu::TextureView, size: (u32, u32), id: egui::TextureId) {
    let rect =
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size.0 as f32, size.1 as f32));
    let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
    let mut quad = egui::epaint::Mesh::with_texture(id);
    quad.add_rect_with_uv(rect, uv, egui::Color32::WHITE);
    let primitives = [ClippedPrimitive {
        clip_rect: rect,
        primitive: Primitive::Mesh(quad),
    }];
    let descriptor = ScreenDescriptor {
        size_in_pixels: [size.0, size.1],
        pixels_per_point: 1.0,
    };
    let mut encoder = state.device.create_command_encoder(&Default::default());
    let mut painter = state.renderer.write();
    let buffers = painter.update_buffers(
        &state.device,
        &state.queue,
        &mut encoder,
        &primitives,
        &descriptor,
    );
    {
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: output,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        painter.render(&mut pass.forget_lifetime(), &primitives, &descriptor);
    }
    state
        .queue
        .submit(buffers.into_iter().chain([encoder.finish()]));
}

fn capture(state: &RenderState, output: &wgpu::Texture) -> Vec<u8> {
    let packed = output.width() * 4;
    let stride =
        packed.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = state.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-canvas-readback"),
        size: u64::from(stride) * u64::from(output.height()),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = state.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(output.height()),
            },
        },
        output.size(),
    );
    state.queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    let (sender, receiver) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    state
        .device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wait for screen");
    receiver.recv().expect("map callback").expect("map output");
    let pixels = slice
        .get_mapped_range()
        .expect("read output")
        .chunks_exact(stride as usize)
        .flat_map(|row| row[..packed as usize].iter().copied())
        .collect();
    buffer.unmap();
    pixels
}

fn present_direct(
    test: &mut DirectViewport,
    mesh: &MeshData,
    camera: &Camera,
    size: (u32, u32),
) -> egui::TextureId {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        match test
            .present(mesh, camera, size)
            .expect("direct presentation")
        {
            Present::Submitted(_) => return test.id().expect("registered texture"),
            Present::Wait(delay) => std::thread::sleep(delay),
        }
        assert!(Instant::now() < until, "direct presentation did not resume");
    }
}

#[test]
fn same_device_canvas_matches_legacy_colors_and_releases_id() {
    let Some(state) = test_state() else {
        eprintln!("skip: no wgpu adapter");
        return;
    };
    let (mesh, mut camera) = fixture();
    let size = (321, 177); // padded readback rows
    let mut old =
        OffscreenRenderer::test_readback_on_state(size.0, size.1, &state).expect("legacy target");
    let canvas = screen(&state, size);
    let view = canvas.create_view(&Default::default());
    let mut direct = DirectViewport::new(state.clone());
    legacy_upload(&state, &mut old, &mesh, &camera);
    paint(&state, &view, size, LEGACY_ID);
    let legacy = capture(&state, &canvas);

    let id = present_direct(&mut direct, &mesh, &camera, size);
    paint(&state, &view, size, id);
    let shared = capture(&state, &canvas);
    assert!(
        legacy == shared,
        "same path must preserve gamma and rendered pixels; differing bytes: {}",
        legacy.iter().zip(&shared).filter(|(a, b)| a != b).count()
    );
    assert_eq!(shared.len(), 321 * 177 * 4);
    let (rgba, _) = shared.as_chunks::<4>();
    assert!(rgba.iter().any(|pixel| *pixel != rgba[0]));

    camera.orbit(0.7, 0.21);
    assert_eq!(present_direct(&mut direct, &mesh, &camera, size), id);
    paint(&state, &view, size, id);
    assert_ne!(
        shared,
        capture(&state, &canvas),
        "updated camera should render new pixels"
    );

    let new_size = (397, 240);
    let resized = screen(&state, new_size);
    assert_eq!(present_direct(&mut direct, &mesh, &camera, new_size), id);
    paint(
        &state,
        &resized.create_view(&Default::default()),
        new_size,
        id,
    );
    assert_eq!(capture(&state, &resized).len(), 397 * 240 * 4);
    drop(direct);
    assert!(state.renderer.read().texture(&id).is_none());
}

#[test]
fn validation_scope_pops_when_setup_returns_early() {
    let Some(state) = test_state() else {
        eprintln!("skip: no wgpu adapter");
        return;
    };
    let uncaptured = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recorded = Arc::clone(&uncaptured);
    state.device.on_uncaptured_error(Arc::new(move |_| {
        recorded.fetch_add(1, Ordering::Relaxed);
    }));

    let invalid_target = || {
        state.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("intentional-test-invalid-target"),
            size: wgpu::Extent3d {
                width: 0,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
    };
    let error = validated(&state.device, || {
        let _ = invalid_target();
        Err::<(), _>(CadError::Viewport(
            "test: early return before registration".to_string(),
        ))
    })
    .expect_err("must fail with scoped validation error");
    assert!(error.to_string().contains("wgpu direct target"));
    assert_eq!(uncaptured.load(Ordering::Relaxed), 0);

    // The test handler must receive a second error outside the scope.
    // An orphaned scope would swallow it.
    let _ = invalid_target();
    assert_eq!(uncaptured.load(Ordering::Relaxed), 1);
    validated(&state.device, || Ok(())).expect("subsequent scope is clean");
}

#[test]
fn ui_falls_back_when_shared_device_cannot_fit_canvas() {
    let limits = wgpu::Limits {
        max_texture_dimension_2d: 256,
        ..Default::default()
    };
    let Some(state) = test_state_with_limits(limits) else {
        eprintln!("skip: no wgpu adapter");
        return;
    };
    assert_eq!(state.device.limits().max_texture_dimension_2d, 256);

    let mut app = super::super::QcApp::new(None);
    app.load_part_str(include_str!("../../examples/parts/flange_rounded.json"))
        .expect("fixture");
    app.direct_viewport = Some(DirectViewport::new(state));
    app.ui_pass();
    assert!(
        app.direct_viewport.is_none(),
        "must stop using a device that cannot fit canvas"
    );
    assert!(
        app.texture.is_some(),
        "legacy renderer must present the same scene on fallback"
    );
}

fn cpu_ticks() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let (_, fields) = stat.rsplit_once(')')?;
    let mut t = fields.split_whitespace().skip(11);
    Some(t.next()?.parse::<u64>().ok()? + t.next()?.parse::<u64>().ok()?)
}

#[test]
#[ignore = "software-GPU timing probe; invoke explicitly"]
fn bench_direct_viewport() {
    let Some(state) = test_state() else {
        eprintln!("skip: no wgpu adapter");
        return;
    };
    let (mesh, camera) = fixture();
    let size = (640, 448);
    let mut old =
        OffscreenRenderer::test_readback_on_state(size.0, size.1, &state).expect("legacy target");
    let direct = OffscreenRenderer::new_shared(size.0, size.1, &state).expect("native target");
    let id = state.renderer.write().register_native_texture(
        &state.device,
        direct.presentation_view().unwrap(),
        wgpu::FilterMode::Linear,
    );
    let output = screen(&state, size);
    let view = output.create_view(&Default::default());
    let run = |old: &mut OffscreenRenderer, cam: &Camera, shared: bool| {
        let t = Instant::now();
        if shared {
            direct.submit_shared(&mesh, cam).unwrap();
            paint(&state, &view, size, id);
        } else {
            legacy_upload(&state, old, &mesh, cam);
            paint(&state, &view, size, LEGACY_ID);
        }
        let ui = t.elapsed();
        state
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("wait for measured frame");
        (ui, t.elapsed())
    };

    for shared in [false, true] {
        let mut cam = camera;
        for _ in 0..3 {
            run(&mut old, &cam, shared);
        }
        let begin_ticks = cpu_ticks();
        let mut host = Vec::new();
        let mut complete = Vec::new();
        for _ in 0..64 {
            cam.orbit(0.035, -0.003);
            let (ui, total) = run(&mut old, &cam, shared);
            host.push(ui);
            complete.push(total);
        }
        let ticks = begin_ticks
            .zip(cpu_ticks())
            .map(|(start, end)| end.saturating_sub(start));
        let p95 = |mut samples: Vec<Duration>| {
            samples.sort_unstable();
            samples[60]
        };
        println!(
            "{} | {} | {}x{} | {} tris | host p95 {:.2?} | complete p95 {:.2?} | process CPU ticks {:?}",
            direct.adapter_info(),
            if shared { "shared" } else { "readback" },
            size.0,
            size.1,
            mesh.triangle_count(),
            p95(host),
            p95(complete),
            ticks
        );
    }
}

#[test]
fn studio_draft_presents_directly_without_committing_and_clears_on_cancel() {
    use super::super::{QcApp, StudioOperation};

    let Some(state) = test_state() else {
        eprintln!("skip: no wgpu adapter");
        return;
    };
    let mut app = QcApp::new(None);
    app.direct_viewport = Some(DirectViewport::new(state));
    app.start_studio_operation(StudioOperation::Box);
    assert!(
        app.part().is_none(),
        "draft must not create a committed document"
    );
    assert!(
        app.mesh().is_none(),
        "draft must use the preview mesh, not a document mesh"
    );
    app.ui_pass();
    assert!(
        app.direct_viewport
            .as_ref()
            .and_then(DirectViewport::id)
            .is_some()
    );
    assert!(
        app.texture.is_none(),
        "native draft must not use a CPU texture"
    );
    assert_eq!(app.frame_camera, Some(app.camera));
    assert_ne!(app.view_size, (0, 0));

    app.cancel_studio_operation();
    app.ui_pass();
    assert!(
        app.frame_camera.is_none(),
        "cancelled draft must not remain painted or pickable"
    );
    assert!(app.part().is_none());
}

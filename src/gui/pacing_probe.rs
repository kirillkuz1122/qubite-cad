//! Реальная headless-проверка перетаскивания и симуляция темпа.

use super::*;
use std::thread;

fn frame(app: &mut QcApp, ctx: &egui::Context, epoch: Instant, events: Vec<egui::Event>) -> bool {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(640.0, 480.0),
        )),
        time: Some(epoch.elapsed().as_secs_f64()),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        app.viewport_panel(ui);
    });
    let presented = app.texture.as_ref().is_some_and(|texture| {
        output
            .textures_delta
            .set
            .iter()
            .any(|(id, _)| *id == texture.id())
    });
    output.textures_delta.clear();
    presented
}

/// Повторяем один сценарий на измеренных временах рабочих кадров;
/// одинаковая подача ввода, симулированный планировщик, без теста на FPS.
fn replay(costs: &[Duration], adaptive: bool) -> usize {
    let mut pacer = super::super::frame_pacer::FramePacer::default();
    let epoch = Instant::now();
    let until = Duration::from_secs(3);
    let tick = Duration::from_nanos(16_666_667);
    let old_pause = Duration::from_millis(150);
    let mut t = Duration::ZERO;
    let mut legacy_ready_at = Duration::ZERO;
    let mut rendered = 0;
    while t < until {
        let ready = if adaptive {
            pacer.decision(true, epoch + t) == FrameDecision::Render
        } else {
            t >= legacy_ready_at
        };
        if ready {
            let cost = costs[rendered % costs.len()];
            if t + cost > until {
                break;
            }
            pacer.record(epoch + t, epoch + t + cost);
            legacy_ready_at = t + cost + old_pause;
            rendered += 1;
            // Ввод не обрабатывается во время синхронного рендера.
            t = ((t + cost).div_duration_f64(tick).ceil() as u32 * tick).max(t + tick);
        } else {
            t += tick;
        }
    }
    rendered
}

#[test]
fn same_input_cost_for_old_and_adaptive_policy() {
    let fast = [Duration::from_millis(5)];
    let slow = [Duration::from_millis(80)];
    let extreme = [Duration::from_millis(400)];
    let adaptive = replay(&fast, true);
    assert!((85..=90).contains(&adaptive), "fast pass: {adaptive}");
    assert!(adaptive > replay(&fast, false));
    assert!(replay(&slow, true) > replay(&slow, false));
    assert!(replay(&extreme, true) <= replay(&extreme, false));
}

#[test]
#[ignore = "wall-clock probe with real software rendering; invoke explicitly"]
fn measure_viewport_drag_pacing() {
    let ctx = egui::Context::default();
    let mut app = QcApp::new(None);
    app.load_part_str(include_str!("../../examples/parts/flange_rounded.json"))
        .expect("fixture");
    assert!(app.mesh().is_some(), "benchmark fixture did not tessellate");
    let epoch = Instant::now();
    if !frame(&mut app, &ctx, epoch, Vec::new()) {
        assert!(
            app.renderer.is_none(),
            "renderer started without presenting"
        );
        eprintln!("skip: no wgpu adapter");
        return;
    }

    // Измеряем интерактивный темп после создания устройства и прогрева.
    thread::sleep(Duration::from_millis(760));
    let start = egui::pos2(320.0, 246.0);
    let key = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let eye = app.camera.eye;
    frame(
        &mut app,
        &ctx,
        epoch,
        vec![egui::Event::PointerMoved(start), key(start, true)],
    );
    let interaction = Instant::now();
    let mut i = 0;
    let mut pos = start;
    let mut costs = Vec::new();
    let mut presented_at = Vec::new();
    while interaction.elapsed() < Duration::from_millis(1_500) {
        i += 1;
        pos = egui::pos2(
            start.x + (i as f32 * 0.13).sin() * 100.0,
            start.y + (i as f32 * 0.09).sin() * 60.0,
        );
        if frame(&mut app, &ctx, epoch, vec![egui::Event::PointerMoved(pos)]) {
            costs.push(app.last_frame.expect("rendered cost"));
            presented_at.push(interaction.elapsed());
        }
        thread::sleep(Duration::from_millis(8));
    }
    assert_ne!(app.camera.eye, eye, "pointer drag did not orbit the camera");
    assert!(!costs.is_empty(), "drag did not present any new texture");

    frame(&mut app, &ctx, epoch, vec![key(pos, false)]);
    thread::sleep(Duration::from_millis(260));
    frame(&mut app, &ctx, epoch, Vec::new());
    assert!(!app.dirty, "last input was not rendered");
    assert!(
        !frame(&mut app, &ctx, epoch, Vec::new()),
        "idle viewport presented another frame"
    );

    let old = replay(&costs, false);
    let new = replay(&costs, true);
    let mut sorted = costs.clone();
    sorted.sort_unstable();
    let mut gaps = presented_at
        .windows(2)
        .map(|w| w[1] - w[0])
        .collect::<Vec<_>>();
    gaps.sort_unstable();
    let p95 = gaps.get(gaps.len() * 95 / 100);
    println!(
        "{} | target {:?} | drag: {} frames / 1.50s | frame work p50 {:.2?}, p95 {:.2?} | presentation gap p95 {:.2?} | replay (3s): old {old}, adaptive {new}",
        app.adapter_info().unwrap_or("?"),
        app.view_size,
        costs.len(),
        sorted[sorted.len() / 2],
        sorted[sorted.len() * 95 / 100],
        p95,
    );
}

//! Pointer-driven straight slot workflow, using the actual native workbench.
use super::*;
use crate::exact_sketch::{Curve, ExactCurve, ExactSketch};

fn exact(part: &Part) -> &ExactSketch {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &part.features[0].kind
    else {
        panic!("expected an exact extrusion")
    };
    sketch
}

fn volume(w: f64, s: f64) -> f64 {
    (80.0 * 50.0 - s * w - std::f64::consts::PI * (w / 2.0).powi(2)) * 5.0
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} != {b}");
}

fn check_slot(sketch: &ExactSketch, w: f64, s: f64, center: [f64; 2]) {
    let (_, slot) = sketch.straight_slot().unwrap();
    assert_eq!(
        (slot.width_mm, slot.spacing_mm, slot.left_center),
        (w, s, center)
    );
    assert_eq!(slot.right_center(), [center[0] + s, center[1]]);
    assert_eq!(sketch.holes.len(), 1);
    assert_eq!(sketch.points.len(), 10);
    assert_eq!(sketch.holes[0].id, slot.hole);
    let analytic = &sketch.resolve().unwrap().holes[0].curves;
    for (i, exact) in analytic.iter().enumerate() {
        assert_eq!(exact.id, slot.curves[i]);
        match exact.geometry {
            ExactCurve::Line { start, end } if i == 0 || i == 2 => close((end - start).length(), s),
            ExactCurve::Arc {
                radius,
                sweep_rad,
                center: got,
                ..
            } if i == 1 || i == 3 => {
                close(radius, w / 2.0);
                close(sweep_rad.abs(), std::f64::consts::PI);
                assert_eq!(
                    got.to_array(),
                    if i == 1 { slot.right_center() } else { center }
                );
            }
            _ => panic!("two exact lines and semicircles, in contour order"),
        }
    }
    assert!(matches!(sketch.holes[0].curves[1], Curve::Arc { .. }));
    assert!(matches!(sketch.holes[0].curves[3], Curve::Arc { .. }));
}

fn has_generic_lock(test: &WorkbenchTest) -> bool {
    let success = test.app.studio.colors().success;
    fn any(shape: &Shape, success: Color32) -> bool {
        match shape {
            Shape::Rect(rect) => rect.fill == success && rect.rect.size() == egui::vec2(10.0, 7.0),
            Shape::Vec(items) => items.iter().any(|shape| any(shape, success)),
            _ => false,
        }
    }
    test.full
        .shapes
        .iter()
        .any(|item| any(&item.shape, success))
}

fn has_preview(test: &WorkbenchTest) -> bool {
    test.app
        .operation
        .as_ref()
        .and_then(OperationDraft::preview_mesh)
        .is_some()
}

fn paint_contains(test: &WorkbenchTest, needle: &str) -> bool {
    fn any(shape: &Shape, needle: &str) -> bool {
        match shape {
            Shape::Text(text) => text.galley.text().contains(needle),
            Shape::Vec(items) => items.iter().any(|shape| any(shape, needle)),
            _ => false,
        }
    }
    test.full.shapes.iter().any(|item| any(&item.shape, needle))
}

impl WorkbenchTest {
    fn draw_slot_plate(&mut self, pictures: Option<&Path>) {
        self.click_text("Создать эскиз");
        self.key(Key::R, Modifiers::NONE);
        self.click_sketch([0.0, 0.0]);
        self.click_sketch([80.0, 50.0]);
        assert_eq!(self.app.sketch().unwrap().entities.len(), 4);
        self.key(Key::F, Modifiers::NONE);
        self.click_text("Прямой паз");
        assert_eq!(self.app.sketch().unwrap().tool, SketchTool::Slot);
        self.click_sketch([25.0, 25.0]);
        self.click_sketch([15.0, 30.0]);
        assert!(paint_contains(self, "Правый центр должен быть правее"));
        assert_eq!(self.app.sketch().unwrap().entities.len(), 4);
        self.click_sketch([55.0, 31.0]); // horizontal, not an implicit angled span
        assert!(paint_contains(self, "3/3"));
        let cursor = self
            .app
            .sketch
            .as_ref()
            .unwrap()
            .to_screen(self.sketch_canvas(), [45.0, 30.0]);
        self.pass(vec![Event::PointerMoved(cursor)]);
        self.shot(pictures, "01-width-preview");
        self.key(Key::Escape, Modifiers::NONE);
        assert_eq!(self.app.sketch().unwrap().entities.len(), 4);
        assert!(self.app.operation.is_none());
        self.click_text("Прямой паз");
        self.click_sketch([25.0, 25.0]);
        self.click_sketch([55.0, 29.0]);
        self.click_sketch([45.0, 30.0]);
        assert_eq!(
            self.app.sketch().unwrap().entities.len(),
            8,
            "{:?}",
            self.app.status()
        );
        assert!(self.contains("W 10 мм") && self.contains("S 30 мм"));
        assert!(self.contains("Внешний контур · степеней свободы: 8"));
        assert!(!self.contains("Эскиз полностью определён"));
        assert!(!has_generic_lock(self), "parameters are not vertex locks");
        self.shot(pictures, "02-exact-slot");
        self.click_text("К предпросмотру");
        assert!(has_preview(self), "{:?}", self.app.status());
        self.shot(pictures, "03-extruded-slot-preview");
        self.click_text("Применить");
        close(self.app.volume().unwrap(), volume(10.0, 30.0));
        check_slot(exact(self.app.part().unwrap()), 10.0, 30.0, [25.0, 25.0]);
    }

    fn edit_slot_from_file(&mut self, path: &Path) {
        let mut reopened = QcApp::new(None);
        reopened.set_recent_path(path.with_file_name("reopened-recents.json"));
        reopened.load_part(path).unwrap();
        self.app = reopened;
        self.idle();
        self.click_text("01 Выдавить");
        self.click_text("Редактировать эскиз");
        assert!(self.app.editing_saved_sketch());
        assert!(self.contains("Параметры паза"));
    }

    fn slot_round_trip(&mut self, root: &Path, pictures: Option<&Path>) {
        self.draw_slot_plate(pictures);
        let path = root.join("slot-80x50.json");
        self.app.set_recent_path(root.join("create-recents.json"));
        self.key(Key::S, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::SaveAs);
        self.app.save_as_path = path.display().to_string();
        self.click_text("Сохранить");
        let initial = fs::read(&path).unwrap();
        if pictures.is_some() {
            fs::write(root.join("slot-W10-S30.json"), &initial).unwrap();
        }
        self.edit_slot_from_file(&path);
        assert_eq!(self.app.undo_count(), 0);
        let before = self.app.part().unwrap().to_value().unwrap();
        let (id, old) = exact(self.app.part().unwrap()).straight_slot().unwrap();

        // Generic D on a cap redirects to the slot, not an independent R.
        self.key(Key::D, Modifiers::NONE);
        self.click_sketch([60.0, 25.0]);
        assert!(self.contains("Полная ширина W"));
        assert!(!self.contains("Радиус дуги · щёлкните, где поставить R"));
        self.shot(pictures, "04-reopened-slot-parameters");
        self.set_numeric_text("qc-slot-w", "14");
        self.set_numeric_text("qc-slot-s", "48");
        let count = self.app.undo_count();
        let opening_entities = self.app.sketch().unwrap().entities.clone();
        self.key(Key::Enter, Modifiers::NONE);
        assert!(paint_contains(self, "не касаясь края"));
        assert!(!paint_contains(self, "invalid parameter"));
        assert_eq!(self.app.sketch().unwrap().entities, opening_entities);
        assert_eq!(self.app.undo_count(), count);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), before);
        assert_eq!(fs::read(&path).unwrap(), initial);
        assert!(self.app.operation.is_none());
        self.shot(pictures, "05-edge-contact-rejected");
        self.set_numeric_text("qc-slot-s", "40");
        self.click_text("Проверить параметры в эскизе");
        assert!(self.contains("W 14 мм") && self.contains("S 40 мм"));
        assert!(self.contains("Габарит S + W: 54 мм"));
        assert!(!has_generic_lock(self));
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), before);
        // Both sizes were staged as one sketch-local operation.
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains("W 10 мм") && self.contains("S 30 мм"));
        self.key(Key::Y, Modifiers::COMMAND);
        assert!(self.contains("W 14 мм") && self.contains("S 40 мм"));
        self.shot(pictures, "06-two-sizes-staged");
        self.click_text("К 3D-предпросмотру паза");
        assert!(has_preview(self), "{:?}", self.app.status());
        assert!(self.contains("Предпросмотр изменения паза"));
        assert_eq!(fs::read(&path).unwrap(), initial);
        self.shot(pictures, "07-resized-3d-preview");
        self.click_text("Применить параметры паза");
        assert_eq!(self.app.undo_count(), count + 1);
        let part = self.app.part().unwrap();
        assert_eq!(part.features[0].id, 1);
        let (updated_id, new) = exact(part).straight_slot().unwrap();
        assert_eq!(
            (updated_id, new.hole, new.curves, new.points),
            (id, old.hole, old.curves, old.points)
        );
        check_slot(exact(part), 14.0, 40.0, [25.0, 25.0]);
        close(self.app.volume().unwrap(), volume(14.0, 40.0));
        let after = part.to_value().unwrap();
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), before);
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), after);
        self.key(Key::S, Modifiers::COMMAND);
        let reopened = Part::from_file(&path).unwrap();
        assert_eq!(reopened.to_value().unwrap(), after);
        check_slot(exact(&reopened), 14.0, 40.0, [25.0, 25.0]);

        let step = root.join("slot-W14-S40.step");
        self.key(Key::E, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::ExportStep);
        self.app.step_path = step.display().to_string();
        self.click_text("Экспортировать");
        let text = fs::read_to_string(&step).unwrap();
        assert_eq!(
            text.lines()
                .filter(|line| line.contains("CYLINDRICAL_SURFACE") && line.ends_with(",7.);"))
                .count(),
            2
        );
        let solids = crate::io::read_step(&mut fs::File::open(step).unwrap()).unwrap();
        assert_eq!(solids.len(), 1);
        close(solids[0].volume(), volume(14.0, 40.0));
    }
}

#[test]
fn workbench_straight_slot_creates_reopens_edits_and_exports_exact_caps() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1366, 840, None).slot_round_trip(&dir.0, None);
}

#[test]
fn workbench_straight_slot_validates_hidden_dependents_and_can_relocate() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.draw_slot_plate(None);
    let plain = test.app.part().unwrap().clone();
    let relocation = dir.path("relocation.json");
    fs::write(&relocation, plain.to_json().unwrap()).unwrap();
    test.edit_slot_from_file(&relocation);
    test.click_text("Параметры паза");
    test.set_numeric_text("qc-slot-x", "22");
    test.set_numeric_text("qc-slot-y", "27");
    test.click_text("Проверить параметры в эскизе");
    test.click_text("К 3D-предпросмотру паза");
    assert!(has_preview(&test));
    test.click_text("Применить параметры паза");
    check_slot(exact(test.app.part().unwrap()), 10.0, 30.0, [22.0, 27.0]);

    let mut with_tail = plain;
    history::stage(
        &mut with_tail,
        HistoryCommand::Add {
            at: 1,
            kind: FeatureKind::Box {
                size: [1.0; 3],
                at: [63.0, 25.0, 2.0],
                mode: Mode::Intersect,
            },
        },
    )
    .unwrap();
    assert!(with_tail.evaluate().unwrap().volume() > 0.0);
    with_tail.rollback = Some(1);
    let marked = dir.path("hidden-dependent-slot.json");
    fs::write(&marked, with_tail.to_json().unwrap()).unwrap();
    let bytes = fs::read(&marked).unwrap();
    test.edit_slot_from_file(&marked);
    test.click_text("Параметры паза");
    test.set_numeric_text("qc-slot-s", "40");
    test.click_text("Проверить параметры в эскизе");
    assert!(test.contains("S 40 мм"));
    test.click_text("К 3D-предпросмотру паза");
    assert!(!has_preview(&test));
    assert!(paint_contains(&test, "Правка паза нарушает полную историю"));
    assert_eq!(test.app.undo_count(), 0);
    assert!(!test.app.has_unsaved_changes());
    assert_eq!(
        test.app.part().unwrap().to_json().unwrap(),
        with_tail.to_json().unwrap()
    );
    assert_eq!(fs::read(&marked).unwrap(), bytes);
}

#[test]
#[ignore = "explicit WGPU slot proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_straight_slot_wgpu_proof() {
    let out =
        PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output directory"));
    fs::create_dir_all(&out).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).slot_round_trip(&out, Some(&out));
}

#[test]
fn workbench_straight_slot_does_not_consume_outer_d_or_renumber_mixed_edits() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.draw_slot_plate(None);
    let path = dir.path("outer-d.json");
    fs::write(&path, test.app.part().unwrap().to_json().unwrap()).unwrap();
    let old = exact(test.app.part().unwrap()).straight_slot().unwrap();
    test.edit_slot_from_file(&path);
    test.click_text("Параметры паза");
    test.set_numeric_text("qc-slot-w", "12,5");
    test.click_text("Проверить параметры в эскизе");
    test.key(Key::D, Modifiers::NONE);
    test.click_sketch([40.0, 0.0]);
    test.click_sketch([40.0, -16.0]);
    assert!(
        test.ctx
            .memory(|m| m.has_focus(egui::Id::unique("qc-dimension-value")))
    );
    test.pass(vec![Event::Text("84".into())]);
    test.key(Key::Enter, Modifiers::NONE);
    assert!(test.contains("84 мм") && test.contains("W 12.5 мм"));
    test.key(Key::Enter, Modifiers::NONE);
    assert!(has_preview(&test), "{:?}", test.app.status());
    test.click_text("Применить параметры паза");
    let sketch = exact(test.app.part().unwrap());
    let (id, new) = sketch.straight_slot().unwrap();
    assert_eq!(
        (id, new.hole, new.curves, new.points),
        (old.0, old.1.hole, old.1.curves, old.1.points)
    );
    check_slot(sketch, 12.5, 30.0, [25.0, 25.0]);
    let lower = sketch.resolve().unwrap().outer.curves[0].geometry;
    let ExactCurve::Line { start, end } = lower else {
        panic!("bottom edge")
    };
    close((end.x - start.x).abs(), 84.0);
    assert_eq!(test.app.undo_count(), 1);
}

#[test]
fn workbench_straight_slot_unfinished_input_and_unsupported_profiles_stay_local() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.click_text("Создать эскиз");
    test.click_text("Прямой паз");
    assert!(paint_contains(&test, "Сначала замкните"));
    test.key(Key::R, Modifiers::NONE);
    test.click_sketch([0.0, 0.0]);
    test.click_sketch([80.0, 50.0]);
    test.click_text("Прямой паз");
    test.set_numeric_text("qc-slot-x", "25");
    test.set_numeric_text("qc-slot-y", "25");
    test.key(Key::Enter, Modifiers::NONE);
    assert!(paint_contains(&test, "2/3"));
    assert!(test.app.operation.is_none());
    test.set_numeric_text("qc-slot-s", "30");
    test.click_text("Задать расстояние S");
    assert!(paint_contains(&test, "3/3"));
    test.key(Key::Z, Modifiers::COMMAND);
    assert!(paint_contains(&test, "2/3"));
    assert_eq!(test.app.sketch().unwrap().entities.len(), 4);
    test.key(Key::Escape, Modifiers::NONE);
    test.key(Key::C, Modifiers::NONE);
    test.click_sketch([15.0, 15.0]);
    test.click_sketch([19.0, 15.0]);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 5);
    test.click_text("Прямой паз");
    assert!(paint_contains(&test, "без других отверстий"));
    assert_eq!(test.app.sketch().unwrap().entities.len(), 5);
    assert!(test.app.operation.is_none());
}

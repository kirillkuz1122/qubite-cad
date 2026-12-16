//! Real input and CAD transactions. No direct calls to dimension mutators.
use super::*;
use crate::exact_sketch::{Curve, ExactSketch};

const FIELD: &str = "qc-dimension-value";
const LOCKED: &str = "Эскиз полностью определён";

fn exact(part: &Part) -> &ExactSketch {
    match &part.features[0].kind {
        FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            ..
        } => sketch,
        _ => panic!("expected a persisted SketchV1 extrusion"),
    }
}

fn is_preview(test: &WorkbenchTest) -> bool {
    test.app
        .operation
        .as_ref()
        .and_then(OperationDraft::preview_mesh)
        .is_some()
}

impl WorkbenchTest {
    fn begin_plate(&mut self) {
        self.click_text("Создать эскиз");
        self.key(Key::R, Modifiers::NONE);
        self.click_sketch([0.35, -0.45]);
        self.click_sketch([37.3, 22.4]);
        assert_eq!(self.app.sketch().unwrap().entities.len(), 4);
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 2"));
        assert!(!self.contains(LOCKED));
    }

    fn submit_mm(&mut self, text: &str) {
        assert!(
            self.ctx
                .memory(|memory| memory.has_focus(egui::Id::unique(FIELD))),
            "value must be focused automatically; status: {:?}, error: {:?}",
            self.app.status(),
            self.app.sketch.as_ref().and_then(|s| s.message.as_deref())
        );
        self.pass(vec![Event::Text(text.to_string())]);
        self.key(Key::Enter, Modifiers::NONE);
    }

    fn place_dimension(&mut self, pick: [f64; 2], label: [f64; 2], value: &str) {
        self.click_sketch(pick);
        self.click_sketch(label);
        self.submit_mm(value);
        assert!(
            self.app
                .sketch
                .as_ref()
                .is_some_and(|s| s.message.is_none()),
            "{}",
            self.app
                .sketch
                .as_ref()
                .and_then(|s| s.message.as_deref())
                .unwrap_or("unexpected preview")
        );
        assert!(self.app.operation.is_none());
    }

    fn plate_points(&self, width: f64, height: f64) {
        let points = [[0.0, 0.0], [width, 0.0], [width, height], [0.0, height]];
        let entities = &self.app.sketch().unwrap().entities;
        for i in 0..4 {
            assert_eq!(
                entities[i],
                SketchEntity::Line {
                    p0: points[i],
                    p1: points[(i + 1) % 4]
                }
            );
        }
    }

    fn edit_by_label(&mut self, text: &str) {
        let at = self
            .text_point(text)
            .unwrap_or_else(|| panic!("missing visible dimension {text}"));
        self.click(at);
        self.click(at);
        assert!(
            self.ctx
                .memory(|memory| memory.has_focus(egui::Id::unique(FIELD))),
            "double click should open {text}"
        );
    }

    fn save_and_reopen_plate(&mut self, dir: &Path) -> PathBuf {
        let path = dir.join("driving-plate.json");
        self.app.set_recent_path(dir.join("dimension-recent.json"));
        self.key(Key::S, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::SaveAs);
        self.app.save_as_path = path.display().to_string();
        self.click_text("Сохранить");
        let mut reopened = QcApp::new(None);
        reopened.set_recent_path(dir.join("restarted-recents.json"));
        reopened.load_part(&path).unwrap();
        self.app = reopened;
        self.idle();
        self.click_text("01 Выдавить");
        self.click_text("Редактировать эскиз");
        assert!(self.app.editing_saved_sketch());
        path
    }

    fn driving_plate(&mut self, dir: &Path, screenshots: bool) {
        let shots = screenshots.then_some(dir);
        self.begin_plate();
        self.shot(shots, "01-rough-rectangle");
        self.click_sketch([18.0, 0.0]);
        self.click_sketch([18.0, -13.0]);
        self.shot(shots, "02-dimension-inline");
        self.submit_mm("48");
        assert!(self.contains("48 мм"));
        assert!(self.contains("Степеней свободы: 1"));
        self.plate_points(48., 22.);
        self.shot(shots, "03-width-propagated");
        self.place_dimension([48., 11.], [64., 11.], "56/2");
        self.plate_points(48., 28.);
        assert!(self.contains(LOCKED));
        self.shot(shots, "04-fully-constrained");
        self.key(Key::Z, Modifiers::COMMAND);
        self.plate_points(48., 22.);
        assert!(self.contains("Степеней свободы: 1"));
        self.key(Key::Y, Modifiers::COMMAND);
        self.plate_points(48., 28.);
        assert!(self.contains(LOCKED));

        // Opposite side already follows the lower edge. A redundant driver
        // would overconstrain the sketch, not make it more precise.
        self.click_sketch([24., 28.]);
        self.click_sketch([24., 40.]);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|s| s.contains("уже следует"))
        );
        self.plate_points(48., 28.);
        assert!(!self.ctx.memory(|m| m.has_focus(egui::Id::unique(FIELD))));
        self.key(Key::Escape, Modifiers::NONE);
        self.edit_by_label("48 мм");
        self.submit_mm("0");
        self.plate_points(48., 28.);
        assert!(self.app.operation.is_none());
        self.submit_mm("50,5");
        self.plate_points(50.5, 28.);
        assert!(self.contains("50.5 мм"));
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self), "{:?}", self.app.status());
        self.shot(shots, "05-occt-preview");
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - 50.5 * 28.0 * 5.0).abs() < 1.0e-6);
        let path = self.save_and_reopen_plate(dir);
        let before = self.app.part().unwrap().to_value().unwrap();
        let original_bytes = fs::read(&path).unwrap();
        let sketch = exact(self.app.part().unwrap());
        assert_eq!(sketch.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
        assert_eq!(sketch.relations.as_ref().unwrap().items.len(), 7);
        assert!(self.contains("28 мм") && self.contains("50.5 мм"));
        self.shot(shots, "06-reopened-drivers");
        self.edit_by_label("50.5 мм");
        self.submit_mm("60");
        self.plate_points(60., 28.);
        self.click_text("28 мм");
        self.submit_mm("32");
        self.plate_points(60., 32.);
        self.key(Key::Z, Modifiers::COMMAND);
        self.plate_points(60., 28.);
        self.key(Key::Y, Modifiers::COMMAND);
        self.plate_points(60., 32.);
        assert!(self.contains(LOCKED));
        self.shot(shots, "07-batch-reedit");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self), "{:?}", self.app.status());
        assert!(self.contains("Предпросмотр размеров"));
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), before);
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self), "explicit confirmation is required");
        self.click_text("Применить размеры");
        assert!((self.app.volume().unwrap() - 60.0 * 32.0 * 5.0).abs() < 1.0e-6);
        let after = self.app.part().unwrap().to_value().unwrap();
        assert_ne!(after, before);
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), before);
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), after);
        self.key(Key::S, Modifiers::COMMAND);
        let final_part = Part::from_file(&path).unwrap();
        assert_eq!(final_part.to_value().unwrap(), after);
        assert_eq!(
            exact(&final_part)
                .constraint_state(&[])
                .unwrap()
                .degrees_of_freedom,
            0
        );
        assert_eq!(
            exact(&final_part).relations.as_ref().unwrap().items.len(),
            7
        );
    }

    fn driving_bore(&mut self, dir: &Path, screenshots: bool) {
        let shots = screenshots.then_some(dir);
        self.begin_plate();
        self.place_dimension([18., 0.], [18., -14.], "48");
        self.place_dimension([48., 11.], [65., 11.], "28");
        self.key(Key::C, Modifiers::NONE);
        self.click_sketch([32., 9.]);
        self.click_sketch([35., 9.]);
        assert_eq!(self.app.sketch().unwrap().entities.len(), 5);
        assert!(!self.contains(LOCKED));
        self.click_text("Размер");
        assert!(self.contains("Степеней свободы: 3"));
        self.click_sketch([48., 0.]);
        self.place_dimension([32., 9.], [40., -6.], "12");
        assert!(self.contains("Степеней свободы: 2"));
        self.click_sketch([48., 0.]);
        self.place_dimension([36., 9.], [54., 5.], "10");
        self.place_dimension([39., 10.], [20., 18.], "8");
        assert!(self.contains("Ø 8 мм"));
        assert!(self.contains(LOCKED));
        assert_eq!(
            self.app.sketch().unwrap().entities[4],
            SketchEntity::Circle {
                center: [36., 10.],
                radius: 4.
            }
        );
        self.shot(shots, "08-hole-centre-and-diameter");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        let path = self.save_and_reopen_plate(dir);
        let bytes = fs::read(&path).unwrap();
        let volume = self.app.volume().unwrap();
        assert!((volume - (48.0 * 28.0 - 16.0 * std::f64::consts::PI) * 5.0).abs() < 1.0e-6);
        self.edit_by_label("Ø 8 мм");
        self.submit_mm("50");
        assert!(self.app.sketch.as_ref().unwrap().message.is_some());
        assert_eq!(
            self.app.sketch().unwrap().entities[4],
            SketchEntity::Circle {
                center: [36., 10.],
                radius: 4.
            }
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(self.app.volume().unwrap(), volume);
        assert!(!self.app.has_unsaved_changes());
        self.key(Key::Escape, Modifiers::NONE);
        self.click_text("48 мм");
        self.submit_mm("60");
        self.plate_points(60., 28.);
        assert_eq!(
            self.app.sketch().unwrap().entities[4],
            SketchEntity::Circle {
                center: [48., 10.],
                radius: 4.
            }
        );
        self.shot(shots, "09-inset-maintained");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        let final_part = Part::from_file(&path).unwrap();
        assert!(
            (final_part.evaluate().unwrap().volume()
                - (60.0 * 28.0 - 16.0 * std::f64::consts::PI) * 5.0)
                .abs()
                < 1.0e-6
        );
        assert!(matches!(
            exact(&final_part).holes[0].curves[0],
            Curve::Circle { radius: 4.0, .. }
        ));
        if screenshots {
            self.app.export_step(&dir.join("inset-plate.step")).unwrap();
            self.app.export_stl(&dir.join("inset-plate.stl")).unwrap();
            self.shot(shots, "10-occt-rebuilt-solid");
        }
    }
}

#[test]
fn workbench_dimensions_drive_rough_rectangle_and_survive_restart() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1200, 850, None).driving_plate(&dir.0, false);
}

#[test]
fn workbench_dimensions_hold_bore_inset_and_diameter_through_resizing() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1200, 850, None).driving_bore(&dir.0, false);
}

#[test]
fn workbench_dimensions_do_not_claim_a_floating_profile_is_locked() {
    let mut test = WorkbenchTest::new(1100, 780, None);
    test.click_text("Создать эскиз");
    test.key(Key::R, Modifiers::NONE);
    test.click_sketch([-17., -9.]);
    test.click_sketch([17., 9.]);
    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 4"));
    test.place_dimension([0., -9.], [0., -20.], "34");
    test.place_dimension([17., 0.], [32., 0.], "18");
    assert!(test.contains("Степеней свободы: 2"));
    assert!(!test.contains(LOCKED));
    test.click_text("Закрепить точку");
    test.click_sketch([-17., -9.]);
    assert!(test.contains(LOCKED));
    test.click_text("Закрепить точку");
    test.click_sketch([-17., -9.]);
    assert!(test.contains("Степеней свободы: 2"));
    test.key(Key::Z, Modifiers::COMMAND);
    assert!(test.contains(LOCKED));
}

#[test]
#[ignore = "explicit native egui/WGPU proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_dimensions_visual_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output path"));
    let plate = dir.join("plate");
    let bore = dir.join("bore");
    let skew = dir.join("skew");
    let radius = dir.join("radius");
    fs::create_dir_all(&radius).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).cap_radius_workflow(&radius, true);
    let angular = dir.join("angular");
    fs::create_dir_all(&angular).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).angular_workflow(&angular, true);
    let aligned = dir.join("aligned");
    fs::create_dir_all(&aligned).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).aligned_triangle_workflow(&aligned, true);
    fs::create_dir_all(&skew).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).square_rough_outline(&skew, true);
    fs::create_dir_all(&plate).unwrap();
    fs::create_dir_all(&bore).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).driving_plate(&plate, true);
    WorkbenchTest::new(1366, 840, Some(Proof::new())).driving_bore(&bore, true);
    WorkbenchTest::new(1366, 840, Some(Proof::new())).freehand_dimensions(Some(&dir));
    WorkbenchTest::new(1366, 840, Some(Proof::new())).sample_dimensions(&dir, Some(&dir));
}
impl WorkbenchTest {
    fn freehand_dimensions(&mut self, shots: Option<&Path>) {
        self.click_text("Создать эскиз");
        self.key(Key::L, Modifiers::NONE);
        self.click_text("Цепочка отрезков"); // exercise independent pairs
        // Six independent picks of a hand-placed L contour. Two lines are
        // drawn backwards relative to the final contour's traversal.
        for (a, b) in [
            ([0.2, -0.2], [39.8, 0.4]),
            ([39.7, 9.8], [40., 0.]),
            ([40., 10.], [20.2, 10.3]),
            ([19.8, 28.1], [20., 10.]),
            ([20., 28.], [0.2, 27.7]),
            ([0., 28.], [0., 0.]),
        ] {
            self.click_sketch(a);
            self.click_sketch(b);
        }
        assert_eq!(self.app.sketch().unwrap().entities.len(), 6);
        self.key(Key::D, Modifiers::NONE);
        assert!(
            self.contains("Степеней свободы: 4"),
            "{:?}",
            self.app.sketch.as_ref().unwrap().message
        );
        self.shot(shots, "11-hand-drawn");
        self.place_dimension([20., 0.], [20., -12.], "50");
        self.place_dimension([0., 14.], [-16., 14.], "32");
        assert!(self.contains("Степеней свободы: 2"));
        self.click_sketch([27., 0.]);
        self.place_dimension([32., 10.], [64., 5.], "12");
        assert!(self.contains("Степеней свободы: 1"));
        self.place_dimension([11., 32.], [10., 45.], "16");
        assert!(self.contains(LOCKED));
        self.key(Key::F, Modifiers::NONE);
        self.shot(shots, "12-hand-drawn-solved");
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        let sketch = exact(self.app.part().unwrap());
        assert_eq!(sketch.outer.curves.len(), 6);
        assert_eq!(sketch.constraint_state(&[]).unwrap().locked_curves.len(), 6);
        assert!(
            (self.app.volume().unwrap() - (50.0 * 12.0 + (32.0 - 12.0) * 16.0) * 5.0).abs()
                < 1.0e-6
        );
        self.shot(shots, "13-hand-drawn-solid");
    }

    fn sample_dimensions(&mut self, dir: &Path, shots: Option<&Path>) {
        let path = dir.join("editable-example.qcad.json");
        fs::write(
            &path,
            include_str!("../../../examples/documents/dimensioned-plate.qcad.json"),
        )
        .unwrap();
        self.app.set_recent_path(dir.join("example-recent.json"));
        self.app.load_part(&path).unwrap();
        self.idle();
        self.click_text(&format!(
            "01 {}",
            workbench::short_label("Пластина с двумя отверстиями", 20)
        ));
        self.click_text("Редактировать эскиз");
        self.shot(shots, "14-example-open");
        self.edit_by_label("60 мм");
        self.submit_mm("84");
        assert!(self.contains(LOCKED));
        self.key(Key::F, Modifiers::NONE);
        self.shot(shots, "15-example-width-edited");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        let actual: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(actual["root"], 1);
        let model = exact(self.app.part().unwrap());
        assert!(model.points.iter().any(|p| p.xy == [76.0, 16.0]));
        assert!(model.points.iter().any(|p| p.xy == [8.0, 16.0]));
        self.shot(shots, "16-example-applied");
    }
}

#[test]
fn workbench_dimensions_preserve_reversed_freehand_lines_and_parallel_spans() {
    WorkbenchTest::new(1280, 850, None).freehand_dimensions(None);
}

#[test]
fn workbench_dimensions_packaged_two_bore_sample_keeps_both_insets() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1280, 850, None).sample_dimensions(&dir.0, None);
}

#[test]
fn workbench_dimensions_allow_typing_immediately_and_cancel_inference() {
    let mut test = WorkbenchTest::new(1080, 740, None);
    test.begin_plate();
    test.click_text("Автосвязи H/V и начало");
    assert!(test.contains("Степеней свободы: 8"));
    test.click_text("Автосвязи H/V и начало");
    test.click_sketch([18., 0.]);
    test.pass(vec![Event::Text("54".into())]);
    test.key(Key::Enter, Modifiers::NONE);
    test.plate_points(54., 22.);
    test.key(Key::Z, Modifiers::COMMAND);
    test.plate_points(37., 22.);
    test.key(Key::Escape, Modifiers::NONE);
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    assert!(
        exact(test.app.part().unwrap()).relations.is_none(),
        "unaccepted inference must not persist"
    );
}

#[test]
fn workbench_dimensions_reopen_legacy_bare_profile_then_stage_multiple_drivers() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1230, 830, None);
    test.begin_plate();
    test.key(Key::Escape, Modifiers::NONE);
    test.key(Key::E, Modifiers::NONE);
    test.click_text("Применить");
    let path = test.save_and_reopen_plate(&dir.0);
    let original = fs::read(&path).unwrap();
    assert!(exact(test.app.part().unwrap()).relations.is_none());
    test.click_text("Размер");
    test.place_dimension([18., 0.], [18., -1.8], "46");
    test.place_dimension([46., 11.], [50., 11.], "24");
    assert!(test.contains(LOCKED));
    test.key(Key::Enter, Modifiers::NONE);
    assert!(is_preview(&test));
    assert_eq!(fs::read(&path).unwrap(), original);
    test.click_text("Применить размеры");
    assert_eq!(
        exact(test.app.part().unwrap())
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        0
    );
    assert!((test.app.volume().unwrap() - 46.0 * 24.0 * 5.0).abs() < 1.0e-6);
}

fn formula_document(dir: &GuardFixture, dependent: bool) -> PathBuf {
    let mut document: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/persisted-linear-relations.qcad.json"
    ))
    .unwrap();
    let features = &mut document["components"][0]["body"]["part"]["features"];
    features[0]["name"] = serde_json::json!("Контур");
    features[0]["profile"]["sketch"]["holes"][0]["curves"][0]["radius"] =
        serde_json::json!("thick/2");
    if dependent {
        features.as_array_mut().unwrap().push(serde_json::json!({
            "id":63,"name":"Зависимое пересечение","type":"box",
            "size":[1.,1.,1.],"at":[17.,0.,3.],"mode":"intersect"
        }));
    }
    let path = dir.path("formula.qcad.json");
    fs::write(&path, document.to_string()).unwrap();
    path
}

#[test]
fn workbench_dimensions_preserve_formulas_and_stable_nonsequential_ids() {
    let dir = GuardFixture::new();
    let path = formula_document(&dir, false);
    let mut test = WorkbenchTest::new(1230, 850, None);
    test.app.set_recent_path(dir.path("formula-recent.json"));
    test.app.load_part(&path).unwrap();
    test.idle();
    test.open_history_sketch();
    test.key(Key::D, Modifiers::NONE);
    test.click_sketch([10.25, 0.]);
    test.click_sketch([13., 8.]);
    assert!(
        test.app
            .sketch
            .as_ref()
            .unwrap()
            .message
            .as_deref()
            .is_some_and(|s| s.contains("формулой"))
    );
    test.place_dimension([0., -12.], [0., -15.], "48");
    test.key(Key::Enter, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить размеры");
    test.key(Key::S, Modifiers::COMMAND);
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let feature = &doc["components"][0]["body"]["part"]["features"][0];
    assert_eq!(feature["id"], 52);
    assert_eq!(feature["height"], "thick");
    let sketch = &feature["profile"]["sketch"];
    assert_eq!(sketch["points"][1]["xy"][1], "-12+drift");
    assert_eq!(sketch["points"][2]["xy"][0], 28.0);
    assert_eq!(sketch["holes"][0]["curves"][0]["radius"], "thick/2");
    assert_eq!(sketch["relations"]["items"][3]["line"], 71);
    assert_eq!(sketch["relations"]["items"][3]["id"], 27);
}

#[test]
fn workbench_dimensions_failed_downstream_rebuild_cannot_replace_part() {
    let dir = GuardFixture::new();
    let path = formula_document(&dir, true);
    let original = fs::read(&path).unwrap();
    let mut test = WorkbenchTest::new(1230, 850, None);
    test.app.set_recent_path(dir.path("dependent-recent.json"));
    test.app.load_part(&path).unwrap();
    let before = test.app.part().unwrap().to_value().unwrap();
    test.idle();
    test.open_history_sketch();
    test.key(Key::D, Modifiers::NONE);
    test.place_dimension([0., -12.], [0., -15.], "32");
    test.key(Key::Enter, Modifiers::NONE);
    assert!(test.app.operation.is_some());
    assert!(!is_preview(&test));
    assert!(!test.contains("Применить размеры"));
    test.key(Key::Enter, Modifiers::NONE);
    test.click_text("Назад к эскизу");
    test.click_text("Отменить правку");
    assert_eq!(test.app.part().unwrap().to_value().unwrap(), before);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(!test.app.has_unsaved_changes());
}

#[test]
fn workbench_dimensions_reversed_picks_reuse_driver_and_removal_can_be_undone() {
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.begin_plate();
    test.place_dimension([18., 0.], [18., -14.], "48");
    // Same driver, picked by endpoints, in the opposite order.
    test.click_sketch([48., 0.]);
    test.place_dimension([0., 0.], [25., -8.], "46");
    test.plate_points(46., 22.);
    assert!(test.contains("Степеней свободы: 1"));
    assert!(!test.contains("48 мм"));
    test.click_text("46 мм");
    test.click_text("Удалить размер");
    test.plate_points(46., 22.);
    assert!(test.contains("Степеней свободы: 2"));
    assert!(!test.contains("46 мм"));
    test.key(Key::Z, Modifiers::COMMAND);
    assert!(test.contains("46 мм"));
    assert!(test.contains("Степеней свободы: 1"));
    // A legacy polygon cannot represent driving dimensions. Never flatten
    // a constrained profile silently.
    assert!(test.app.sketch().unwrap().build_profile().is_err());
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    let sketch = exact(test.app.part().unwrap());
    assert_eq!(sketch.relations.as_ref().unwrap().items.len(), 6);
}

#[test]
fn workbench_dimensions_explicitly_disabled_inference_adds_only_the_selected_projection() {
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.begin_plate();
    test.click_text("Автосвязи H/V и начало");
    assert!(test.contains("Степеней свободы: 8"));
    test.place_dimension([18., 0.], [18., -14.], "46");
    assert!(test.contains("Степеней свободы: 7"));
    assert!(!test.contains(LOCKED));
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    let sketch = exact(test.app.part().unwrap());
    assert_eq!(sketch.relations.as_ref().unwrap().items.len(), 1);
    assert_eq!(sketch.constraint_state(&[]).unwrap().degrees_of_freedom, 7);
}

impl WorkbenchTest {
    fn straighten_rough_outline(&mut self, shots: Option<&Path>) {
        self.click_text("Создать эскиз");
        self.key(Key::L, Modifiers::NONE);
        let raw = [[0., 0.], [36., 4.], [42., 24.], [5., 20.]];
        for i in 0..4 {
            self.click_sketch(raw[i]);
            self.click_sketch(raw[(i + 1) % 4]);
        }
        self.key(Key::D, Modifiers::NONE);
        // Only the origin was inferred. The four skew lines must stay skew
        // until the user constrains them, independent of the active zoom.
        assert!(self.contains("Степеней свободы: 6"));
        self.shot(shots, "01-rough-skew");
        self.click_sketch([18., 2.]);
        self.shot(shots, "02-selected-line");
        self.click_text("Горизонталь");
        assert!(self.contains("Степеней свободы: 5"));
        for (at, title) in [
            ([39., 12.], "Вертикаль"),
            ([22., 22.], "Горизонталь"),
            ([2.5, 11.], "Вертикаль"),
        ] {
            self.click_sketch(at);
            self.click_text(title);
        }
        self.plate_points(39., 22.);
        assert!(self.contains("Степеней свободы: 2"));
        self.shot(shots, "03-straightened");
    }
    fn square_rough_outline(&mut self, dir: &Path, proof: bool) {
        let shots = proof.then_some(dir);
        self.straighten_rough_outline(shots);
        self.place_dimension([18., 0.], [18., -12.], "52");
        self.place_dimension([52., 11.], [65., 11.], "30");
        self.plate_points(52., 30.);
        assert!(self.contains(LOCKED));
        self.shot(shots, "04-fully-defined");
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - 52. * 30. * 5.).abs() < 1e-6);
        let path = self.save_and_reopen_plate(dir);
        let original = fs::read(&path).unwrap();
        assert_eq!(
            exact(self.app.part().unwrap())
                .constraint_state(&[])
                .unwrap()
                .degrees_of_freedom,
            0
        );
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains(LOCKED));
        self.click_sketch([20., 30.]);
        self.click_text("Снять горизонталь");
        self.plate_points(52., 30.);
        assert!(self.contains("Степеней свободы: 1"));
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains(LOCKED));
        self.key(Key::Y, Modifiers::COMMAND);
        assert!(self.contains("Степеней свободы: 1"));
        self.click_sketch([20., 30.]);
        self.click_text("Горизонталь");
        self.click_text("52 мм");
        self.submit_mm("60");
        self.plate_points(60., 30.);
        assert!(self.contains(LOCKED));
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        assert_eq!(fs::read(&path).unwrap(), original);
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        let saved = Part::from_file(&path).unwrap();
        assert_eq!(
            exact(&saved)
                .constraint_state(&[])
                .unwrap()
                .degrees_of_freedom,
            0
        );
        assert_eq!(exact(&saved).relations.as_ref().unwrap().items.len(), 7);
        assert!((saved.evaluate().unwrap().volume() - 60. * 30. * 5.).abs() < 1e-6);
    }
}

#[test]
fn workbench_dimensions_manual_axes_solve_skew_sides_before_the_first_extrusion() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1200, 850, None).square_rough_outline(&dir.0, false);
}

#[test]
fn workbench_dimensions_manual_axis_cannot_override_a_driver() {
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.begin_plate();
    test.click_text("Автосвязи H/V и начало");
    test.place_dimension([18., 0.], [18., -14.], "46");
    let original = test.app.sketch().unwrap().entities.clone();
    test.click_sketch([18., 0.]);
    test.click_text("Вертикаль");
    assert!(test.app.sketch.as_ref().unwrap().message.is_some());
    assert_eq!(test.app.sketch().unwrap().entities, original);
    assert!(test.contains("Степеней свободы: 7"));
    assert!(!test.contains(LOCKED));
    test.click_text("Горизонталь");
    assert!(test.contains("Степеней свободы: 6"));
    test.key(Key::Z, Modifiers::COMMAND);
    assert!(test.contains("Степеней свободы: 7"));
    assert_eq!(test.app.sketch().unwrap().entities, original);
}

impl WorkbenchTest {
    fn assert_aligned_callout(&self, text: &str, world_start: [f64; 2], world_end: [f64; 2]) {
        let canvas = self.sketch_canvas();
        let session = self.app.sketch.as_ref().unwrap();
        let [start, end] = [world_start, world_end].map(|p| session.to_screen(canvas, p));
        let tangent = (end - start).normalized();
        let normal = tangent.rot90();
        // A projection can show a correct number while drawing the wrong
        // witness. Check the actual strokes emitted in this RawInput frame.
        assert!(tangent.x.abs() > 0.25 && tangent.y.abs() > 0.25);
        let label = self.text_point(text).expect("visible aligned callout");
        let off = (label - start.lerp(end, 0.5)).dot(normal);
        assert!(
            off.abs() > 16.0,
            "the callout needs a visible perpendicular offset"
        );
        let [a, b] = [start, end].map(|p| p + normal * off);
        fn has_segment(shape: &Shape, a: Pos2, b: Pos2) -> bool {
            let same = |p: Pos2, q: Pos2| p.distance(q) < 2.0;
            match shape {
                Shape::LineSegment { points: [x, y], .. } => {
                    (same(*x, a) && same(*y, b)) || (same(*x, b) && same(*y, a))
                }
                Shape::Vec(children) => children.iter().any(|child| has_segment(child, a, b)),
                _ => false,
            }
        }
        let sees = |p, q| {
            self.full
                .shapes
                .iter()
                .any(|clipped| has_segment(&clipped.shape, p, q))
        };
        assert!(
            sees(a, b),
            "dimension line should be parallel to the picked hypotenuse"
        );
        let outward = normal * off.signum();
        assert!(sees(start + outward * 4.0, a + outward * 5.0));
        assert!(sees(end + outward * 4.0, b + outward * 5.0));
    }

    fn triangle(&self, height: f64) {
        let expected = [[0., 0.], [30., 0.], [30., height]];
        let entities = &self.app.sketch().unwrap().entities;
        assert_eq!(entities.len(), 3);
        for (i, e) in entities.iter().enumerate() {
            let SketchEntity::Line { p0, p1 } = e else {
                panic!("three drawn lines")
            };
            for (actual, expected) in [(p0, expected[i]), (p1, expected[(i + 1) % 3])] {
                assert!(
                    (actual[0] - expected[0]).abs() < 1e-9
                        && (actual[1] - expected[1]).abs() < 1e-9,
                    "{actual:?} vs {expected:?}"
                );
            }
        }
    }

    fn aligned_triangle_workflow(&mut self, dir: &Path, proof: bool) {
        use crate::exact_sketch::relations::Relation;

        let shots = proof.then_some(dir);
        self.click_text("Создать эскиз");
        self.key(Key::L, Modifiers::NONE);
        let vertices = [[0., 0.], [30., 0.], [30., 40.]];
        for i in 0..3 {
            self.click_sketch(vertices[i]);
            self.click_sketch(vertices[(i + 1) % 3]);
        }
        self.triangle(40.);
        self.key(Key::F, Modifiers::NONE);
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 2"));
        self.click_sketch([15., 20.]);
        assert!(self.contains("По осям"));
        assert!(self.contains("Горизонталь") && self.contains("Вертикаль"));
        self.click_text("Длина отрезка");
        let placement = [11.8, 22.2];
        let pointer = self
            .app
            .sketch
            .as_ref()
            .unwrap()
            .to_screen(self.sketch_canvas(), placement);
        self.pass(vec![Event::PointerMoved(pointer)]);
        self.assert_aligned_callout("L 50 мм", [0., 0.], [30., 40.]);
        // Switching back shows the Y/X projection without a solve or a
        // dimension. Only the separately confirmed Length removes a DoF.
        self.click_text("По осям");
        self.pass(vec![Event::PointerMoved(pointer)]);
        assert!(!self.contains("L 50 мм"));
        assert!(self.contains("40 мм"));
        assert!(self.contains("Степеней свободы: 2"));
        self.click_text("Длина отрезка");
        self.pass(vec![Event::PointerMoved(pointer)]);
        self.assert_aligned_callout("L 50 мм", [0., 0.], [30., 40.]);
        self.shot(shots, "01-aligned-preview");
        self.click_sketch(placement);
        assert!(self.contains("Длина отрезка · Enter подтвердить"));
        self.submit_mm("50");
        self.triangle(40.);
        assert!(self.contains("Степеней свободы: 1"));
        assert!(!self.contains(LOCKED));
        self.assert_aligned_callout("L 50 мм", [0., 0.], [30., 40.]);
        self.shot(shots, "02-length-but-unlocked");
        // Existing axis projection, not a second true-length command.
        self.place_dimension([14., 0.], [14., -6.], "30");
        self.triangle(40.);
        assert!(self.contains(LOCKED));
        assert!(self.contains("30 мм"));
        self.key(Key::F, Modifiers::NONE);
        self.shot(shots, "03-defined-with-axis");
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - 3000.).abs() < 1e-7);

        let path = self.save_and_reopen_plate(dir);
        let before = fs::read(&path).unwrap();
        let snapshot = self.app.part().unwrap().to_value().unwrap();
        let number = |part: &Part| {
            exact(part)
                .relations
                .as_ref()
                .unwrap()
                .items
                .iter()
                .find_map(|r| match r {
                    Relation::Length { id, line, mm } => Some((*id, *line, *mm)),
                    _ => None,
                })
                .unwrap()
        };
        let length = number(self.app.part().unwrap());
        assert_eq!(length.2, 50.0);
        assert!(self.contains("L 50 мм"));
        self.key(Key::D, Modifiers::NONE);
        self.click_sketch([15., 20.]);
        assert!(
            self.contains("Горизонталь")
                && self.contains("Вертикаль")
                && self.contains("Длина отрезка")
        );
        self.key(Key::Escape, Modifiers::NONE);
        self.key(Key::Escape, Modifiers::NONE);
        self.edit_by_label("L 50 мм");
        self.submit_mm("60");
        let height = 2700.0_f64.sqrt();
        self.triangle(height);
        assert!(self.contains(LOCKED));
        self.assert_aligned_callout("L 60 мм", [0., 0.], [30., height]);
        self.shot(shots, "04-edited-angle-and-witness");

        self.click_text("L 60 мм");
        self.submit_mm("29"); // fixed local X already exceeds this length
        assert!(self.app.sketch.as_ref().unwrap().message.is_some());
        self.triangle(height);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), snapshot);
        self.key(Key::Escape, Modifiers::NONE);
        self.click_text("L 60 мм");
        self.click_text("Удалить размер");
        self.triangle(height);
        assert!(self.contains("Степеней свободы: 1"));
        assert!(!self.contains(LOCKED));
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains(LOCKED));
        assert!(self.contains("L 60 мм"));
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        assert_eq!(fs::read(&path).unwrap(), before);
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        let updated = Part::from_file(&path).unwrap();
        assert_eq!(number(&updated), (length.0, length.1, 60.0));
        assert!((updated.evaluate().unwrap().volume() - 75.0 * height).abs() < 1e-7);
    }
}

#[test]
fn workbench_dimensions_true_length_of_sloped_edge_is_not_a_projection() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1250, 850, None).aligned_triangle_workflow(&dir.0, false);
}

impl WorkbenchTest {
    fn angle_apex_arc(&self, world: [[f64; 2]; 3], label: Option<&str>) -> f32 {
        let viewport = self.sketch_canvas();
        let session = self.app.sketch.as_ref().unwrap();
        let [a, o, b] = world.map(|p| session.to_screen(viewport, p));
        let [u, v] = [(a - o).normalized(), (b - o).normalized()];
        let bisector = (u + v).normalized();
        fn find(
            shape: &Shape,
            o: Pos2,
            u: egui::Vec2,
            v: egui::Vec2,
            mid: egui::Vec2,
        ) -> Option<f32> {
            match shape {
                Shape::Vec(inner) => inner.iter().find_map(|s| find(s, o, u, v, mid)),
                Shape::Path(path) if path.points.len() >= 9 => {
                    let points = &path.points;
                    let r = o.distance(points[0]);
                    if r < 30.0 || !points.iter().all(|p| (o.distance(*p) - r).abs() < 1.0) {
                        return None;
                    }
                    let [start, end] = [points[0], *points.last()?].map(|p| (p - o).normalized());
                    let middle = (points[points.len() / 2] - o).normalized();
                    let same = |a: egui::Vec2, b: egui::Vec2| a.dot(b) > 0.998;
                    (same(middle, mid)
                        && ((same(start, u) && same(end, v)) || (same(start, v) && same(end, u))))
                    .then_some(r)
                }
                _ => None,
            }
        }
        let r = self
            .full
            .shapes
            .iter()
            .find_map(|s| find(&s.shape, o, u, v, bisector))
            .expect("painted circular arc follows both rays around the shared vertex");
        if let Some(text) = label {
            let label = self
                .text_point(text)
                .unwrap_or_else(|| panic!("missing {text}"));
            assert!(
                label.distance(o + r * bisector) < 3.0,
                "degree label belongs to the smaller sector"
            );
        }
        r
    }

    fn corner_triangle(&self, angle: f64) {
        self.assert_triangle_sides(40., 30., angle);
    }

    fn assert_triangle_sides(&self, base: f64, side: f64, angle: f64) {
        let theta = angle.to_radians();
        let vertices = [
            [0., 0.],
            [base, 0.],
            [side * theta.cos(), side * theta.sin()],
        ];
        let entities = &self.app.sketch().unwrap().entities;
        assert_eq!(entities.len(), 3);
        let same = |[ax, ay]: [f64; 2], [bx, by]: [f64; 2]| (ax - bx).hypot(ay - by) < 1e-7;
        for i in 0..3 {
            let [a, b] = [vertices[i], vertices[(i + 1) % 3]];
            let count = entities
                .iter()
                .filter(|entity| match **entity {
                    SketchEntity::Line { p0, p1 } => {
                        (same(p0, a) && same(p1, b)) || (same(p0, b) && same(p1, a))
                    }
                    _ => false,
                })
                .count();
            assert_eq!(count, 1, "expected the exact triangle side {a:?}–{b:?}");
        }
    }

    fn angular_workflow(&mut self, dir: &Path, proof: bool) {
        use crate::exact_sketch::relations::Relation;
        let shots = proof.then_some(dir);
        self.click_text("Создать эскиз");
        self.key(Key::L, Modifiers::NONE);
        let points = [[0., 0.], [40., 0.], [15., 26.]];
        // Draw C→A first so the stable IDs make Angle clockwise, even
        // though the unsigned annotation and world patch lie above AB.
        for i in [2, 0, 1] {
            self.click_sketch(points[i]);
            self.click_sketch(points[(i + 1) % 3]);
        }
        self.key(Key::F, Modifiers::NONE);
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 3"));
        self.place_dimension([20., 0.], [28., 4.], "40");
        assert!(self.contains("Степеней свободы: 2"));
        // A click in the shared vertex hit zone is still a projection
        // placement, and choosing axes keeps it that way over the next edge.
        for (place, explicit) in [([0., 0.], false), ([7.5, 13.], true)] {
            self.click_sketch([20., 0.]);
            if explicit {
                self.click_text("По осям");
            }
            self.click_sketch(place);
            assert!(self.contains("Размер по X · Enter подтвердить"));
            self.key(Key::Escape, Modifiers::NONE);
        }
        self.click_sketch([7.5, 13.]);
        self.click_text("Длина отрезка");
        self.click_sketch([2.7, 16.2]);
        self.submit_mm("30");
        assert!(self.contains("Степеней свободы: 1"));
        assert!(!self.contains(LOCKED));
        self.click_sketch([20., 0.]);
        self.click_text("Угол между отрезками");
        assert!(self.contains("Щёлкните по соседнему отрезку с общей вершиной"));
        self.click_sketch([7.5, 13.]);
        let actual_c = self
            .app
            .sketch()
            .unwrap()
            .entities
            .iter()
            .flat_map(|e| match *e {
                SketchEntity::Line { p0, p1 } => [p0, p1],
                _ => panic!("sloped straight line"),
            })
            .max_by(|a, b| a[1].total_cmp(&b[1]))
            .unwrap();
        let actual = [[40., 0.], [0., 0.], actual_c];
        let mut radii = Vec::new();
        for label in [[11., 6.], [17., 9.]] {
            let pointer = self
                .app
                .sketch
                .as_ref()
                .unwrap()
                .to_screen(self.sketch_canvas(), label);
            self.pass(vec![Event::PointerMoved(pointer)]);
            radii.push(self.angle_apex_arc(actual, None));
        }
        assert!(radii[1] > radii[0] + 20.0);
        self.shot(shots, "01-angular-placement");
        self.click_sketch([17., 9.]);
        assert!(self.contains("Угол между отрезками · Enter подтвердить"));
        self.submit_mm("60");
        self.corner_triangle(60.);
        assert!(self.contains(LOCKED));
        let c = [15., 15. * 3f64.sqrt()];
        self.angle_apex_arc([[40., 0.], [0., 0.], c], Some("60°"));
        self.shot(shots, "02-60-degrees-locked");
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - 3000.0 * 60.0_f64.to_radians().sin()).abs() < 1e-6);
        let path = self.save_and_reopen_plate(dir);
        let before = fs::read(&path).unwrap();
        if proof {
            fs::write(dir.join("angle-60-before-edit.json"), &before).unwrap();
        }
        let history = self.app.part().unwrap().to_value().unwrap();
        let saved_angle = |part: &Part| {
            exact(part)
                .relations
                .as_ref()
                .unwrap()
                .items
                .iter()
                .find_map(|r| match r {
                    Relation::Angle {
                        id,
                        first,
                        second,
                        vertex,
                        signed_deg,
                    } => Some((*id, *first, *second, *vertex, *signed_deg)),
                    _ => None,
                })
                .unwrap()
        };
        let saved = saved_angle(self.app.part().unwrap());
        assert_eq!(saved.4, -60.0);
        assert!(self.contains("60°") && !self.contains("-60°"));

        // Automatic mode may pick the same angle with the two sides reversed.
        self.key(Key::D, Modifiers::NONE);
        self.click_sketch([7.5, 13.]);
        let second = self
            .app
            .sketch
            .as_ref()
            .unwrap()
            .to_screen(self.sketch_canvas(), [22., 0.]);
        self.pass(vec![Event::PointerMoved(second)]);
        assert!(self.contains("Щёлкните для угла"));
        self.click_sketch([22., 0.]);
        self.click_sketch([15., 9.]);
        assert!(
            self.contains("Удалить размер"),
            "the reversed pick must resolve to the existing driver"
        );
        self.key(Key::Escape, Modifiers::NONE);
        self.key(Key::Escape, Modifiers::NONE);
        self.edit_by_label("60°");
        self.submit_mm("115°");
        self.corner_triangle(115.);
        assert!(self.contains(LOCKED));
        let theta = 115.0_f64.to_radians();
        let c = [30.0 * theta.cos(), 30.0 * theta.sin()];
        self.angle_apex_arc([[40., 0.], [0., 0.], c], Some("115°"));
        self.shot(shots, "03-reopened-and-edited-to-115");

        self.click_text("115°");
        for invalid in ["-60", "180", "0"] {
            self.submit_mm(invalid);
            self.corner_triangle(115.);
            assert!(
                self.app
                    .sketch
                    .as_ref()
                    .unwrap()
                    .message
                    .as_deref()
                    .is_some_and(|s| s.contains("0,1°"))
            );
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(self.app.part().unwrap().to_value().unwrap(), history);
        }
        self.key(Key::Escape, Modifiers::NONE);
        self.click_text("115°");
        self.click_text("Удалить размер");
        self.corner_triangle(115.);
        assert!(self.contains("Степеней свободы: 1"));
        assert!(!self.contains(LOCKED));
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains(LOCKED));
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        assert_eq!(fs::read(&path).unwrap(), before);
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        let part = Part::from_file(&path).unwrap();
        assert_eq!(
            saved_angle(&part),
            (
                saved.0,
                saved.1,
                saved.2,
                saved.3,
                115.0_f64.copysign(saved.4)
            )
        );
        assert!((part.evaluate().unwrap().volume() - 3000.0 * theta.sin()).abs() < 1e-6);
        let directions = exact(&part).constraint_state(&[]).unwrap();
        assert_eq!(directions.degrees_of_freedom, 0);
    }
}

#[test]
fn workbench_dimensions_angle_between_adjacent_rays_serializes_and_stays_on_its_side() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1250, 850, None).angular_workflow(&dir.0, false);
}

#[test]
fn workbench_dimensions_angle_rejects_collinear_adjacent_edges_without_mutation() {
    let mut test = WorkbenchTest::new(1200, 800, None);
    test.click_text("Создать эскиз");
    test.key(Key::L, Modifiers::NONE);
    let points = [[0., 0.], [20., 0.], [50., 0.], [50., 30.], [0., 30.]];
    for i in 0..5 {
        test.click_sketch(points[i]);
        test.click_sketch(points[(i + 1) % 5]);
    }
    let before = test.app.sketch().unwrap().entities.clone();
    test.key(Key::D, Modifiers::NONE);
    test.click_sketch([10., 0.]);
    test.click_text("Угол между отрезками");
    test.click_sketch([35., 0.]);
    assert!(
        test.app
            .sketch
            .as_ref()
            .unwrap()
            .message
            .as_deref()
            .is_some_and(|s| s.contains("коллинеарны"))
    );
    assert_eq!(test.app.sketch().unwrap().entities, before);
    assert!(!test.ctx.memory(|m| m.has_focus(egui::Id::unique(FIELD))));
    test.click_text("По осям");
    test.click_sketch([10., -12.]);
    test.submit_mm("25");
    assert!(test.contains("25 мм"));
}

impl WorkbenchTest {
    fn start_arc_cap(&mut self, through: [f64; 2]) {
        self.click_text("Создать эскиз");
        self.key(Key::L, Modifiers::NONE);
        self.click_sketch([0., 0.]);
        self.click_sketch([40., 0.]);
        self.key(Key::A, Modifiers::NONE);
        self.click_sketch([0., 0.]);
        self.click_sketch(through);
        self.click_sketch([40., 0.]);
        assert_eq!(self.app.sketch().unwrap().counts(), (1, 0, 1));
    }

    fn assert_arc_cap(&self, r: f64) {
        let h = r - (r * r - 400.0).sqrt();
        let entities = &self.app.sketch().unwrap().entities;
        let ends = |a: [f64; 2], b: [f64; 2]| {
            (a == [0., 0.] && b == [40., 0.]) || (a == [40., 0.] && b == [0., 0.])
        };
        let line = entities
            .iter()
            .any(|entity| matches!(*entity,SketchEntity::Line{p0,p1} if ends(p0,p1)));
        let arc = entities.iter().any(|entity| {
            matches!(*entity,SketchEntity::Arc{start,through,end} if ends(start,end)
            && (through[0]-20.).abs()<1e-8 && (through[1]-h).abs()<1e-8)
        });
        assert_eq!(entities.len(), 2);
        assert!(
            line && arc,
            "expected fixed chord, bisector and sagitta {h}, got {entities:?}"
        );
    }

    fn assert_arc_radius_witness(&self, r: f64) {
        let session = self.app.sketch.as_ref().unwrap();
        let cr = self.sketch_canvas();
        let cy = -(r * r - 400.0).sqrt();
        let [a, b, o, top] =
            [[0., 0.], [40., 0.], [20., cy], [20., cy + r]].map(|p| session.to_screen(cr, p));
        let r_px = o.distance(top);
        fn visit(
            shape: &Shape,
            lo_x: f32,
            hi_x: f32,
            lo_y: f32,
            hi_y: f32,
            o: Pos2,
            r_px: f32,
        ) -> bool {
            match shape {
                Shape::Vec(children) => children
                    .iter()
                    .any(|s| visit(s, lo_x, hi_x, lo_y, hi_y, o, r_px)),
                Shape::LineSegment { points, .. } => {
                    let [aa, bb] = *points;
                    let [start, touch] = if aa.distance(o) < bb.distance(o) {
                        [aa, bb]
                    } else {
                        [bb, aa]
                    };
                    start.distance(o) < 1.0
                        && (touch.distance(o) - r_px).abs() < 1.0
                        && (lo_x - 1.0..=hi_x + 1.0).contains(&touch.x)
                        && (lo_y - 1.0..=hi_y + 1.0).contains(&touch.y)
                }
                _ => false,
            }
        }
        assert!(
            self.full
                .shapes
                .iter()
                .any(|s| visit(&s.shape, a.x, b.x, top.y, a.y, o, r_px)),
            "the painted radius must end on the visible sweep of the true arc"
        );
    }

    fn cap_radius_workflow(&mut self, dir: &Path, proof: bool) {
        use crate::exact_sketch::relations::Relation;
        let shots = proof.then_some(dir);
        let volume = |r: f64| {
            let a = 20.0;
            let c = (r * r - a * a).sqrt();
            5.0 * (r * r * (c / r).acos() - a * c)
        };
        self.start_arc_cap([20., 10.]);
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 3"));
        let before = self.app.sketch().unwrap().entities.clone();
        // Same analytic circle, but nowhere on its painted three-point sweep.
        self.click_sketch([20., -40.]);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|s| s.contains("Укажите"))
        );
        assert!(!self.ctx.memory(|m| m.has_focus(egui::Id::unique(FIELD))));
        assert_eq!(self.app.sketch().unwrap().entities, before);
        let flank = [8., 481.0_f64.sqrt() - 15.0];
        self.click_sketch(flank);
        assert!(self.contains("Радиус дуги · щёлкните, где поставить R"));
        self.click_sketch([12., 17.]);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|s| s.contains("закрепите оба конца"))
        );
        assert_eq!(self.app.sketch().unwrap().entities, before);
        self.place_dimension([17., 0.], [18., -5.], "40");
        assert!(self.contains("Степеней свободы: 2"));
        self.key(Key::F, Modifiers::NONE);
        self.click_sketch(flank);

        // Place the callout where a radial ray would intersect the hidden
        // complement. The witness instead attaches to the painted sweep.
        let hidden = self
            .app
            .sketch
            .as_ref()
            .unwrap()
            .to_screen(self.sketch_canvas(), [0., -5.]);
        self.pass(vec![Event::PointerMoved(hidden)]);
        self.assert_arc_radius_witness(25.);
        self.click_sketch([9., 16.]);
        assert!(self.contains("Радиус дуги · Enter подтвердить"));
        self.submit_mm("25");
        assert!(self.contains("R 25 мм") && !self.contains("Ø 25 мм"));
        self.assert_arc_radius_witness(25.);
        assert!(self.contains("Степеней свободы: 1"));
        assert!(!self.contains(LOCKED));
        self.shot(shots, "01-radius-still-free");
        self.click_sketch([0., 0.]);
        self.place_dimension([20., 10.], [26., 20.], "20");
        self.assert_arc_cap(25.);
        assert!(self.contains(LOCKED));
        self.shot(shots, "02-bisector-and-radius");
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - volume(25.)).abs() < 1e-6);

        let path = self.save_and_reopen_plate(dir);
        let bytes = fs::read(&path).unwrap();
        if proof {
            fs::write(dir.join("arc-radius-25-before-edit.json"), &bytes).unwrap();
        }
        let part = self.app.part().unwrap().to_value().unwrap();
        let r_driver = |p: &Part| {
            exact(p)
                .relations
                .as_ref()
                .unwrap()
                .items
                .iter()
                .find_map(|r| match *r {
                    Relation::ArcRadius { id, arc, mm, side } => Some((id, arc, mm, side)),
                    _ => None,
                })
                .unwrap()
        };
        let before = r_driver(self.app.part().unwrap());
        assert_eq!(before.2, 25.);
        assert!(self.contains("R 25 мм"));
        self.edit_by_label("R 25 мм");
        self.submit_mm("30");
        self.assert_arc_cap(30.);
        self.assert_arc_radius_witness(30.);
        assert!(self.contains("R 30 мм") && self.contains(LOCKED));
        self.shot(shots, "03-reopened-with-r30");
        self.click_text("R 30 мм");
        self.submit_mm("19");
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|s| s.contains("половины хорды"))
        );
        self.assert_arc_cap(30.);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), part);
        self.key(Key::Escape, Modifiers::NONE);
        self.click_text("R 30 мм");
        self.click_text("Удалить размер");
        assert!(self.contains("Степеней свободы: 1"));
        self.assert_arc_cap(30.);
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains(LOCKED) && self.contains("R 30 мм"));
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        let updated = Part::from_file(&path).unwrap();
        assert_eq!(r_driver(&updated), (before.0, before.1, 30., before.3));
        assert!((updated.evaluate().unwrap().volume() - volume(30.)).abs() < 1e-6);
        assert_eq!(
            exact(&updated)
                .constraint_state(&[])
                .unwrap()
                .degrees_of_freedom,
            0
        );
    }
}

#[test]
fn workbench_dimensions_radius_arc_preserves_chord_across_native_edit_and_reopen() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1250, 850, None).cap_radius_workflow(&dir.0, false);
}

#[test]
fn workbench_dimensions_radius_arc_does_not_offer_driving_mode_on_major_sweep() {
    let mut test = WorkbenchTest::new(1200, 800, None);
    test.start_arc_cap([20., 30.]);
    test.key(Key::D, Modifiers::NONE);
    let before = test.app.sketch().unwrap().entities.clone();
    test.click_sketch([
        26.,
        8.333333333333333 + ((65.0_f64 / 3.0).powi(2) - 36.0).sqrt(),
    ]);
    assert!(test.contains("Радиус дуги · щёлкните, где поставить R"));
    test.click_sketch([29., 38.]);
    assert!(
        test.app
            .sketch
            .as_ref()
            .unwrap()
            .message
            .as_deref()
            .is_some_and(|s| s.contains("большой дуги"))
    );
    assert!(!test.ctx.memory(|m| m.has_focus(egui::Id::unique(FIELD))));
    assert_eq!(test.app.sketch().unwrap().entities, before);
}

impl WorkbenchTest {
    fn vertex_screen(&self, world: [f64; 2]) -> Pos2 {
        self.app
            .sketch
            .as_ref()
            .unwrap()
            .to_screen(self.sketch_canvas(), world)
    }

    fn vertex_press(&mut self, at: [f64; 2]) {
        let pos = self.vertex_screen(at);
        self.pass(vec![Event::PointerMoved(pos)]);
        self.pass(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn vertex_motion(&mut self, at: [f64; 2]) {
        self.pass(vec![Event::PointerMoved(self.vertex_screen(at))]);
        self.idle();
    }

    fn vertex_release(&mut self, at: [f64; 2]) {
        self.pass(vec![Event::PointerButton {
            pos: self.vertex_screen(at),
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        self.idle();
    }

    fn assert_vertex_plate(&self, width: f64, height: f64) {
        let actual = &self.app.sketch().unwrap().entities;
        let expected = [[0.0, 0.0], [width, 0.0], [width, height], [0.0, height]];
        assert_eq!(actual.len(), 4);
        for (i, edge) in actual.iter().enumerate() {
            let SketchEntity::Line { p0, p1 } = edge else {
                panic!("expected line")
            };
            check_vertex_xy(*p0, expected[i]);
            check_vertex_xy(*p1, expected[(i + 1) % 4]);
        }
    }

    fn assert_drawn_ghost(&self, [a, b]: [[f64; 2]; 2]) {
        let [a, b] = [a, b].map(|p| self.vertex_screen(p));
        fn has_segment(shape: &Shape, a: Pos2, b: Pos2) -> bool {
            match shape {
                Shape::LineSegment { points, stroke } if stroke.width >= 2.0 => {
                    (points[0].distance(a) < 0.8 && points[1].distance(b) < 0.8)
                        || (points[0].distance(b) < 0.8 && points[1].distance(a) < 0.8)
                }
                Shape::Vec(items) => items.iter().any(|item| has_segment(item, a, b)),
                _ => false,
            }
        }
        assert!(
            self.full
                .shapes
                .iter()
                .any(|shape| has_segment(&shape.shape, a, b)),
            "tentative outline should follow the mouse in the native paint list"
        );
    }

    fn native_vertex_drag_roundtrip(&mut self, dir: &Path, shots: Option<&Path>) {
        self.begin_plate();
        self.place_dimension([18.0, 0.0], [18.0, -13.0], "40");
        assert!(self.contains("Степеней свободы: 1"));
        self.key(Key::V, Modifiers::NONE);
        self.assert_vertex_plate(40.0, 22.0);
        let cache = self.app.eval_cache_stats();
        self.vertex_press([40.0, 22.0]);
        self.vertex_motion([46.0, 25.0]);
        self.assert_drawn_ghost([[0.0, 25.0], [40.0, 25.0]]);
        self.assert_vertex_plate(40.0, 22.0);
        self.vertex_motion([46.0, 29.0]);
        self.assert_drawn_ghost([[0.0, 29.0], [40.0, 29.0]]);
        assert!(self.contains("Свободна ось Y"));
        assert_eq!(self.app.eval_cache_stats(), cache);
        assert!(self.app.part().is_none() && self.app.operation.is_none());
        self.shot(shots, "01-drag-one-free-axis");
        self.vertex_release([46.0, 29.0]);
        self.assert_vertex_plate(40.0, 29.0);
        self.key(Key::Z, Modifiers::COMMAND);
        self.assert_vertex_plate(40.0, 22.0);
        self.key(Key::Y, Modifiers::COMMAND);
        self.assert_vertex_plate(40.0, 29.0);

        self.vertex_press([40.0, 29.0]);
        self.vertex_motion([44.0, 35.0]);
        self.key(Key::Escape, Modifiers::NONE);
        self.vertex_release([44.0, 35.0]);
        self.assert_vertex_plate(40.0, 29.0);
        assert_eq!(self.app.eval_cache_stats(), cache);
        self.key(Key::E, Modifiers::NONE);
        self.click_text("Применить");
        let path = self.save_and_reopen_plate(dir);
        let original = fs::read(&path).unwrap();
        let feature_id = self.app.part().unwrap().features[0].id;
        let original_volume = self.app.volume().unwrap();
        let before_relations = exact(self.app.part().unwrap()).relations.clone().unwrap();

        // Mix D → drag → D in the same *saved* sketch edit. Replaying the
        // final D before the move would make the picked vertex fully fixed.
        self.key(Key::D, Modifiers::NONE);
        self.edit_by_label("40 мм");
        self.submit_mm("42");
        self.key(Key::V, Modifiers::NONE);
        assert_eq!(self.app.sketch().unwrap().tool, SketchTool::Select);
        self.vertex_press([42.0, 29.0]);
        self.vertex_motion([47.0, 36.0]);
        self.assert_drawn_ghost([[0.0, 36.0], [42.0, 36.0]]);
        self.shot(shots, "02-drag-saved-outline");
        self.vertex_release([47.0, 36.0]);
        self.assert_vertex_plate(42.0, 36.0);
        self.key(Key::Z, Modifiers::COMMAND);
        self.assert_vertex_plate(42.0, 29.0);
        self.key(Key::Y, Modifiers::COMMAND);
        self.assert_vertex_plate(42.0, 36.0);
        self.key(Key::D, Modifiers::NONE);
        self.place_dimension([42.0, 17.0], [48.0, 17.0], "38");
        assert!(self.contains(LOCKED));
        self.assert_vertex_plate(42.0, 38.0);
        assert_eq!(fs::read(&path).unwrap(), original);

        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        assert_eq!(self.app.undo_count(), 0);
        assert_eq!(fs::read(&path).unwrap(), original);
        self.shot(shots, "03-checked-complete-3d-draft");
        self.click_text("Применить правку эскиза");
        assert_eq!(self.app.undo_count(), 1);
        assert!((self.app.volume().unwrap() - 42.0 * 38.0 * 5.0).abs() < 1e-6);
        self.key(Key::Z, Modifiers::COMMAND);
        assert!((self.app.volume().unwrap() - original_volume).abs() < 1e-5);
        self.key(Key::Y, Modifiers::COMMAND);
        self.key(Key::S, Modifiers::COMMAND);
        let final_part = Part::from_file(&path).unwrap();
        let result = exact(&final_part);
        let before =
            exact(&Part::from_json(std::str::from_utf8(&original).unwrap()).unwrap()).clone();
        assert_eq!(result.outer, before.outer);
        assert_eq!(
            result.points.iter().map(|p| p.id).collect::<Vec<_>>(),
            before.points.iter().map(|p| p.id).collect::<Vec<_>>()
        );
        let after = result.relations.as_ref().unwrap();
        assert_eq!(after.items.len(), before_relations.items.len() + 1);
        assert_eq!(
            after.items[..before_relations.items.len()]
                .iter()
                .map(|r| r.id())
                .collect::<Vec<_>>(),
            before_relations
                .items
                .iter()
                .map(|r| r.id())
                .collect::<Vec<_>>()
        );
        assert_eq!(final_part.features[0].id, feature_id);
        assert_eq!(result.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
        self.app.load_part(&path).unwrap();
        self.idle();
        self.click_text("01 Выдавить");
        self.click_text("Редактировать эскиз");
        self.vertex_press([42.0, 38.0]);
        self.vertex_motion([47.0, 43.0]);
        self.vertex_release([47.0, 43.0]);
        self.assert_vertex_plate(42.0, 38.0);
        assert_eq!(self.app.undo_count(), 0);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|m| m.contains("закреплена"))
        );
        self.shot(shots, "04-reopened-fixed-vertex");
    }

    fn floating_vertex_drag(&mut self, shots: Option<&Path>) {
        self.click_text("Создать эскиз");
        self.key(Key::R, Modifiers::NONE);
        self.click_sketch([-17.0, -9.0]);
        self.click_sketch([17.0, 9.0]);
        self.key(Key::D, Modifiers::NONE);
        self.place_dimension([0.0, -9.0], [0.0, -20.0], "34");
        self.place_dimension([17.0, 0.0], [32.0, 0.0], "18");
        assert!(self.contains("Степеней свободы: 2"));
        self.key(Key::V, Modifiers::NONE);
        let before = self.app.sketch().unwrap().entities.clone();
        self.vertex_press([17.0, 9.0]);
        self.vertex_motion([24.0, 13.0]);
        self.assert_drawn_ghost([[-10.0, 13.0], [24.0, 13.0]]);
        self.shot(shots, "05-moving-floating-outline");
        self.vertex_release([24.0, 13.0]);
        for (old, new) in before.iter().zip(&self.app.sketch().unwrap().entities) {
            let (SketchEntity::Line { p0, p1 }, SketchEntity::Line { p0: a, p1: b }) = (old, new)
            else {
                panic!("expected four straight lines");
            };
            check_vertex_xy(*a, [p0[0] + 7.0, p0[1] + 4.0]);
            check_vertex_xy(*b, [p1[0] + 7.0, p1[1] + 4.0]);
        }
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 2"));
        assert!(!self.contains(LOCKED));
        assert!(self.contains("18 мм") && self.contains("34 мм"));
    }
}

fn check_vertex_xy([x, y]: [f64; 2], [a, b]: [f64; 2]) {
    // Native pixels convert through f32 view scale. Ranks/relations are
    // checked separately against the exact saved profile.
    assert!(
        (x - a).abs() < 0.0001 && (y - b).abs() < 0.0001,
        "[{x}, {y}] != [{a}, {b}]"
    );
}

#[test]
fn workbench_vertex_drag_keeps_the_free_axis_and_replays_mixed_saved_edits() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1366, 840, None).native_vertex_drag_roundtrip(&dir.0, None);
}

#[test]
fn workbench_vertex_drag_moves_floating_linear_groups_not_their_dimensions() {
    WorkbenchTest::new(1366, 840, None).floating_vertex_drag(None);
}

#[test]
#[ignore = "explicit WGPU vertex drag proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_vertex_drag_wgpu_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output path"));
    fs::create_dir_all(&dir).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new()))
        .native_vertex_drag_roundtrip(&dir, Some(&dir));
    WorkbenchTest::new(1366, 840, Some(Proof::new())).floating_vertex_drag(Some(&dir));
}

fn vertex_touch(id: u64, phase: egui::TouchPhase, pos: Pos2) -> Event {
    Event::Touch {
        device_id: egui::TouchDeviceId(1),
        id: egui::TouchId(id),
        phase,
        pos,
        force: None,
    }
}

fn vertex_button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn workbench_vertex_drag_leaves_taps_drawing_right_pan_and_pinch_distinct() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.begin_plate();
    test.place_dimension([18.0, 0.0], [18.0, -13.0], "40");
    test.key(Key::V, Modifiers::NONE);
    let base = test.app.sketch().unwrap().entities.clone();
    test.click_sketch([20.0, 22.0]);
    assert!(test.app.sketch().unwrap().selected.is_some());
    test.assert_vertex_plate(40.0, 22.0);

    test.key(Key::L, Modifiers::NONE);
    test.vertex_press([40.0, 22.0]);
    test.vertex_motion([47.0, 29.0]);
    test.vertex_release([47.0, 29.0]);
    assert_eq!(test.app.sketch().unwrap().entities, base);
    assert!(test.app.sketch().unwrap().pending.is_empty());
    test.key(Key::V, Modifiers::NONE);

    let p = test.vertex_screen([40.0, 22.0]);
    let q = p + egui::vec2(18.0, 13.0);
    test.pass(vec![
        Event::PointerMoved(p),
        vertex_button(p, PointerButton::Secondary, true),
    ]);
    test.pass(vec![Event::PointerMoved(q)]);
    test.pass(vec![vertex_button(q, PointerButton::Secondary, false)]);
    test.idle();
    assert!(test.vertex_screen([40.0, 22.0]).distance(p) > 10.0);
    test.assert_vertex_plate(40.0, 22.0);

    let p = test.vertex_screen([40.0, 22.0]);
    let q = test.vertex_screen([46.0, 27.0]);
    let r = p + egui::vec2(-45.0, 18.0);
    test.pass(vec![
        Event::PointerMoved(p),
        vertex_button(p, PointerButton::Primary, true),
        vertex_touch(1, egui::TouchPhase::Start, p),
    ]);
    test.pass(vec![
        Event::PointerMoved(q),
        vertex_touch(1, egui::TouchPhase::Move, q),
    ]);
    test.assert_drawn_ghost([[0.0, 27.0], [40.0, 27.0]]);
    test.pass(vec![vertex_touch(2, egui::TouchPhase::Start, r)]);
    test.pass(vec![
        vertex_touch(1, egui::TouchPhase::End, q),
        vertex_touch(2, egui::TouchPhase::End, r),
        vertex_button(q, PointerButton::Primary, false),
        Event::PointerGone,
    ]);
    test.idle();
    test.assert_vertex_plate(40.0, 22.0);

    // End + pointer disappearance is normal for a single completed touch.
    let p = test.vertex_screen([40.0, 22.0]);
    let q = test.vertex_screen([46.0, 27.0]);
    test.pass(vec![
        Event::PointerMoved(p),
        vertex_button(p, PointerButton::Primary, true),
        vertex_touch(3, egui::TouchPhase::Start, p),
    ]);
    test.pass(vec![
        Event::PointerMoved(q),
        vertex_touch(3, egui::TouchPhase::Move, q),
    ]);
    test.pass(vec![
        vertex_touch(3, egui::TouchPhase::End, q),
        vertex_button(q, PointerButton::Primary, false),
        Event::PointerGone,
    ]);
    test.idle();
    test.assert_vertex_plate(40.0, 27.0);
}

#[test]
fn workbench_vertex_drag_refuses_hidden_dependent_failure_and_arc_or_hole_profiles() {
    let dir = GuardFixture::new();
    let path = dir.path("hidden-dependent-vertex.json");
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.begin_plate();
    test.place_dimension([18.0, 0.0], [18.0, -13.0], "40");
    test.key(Key::V, Modifiers::NONE);
    test.key(Key::E, Modifiers::NONE);
    test.click_text("Применить");
    let mut model = test.app.part().unwrap().clone();
    let at = model.features.len();
    history::stage(
        &mut model,
        HistoryCommand::Add {
            at,
            kind: FeatureKind::Box {
                size: [1.0; 3],
                at: [20.0, 21.0, 2.0],
                mode: Mode::Intersect,
            },
        },
    )
    .unwrap();
    assert!(model.evaluate().unwrap().volume() > 0.0);
    model.rollback = Some(1);
    fs::write(&path, model.to_json().unwrap()).unwrap();
    let saved = fs::read(&path).unwrap();
    test.app.set_recent_path(dir.path("recent.json"));
    test.app.load_part(&path).unwrap();
    test.idle();
    test.click_text("01 Выдавить");
    test.click_text("Редактировать эскиз");
    test.vertex_press([40.0, 22.0]);
    test.vertex_motion([44.0, 15.0]);
    test.vertex_release([44.0, 15.0]);
    test.assert_vertex_plate(40.0, 15.0);
    test.click_text("Предпросмотр правки");
    assert!(!is_preview(&test));
    assert_eq!(test.app.undo_count(), 0);
    assert!(!test.app.has_unsaved_changes());
    assert_eq!(
        test.app.part().unwrap().to_json().unwrap(),
        model.to_json().unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), saved);
    assert!(
        test.full
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, Shape::Text(text)
            if text.galley.text().contains("нарушает полную историю"))),
        "native inspector must report the hidden-suffix failure: {:?}",
        test.app.status()
    );

    let mut bore = WorkbenchTest::new(1366, 840, None);
    bore.begin_plate();
    bore.key(Key::Escape, Modifiers::NONE);
    bore.key(Key::C, Modifiers::NONE);
    bore.click_sketch([20.0, 10.0]);
    bore.click_sketch([23.0, 10.0]);
    bore.key(Key::V, Modifiers::NONE);
    let before = bore.app.sketch().unwrap().entities.clone();
    bore.vertex_press([37.0, 22.0]);
    bore.vertex_motion([43.0, 27.0]);
    bore.vertex_release([43.0, 27.0]);
    assert_eq!(bore.app.sketch().unwrap().entities, before);
    assert!(
        bore.app
            .sketch
            .as_ref()
            .unwrap()
            .message
            .as_deref()
            .is_some_and(|m| m.contains("без отверстий и нелинейных размеров"))
    );
}

#[test]
fn workbench_vertex_drag_on_raw_outline_moves_shared_vertex_without_inferring_equations() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.click_text("Создать эскиз");
    test.key(Key::R, Modifiers::NONE);
    test.click_sketch([-17.0, -9.0]);
    test.click_sketch([17.0, 9.0]);
    test.key(Key::V, Modifiers::NONE);
    let original = test.app.sketch().unwrap().entities.clone();
    // Releasing near a point does not authorize a drag begun in blank space.
    test.vertex_press([0.0, 0.0]);
    test.vertex_motion([17.0, 9.0]);
    test.vertex_release([17.0, 9.0]);
    assert_eq!(test.app.sketch().unwrap().entities, original);
    test.vertex_press([17.0, 9.0]);
    test.vertex_motion([22.0, 13.0]);
    test.vertex_release([22.0, 13.0]);
    let actual = &test.app.sketch().unwrap().entities;
    assert_eq!(actual[0], original[0]);
    assert_eq!(actual[3], original[3]);
    let SketchEntity::Line { p0, p1: tip_a } = actual[1] else {
        panic!("expected line")
    };
    let SketchEntity::Line { p0: tip_b, p1 } = actual[2] else {
        panic!("expected line")
    };
    check_vertex_xy(p0, [17.0, -9.0]);
    check_vertex_xy(p1, [-17.0, 9.0]);
    check_vertex_xy(tip_a, [22.0, 13.0]);
    assert_eq!(tip_a, tip_b);
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    assert!(exact(test.app.part().unwrap()).relations.is_none());
}

impl WorkbenchTest {
    // Count the little green lock bodies inside the canvas, not the file,
    // tree or inspector icons. A correct badge alone is insufficient.
    fn painted_edge_locks(&self) -> usize {
        fn count(shape: &Shape, canvas: Rect, color: Color32) -> usize {
            match shape {
                Shape::Rect(r)
                    if r.fill == color
                        && canvas.contains(r.rect.center())
                        && (r.rect.size() - egui::vec2(10., 7.)).length() < 0.01 =>
                {
                    1
                }
                Shape::Vec(items) => items.iter().map(|s| count(s, canvas, color)).sum(),
                _ => 0,
            }
        }
        let canvas = self.sketch_canvas();
        let green = self.app.studio.colors().success;
        self.full
            .shapes
            .iter()
            .map(|s| count(&s.shape, canvas, green))
            .sum()
    }

    fn linked_sides_workflow(&mut self, dir: &Path, shots: Option<&Path>) {
        use crate::exact_sketch::relations::Relation;
        self.straighten_rough_outline(shots);
        self.click_sketch([18., 0.]);
        self.shot(shots, "04-select-equal");
        self.click_text("=  Равная длина");
        self.click_sketch([39., 22.]); // a vertex is not a second line
        assert!(self.app.sketch.as_ref().unwrap().message.is_some());
        self.plate_points(39., 22.);
        self.key(Key::Escape, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 2"));
        self.click_sketch([18., 0.]);
        self.click_text("=  Равная длина");
        self.pass(vec![Event::PointerMoved(self.vertex_screen([39., 11.]))]);
        self.idle();
        assert!(self.contains("Укажите второй отрезок равной длины · Esc отменить"));
        assert_eq!(self.app.sketch().unwrap().tool, SketchTool::Dimension);
        self.shot(shots, "05-both-segments");
        self.click_sketch([39., 11.]);
        assert!(
            self.contains("Степеней свободы: 1"),
            "{:?}",
            self.app.sketch.as_ref().unwrap().message
        );
        assert!(!self.contains(LOCKED));
        self.assert_vertex_plate(30.5, 30.5);
        assert_eq!(self.painted_edge_locks(), 0);
        self.shot(shots, "06-one-freedom");
        self.key(Key::Z, Modifiers::COMMAND);
        self.plate_points(39., 22.);
        self.key(Key::Y, Modifiers::COMMAND);
        self.assert_vertex_plate(30.5, 30.5);

        // One real freedom, not just a badge: project the unequal pointer
        // deltas onto the diagonal. Neither a fake lock nor a saved driver.
        self.key(Key::V, Modifiers::NONE);
        assert_eq!(self.app.sketch().unwrap().tool, SketchTool::Select);
        let cache = self.app.eval_cache_stats();
        self.vertex_press([30.5, 30.5]);
        self.vertex_motion([38.5, 34.5]);
        self.assert_drawn_ghost([[0., 36.5], [36.5, 36.5]]);
        self.assert_vertex_plate(30.5, 30.5);
        assert_eq!(self.app.eval_cache_stats(), cache);
        assert!(self.contains("По связям: X 36.50 · Y 36.50 мм"));
        self.shot(shots, "06b-move-free-square");
        self.vertex_release([38.5, 34.5]);
        self.assert_vertex_plate(36.5, 36.5);
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 1"));
        assert!(!self.contains(LOCKED));
        assert_eq!(self.painted_edge_locks(), 0);
        self.place_dimension([15., 0.], [15., -12.], "36");
        self.plate_points(36., 36.); // not a damped approximation of 36
        assert!(self.contains(LOCKED));
        self.key(Key::V, Modifiers::NONE);
        self.vertex_press([36., 36.]);
        self.vertex_motion([42., 38.]);
        self.vertex_release([42., 38.]);
        self.assert_vertex_plate(36., 36.);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|msg| msg.contains("Вершина закреплена"))
        );
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains(LOCKED));
        assert_eq!(self.painted_edge_locks(), 4);
        self.shot(shots, "07-one-driver-locked");
        self.click_sketch([36., 18.]);
        self.click_sketch([48., 18.]);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|s| s.contains("следует из связей"))
        );
        assert!(self.contains(LOCKED));
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - 36. * 36. * 5.).abs() < 1e-6);
        let path = self.save_and_reopen_plate(dir);
        let bytes = fs::read(&path).unwrap();
        if shots.is_some() {
            fs::write(dir.join("square-36.json"), &bytes).unwrap();
        }
        let before = self.app.part().unwrap().clone();
        assert_eq!(
            exact(&before)
                .constraint_state(&[])
                .unwrap()
                .degrees_of_freedom,
            0
        );
        let pair = exact(&before).relations.as_ref().unwrap().items[5];
        let Relation::EqualLength { first, second, .. } = pair else {
            panic!("expected equal length")
        };
        self.key(Key::D, Modifiers::NONE);
        self.click_sketch([18., 0.]);
        self.click_text(&format!("Снять равенство с №{}", second.0));
        self.assert_vertex_plate(36., 36.);
        assert!(self.contains("Степеней свободы: 1"));
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains(LOCKED));
        assert_ne!(first, second);
        self.edit_by_label("36 мм");
        self.submit_mm("44");
        self.assert_vertex_plate(44., 44.);
        assert_eq!(self.painted_edge_locks(), 4);
        self.shot(shots, "08-reopened-44");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self), "{:?}", self.app.status());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(self.app.undo_count(), 0);
        self.click_text("Применить размеры");
        assert_eq!(self.app.undo_count(), 1);
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(
            self.app.part().unwrap().to_value().unwrap(),
            before.to_value().unwrap()
        );
        self.key(Key::Y, Modifiers::COMMAND);
        self.key(Key::F, Modifiers::NONE);
        if shots.is_some() {
            // Leave space for the bottom navigation overlay.
            let center = Pos2::new(self.width as f32 * 0.48, self.height as f32 * 0.53);
            self.pass(vec![Event::PointerMoved(center), Event::Zoom(0.74)]);
            self.idle();
            self.shot(shots, "09-applied-solid");
        }
        self.key(Key::S, Modifiers::COMMAND);
        let fresh = Part::from_file(&path).unwrap();
        assert_eq!(fresh.features[0].id, before.features[0].id);
        let result = exact(&fresh);
        assert_eq!(result.outer, exact(&before).outer);
        let relations = &result.relations.as_ref().unwrap().items;
        assert_eq!(relations.len(), 7);
        assert_eq!(relations[5], pair);
        assert_eq!(result.constraint_state(&[]).unwrap().locked_curves.len(), 4);
        let step = dir.join("square-44.step");
        self.key(Key::E, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::ExportStep);
        self.app.step_path = step.display().to_string();
        self.click_text("Экспортировать");
        let solids = crate::io::read_step(&mut fs::File::open(step).unwrap()).unwrap();
        assert_eq!(solids.len(), 1);
        assert!((solids[0].volume() - 44. * 44. * 5.).abs() < 1e-6);
    }
}

#[test]
fn workbench_equal_length_drives_all_four_sides_with_one_dimension() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1200, 850, None).linked_sides_workflow(&dir.0, None);
}
#[test]
#[ignore = "explicit native egui/WGPU proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_equal_length_wgpu_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").unwrap());
    fs::create_dir_all(&dir).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).linked_sides_workflow(&dir, Some(&dir));
    let oblique = dir.join("oblique");
    fs::create_dir_all(&oblique).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new()))
        .equal_angle_workflow(&oblique, Some(&oblique));
}

impl WorkbenchTest {
    fn equal_angle_workflow(&mut self, dir: &Path, shots: Option<&Path>) {
        self.click_text("Создать эскиз");
        self.key(Key::L, Modifiers::NONE);
        let vertices = [[0., 0.], [40., 0.], [32., 21.]];
        for i in [2, 0, 1] {
            self.click_sketch(vertices[i]);
            self.click_sketch(vertices[(i + 1) % 3]);
        }
        self.key(Key::F, Modifiers::NONE);
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 3"));
        self.click_sketch([20., 0.]);
        self.click_text("Длина отрезка");
        // F fits the undimensioned outline. Choose a point halfway to the
        // lower canvas boundary: a hardcoded world offset may hit history.
        let at = self
            .vertex_screen([20., 0.])
            .lerp(self.sketch_canvas().center_bottom(), 0.5);
        assert!(self.sketch_canvas().contains(at));
        self.click(at);
        assert!(self.contains("Длина отрезка · Enter подтвердить"));
        self.submit_mm("40");
        assert!(self.contains("L 40 мм") && self.contains("Степеней свободы: 2"));
        self.click_sketch([20., 0.]);
        self.click_text("=  Равная длина");
        self.click_sketch([16., 10.5]);
        assert!(self.contains("Степеней свободы: 1") && !self.contains(LOCKED));
        self.assert_triangle_sides(40., 40., 21f64.atan2(32.).to_degrees());
        self.shot(shots, "10-free-angle");
        self.click_sketch([16., 10.5]);
        self.click_text("Угол между отрезками");
        self.click_sketch([20., 0.]);
        self.click_sketch([17., 5.]);
        self.submit_mm("30");
        self.assert_triangle_sides(40., 40., 30.);
        assert!(self.contains("30°") && self.contains("L 40 мм") && self.contains(LOCKED));
        assert_eq!(self.painted_edge_locks(), 3);
        self.shot(shots, "11-angle-locked");
        self.key(Key::E, Modifiers::NONE);
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - 2000.).abs() < 1e-6);
        let path = self.save_and_reopen_plate(dir);
        let before = fs::read(&path).unwrap();
        self.edit_by_label("L 40 мм");
        self.submit_mm("50");
        self.assert_triangle_sides(50., 50., 30.);
        assert!(self.contains("30°") && self.contains("L 50 мм") && self.contains(LOCKED));
        self.shot(shots, "12-reopened-50");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        assert_eq!(fs::read(&path).unwrap(), before);
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        let edited = Part::from_file(&path).unwrap();
        assert_eq!(
            exact(&edited)
                .constraint_state(&[])
                .unwrap()
                .locked_curves
                .len(),
            3
        );
        assert!((edited.evaluate().unwrap().volume() - 3125.).abs() < 1e-6);
    }
}

#[test]
fn workbench_equal_length_and_true_length_keep_the_angle_free_until_explicitly_driven() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1250, 850, None).equal_angle_workflow(&dir.0, None);
}

#[test]
fn workbench_equal_length_rejects_redundant_rows_and_guarded_history() {
    let dir = GuardFixture::new();
    let path = dir.path("rollback-equal-length.json");
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.begin_plate();
    test.place_dimension([18., 0.], [18., -12.], "17");
    test.click_sketch([8., 0.]);
    test.click_text("=  Равная длина");
    test.click_sketch([8., 22.]); // opposite side is implied by H/V
    assert!(
        test.app
            .sketch
            .as_ref()
            .unwrap()
            .message
            .as_deref()
            .is_some_and(|s| s.contains("Не удалось связать"))
    );
    test.assert_vertex_plate(17., 22.);
    test.key(Key::Escape, Modifiers::NONE);
    test.key(Key::E, Modifiers::NONE);
    test.click_text("Применить");
    let mut model = test.app.part().unwrap().clone();
    history::stage(
        &mut model,
        HistoryCommand::Add {
            at: 1,
            kind: FeatureKind::Box {
                size: [1.; 3],
                at: [10., 20., 2.],
                mode: Mode::Intersect,
            },
        },
    )
    .unwrap();
    assert!(model.evaluate().unwrap().volume() > 0.);
    model.rollback = Some(1);
    fs::write(&path, model.to_json().unwrap()).unwrap();
    let original = fs::read(&path).unwrap();
    test.app.set_recent_path(dir.path("recent.json"));
    test.app.load_part(&path).unwrap();
    test.idle();
    test.click_text("01 Выдавить");
    test.click_text("Редактировать эскиз");
    test.key(Key::D, Modifiers::NONE);
    test.click_sketch([8., 0.]);
    test.click_text("=  Равная длина");
    test.click_sketch([17., 11.]);
    test.assert_vertex_plate(17., 17.);
    test.key(Key::Enter, Modifiers::NONE);
    assert!(!is_preview(&test));
    assert!(test.full.shapes.iter().any(|s| {
        matches!(&s.shape, Shape::Text(t) if t.galley.text().contains("нарушает полную историю"))
    }));
    assert_eq!(test.app.undo_count(), 0);
    assert!(!test.app.has_unsaved_changes());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(
        test.app.part().unwrap().to_value().unwrap(),
        model.to_value().unwrap()
    );
}

impl WorkbenchTest {
    fn tangent_corner_points(&self) -> ([f64; 2], [f64; 2]) {
        let entities = &self.app.sketch().unwrap().entities;
        let tip = entities
            .iter()
            .find_map(|e| match *e {
                SketchEntity::Line { p0: [0., 0.], p1 } => Some(p1),
                SketchEntity::Line { p0, p1: [0., 0.] } => Some(p0),
                _ => None,
            })
            .unwrap();
        let through = entities
            .iter()
            .find_map(|e| match *e {
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } if (start == [0., 0.] && end == [40., 0.])
                    || (end == [0., 0.] && start == [40., 0.]) =>
                {
                    Some(through)
                }
                _ => None,
            })
            .unwrap();
        (tip, through)
    }

    fn tangent_corner_arc_probe(&self) -> [f64; 2] {
        let (_, [x, y]) = self.tangent_corner_points();
        assert!((x - 20.).abs() < 1e-9 && y < 0.);
        let h = -y;
        let r = (400. + h * h) / (2. * h);
        [10., r - h - (r * r - 100.).sqrt()]
    }

    fn assert_tangent_corner(&self, want_len: f64, want_r: f64) {
        let ([lx, ly], [tx, ty]) = self.tangent_corner_points();
        assert!((tx - 20.).abs() < 1e-8 && ty < 0.);
        let h = -ty;
        let r = (400. + h * h) / (2. * h);
        let len = lx.hypot(ly);
        assert!(lx < 0. && ly > 0. && (len - want_len).abs() < 1e-7 && (r - want_r).abs() < 1e-7);
        assert!((20. * lx + (r - h) * ly).abs() / (r * len) < 1e-9);
    }

    fn tangent_workflow(&mut self, dir: &Path, shots: Option<&Path>) {
        use crate::exact_sketch::relations::Relation;
        self.click_text("Создать эскиз");
        self.key(Key::L, Modifiers::NONE);
        self.click_sketch([-22., 11.]);
        self.click_sketch([0., 0.]);
        self.key(Key::A, Modifiers::NONE);
        self.click_sketch([0., 0.]);
        self.click_sketch([20., -8.]);
        self.click_sketch([40., 0.]);
        self.key(Key::L, Modifiers::NONE);
        self.click_sketch([40., 0.]);
        self.click_sketch([-22., 11.]);
        assert_eq!(self.app.sketch().unwrap().counts(), (2, 0, 1));
        self.key(Key::D, Modifiers::NONE);
        self.click_text("Закрепить точку");
        self.click_sketch([40., 0.]);
        self.click_sketch([0., 0.]);
        self.place_dimension([20., -8.], [16., -19.], "20");
        assert!(self.contains("Степеней свободы: 3"));
        let original = self.app.sketch().unwrap().entities.clone();
        self.shot(shots, "01-rough-line-and-arc");
        self.click_sketch([-11., 5.5]);
        self.click_text("Касание");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(self.contains("Сначала щёлкните по дуге для касания."));
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .check_dimension_input()
                .is_err()
        );
        assert_eq!(self.app.sketch().unwrap().entities, original);
        self.click_sketch([9., 5.5]); // wrong curve, not the adjacent arc
        assert!(self.contains("Щёлкните по соседней дуге с общей вершиной, не по точке или пазу."));
        assert_eq!(self.app.sketch().unwrap().entities, original);
        self.key(Key::Escape, Modifiers::NONE);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .check_dimension_input()
                .is_ok()
        );

        self.click_sketch([-11., 5.5]);
        self.click_text("Касание");
        let arc_pick = self.tangent_corner_arc_probe();
        self.pass(vec![Event::PointerMoved(self.vertex_screen(arc_pick))]);
        self.idle();
        self.shot(shots, "02-pick-adjacent-arc");
        self.click_sketch(arc_pick);
        assert!(self.contains("Степеней свободы: 2"));
        assert!(!self.contains(LOCKED));
        assert_ne!(self.app.sketch().unwrap().entities, original);
        let ([lx, ly], _) = self.tangent_corner_points();
        self.click_sketch([lx * 0.5, ly * 0.5]);
        self.click_text("Длина отрезка");
        self.click_sketch([lx * 0.15 - 4., ly * 0.8 + 8.]);
        self.submit_mm("30");
        assert!(self.contains("Степеней свободы: 1") && self.contains("L 30 мм"));
        assert!(!self.contains(LOCKED));
        assert_eq!(self.painted_edge_locks(), 0);
        self.shot(shots, "03-radius-still-free");
        self.place_dimension(self.tangent_corner_arc_probe(), [11., -22.], "25");
        assert!(self.contains(LOCKED) && self.contains("R 25 мм"));
        assert_eq!(self.painted_edge_locks(), 3);
        self.assert_tangent_corner(30., 25.);
        self.shot(shots, "04-tangent-radius-and-length-locked");

        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self), "{:?}", self.app.status());
        self.click_text("Применить");
        let path = self.save_and_reopen_plate(dir);
        let bytes = fs::read(&path).unwrap();
        if shots.is_some() {
            fs::write(dir.join("tangent-before-edit.part.json"), &bytes).unwrap();
        }
        let prior = self.app.part().unwrap().clone();
        let tangent = *exact(&prior)
            .relations
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|r| matches!(r, Relation::LineArcTangent { .. }))
            .unwrap();
        let Relation::LineArcTangent { arc, .. } = tangent else {
            unreachable!()
        };
        self.key(Key::D, Modifiers::NONE);
        let ([lx, ly], _) = self.tangent_corner_points();
        self.click_sketch([lx * 0.5, ly * 0.5]);
        self.click_text(&format!("Снять касание с дугой №{}", arc.0));
        self.assert_tangent_corner(30., 25.);
        assert!(self.contains("Степеней свободы: 1"));
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains(LOCKED));
        self.edit_by_label("L 30 мм");
        self.submit_mm("36");
        self.assert_tangent_corner(36., 25.);
        self.edit_by_label("R 25 мм");
        self.submit_mm("29");
        self.assert_tangent_corner(36., 29.);
        assert_eq!(self.painted_edge_locks(), 3);
        self.shot(shots, "05-reopened-length-and-radius");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self), "{:?}", self.app.status());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(self.app.undo_count(), 0);
        self.click_text("Применить размеры");
        assert_eq!(self.app.undo_count(), 1);
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(
            self.app.part().unwrap().to_value().unwrap(),
            prior.to_value().unwrap()
        );
        self.key(Key::Y, Modifiers::COMMAND);
        self.key(Key::S, Modifiers::COMMAND);
        let current = Part::from_file(&path).unwrap();
        assert_eq!(current.features[0].id, prior.features[0].id);
        assert_eq!(exact(&current).outer, exact(&prior).outer);
        assert!(
            exact(&current)
                .relations
                .as_ref()
                .unwrap()
                .items
                .contains(&tangent)
        );
        assert_eq!(
            exact(&current)
                .constraint_state(&[])
                .unwrap()
                .degrees_of_freedom,
            0
        );
        let step = dir.join("tangent.step");
        self.key(Key::E, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::ExportStep);
        self.app.step_path = step.display().to_string();
        self.click_text("Экспортировать");
        let bodies = crate::io::read_step(&mut fs::File::open(step).unwrap()).unwrap();
        assert_eq!(bodies.len(), 1);
        assert!((bodies[0].volume() - current.evaluate().unwrap().volume()).abs() < 1e-6);

        // R29 shrinks the curved bottom past this tiny intersect. A display
        // rollback must not turn the now-broken suffix into a valid edit.
        let mut guarded = prior;
        history::stage(
            &mut guarded,
            HistoryCommand::Add {
                at: 1,
                kind: FeatureKind::Box {
                    size: [0.2; 3],
                    at: [20., -9., 2.],
                    mode: Mode::Intersect,
                },
            },
        )
        .unwrap();
        assert!(guarded.evaluate().unwrap().volume() > 0.);
        guarded.rollback = Some(1);
        let guard_path = dir.join("guarded-tangent.json");
        let guard = guarded.to_json().unwrap();
        fs::write(&guard_path, &guard).unwrap();
        let mut reopened = QcApp::new(None);
        reopened.set_recent_path(dir.join("guarded-recents.json"));
        reopened.load_part(&guard_path).unwrap();
        self.app = reopened;
        self.idle();
        self.click_text("01 Выдавить");
        self.click_text("Редактировать эскиз");
        self.key(Key::D, Modifiers::NONE);
        self.edit_by_label("R 25 мм");
        self.submit_mm("29");
        self.assert_tangent_corner(30., 29.);
        self.key(Key::Enter, Modifiers::NONE);
        assert!(!is_preview(self));
        assert!(self.full.shapes.iter().any(|s| {
            matches!(&s.shape, Shape::Text(t) if t.galley.text().contains("нарушает полную историю"))
        }));
        assert_eq!(self.app.undo_count(), 0);
        assert!(!self.app.has_unsaved_changes());
        assert_eq!(fs::read_to_string(&guard_path).unwrap(), guard);
        assert_eq!(
            self.app.part().unwrap().to_value().unwrap(),
            guarded.to_value().unwrap()
        );
    }
}

#[test]
fn workbench_tangent_drives_line_and_minor_arc_together_without_fake_locks() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1366, 840, None).tangent_workflow(&dir.0, None);
}

#[test]
#[ignore = "explicit native egui/WGPU proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_tangent_wgpu_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").unwrap());
    fs::create_dir_all(&dir).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).tangent_workflow(&dir, Some(&dir));
}

impl WorkbenchTest {
    fn reference_length_workflow(&mut self, root: &Path, shots: Option<&Path>) {
        use crate::exact_sketch::{CurveId, relations::RelationId};
        self.begin_plate();
        self.place_dimension([18., 0.], [18., -13.], "48");
        self.place_dimension([48., 11.], [64., 11.], "28");
        assert!(self.contains(LOCKED));
        let points = self.app.sketch().unwrap().entities.clone();

        self.click_sketch([24., 28.]);
        self.click_sketch([24., 40.]);
        assert!(
            !self.contains("(L 48 мм)"),
            "redundant driving input never becomes a measurement"
        );
        assert!(!self.ctx.memory(|m| m.has_focus(egui::Id::unique(FIELD))));
        assert_eq!(self.app.sketch().unwrap().entities, points);
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|s| s.contains("следует из связей"))
        );

        self.click_sketch([24., 28.]);
        self.click_text("Справочная длина");
        self.pass(vec![Event::Text("99".into())]);
        assert!(!self.ctx.memory(|m| m.has_focus(egui::Id::unique(FIELD))));
        assert!(
            self.app
                .sketch
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .is_some_and(|s| s.contains("число не вводится"))
        );
        self.click_sketch([24., 40.]);
        assert!(self.contains(LOCKED) && self.contains("(L 48 мм)"));
        assert_eq!(self.painted_edge_locks(), 4);
        assert_eq!(self.app.sketch().unwrap().entities, points);
        self.shot(shots, "01-reference-and-drivers");
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains(LOCKED) && !self.contains("(L 48 мм)"));
        assert_eq!(self.app.sketch().unwrap().entities, points);
        self.key(Key::Y, Modifiers::COMMAND);
        assert!(self.contains("(L 48 мм)"));
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        let path = self.save_and_reopen_plate(root);
        let before = self.app.part().unwrap().clone();
        let first = exact(&before);
        assert_eq!(first.reference_lengths().len(), 1);
        assert_eq!(first.reference_lengths()[0].id, RelationId(8));
        assert_eq!(first.reference_lengths()[0].line, CurveId(3));
        assert_eq!(first.reference_length_mm(RelationId(8)).unwrap(), 48.);
        assert_eq!(first.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
        assert_eq!(first.relations.as_ref().unwrap().items.len(), 7);
        let source_bytes = fs::read(&path).unwrap();

        self.key(Key::D, Modifiers::NONE);
        let at = self
            .text_point("(L 48 мм)")
            .expect("reference annotation survives the new app");
        self.click(at);
        self.click(at);
        assert!(self.contains("Справочная длина · не управляет эскизом"));
        assert!(self.contains("Удалить справочный размер"));
        assert!(!self.ctx.memory(|m| m.has_focus(egui::Id::unique(FIELD))));
        self.shot(shots, "02-read-only-after-reopen");
        self.key(Key::D, Modifiers::NONE);

        self.edit_by_label("48 мм");
        self.submit_mm("60");
        self.assert_vertex_plate(60., 28.);
        assert!(self.contains(LOCKED) && self.contains("(L 60 мм)"));
        assert_eq!(self.painted_edge_locks(), 4);
        self.key(Key::Z, Modifiers::COMMAND);
        assert!(self.contains("(L 48 мм)"));
        self.key(Key::Y, Modifiers::COMMAND);
        assert!(self.contains("(L 60 мм)"));
        self.shot(shots, "03-live-reference-60");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self), "{:?}", self.app.status());
        assert_eq!(fs::read(&path).unwrap(), source_bytes);
        self.click_text("Применить размеры");
        let final_part = self.app.part().unwrap().to_value().unwrap();
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(
            self.app.part().unwrap().to_value().unwrap(),
            before.to_value().unwrap()
        );
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), final_part);
        self.key(Key::S, Modifiers::COMMAND);
        let reopened = Part::from_file(&path).unwrap();
        let final_sketch = exact(&reopened);
        assert_eq!(final_sketch.reference_lengths(), first.reference_lengths());
        assert_eq!(
            final_sketch.reference_length_mm(RelationId(8)).unwrap(),
            60.
        );
        assert_eq!(
            final_sketch
                .constraint_state(&[])
                .unwrap()
                .degrees_of_freedom,
            0
        );
        assert_eq!(final_sketch.relations.as_ref().unwrap().items.len(), 7);
        assert!((reopened.evaluate().unwrap().volume() - 60. * 28. * 5.).abs() < 1e-7);
    }
}

#[test]
fn workbench_reference_length_is_live_read_only_and_undoable() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1366, 840, None).reference_length_workflow(&dir.0, None);
}

#[test]
fn workbench_reference_length_does_not_persist_auto_inferences() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.begin_plate();
    let original = test.app.sketch().unwrap().entities.clone();
    test.click_sketch([18., 0.]);
    test.click_text("Справочная длина");
    // D pictured preliminary H/V and origin suggestions; the readout
    // deliberately returns to the actual unconstrained document.
    assert!(test.contains("Степеней свободы: 8"));
    test.click_sketch([18., -13.]);
    assert!(test.contains("Степеней свободы: 8"));
    assert_eq!(test.painted_edge_locks(), 0);
    assert_eq!(test.app.sketch().unwrap().entities, original);
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    let saved = exact(test.app.part().unwrap());
    assert_eq!(saved.constraint_state(&[]).unwrap().degrees_of_freedom, 8);
    assert!(saved.relations.as_ref().unwrap().items.is_empty());
    assert_eq!(saved.reference_lengths().len(), 1);
}

#[test]
#[ignore = "explicit WGPU proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_reference_length_wgpu_proof() {
    let out =
        PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output directory"))
            .join(format!("reference-length-{}", std::process::id()));
    fs::create_dir_all(&out).unwrap();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).reference_length_workflow(&out, Some(&out));
}

#[test]
fn workbench_reference_only_reopen_offers_axis_hints_until_a_driver_is_accepted() {
    use crate::exact_sketch::relations::RelationId;
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.begin_plate(); // Bare control: proposed H/V and origin, 2 positional freedoms.
    let rough = test.app.sketch().unwrap().entities.clone();
    test.click_sketch([18., 22.]);
    test.click_text("Справочная длина");
    test.click_sketch([18., 35.]);
    assert!(test.contains("Степеней свободы: 8"));
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    let path = test.save_and_reopen_plate(&dir.0);
    let saved_bytes = fs::read(&path).unwrap();
    let original = test.app.part().unwrap().clone();
    let original_sketch = exact(&original);
    let set = original_sketch.relations.as_ref().unwrap();
    assert!(set.items.is_empty() && set.reference_only_history);
    assert_eq!(set.reference_lengths[0].id, RelationId(1));
    assert_eq!(
        original_sketch
            .constraint_state(&[])
            .unwrap()
            .degrees_of_freedom,
        8
    );
    assert_eq!(test.app.sketch().unwrap().entities, rough);

    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Автосвязи H/V и начало"));
    assert!(test.contains("Степеней свободы: 2")); // same preview as bare control
    assert_eq!(
        test.app.part().unwrap().to_value().unwrap(),
        original.to_value().unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), saved_bytes);

    let pos = test
        .text_point("(L 37 мм)")
        .expect("reference survives the reopen");
    test.click(pos);
    assert!(test.contains("Степеней свободы: 8"));
    assert_eq!(test.app.undo_count(), 0);
    test.key(Key::Escape, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 2"));
    assert_eq!(fs::read(&path).unwrap(), saved_bytes);
    let pos = test
        .text_point("(L 37 мм)")
        .expect("reference survives Esc");
    test.click(pos);
    assert!(test.contains("Степеней свободы: 8"));
    test.click_text("Удалить справочный размер");
    assert!(test.contains("Степеней свободы: 8"));
    assert!(!test.contains("(L 37 мм)"));
    // Even committing deletion to history must not replay the merely
    // pictured auto rows. Undo restores the original passive reference.
    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 2"));
    test.key(Key::Enter, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить размеры");
    let removed = exact(test.app.part().unwrap());
    let set = removed.relations.as_ref().unwrap();
    assert!(set.items.is_empty() && set.reference_lengths.is_empty() && set.reference_only_history);
    assert_eq!(removed.constraint_state(&[]).unwrap().degrees_of_freedom, 8);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(
        test.app.part().unwrap().to_value().unwrap(),
        original.to_value().unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), saved_bytes);

    test.click_text("01 Выдавить");
    test.click_text("Редактировать эскиз");
    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 2"));
    test.click_sketch([18., 0.]);
    let edge = test.vertex_screen([18., 0.]);
    let at = edge.lerp(test.sketch_canvas().center_bottom(), 0.55);
    assert!(test.sketch_canvas().contains(at));
    test.click(at);
    test.submit_mm("48");
    assert!(test.contains("Степеней свободы: 1"));
    assert!(test.contains("(L 48 мм)"));
    test.plate_points(48., 22.);
    assert_eq!(
        test.app.part().unwrap().to_value().unwrap(),
        original.to_value().unwrap()
    );
    test.key(Key::Enter, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить размеры");
    let driven = exact(test.app.part().unwrap());
    let set = driven.relations.as_ref().unwrap();
    assert_eq!(set.items.len(), 6); // four H/V, fixed origin, width.
    assert!(!set.reference_only_history);
    assert_eq!(
        driven.reference_lengths(),
        original_sketch.reference_lengths()
    );
    assert_eq!(driven.reference_length_mm(RelationId(1)).unwrap(), 48.);
    assert_eq!(driven.constraint_state(&[]).unwrap().degrees_of_freedom, 1);
    test.key(Key::S, Modifiers::COMMAND);
    let reopened = Part::from_file(&path).unwrap();
    assert_eq!(
        reopened.to_value().unwrap(),
        test.app.part().unwrap().to_value().unwrap()
    );
    assert!(exact(&reopened).suggest_axis_relations(true).is_empty());
}

#[test]
fn workbench_reference_uses_committed_geometry_after_a_circle_is_appended() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.begin_plate();
    test.place_dimension([18., 0.], [8., -12.], "48");
    test.place_dimension([48., 11.], [64., 11.], "28");
    assert!(test.contains(LOCKED));
    // Compare layout relative to the edge in sketch units, not to a
    // viewport pixel that can move after a fit.
    let width_label_offset = |w: &WorkbenchTest| {
        let label = w.text_point("48 мм").expect("placed driving width");
        let mid = w.vertex_screen([24., 0.]);
        let mm_per_px = 1. / (w.vertex_screen([25., 0.]).x - mid.x);
        (label.x - mid.x) * mm_per_px
    };
    let placed = width_label_offset(&test);
    assert!(placed < -5., "{placed}");
    // Before any readout on this plate, append a circle.
    test.key(Key::C, Modifiers::NONE);
    test.click_sketch([32., 9.]);
    test.click_sketch([35., 9.]);
    let with_hole = test.app.sketch().unwrap().entities.clone();
    assert_eq!(with_hole.len(), 5);
    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 3"));
    assert!((width_label_offset(&test) - placed).abs() < 0.25);
    test.click_sketch([24., 28.]);
    test.click_text("Справочная длина");
    test.click_sketch([24., 40.]);
    assert!(test.contains("(L 48 мм)"));
    assert!(test.contains("Степеней свободы: 3"));
    assert!((width_label_offset(&test) - placed).abs() < 0.25);
    assert_eq!(test.app.sketch().unwrap().entities, with_hole);

    // An existing readout must also stay usable after more geometry is
    // drawn, before any driving edit refreshes the committed draft.
    test.key(Key::C, Modifiers::NONE);
    test.click_sketch([15., 9.]);
    test.click_sketch([20., 9.]);
    let two_holes = test.app.sketch().unwrap().entities.clone();
    assert_eq!(
        two_holes.len(),
        6,
        "{:?} {:?}",
        test.app.sketch().unwrap().tool,
        test.app.status()
    );
    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 6"));
    let readout = test.text_point("(L 48 мм)").expect("eligible readout");
    test.click(readout);
    assert!(test.contains("Удалить справочный размер"));
    test.click_text("Удалить справочный размер");
    assert!(!test.contains("(L 48 мм)"));
    assert!(test.contains("Степеней свободы: 6"));
    assert_eq!(test.app.sketch().unwrap().entities, two_holes);
    test.key(Key::Z, Modifiers::COMMAND);
    assert!(test.contains("(L 48 мм)"));
    assert!(test.contains("Степеней свободы: 6"));
    assert_eq!(test.app.sketch().unwrap().entities, two_holes);
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    let sketch = exact(test.app.part().unwrap());
    assert_eq!(sketch.holes.len(), 2);
    assert_eq!(sketch.reference_lengths().len(), 1);
    assert_eq!(
        sketch
            .reference_length_mm(sketch.reference_lengths()[0].id)
            .unwrap(),
        48.
    );
    assert_eq!(sketch.constraint_state(&[]).unwrap().degrees_of_freedom, 6);
}

#[path = "print_workflow.rs"]
mod print_workflow;

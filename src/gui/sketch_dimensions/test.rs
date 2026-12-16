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
    fn square_rough_outline(&mut self, dir: &Path, proof: bool) {
        let shots = proof.then_some(dir);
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
        let theta = angle.to_radians();
        let vertices = [[0., 0.], [40., 0.], [30. * theta.cos(), 30. * theta.sin()]];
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

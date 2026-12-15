use super::*;

fn make_alignment_fixture(path: &Path) {
    // Deliberately non-sequential IDs, a tilted lower edge and an analytic
    // circle hole, plus a formula outside the numeric sketch.
    let json = serde_json::json!({
        "schema_version": 2, "name": "Пластина", "units":"mm",
        "next_feature_id": 75, "parameters": {"thick":6.5},
        "features": [{
            "id":52,"name":"Контур","type":"extrude","mode":"add","height":"thick",
            "at":[0.0,0.0,0.0],
            "profile": {"type":"sketch_v1","sketch":{
                "plane":{"origin":[0.0,0.0,0.0],"normal":[0.0,0.0,1.0],"x_axis":[1.0,0.0,0.0]},
                "points":[{"id":11,"xy":[-20.0,0.0]},{"id":23,"xy":[20.0,6.0]},
                          {"id":37,"xy":[24.0,24.0]},{"id":47,"xy":[-20.0,24.0]},
                          {"id":59,"xy":[0.0,12.0]}],
                "outer":{"id":31,"curves":[{"id":71,"type":"line","start":11,"end":23},
                                             {"id":83,"type":"line","start":23,"end":37},
                                             {"id":91,"type":"line","start":37,"end":47},
                                             {"id":108,"type":"line","start":47,"end":11}]},
                "holes":[{"id":117,"curves":[{"id":171,"type":"circle","center":59,"radius":2.5}]}]
            }}
        }]
    });
    let mut author = QcApp::new(None);
    author.set_recent_path(path.with_extension("recent.json"));
    author.load_part_str(&json.to_string()).unwrap();
    assert!(author.volume().is_some(), "{:?}", author.status());
    author.save_part(path).unwrap();
}

fn line_in_editor(test: &WorkbenchTest, start: [f64; 2], end: [f64; 2]) -> bool {
    test.app
        .sketch()
        .unwrap()
        .entities
        .iter()
        .any(|entity| matches!(entity, SketchEntity::Line { p0, p1 } if *p0 == start && *p1 == end))
}

fn preview_mesh(test: &WorkbenchTest) -> bool {
    test.app
        .operation
        .as_ref()
        .and_then(OperationDraft::preview_mesh)
        .is_some()
}

impl WorkbenchTest {
    fn one_shot_alignment_workflow(&mut self, directory: &Path, screenshots: bool) {
        let path = directory.join("editable-history-alignment.json");
        make_alignment_fixture(&path);
        let before_disk = fs::read(&path).unwrap();
        self.app
            .set_recent_path(directory.join("reopen-recent.json"));
        self.app.load_part(&path).unwrap();
        self.idle();
        let original = self.app.part().unwrap().to_value().unwrap();
        let original_volume = self.app.volume().unwrap();

        self.open_history_sketch();
        self.click_text("Выровнять");
        assert!(self.contains("Разовая правка координат. Ограничение не сохраняется."));
        self.click_sketch([0.0, 3.0]);
        assert!(self.contains("Отрезок №71"), "click picks the stable line");
        self.click_text("Начало №11");
        self.click_text("Конец №23");
        self.click_text("Рассчитать в 2D");
        assert!(
            self.contains("Противоречие: закреплённые точки №11 и №23 имеют разные Y: 0 и 6 мм.")
        );
        assert!(!self.contains("К 3D-предпросмотру"));
        assert!(line_in_editor(self, [-20.0, 0.0], [20.0, 6.0]));

        self.click_text("Начало №11");
        self.click_text("Конец №23");
        self.click_text("Рассчитать в 2D");
        assert!(self.contains("№11 · Y: 0 → 3 мм"));
        assert!(self.contains("№23 · Y: 6 → 3 мм"));
        assert!(line_in_editor(self, [-20.0, 3.0], [20.0, 3.0]));
        self.shot(
            screenshots.then_some(directory),
            "01-alignment-moves-both-points",
        );

        // A direction/target change invalidates stale calculations.
        self.click_text("Вертикально");
        assert!(!self.contains("К 3D-предпросмотру"));
        self.click_text("Отрезок №71");
        self.click_text("Отрезок №83");
        self.click_text("Рассчитать в 2D");
        assert!(self.contains("№23 · X: 20 → 22 мм"));
        assert!(self.contains("№37 · X: 24 → 22 мм"));
        assert!(line_in_editor(self, [22.0, 6.0], [22.0, 24.0]));

        // Collapsing a vertical edge to horizontal invalidates the wire.
        self.click_sketch([-20.0, 12.0]);
        assert!(self.contains("Отрезок №108"));
        self.click_text("Горизонтально");
        self.click_text("Рассчитать в 2D");
        assert!(!self.contains("К 3D-предпросмотру"));
        assert!(line_in_editor(self, [-20.0, 24.0], [-20.0, 0.0]));
        self.click_text("Вертикально");
        self.click_text("Рассчитать в 2D");
        assert!(self.contains("Отрезок уже выровнен. Координаты не меняются."));
        assert!(!self.contains("К 3D-предпросмотру"));
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        assert_eq!(fs::read(&path).unwrap(), before_disk);

        // Choose one endpoint to keep fixed; then preview the whole exact body.
        self.click_sketch([0.0, 3.0]);
        self.click_text("Горизонтально");
        self.click_text("Начало №11");
        self.click_text("Рассчитать в 2D");
        assert!(self.contains("№23 · Y: 6 → 0 мм"));
        assert!(line_in_editor(self, [-20.0, 0.0], [20.0, 0.0]));
        self.click_text("К 3D-предпросмотру");
        assert!(preview_mesh(self));
        assert!(self.app.fresh_face_details().is_none());
        assert_eq!(self.app.volume(), Some(original_volume));
        assert!(!self.app.has_unsaved_changes());
        self.shot(
            screenshots.then_some(directory),
            "02-alignment-strict-occt-preview",
        );

        self.click_text("Назад к эскизу");
        assert!(self.contains("№23 · Y: 6 → 0 мм"));
        self.click_text("К числовой правке");
        assert!(line_in_editor(self, [-20.0, 0.0], [20.0, 6.0]));
        self.click_text("Отменить правку");
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        assert_eq!(fs::read(&path).unwrap(), before_disk);

        self.open_history_sketch();
        self.click_text("Выровнять отрезок…");
        self.click_sketch([0.0, 3.0]);
        self.click_text("Начало №11");
        self.click_text("Рассчитать в 2D");
        self.click_text("К 3D-предпросмотру");
        assert!(preview_mesh(self));
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        self.click_text("Применить к эскизу");

        let mut expected = original.clone();
        let changed_coordinate = "/features/0/profile/sketch/points/1/xy/1";
        *expected.pointer_mut(changed_coordinate).unwrap() = serde_json::json!(0.0);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), expected);
        let expected_volume = (1008.0 - std::f64::consts::PI * 6.25) * 6.5;
        assert!((self.app.volume().unwrap() - expected_volume).abs() < 1e-6);
        self.shot(
            screenshots.then_some(directory),
            "03-alignment-applied-same-history",
        );
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), original);
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().to_value().unwrap(), expected);
        self.key(Key::S, Modifiers::COMMAND);
        let mut reopened = QcApp::new(None);
        reopened.set_recent_path(directory.join("restart-recent.json"));
        reopened.load_part(&path).unwrap();
        assert_eq!(reopened.part().unwrap().to_value().unwrap(), expected);
        assert!((reopened.volume().unwrap() - expected_volume).abs() < 1e-6);
    }
}

#[test]
fn workbench_native_alignment_is_a_strict_one_off_geometry_edit() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1200, 850, None).one_shot_alignment_workflow(&dir.0, false);
}

#[test]
fn workbench_native_alignment_refuses_formula_geometry() {
    let dir = GuardFixture::new();
    let path = dir.path("formula-sketch.json");
    save_exact_sketch_for_reopening(&path);
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.app.set_recent_path(dir.path("open-recent.json"));
    test.app.load_part(&path).unwrap();
    test.idle();
    let original = test.app.part().unwrap().to_value().unwrap();

    test.open_history_sketch();
    test.click_text("Выровнять");
    assert!(test.contains("Выравнивание доступно только для числового эскиза."));
    assert!(!test.contains("Рассчитать в 2D"));
    test.click_sketch([0.0, 0.0]);
    assert!(!test.contains("Отрезок №71"));
    test.key(Key::Enter, Modifiers::NONE);
    assert!(test.app.operation.is_none());
    assert_eq!(test.app.part().unwrap().to_value().unwrap(), original);
    test.key(Key::Escape, Modifiers::NONE);
    assert!(test.contains("Правка эскиза"));
    test.click_sketch([0.0, 7.0]);
    assert!(test.contains("hole_y = 7"));
}

#[test]
#[ignore = "explicit native alignment screenshot proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_native_alignment_screenshot_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output path"));
    fs::create_dir_all(&dir).unwrap();
    WorkbenchTest::new(1440, 900, Some(Proof::new())).one_shot_alignment_workflow(&dir, true);
}

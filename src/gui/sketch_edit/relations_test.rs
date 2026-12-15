use super::*;

const RELATIONS: &str = "/features/0/profile/sketch/relations";
const PROFILE: &str = "/features/0/profile/sketch";

fn make_fixture(path: &Path, conflicting_formulas: bool, later_failure: bool) {
    let mut document: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/persisted-linear-relations.qcad.json"
    ))
    .unwrap();
    let part = &mut document["components"][0]["body"]["part"];
    part["parameters"]["upper"] = serde_json::json!(if later_failure { 10.0 } else { 12.0 });
    part["features"][0]["name"] = serde_json::json!("Контур");
    let sketch = part.pointer_mut(PROFILE).unwrap();
    // The slot must still be able to move Y on a formula-controlled X anchor.
    sketch["points"][2]["xy"][0] = serde_json::json!("20");
    sketch["points"][2]["xy"][1] = if conflicting_formulas {
        serde_json::json!("10+drift")
    } else {
        serde_json::json!(if later_failure { 12.0 } else { 10.0 })
    };
    sketch["points"][3]["xy"][1] = serde_json::json!("upper");
    if later_failure {
        part["features"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id":63, "name":"Зависимое пересечение", "type":"box",
                "size":[1.0,0.4,1.0], "at":[17.0,11.0,3.0], "mode":"intersect"
            }));
    }
    fs::write(path, document.to_string()).unwrap();
}

fn values(test: &WorkbenchTest) -> serde_json::Value {
    test.app.part().unwrap().to_value().unwrap()
}

fn preview_is_valid(test: &WorkbenchTest) -> bool {
    test.app
        .operation
        .as_ref()
        .and_then(OperationDraft::preview_mesh)
        .is_some()
}

impl WorkbenchTest {
    fn open_for_authoring(&mut self, path: &Path) {
        self.app.set_recent_path(path.with_extension("recent.json"));
        self.app.load_part(path).unwrap();
        assert!(self.app.volume().is_some(), "{:?}", self.app.status());
        self.idle();
        self.open_history_sketch();
    }

    fn prepare_top_relation(&mut self, toolbar: bool, midpoint_y: f64) {
        self.click_text(if toolbar {
            "Связь H/V"
        } else {
            "Добавить связь H/V…"
        });
        assert!(self.contains("Добавить связь H/V"));
        self.click_sketch([0.0, midpoint_y]);
        assert!(self.contains("Отрезок №91"));
        self.click_text("Рассчитать в 2D");
    }

    fn authored_relation_workflow(&mut self, dir: &Path, screenshots: bool) {
        let path = dir.join("interactive-relations.qcad.json");
        make_fixture(&path, false, false);
        let source = fs::read(&path).unwrap();
        self.open_for_authoring(&path);
        let original = values(self);
        let initial_volume = self.app.volume().unwrap();
        let initial_feature = &original["features"][0];

        self.prepare_top_relation(true, 11.0);
        assert!(self.contains("№37 · Y: 10 → 12 мм"));
        assert!(!self.contains("№47 · Y: 12 → 10 мм"));
        self.shot(
            screenshots.then_some(dir),
            "01-persistent-relation-formula-projected",
        );
        self.click_text("Предпросмотр связи");
        assert!(self.contains("Предпросмотр сохранения связи"));
        assert!(preview_is_valid(self));
        assert_eq!(values(self), original);
        assert_eq!(fs::read(&path).unwrap(), source);
        assert!(!self.app.has_unsaved_changes());
        self.shot(
            screenshots.then_some(dir),
            "02-persistent-relation-strict-occt-preview",
        );

        self.click_text("Назад к эскизу");
        self.click_text("К числовой правке");
        self.click_text("Отменить правку");
        assert_eq!(values(self), original);
        assert_eq!(self.app.volume().unwrap(), initial_volume);
        assert_eq!(fs::read(&path).unwrap(), source);

        self.open_history_sketch();
        self.prepare_top_relation(false, 11.0);
        self.click_text("Предпросмотр связи");
        assert!(preview_is_valid(self));
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(values(self), original);
        self.click_text("Сохранить связь");
        let mut expected = original.clone();
        let expected_profile = expected.pointer_mut(PROFILE).unwrap();
        expected_profile["points"][2]["xy"][1] = serde_json::json!(12.0);
        expected_profile["relations"]["next_relation_id"] = serde_json::json!(28);
        expected_profile["relations"]["items"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"type":"horizontal","id":27,"line":91}));
        assert_eq!(values(self), expected);
        assert_eq!(self.app.part().unwrap().features[0].id, 52);
        assert_eq!(
            values(self)["features"][0]["height"],
            initial_feature["height"]
        );
        assert!(self.app.has_unsaved_changes());
        let aligned_volume = (960.0 - 9.0 * std::f64::consts::PI) * 6.5;
        assert!((self.app.volume().unwrap() - aligned_volume).abs() < 1e-6);
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(values(self), original);
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(values(self), expected);
        self.key(Key::S, Modifiers::COMMAND);
        let saved = fs::read(&path).unwrap();
        let saved_json: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(saved_json["root"], 7);
        assert_eq!(saved_json["next_component_id"], 19);
        if screenshots {
            fs::write(dir.join("authored-relations-after-apply.qcad.json"), &saved).unwrap();
        }

        // Recreate the application; retained formulas and the newly authored
        // relation must reject a parameter edit that would break that relation.
        let mut restarted = QcApp::new(None);
        restarted.set_recent_path(dir.join("restart-recent.json"));
        restarted.load_part(&path).unwrap();
        self.app = restarted;
        self.idle();
        assert_eq!(values(self), expected);
        let err = self
            .app
            .set_parameter("upper", "13")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("saved relation #27") && err.contains("not horizontal"),
            "{err}"
        );
        assert_eq!(values(self), expected);
        assert!(!self.app.has_unsaved_changes());
        assert_eq!(fs::read(&path).unwrap(), saved);

        self.open_history_sketch();
        assert!(self.contains("№27 · Горизонталь отрезка №91"));
        self.shot(
            screenshots.then_some(dir),
            "03-persistent-relation-visible-after-restart",
        );
        self.click_text("Удалить связь №27");
        self.click_text("К 3D-предпросмотру удаления");
        assert!(preview_is_valid(self));
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(values(self), expected);
        self.click_text("Назад к эскизу");
        self.click_text("К числовой правке");
        assert!(self.contains("№27 · Горизонталь отрезка №91"));
        self.click_text("Удалить связь №27");
        self.click_text("К 3D-предпросмотру удаления");
        self.click_text("Удалить связь");
        let mut removed = expected.clone();
        removed.pointer_mut(RELATIONS).unwrap()["items"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_eq!(values(self), removed);
        assert!((self.app.volume().unwrap() - aligned_volume).abs() < 1e-6);
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(values(self), expected);
        self.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(values(self), removed);

        // A metadata-only addition is valid on an already horizontal edge.
        // Removal does not free the prior ID or change the coordinates.
        self.open_history_sketch();
        self.prepare_top_relation(true, 12.0);
        assert!(self.contains("Отрезок уже выровнен. Координаты не меняются."));
        self.click_text("Предпросмотр связи");
        assert!(preview_is_valid(self));
        self.click_text("Сохранить связь");
        let final_part = values(self);
        let final_relations = final_part.pointer(RELATIONS).unwrap();
        assert_eq!(final_relations["items"][3]["id"], 28);
        assert_eq!(final_relations["next_relation_id"], 29);
        assert_eq!(
            final_part.pointer(PROFILE).unwrap()["points"],
            removed.pointer(PROFILE).unwrap()["points"]
        );
    }
}

#[test]
fn workbench_native_persistent_relation_survives_restart_and_removes_explicitly() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1200, 850, None).authored_relation_workflow(&dir.0, false);
}

#[test]
fn workbench_native_first_relation_and_last_removal_retain_counter() {
    let dir = GuardFixture::new();
    let path = dir.path("first-relation.qcad.json");
    make_fixture(&path, false, false);
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    document
        .pointer_mut("/components/0/body/part")
        .and_then(|part| part.pointer_mut(PROFILE))
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("relations");
    fs::write(&path, document.to_string()).unwrap();

    let mut test = WorkbenchTest::new(1200, 850, None);
    test.open_for_authoring(&path);
    assert!(values(&test).pointer(RELATIONS).is_none());
    test.prepare_top_relation(true, 11.0);
    test.click_text("Предпросмотр связи");
    assert!(preview_is_valid(&test));
    test.click_text("Сохранить связь");
    assert_eq!(
        values(&test).pointer(RELATIONS).unwrap(),
        &serde_json::json!({"version":1,"next_relation_id":2,
            "items":[{"type":"horizontal","id":1,"line":91}]})
    );

    test.open_history_sketch();
    test.click_text("Удалить связь №1");
    test.click_text("К 3D-предпросмотру удаления");
    assert!(preview_is_valid(&test));
    test.click_text("Удалить связь");
    assert_eq!(
        values(&test).pointer(RELATIONS).unwrap(),
        &serde_json::json!({"version":1,"next_relation_id":2,"items":[]})
    );

    // The other authoring direction stores a vertical relation, not the
    // previously used horizontal equation or ID.
    test.open_history_sketch();
    test.click_text("Связь H/V");
    test.click_sketch([20.0, 0.0]);
    assert!(test.contains("Отрезок №83"));
    test.click_text("Вертикально");
    test.click_text("Рассчитать в 2D");
    test.click_text("Предпросмотр связи");
    assert!(preview_is_valid(&test));
    test.click_text("Сохранить связь");
    assert_eq!(
        values(&test).pointer(RELATIONS).unwrap(),
        &serde_json::json!({"version":1,"next_relation_id":3,
            "items":[{"type":"vertical","id":2,"line":83}]})
    );
}

#[test]
fn workbench_native_relation_refuses_conflicting_formula_coordinates() {
    let dir = GuardFixture::new();
    let path = dir.path("relation-formula-conflict.qcad.json");
    make_fixture(&path, true, false);
    let bytes = fs::read(&path).unwrap();
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.open_for_authoring(&path);
    let part = values(&test);
    test.prepare_top_relation(true, 11.0);
    assert!(
        test.contains("Противоречие: закреплённые точки №37 и №47 имеют разные Y: 10 и 12 мм.")
    );
    assert!(!test.contains("Предпросмотр связи"));
    test.key(Key::Enter, Modifiers::NONE);
    assert!(test.app.operation.is_none());
    assert_eq!(values(&test), part);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn workbench_native_relation_blocks_apply_when_a_later_active_feature_fails() {
    let dir = GuardFixture::new();
    let path = dir.path("relation-dependent-intersection.qcad.json");
    make_fixture(&path, false, true);
    let bytes = fs::read(&path).unwrap();
    let mut test = WorkbenchTest::new(1200, 850, None);
    test.open_for_authoring(&path);
    let part = values(&test);
    let volume = test.app.volume().unwrap();
    test.prepare_top_relation(true, 11.0);
    assert!(test.contains("№37 · Y: 12 → 10 мм"));
    test.click_text("Предпросмотр связи");
    assert!(test.app.operation.is_some());
    assert!(!preview_is_valid(&test));
    assert!(!test.contains("Сохранить связь"));
    assert_eq!(test.app.volume().unwrap(), volume);
    assert_eq!(values(&test), part);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
#[ignore = "explicit native relation screenshot and file proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_native_persistent_relation_screenshot_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").expect("output path"));
    fs::create_dir_all(&dir).unwrap();
    WorkbenchTest::new(1440, 900, Some(Proof::new())).authored_relation_workflow(&dir, true);
}

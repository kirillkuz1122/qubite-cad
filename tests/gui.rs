//! Интеграционные тесты GUI-слоя (feature `gui`).
//!
//! Окно eframe не запускается (на headless-сервере нет X/Wayland): проверяется
//! логика приложения — создание, загрузка детали, ошибки разбора и экспорт.
#![cfg(feature = "gui")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use qubite_cad::expr::ParamValue;
use qubite_cad::gui::{
    AUTOSAVE_INTERVAL_SECS, EXAMPLE_PARTS, PALETTE_COMMANDS, PaletteCommand, QcApp,
    RECENT_FILES_LIMIT, RecentFiles, Shortcut, SketchEditor, SketchEntity, SketchTool, SnapKind,
    Status, UNDO_LIMIT, UnsavedDecision, ViewPreset, autosave_cache_dir, autosave_path_for,
    bolt_hole_feature, clip_triangles_by_z, default_section_z, load_autosave, needs_autosave,
    palette_filter, resolve_shortcut, should_restore, write_autosave,
};
use qubite_cad::part::{FeatureKind, Mode, Part, Profile};

/// Куб 10×10×10 с центром в начале координат.
const CUBE_JSON: &str = r#"{
    "schema_version": 1,
    "name": "куб",
    "units": "mm",
    "features": [
        { "type": "box", "size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" }
    ]
}"#;

/// Цилиндр r=10, h=10 с центром основания в начале координат.
const CYLINDER_JSON: &str = r#"{
    "schema_version": 1,
    "name": "цилиндр",
    "units": "mm",
    "features": [
        { "type": "cylinder", "radius": 10.0, "height": 10.0, "at": [0.0, 0.0, 0.0], "mode": "add" }
    ]
}"#;

/// Коробка 80×40×20, где `size[1]` задан выражением `width/2` (`width = 80`).
const PARAM_BOX_JSON: &str = r#"{
    "schema_version": 2,
    "name": "плита",
    "units": "mm",
    "parameters": { "width": 80 },
    "features": [
        { "id": 1, "type": "box", "size": [80, "width/2", 20], "at": [0, 0, 0], "mode": "add" }
    ]
}"#;

/// Деталь с маркером отката после первой фичи (вторая фича — за маркером).
const ROLLBACK_JSON: &str = r#"{
    "schema_version": 2,
    "name": "куб с хвостом",
    "units": "mm",
    "rollback": 1,
    "next_feature_id": 3,
    "features": [
        { "id": 1, "type": "box", "size": [10, 10, 10], "at": [0, 0, 0], "mode": "add" },
        { "id": 2, "type": "box", "size": [4, 4, 4], "at": [0, 0, 10], "mode": "add" }
    ]
}"#;

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-gui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
}

/// Явно задаёт mtime файла (для детерминированных проверок автосохранения).
fn set_mtime(path: &Path, time: SystemTime) {
    let file = std::fs::File::options()
        .write(true)
        .open(path)
        .expect("открыть файл для установки mtime");
    file.set_times(std::fs::FileTimes::new().set_modified(time))
        .expect("установить mtime");
}

#[test]
fn new_without_part_is_empty() {
    let app = QcApp::new(None);
    assert!(matches!(app.status(), Status::Empty), "{:?}", app.status());
    assert!(app.mesh().is_none());
    assert!(app.solid().is_none());
    assert!(app.part().is_none());
}

#[test]
fn load_cube_from_str_builds_mesh() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");

    assert!(
        matches!(app.status(), Status::Ok(_)),
        "статус: {:?}",
        app.status()
    );
    let mesh = app.mesh().expect("после загрузки должна быть сетка");
    assert!(!mesh.indices.is_empty(), "индексы сетки пусты");
    assert_eq!(mesh.indices.len() % 3, 0);
    assert_eq!(mesh.positions.len(), mesh.normals.len());
    assert!(mesh.triangle_count() >= 12, "{}", mesh.triangle_count());
    assert!(app.solid().is_some());
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("куб"));
}

#[test]
fn broken_json_returns_error() {
    let mut app = QcApp::new(None);
    let err = app.load_part_str("{ это не json").unwrap_err();
    assert!(
        matches!(app.status(), Status::Error(_)),
        "статус: {:?}",
        app.status()
    );
    assert!(app.mesh().is_none(), "после ошибки сетки быть не должно");
    println!("ожидаемая ошибка: {err}");
}

#[test]
fn export_step_writes_non_empty_file() {
    let dir = scratch_dir("step");
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");

    let path = dir.join("cube.step");
    app.export_step(&path).expect("export_step через GUI");

    let meta = std::fs::metadata(&path).expect("STEP-файл не создан");
    assert!(meta.is_file());
    assert!(meta.len() > 0, "STEP-файл пустой");

    let text = std::fs::read_to_string(&path).expect("STEP не читается как UTF-8");
    assert!(text.starts_with("ISO-10303-21;"), "плохая шапка STEP");
    println!("STEP: {} байт", meta.len());
}

#[test]
fn set_feature_param_rebuilds_mesh_and_stats() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");

    let volume_before = app.volume().expect("объём до правки");
    let (dx_before, _, _) = app.bbox_mm().expect("габарит до правки");
    let max_x_before = app
        .mesh()
        .expect("сетка до правки")
        .positions
        .iter()
        .map(|position| position[0])
        .fold(f32::MIN, f32::max);
    assert!((volume_before - 1000.0).abs() < 1e-6, "{volume_before}");
    assert!((dx_before - 10.0).abs() < 1e-6, "{dx_before}");

    app.set_feature_param(0, "size_x", 20.0)
        .expect("size_x должен применяться");

    assert!(
        matches!(app.status(), Status::Ok(_)),
        "статус: {:?}",
        app.status()
    );
    let volume_after = app.volume().expect("объём после правки");
    let (dx_after, dy_after, dz_after) = app.bbox_mm().expect("габарит после правки");
    let max_x_after = app
        .mesh()
        .expect("сетка после правки")
        .positions
        .iter()
        .map(|position| position[0])
        .fold(f32::MIN, f32::max);

    assert!((volume_after - 2000.0).abs() < 1e-6, "{volume_after}");
    assert!(
        (dx_after - 20.0).abs() < 1e-6
            && (dy_after - 10.0).abs() < 1e-6
            && (dz_after - 10.0).abs() < 1e-6,
        "габарит: {dx_after}×{dy_after}×{dz_after}"
    );
    assert!(
        (max_x_after - 10.0).abs() < 1e-4,
        "сетка не пересобрана: max x = {max_x_after}"
    );
    assert!(
        max_x_after > max_x_before + 1.0,
        "сетка не изменилась: {max_x_before} → {max_x_after}"
    );

    match &app.part().expect("деталь на месте").features[0].kind {
        FeatureKind::Box { size, .. } => {
            assert!((size[0] - 20.0).abs() < 1e-12, "{:?}", size);
            assert!((size[1] - 10.0).abs() < 1e-12, "{:?}", size);
        }
        other => panic!("ожидался Box, получено {other:?}"),
    }
    assert_eq!(app.selected_feature(), Some(0), "выбрана первая фича");
}

#[test]
fn save_part_writes_valid_json() {
    let dir = scratch_dir("save");
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");
    app.set_feature_param(0, "size_z", 30.0)
        .expect("size_z должен применяться");

    let path = dir.join("saved part.json");
    app.save_part(&path).expect("save_part через GUI");

    let text = std::fs::read_to_string(&path).expect("part.json не создан");
    let part = Part::from_json(&text).expect("сохранённый JSON должен разбираться");
    assert_eq!(part.name, "куб");
    match &part.features[0].kind {
        FeatureKind::Box { size, .. } => {
            assert!((size[0] - 10.0).abs() < 1e-12, "{:?}", size);
            assert!((size[2] - 30.0).abs() < 1e-12, "{:?}", size);
        }
        other => panic!("ожидался Box, получено {other:?}"),
    }
    part.evaluate()
        .expect("сохранённая деталь должна строиться");
}

#[test]
fn gui_numeric_edit_clears_expression_source_before_save() {
    let dir = scratch_dir("expr-edit");
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Box { size, .. } => {
            assert!((size[0] - 80.0).abs() < 1e-9, "{size:?}");
            assert!((size[1] - 40.0).abs() < 1e-9, "{size:?}");
        }
        other => panic!("ожидался Box, получено {other:?}"),
    }

    app.set_feature_param(0, "size_y", 50.0)
        .expect("правка size_y должна применяться");

    let path = dir.join("edited.json");
    app.save_part(&path).expect("сохранение детали");
    let text = std::fs::read_to_string(&path).expect("сохранённый JSON читается");
    let value: serde_json::Value = serde_json::from_str(&text).expect("валидный JSON");
    assert_eq!(
        value["features"][0]["size"][1],
        serde_json::json!(50.0),
        "старое выражение не должно перетирать число: {text}"
    );
    assert!(
        value["features"][0]["size"][1].is_number(),
        "size[1] должен быть числом: {}",
        value["features"][0]["size"][1]
    );
    let reloaded = Part::from_json(&text).expect("сохранённая деталь разбирается");
    assert_eq!(
        reloaded.feature_expression_source(1),
        None,
        "источник выражения очищен"
    );
    match &reloaded.features[0].kind {
        FeatureKind::Box { size, .. } => assert!((size[1] - 50.0).abs() < 1e-9, "{size:?}"),
        other => panic!("ожидался Box, получено {other:?}"),
    }
}

#[test]
fn gui_apply_feature_edit_preserves_expression_source() {
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    app.select_feature(Some(0)).expect("выбор фичи");
    app.apply_feature_edit()
        .expect("поля редактора применяются");

    let json = app.part().expect("деталь").to_json().expect("to_json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("валидный JSON");
    assert_eq!(
        value["features"][0]["size"][1],
        serde_json::json!("width/2"),
        "редактор сохраняет строку-выражение: {json}"
    );
    assert_eq!(
        app.part().expect("деталь").feature_expression_source(1),
        Some(&serde_json::json!({
            "id": 1,
            "type": "box",
            "size": [80.0, "width/2", 20.0],
            "at": [0.0, 0.0, 0.0],
            "mode": "add"
        })),
        "источник выражения сохранён"
    );
}

#[test]
fn gui_set_feature_mode_rejects_invalid_first_feature() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");
    let before = app.part().expect("деталь").clone();
    let volume_before = app.volume().expect("объём до правки");

    let err = app
        .set_feature_mode(0, Mode::Cut)
        .expect_err("cut у первой фичи должен отвергаться");
    println!("ожидаемая ошибка: {err}");
    assert!(
        matches!(app.status(), Status::Error(_)),
        "статус: {:?}",
        app.status()
    );
    assert_eq!(
        app.part().expect("деталь"),
        &before,
        "деталь не должна меняться при ошибке режима"
    );
    assert!(
        (app.volume().expect("объём после ошибки") - volume_before).abs() < 1e-9,
        "объём не должен меняться"
    );
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Box { mode, .. } => assert_eq!(*mode, Mode::Add),
        other => panic!("ожидался Box, получено {other:?}"),
    }

    assert!(
        app.set_feature_mode(0, Mode::Intersect).is_err(),
        "intersect у первой фичи тоже отвергается"
    );
    assert_eq!(app.part().expect("деталь"), &before);
}

#[test]
fn invalid_radius_sets_error_and_keeps_body() {
    let mut app = QcApp::new(None);
    app.load_part_str(CYLINDER_JSON)
        .expect("цилиндр должен загружаться");
    let volume_before = app.volume().expect("объём до правки");
    let triangles_before = app.mesh().expect("сетка до правки").triangle_count();

    let err = app
        .set_feature_param(0, "radius", -5.0)
        .expect_err("radius=-5 должен отвергаться");
    println!("ожидаемая ошибка: {err}");

    assert!(
        matches!(app.status(), Status::Error(_)),
        "статус: {:?}",
        app.status()
    );
    assert!(app.solid().is_some(), "старое тело должно остаться");
    assert_eq!(
        app.mesh().expect("старая сетка").triangle_count(),
        triangles_before,
        "сетка не должна меняться"
    );
    assert!(
        (app.volume().expect("старый объём") - volume_before).abs() < 1e-9,
        "объём не должен меняться"
    );
    match &app.part().expect("деталь на месте").features[0].kind {
        FeatureKind::Cylinder { radius, .. } => {
            assert!((radius - 10.0).abs() < 1e-12, "{radius}");
        }
        other => panic!("ожидался Cylinder, получено {other:?}"),
    }
}

#[test]
fn ui_pass_after_edit_does_not_panic() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");
    app.set_feature_param(0, "size_x", 18.0)
        .expect("size_x должен применяться");
    app.select_feature(Some(0)).expect("выбор фичи");

    app.ui_pass();

    app.set_feature_param(0, "at_z", 4.0)
        .expect("at_z должен применяться");
    app.ui_pass();
}

/// Квадрат 40×40 из решённого скетча, высота 10.
const SKETCH_EXTRUDE_JSON: &str = r#"{
    "schema_version": 1,
    "name": "скетч-квадрат",
    "units": "mm",
    "features": [
        { "type": "sketch_extrude", "height": 10.0, "at": [0.0, 0.0, 0.0], "mode": "add",
          "sketch": {
            "points": [[0.0, 0.0], [40.0, 0.0], [40.0, 40.0], [0.0, 40.0]],
            "lines": [[0, 1], [1, 2], [2, 3], [3, 0]],
            "constraints": [
                {"type": "horizontal", "line": 0},
                {"type": "vertical", "line": 1},
                {"type": "horizontal", "line": 2},
                {"type": "vertical", "line": 3},
                {"type": "distance", "a": 0, "b": 1, "d": 40.0},
                {"type": "distance", "a": 1, "b": 2, "d": 40.0},
                {"type": "fixed_point", "p": 0}
            ]
          } }
    ]
}"#;

/// Труба r∈[3,5], z∈[0,4], полный оборот.
const REVOLVE_JSON: &str = r#"{
    "schema_version": 1,
    "name": "труба",
    "units": "mm",
    "features": [
        { "type": "revolve", "angle_deg": 360.0, "at": [0.0, 0.0, 0.0], "mode": "add",
          "profile": { "type": "polygon", "points": [[3.0, 0.0], [5.0, 0.0], [5.0, 4.0], [3.0, 4.0]] } }
    ]
}"#;

#[test]
fn sketch_extrude_and_revolve_load_and_edit_through_gui() {
    // SketchExtrude: загрузка, правка высоты и полный UI-проход.
    let mut app = QcApp::new(None);
    app.load_part_str(SKETCH_EXTRUDE_JSON)
        .expect("sketch_extrude должен загружаться");
    assert!((app.volume().expect("объём") - 16000.0).abs() < 1e-6);

    app.set_feature_param(0, "height", 20.0)
        .expect("height должен применяться");
    assert!((app.volume().expect("объём после правки") - 32000.0).abs() < 1e-6);
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::SketchExtrude { height, .. } => {
            assert!((height - 20.0).abs() < 1e-12, "{height}");
        }
        other => panic!("ожидался SketchExtrude, получено {other:?}"),
    }
    app.select_feature(Some(0)).expect("выбор фичи");
    app.ui_pass();

    // Revolve: загрузка, правка угла и UI-проход.
    let mut app = QcApp::new(None);
    app.load_part_str(REVOLVE_JSON)
        .expect("revolve должен загружаться");
    let pipe = std::f64::consts::PI * 16.0 * 4.0;
    assert!((app.volume().expect("объём трубы") - pipe).abs() < pipe * 1e-6);

    app.set_feature_param(0, "angle", 180.0)
        .expect("angle должен применяться");
    assert!((app.volume().expect("полуоборот") - pipe / 2.0).abs() < pipe * 1e-6);
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Revolve { angle_deg, .. } => {
            assert!((angle_deg - 180.0).abs() < 1e-12, "{angle_deg}");
        }
        other => panic!("ожидался Revolve, получено {other:?}"),
    }
    app.select_feature(Some(0)).expect("выбор фичи");
    app.ui_pass();
}

#[test]
fn undo_redo_restores_part_selection_and_camera() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");
    app.select_feature(Some(0)).expect("выбор фичи");
    let camera_before = *app.camera();

    app.set_feature_param(0, "size_x", 20.0)
        .expect("size_x должен применяться");
    assert!((app.volume().expect("объём") - 2000.0).abs() < 1e-6);
    assert!(app.can_undo());
    assert!(!app.can_redo());
    assert_eq!(app.undo_count(), 1);
    assert_eq!(app.redo_count(), 0);

    // Камера меняется после правки; undo обязан вернуть и ракурс снимка.
    app.set_view(ViewPreset::Front);
    assert_ne!(*app.camera(), camera_before, "вид спереди меняет камеру");

    assert!(app.undo(), "первый undo должен сработать");
    assert!((app.volume().expect("объём после undo") - 1000.0).abs() < 1e-6);
    assert_eq!(app.selected_feature(), Some(0));
    assert_eq!(*app.camera(), camera_before, "undo возвращает камеру");
    assert!(!app.can_undo());
    assert!(app.can_redo());
    assert_eq!(app.undo_count(), 0);
    assert_eq!(app.redo_count(), 1);
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Box { size, .. } => assert!((size[0] - 10.0).abs() < 1e-12, "{:?}", size),
        other => panic!("ожидался Box, получено {other:?}"),
    }

    assert!(app.redo(), "redo должен сработать");
    assert!((app.volume().expect("объём после redo") - 2000.0).abs() < 1e-6);
    assert_eq!(app.selected_feature(), Some(0));
    assert_eq!(app.undo_count(), 1);
    assert!(!app.can_redo());

    // Новая правка после undo очищает стек повтора.
    assert!(app.undo());
    app.set_feature_param(0, "size_y", 15.0)
        .expect("size_y должен применяться");
    assert!(!app.can_redo());
    assert_eq!(app.redo_count(), 0);
    assert_eq!(app.undo_count(), 1);
}

#[test]
fn undo_stack_is_limited_to_undo_limit() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");
    let edits = UNDO_LIMIT + 5;
    for index in 0..edits {
        app.set_feature_param(0, "size_x", 10.0 + index as f64 + 1.0)
            .expect("правка должна применяться");
    }
    assert_eq!(app.undo_count(), UNDO_LIMIT, "стек ограничен лимитом");

    let mut undone = 0;
    while app.undo() {
        undone += 1;
    }
    assert_eq!(undone, UNDO_LIMIT);
    assert!(!app.can_undo(), "ранние снимки вытеснены лимитом");
    assert_eq!(app.redo_count(), UNDO_LIMIT);
    // Осталось самое старое из сохранённых состояний.
    let expected = 10.0 + (edits - UNDO_LIMIT) as f64;
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Box { size, .. } => {
            assert!(
                (size[0] - expected).abs() < 1e-9,
                "{} != {expected}",
                size[0]
            );
        }
        other => panic!("ожидался Box, получено {other:?}"),
    }
}

#[test]
fn start_screen_examples_and_new_part() {
    let mut app = QcApp::new(None);
    assert!(app.is_start_screen());
    assert!(matches!(app.status(), Status::Empty));
    assert_eq!(
        EXAMPLE_PARTS,
        &[
            "cube",
            "flange",
            "bracket",
            "plate_hole",
            "l_beam",
            "rounded_plate",
            "rounded_block",
            "flange_rounded",
        ]
    );
    // Стартовый экран рисуется без паники на headless-контексте.
    app.ui_pass();

    app.open_example("cube").expect("пример cube открывается");
    assert!(!app.is_start_screen());
    assert!(matches!(app.status(), Status::Ok(_)), "{:?}", app.status());
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("cube"));
    assert!(!app.can_undo(), "открытие файла очищает историю");
    app.ui_pass();

    let mut fresh = QcApp::new(None);
    fresh.new_part().expect("новая деталь создаётся");
    assert!(!fresh.is_start_screen());
    assert!(fresh.part().is_some());
    assert!(fresh.solid().is_some());
    assert!(fresh.mesh().is_some());
    assert!(!fresh.can_undo());

    let mut missing = QcApp::new(None);
    assert!(missing.open_example("no_such_example").is_err());
    assert!(matches!(missing.status(), Status::Error(_)));
    assert!(missing.is_start_screen());
}

#[test]
fn shortcut_logic_respects_keyboard_focus() {
    assert_eq!(
        resolve_shortcut("F", false, false, false),
        Some(Shortcut::Fit)
    );
    assert_eq!(
        resolve_shortcut("Z", true, false, false),
        Some(Shortcut::Undo)
    );
    assert_eq!(
        resolve_shortcut("Y", true, false, false),
        Some(Shortcut::Redo)
    );
    assert_eq!(
        resolve_shortcut("Z", true, true, false),
        Some(Shortcut::Redo),
        "Ctrl+Shift+Z — тоже повтор"
    );
    assert_eq!(
        resolve_shortcut("S", true, false, false),
        Some(Shortcut::Save)
    );
    assert_eq!(
        resolve_shortcut("O", true, false, false),
        Some(Shortcut::Open)
    );
    assert_eq!(
        resolve_shortcut("E", true, false, false),
        Some(Shortcut::ExportStep)
    );
    assert_eq!(
        resolve_shortcut("Delete", false, false, false),
        Some(Shortcut::Delete)
    );
    assert_eq!(resolve_shortcut("S", false, false, false), None);

    // Пока фокус в текстовом поле, ничего не перехватываем.
    for (key, ctrl, shift) in [
        ("F", false, false),
        ("Z", true, false),
        ("Y", true, false),
        ("S", true, false),
        ("O", true, false),
        ("E", true, false),
        ("Delete", false, false),
    ] {
        assert_eq!(
            resolve_shortcut(key, ctrl, shift, true),
            None,
            "{key} при фокусе в поле не должен перехватываться"
        );
    }
}

#[test]
fn dropped_paths_open_json_and_reject_other_extensions() {
    let dir = scratch_dir("drop");
    let json_path = dir.join("cube.json");
    std::fs::write(&json_path, CUBE_JSON).expect("запись json");
    let txt_path = dir.join("note.txt");
    std::fs::write(&txt_path, "это не деталь").expect("запись txt");

    let mut app = QcApp::new(None);
    app.handle_dropped_paths(std::slice::from_ref(&txt_path));
    assert!(matches!(app.status(), Status::Error(_)));
    assert!(app.part().is_none(), "не-JSON не открывается");

    app.handle_dropped_paths(std::slice::from_ref(&json_path));
    assert!(matches!(app.status(), Status::Ok(_)), "{:?}", app.status());
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("куб"));
    assert!(!app.can_undo());
}

#[test]
fn sketch_rect_clicks_build_polygon_profile() {
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Rect);
    editor.click_at([0.0, 0.0]).expect("первый угол");
    editor.click_at([80.0, 40.0]).expect("второй угол");

    assert_eq!(editor.entities.len(), 4, "прямоугольник — 4 линии");
    assert!(
        editor
            .entities
            .iter()
            .all(|entity| matches!(entity, SketchEntity::Line { .. }))
    );
    assert_eq!(editor.point_count(), 4, "4 уникальные вершины");
    assert_eq!(editor.counts(), (4, 0, 0));

    let result = editor.build_profile().expect("замкнутый контур");
    match result.profile {
        Profile::Polygon { points } => {
            assert_eq!(points.len(), 4, "в полигоне 4 вершины");
            let mut has_min = false;
            let mut has_max = false;
            for point in &points {
                if (point[0] - 0.0).abs() < 1e-9 && (point[1] - 0.0).abs() < 1e-9 {
                    has_min = true;
                }
                if (point[0] - 80.0).abs() < 1e-9 && (point[1] - 40.0).abs() < 1e-9 {
                    has_max = true;
                }
            }
            assert!(has_min && has_max, "углы прямоугольника: {points:?}");
        }
        other => panic!("ожидался Polygon, получено {other:?}"),
    }
}

#[test]
fn sketch_plate_with_two_holes_matches_volume() {
    let mut app = QcApp::new(None);
    app.start_sketch();
    assert!(app.is_sketch_mode());
    assert!(!app.is_start_screen());

    {
        let editor = app.sketch_editor_mut().expect("редактор эскиза");
        editor.set_tool(SketchTool::Rect);
        editor.click_at([0.0, 0.0]).expect("угол 0");
        editor.click_at([80.0, 40.0]).expect("угол 1");
        editor.set_tool(SketchTool::Circle);
        // Отверстие 1: центр (20, 20), r=5.
        editor.click_at([20.0, 20.0]).expect("центр 1");
        editor.click_at([25.0, 20.0]).expect("радиус 1");
        // Отверстие 2: центр (60, 20), r=5.
        editor.click_at([60.0, 20.0]).expect("центр 2");
        editor.click_at([65.0, 20.0]).expect("радиус 2");
        editor.height = 5.0;
    }

    let profile = app
        .sketch()
        .expect("эскиз на месте")
        .build_profile()
        .expect("профиль")
        .profile;
    app.ui_pass();
    match &profile {
        Profile::Plate { outer, holes } => {
            assert_eq!(outer.len(), 4, "внешний контур — 4 вершины");
            assert_eq!(holes.len(), 2, "два отверстия");
            for hole in holes {
                assert!((hole.radius - 5.0).abs() < 1e-9, "r={}", hole.radius);
            }
        }
        other => panic!("ожидался Plate, получено {other:?}"),
    }

    app.finish_sketch().expect("выдавливание строится");
    assert!(!app.is_sketch_mode(), "после «Готово» — снова 3D");
    assert!(
        matches!(app.status(), Status::Ok(_)),
        "статус: {:?}",
        app.status()
    );

    let expected = 80.0 * 40.0 * 5.0 - 2.0 * std::f64::consts::PI * 25.0 * 5.0;
    let volume = app.volume().expect("объём тела");
    assert!(
        (volume - expected).abs() < expected * 1e-6,
        "объём {volume} не равен ожидаемому {expected}"
    );
    assert_eq!(app.part().expect("деталь").features.len(), 1);
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Extrude {
            profile,
            height,
            at,
            mode,
            ..
        } => {
            assert!(matches!(profile, Profile::Plate { holes, .. } if holes.len() == 2));
            assert!((height - 5.0).abs() < 1e-9, "{height}");
            assert_eq!(*at, [0.0, 0.0, 0.0]);
            assert_eq!(*mode, Mode::Add);
        }
        other => panic!("ожидался Extrude, получено {other:?}"),
    }
    assert_eq!(app.selected_feature(), Some(0));
    app.ui_pass();
}

#[test]
fn sketch_single_circle_builds_circle_profile() {
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Circle);
    editor.click_at([10.0, 20.0]).expect("центр");
    editor.click_at([13.0, 24.0]).expect("точка на радиусе");

    let result = editor.build_profile().expect("профиль-окружность");
    match result.profile {
        Profile::Circle { radius } => assert!((radius - 5.0).abs() < 1e-9, "r={radius}"),
        other => panic!("ожидался Circle, получено {other:?}"),
    }
}

#[test]
fn sketch_snap_to_point_center_and_grid() {
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Line);
    editor.click_at([10.0, 20.0]).expect("p0");
    editor.click_at([30.0, 20.0]).expect("p1");

    // px_per_mm = 2 → допуск 10 px = 5 мм. Курсор в ~2 мм от конца линии.
    let snap = editor.snap([31.2, 21.5], 2.0);
    assert_eq!(snap.kind, SnapKind::Point, "{snap:?}");
    assert_eq!(snap.pos, [30.0, 20.0], "привязка к концу линии");

    // Центр окружности — отдельная привязка.
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Circle);
    editor.click_at([0.0, 0.0]).expect("центр");
    editor.click_at([10.0, 0.0]).expect("радиус");
    let snap = editor.snap([1.0, -1.0], 2.0);
    assert_eq!(snap.kind, SnapKind::Center, "{snap:?}");
    assert_eq!(snap.pos, [0.0, 0.0]);

    // Вдали от всего — узел сетки 1 мм.
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Line);
    let snap = editor.snap([3.4, 7.6], 4.0);
    assert_eq!(snap.kind, SnapKind::Grid, "{snap:?}");
    assert_eq!(snap.pos, [3.0, 8.0]);

    // Горизонталь относительно последней точки.
    editor.click_at([0.0, 0.0]).expect("начало линии");
    let snap = editor.snap([7.2, 1.1], 4.0);
    assert_eq!(snap.kind, SnapKind::Horizontal, "{snap:?}");
    assert_eq!(snap.pos, [7.0, 0.0]);
}

#[test]
fn sketch_open_contour_returns_error() {
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Line);
    editor.click_at([0.0, 0.0]).expect("p0");
    editor.click_at([10.0, 0.0]).expect("p1");
    editor.click_at([10.0, 0.0]).expect("p2");
    editor.click_at([10.0, 10.0]).expect("p3");

    let error = editor
        .build_profile()
        .expect_err("незамкнутый контур должен отвергаться");
    assert!(error.contains("не замкнут"), "текст ошибки: {error}");

    // «Готово» в GUI тоже даёт ошибку в статусе и оставляет эскиз открытым.
    let mut app = QcApp::new(None);
    app.start_sketch();
    app.ui_pass(); // пустой холст эскиза без детали
    {
        let editor = app.sketch_editor_mut().expect("редактор");
        editor.set_tool(SketchTool::Line);
        editor.click_at([0.0, 0.0]).expect("p0");
        editor.click_at([10.0, 0.0]).expect("p1");
    }
    app.ui_pass();
    assert!(app.finish_sketch().is_err());
    assert!(app.is_sketch_mode(), "при ошибке эскиз остаётся открытым");
    assert!(app.part().is_none());
    match app.status() {
        Status::Error(message) => assert!(message.contains("не замкнут"), "{message}"),
        other => panic!("ожидалась ошибка, статус {other:?}"),
    }
}

#[test]
fn sketch_undo_removes_last_entity() {
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Line);
    editor.click_at([0.0, 0.0]).expect("p0");
    editor.click_at([10.0, 0.0]).expect("p1");
    editor.set_tool(SketchTool::Circle);
    editor.click_at([0.0, 0.0]).expect("центр");
    editor.click_at([2.0, 0.0]).expect("радиус");
    assert_eq!(editor.entities.len(), 2);

    assert!(editor.undo(), "undo должен сработать");
    assert_eq!(editor.entities.len(), 1, "окружность отменена");
    assert!(matches!(editor.entities[0], SketchEntity::Line { .. }));

    assert!(editor.undo(), "второй undo");
    assert!(editor.entities.is_empty());
    assert!(!editor.undo(), "отменять нечего");
}

#[test]
fn sketch_arc_joins_line_into_closed_profile() {
    let mut editor = SketchEditor::new();
    editor.set_tool(SketchTool::Arc);
    editor.click_at([0.0, 0.0]).expect("начало дуги");
    editor.click_at([5.0, 5.0]).expect("середина дуги");
    editor.click_at([10.0, 0.0]).expect("конец дуги");
    assert_eq!(editor.counts(), (0, 0, 1));

    editor.set_tool(SketchTool::Line);
    editor.click_at([0.0, 0.0]).expect("p0");
    editor.click_at([10.0, 0.0]).expect("p1");

    let result = editor
        .build_profile()
        .expect("дуга + хорда — замкнутый контур");
    match result.profile {
        Profile::Polygon { points } => {
            assert_eq!(
                points.len(),
                1 + qubite_cad::gui::ARC_SEGMENTS,
                "12 сегментов дуги + хорда"
            );
        }
        other => panic!("ожидался Polygon, получено {other:?}"),
    }
}

#[test]
fn sketch_cut_appends_extrude_to_existing_part_and_undo_restores() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON).expect("куб загружается");
    let cube_volume = app.volume().expect("объём куба");
    assert!((cube_volume - 1000.0).abs() < 1e-6);

    app.start_sketch();
    {
        let editor = app.sketch_editor_mut().expect("редактор");
        editor.set_tool(SketchTool::Circle);
        editor.click_at([0.0, 0.0]).expect("центр");
        editor.click_at([2.0, 0.0]).expect("r=2");
        editor.height = 5.0;
        editor.mode = Mode::Cut;
    }
    app.finish_sketch().expect("вырез строится");
    assert!(!app.is_sketch_mode());

    let expected = 1000.0 - std::f64::consts::PI * 4.0 * 5.0;
    let volume = app.volume().expect("объём после выреза");
    assert!(
        (volume - expected).abs() < expected * 1e-6,
        "объём {volume}, ожидалось {expected}"
    );
    let part = app.part().expect("деталь");
    assert_eq!(part.features.len(), 2, "фича добавилась в таймлайн");
    assert_eq!(app.selected_feature(), Some(1), "новая фича выбрана");
    assert!(app.can_undo(), "снимок для undo создан");

    assert!(app.undo(), "undo убирает выдавливание");
    assert_eq!(app.part().expect("деталь").features.len(), 1);
    let restored = app.volume().expect("объём после undo");
    assert!((restored - cube_volume).abs() < 1e-6, "{restored}");
}

#[test]
fn palette_filter_finds_commands_by_label_and_keywords() {
    let all = palette_filter("");
    assert_eq!(
        all.len(),
        PALETTE_COMMANDS.len(),
        "пустой запрос — все команды"
    );
    assert!(
        all.iter()
            .any(|command| command.label().contains("Сохранить")),
        "в палитре есть «Сохранить»"
    );
    assert!(
        all.contains(&PaletteCommand::HoleWizard),
        "в палитре есть мастер отверстий"
    );
    for query in ["сот", "s"] {
        assert!(
            palette_filter(query)
                .iter()
                .any(|command| command.label().contains("Сохранить")),
            "запрос «{query}» должен находить «Сохранить»"
        );
    }
    for query in ["skr", "скруг"] {
        let found = palette_filter(query);
        assert!(
            found.contains(&PaletteCommand::FilletAll),
            "запрос «{query}» должен находить скругление всех рёбер: {found:?}"
        );
    }
    assert!(
        palette_filter("отвер").contains(&PaletteCommand::HoleWizard),
        "запрос «отвер» должен находить мастер отверстий"
    );
    assert!(
        palette_filter("zzz").is_empty(),
        "бессмысленный запрос ничего не находит"
    );
}

#[test]
fn bolt_hole_feature_uses_clearance_table() {
    let m4 = bolt_hole_feature("M4", true, None, [0.0, 0.0], 5.0).expect("M4 сквозное");
    assert_eq!(m4["type"], "hole");
    assert_eq!(m4["mode"], "cut");
    let radius = m4["radius"].as_f64().expect("radius");
    assert!((radius - 2.15).abs() < 1e-9, "radius M4 = {radius}");
    assert!(m4["depth"].is_null(), "сквозное отверстие: depth = null");
    assert_eq!(m4["at"], serde_json::json!([0.0, 0.0, 5.0]));

    let m3 = bolt_hole_feature("M3", false, Some(10.0), [12.0, -4.0], 7.5).expect("M3 глухое");
    let radius = m3["radius"].as_f64().expect("radius");
    assert!((radius - 1.6).abs() < 1e-9, "radius M3 = {radius}");
    assert_eq!(m3["depth"].as_f64(), Some(10.0));
    assert_eq!(m3["at"], serde_json::json!([12.0, -4.0, 7.5]));

    assert!(
        bolt_hole_feature("M7", true, None, [0.0, 0.0], 0.0).is_err(),
        "неизвестный крепёж должен отвергаться"
    );
    assert!(
        bolt_hole_feature("M4", false, None, [0.0, 0.0], 5.0).is_err(),
        "глухое отверстие без глубины должно отвергаться"
    );
    assert!(
        bolt_hole_feature("M4", false, Some(0.0), [0.0, 0.0], 5.0).is_err(),
        "нулевая глубина должна отвергаться"
    );
}

#[test]
fn bolt_hole_feature_in_part_cuts_expected_volume() {
    let hole = bolt_hole_feature("M4", true, None, [0.0, 0.0], 10.0).expect("фича hole");
    let json = serde_json::json!({
        "schema_version": 1,
        "name": "плита",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 40.0, 10.0], "at": [0.0, 0.0, 5.0], "mode": "add" },
            hole,
        ]
    });
    let part = Part::from_json(&json.to_string()).expect("деталь с отверстием разбирается");
    assert_eq!(part.features.len(), 2);
    assert!(matches!(part.features[1].kind, FeatureKind::Hole { .. }));
    let volume = part.evaluate().expect("деталь строится").volume();
    let expected = 40.0 * 40.0 * 10.0 - std::f64::consts::PI * 2.15_f64.powi(2) * 10.0;
    assert!(
        (volume - expected).abs() < expected * 1e-6,
        "объём {volume}, ожидалось {expected}"
    );
}

#[test]
fn gui_add_bolt_hole_pushes_undo_and_rebuilds() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON).expect("куб загружается");
    let cube_volume = app.volume().expect("объём куба");
    assert!((cube_volume - 1000.0).abs() < 1e-6);

    app.add_bolt_hole("M4", true, None, [0.0, 0.0])
        .expect("отверстие M4 добавляется");
    let expected = 1000.0 - std::f64::consts::PI * 2.15_f64.powi(2) * 10.0;
    let volume = app.volume().expect("объём после отверстия");
    assert!(
        (volume - expected).abs() < expected * 1e-6,
        "объём {volume}, ожидалось {expected}"
    );
    let part = app.part().expect("деталь");
    assert_eq!(part.features.len(), 2);
    match &part.features[1].kind {
        FeatureKind::Hole {
            radius,
            depth,
            at,
            mode,
        } => {
            assert!((radius - 2.15).abs() < 1e-9, "{radius}");
            assert!(depth.is_none(), "сквозное отверстие");
            assert!(
                (at[0]).abs() < 1e-9 && (at[1]).abs() < 1e-9 && (at[2] - 5.0).abs() < 1e-4,
                "at = верхняя поверхность куба: {at:?}"
            );
            assert_eq!(*mode, Mode::Cut);
        }
        other => panic!("ожидался Hole, получено {other:?}"),
    }
    assert_eq!(app.selected_feature(), Some(1));
    assert!(app.can_undo(), "снимок для undo создан");

    assert!(app.undo(), "undo убирает отверстие");
    assert_eq!(app.part().expect("деталь").features.len(), 1);
    let restored = app.volume().expect("объём после undo");
    assert!((restored - cube_volume).abs() < 1e-6, "{restored}");

    assert!(
        app.add_bolt_hole("M7", true, None, [0.0, 0.0]).is_err(),
        "неизвестный крепёж не добавляется"
    );
    assert_eq!(app.part().expect("деталь").features.len(), 1);
}

#[test]
fn gui_add_bolt_hole_after_rollback_activates_feature() {
    let mut app = QcApp::new(None);
    app.load_part_str(ROLLBACK_JSON)
        .expect("деталь с маркером отката загружается");
    assert_eq!(app.part().expect("деталь").rollback, Some(1));
    assert!((app.volume().expect("объём построенного префикса") - 1000.0).abs() < 1e-6);

    app.add_bolt_hole("M3", true, None, [0.0, 0.0])
        .expect("отверстие вставляется перед маркером отката");

    let part = app.part().expect("деталь");
    assert_eq!(part.features.len(), 3, "фича добавилась в историю");
    assert_eq!(part.rollback, Some(2), "маркер сдвинулся за новой фичей");
    assert!(
        matches!(part.features[1].kind, FeatureKind::Hole { .. }),
        "новая фича стоит на месте маркера: {:?}",
        part.features[1].kind
    );
    assert_eq!(
        part.features[1].name.as_deref(),
        Some("Отверстие M3"),
        "подпись новой фичи"
    );
    assert_eq!(part.features[2].id, 2, "старая фича сдвинулась за маркер");

    let expected = 1000.0 - std::f64::consts::PI * 1.6_f64.powi(2) * 10.0;
    let volume = app.volume().expect("объём после отверстия");
    assert!(
        (volume - expected).abs() < expected * 1e-6,
        "объём {volume}, ожидалось {expected}"
    );
    assert_eq!(app.selected_feature(), Some(1), "выбрана новая фича");
    assert!(app.can_undo(), "снимок для undo создан");
}

#[test]
fn gui_finish_sketch_after_rollback_activates_extrude() {
    let mut app = QcApp::new(None);
    app.load_part_str(ROLLBACK_JSON)
        .expect("деталь с маркером отката загружается");

    app.start_sketch();
    {
        let editor = app.sketch_editor_mut().expect("редактор эскиза");
        editor.set_tool(SketchTool::Circle);
        editor.click_at([0.0, 0.0]).expect("центр");
        editor.click_at([2.0, 0.0]).expect("r=2");
        editor.height = 5.0;
        editor.mode = Mode::Cut;
    }
    app.finish_sketch().expect("вырез вставляется в историю");

    let part = app.part().expect("деталь");
    assert_eq!(part.features.len(), 3);
    assert_eq!(part.rollback, Some(2), "маркер сдвинулся за выдавливанием");
    assert!(
        matches!(
            part.features[1].kind,
            FeatureKind::Extrude {
                mode: Mode::Cut,
                ..
            }
        ),
        "новая фича активна: {:?}",
        part.features[1].kind
    );
    let expected = 1000.0 - std::f64::consts::PI * 4.0 * 5.0;
    let volume = app.volume().expect("объём после выреза");
    assert!(
        (volume - expected).abs() < expected * 1e-6,
        "объём {volume}, ожидалось {expected}"
    );
}

#[test]
fn autosave_path_for_uses_sibling_and_cache_for_untitled() {
    let dir = scratch_dir("autosave-path");
    let part = dir.join("flange.json");
    assert_eq!(autosave_path_for(&part), dir.join("flange.autosave.json"));
    let nested = dir.join("subdir").join("plate.json");
    assert_eq!(
        autosave_path_for(&nested),
        dir.join("subdir").join("plate.autosave.json")
    );

    let untitled = autosave_path_for(Path::new(""));
    assert_eq!(
        untitled.file_name(),
        Some(std::ffi::OsStr::new("untitled.autosave.json"))
    );
    assert!(
        untitled.ends_with(Path::new("qubite-cad/autosave/untitled.autosave.json")),
        "{}",
        untitled.display()
    );
    assert_eq!(untitled.parent(), Some(autosave_cache_dir().as_path()));
    println!("интервал автосохранения: {AUTOSAVE_INTERVAL_SECS} с");
}

#[test]
fn should_restore_compares_mtimes_and_handles_missing() {
    let dir = scratch_dir("autosave-restore");
    let part = dir.join("part.json");
    let autosave = autosave_path_for(&part);
    std::fs::write(&part, CUBE_JSON).expect("записать part.json");
    let base = SystemTime::now() - Duration::from_secs(120);
    set_mtime(&part, base);

    // Автосохранения нет — восстанавливать нечего.
    assert!(!should_restore(&part, &autosave, SystemTime::now()));

    std::fs::write(&autosave, CUBE_JSON).expect("записать autosave");
    set_mtime(&autosave, base + Duration::from_secs(30));
    assert!(
        should_restore(&part, &autosave, SystemTime::now()),
        "автосохранение новее файла"
    );

    set_mtime(&autosave, base - Duration::from_secs(30));
    assert!(
        !should_restore(&part, &autosave, SystemTime::now()),
        "старое автосохранение не предлагается"
    );

    // Файла детали ещё нет, а автосохранение есть — восстановить можно.
    std::fs::remove_file(&part).expect("удалить part.json");
    set_mtime(&autosave, base + Duration::from_secs(30));
    assert!(should_restore(&part, &autosave, SystemTime::now()));

    // Слишком «будущее» автосохранение игнорируется.
    let now = SystemTime::now();
    set_mtime(&autosave, now + Duration::from_secs(3600));
    assert!(!should_restore(&part, &autosave, now));

    // Пустой путь (несохранённая деталь) — достаточно существования слота.
    let missing = dir.join("missing.autosave.json");
    assert!(!should_restore(Path::new(""), &missing, now));
    set_mtime(&autosave, base);
    assert!(should_restore(Path::new(""), &autosave, now));
}

#[test]
fn needs_autosave_checks_interval_and_changes() {
    assert!(!needs_autosave(10.0, 10.0, 60.0), "изменений не было");
    assert!(!needs_autosave(100.0, 50.0, 60.0), "интервал не прошёл");
    assert!(needs_autosave(110.0, 50.0, 60.0), "прошло 60 с");
    assert!(needs_autosave(60.0, 0.0, 30.0), "минимальный интервал");
    assert!(!needs_autosave(49.9, 0.0, 60.0));
    assert!(
        !needs_autosave(40.0, 50.0, 60.0),
        "изменение старше автосохранения — новых правок нет"
    );
    assert!(!needs_autosave(100.0, 0.0, 0.0));
    assert!(!needs_autosave(f64::NAN, 0.0, 60.0));
    assert!(!needs_autosave(100.0, 0.0, f64::INFINITY));
}

#[test]
fn autosave_roundtrip_and_restore_scenario() {
    let dir = scratch_dir("autosave-scenario");
    let part_path = dir.join("part.json");
    let autosave_path = autosave_path_for(&part_path);

    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON).expect("куб загружается");
    app.set_feature_param(0, "size_x", 25.0).expect("правка");
    app.save_part(&part_path).expect("сохранение part.json");

    // Правка после сохранения + запись автосохранения.
    app.set_feature_param(0, "size_x", 40.0)
        .expect("вторая правка");
    let edited = app.part().expect("деталь").clone();
    write_autosave(&edited, &autosave_path).expect("запись автосохранения");

    let restored = load_autosave(&autosave_path).expect("чтение автосохранения");
    match &restored.features[0].kind {
        FeatureKind::Box { size, .. } => assert!((size[0] - 40.0).abs() < 1e-12, "{size:?}"),
        other => panic!("ожидался Box, получено {other:?}"),
    }
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read_dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["part.autosave.json".to_string(), "part.json".to_string()],
        "атомарная запись не оставляет временных файлов"
    );

    let base = SystemTime::now() - Duration::from_secs(300);
    set_mtime(&part_path, base);
    set_mtime(&autosave_path, base + Duration::from_secs(60));
    let now = SystemTime::now();
    assert!(
        should_restore(&part_path, &autosave_path, now),
        "autosave новее part.json"
    );

    // Открытие файла с более свежим автосохранением поднимает баннер.
    let mut reopened = QcApp::new(Some(part_path.clone()));
    assert!(reopened.has_restore_banner());
    assert_eq!(reopened.part().map(|part| part.name.as_str()), Some("куб"));
    reopened.ui_pass();

    // Файл перезаписан позже автосохранения — восстановление не предлагается.
    set_mtime(&part_path, base + Duration::from_secs(120));
    assert!(!should_restore(&part_path, &autosave_path, now));

    // Успешное сохранение удаляет файл автосохранения.
    app.save_part(&part_path).expect("пересохранение");
    assert!(
        !autosave_path.exists(),
        "после сохранения autosave должен удалиться"
    );
    assert!(!should_restore(&part_path, &autosave_path, now));
}

// ==================== Разрез вьюпорта по Z ====================

/// Площадь треугольника по векторному произведению рёбер.
fn triangle_area(triangle: [[f32; 3]; 3]) -> f32 {
    let [a, b, c] = triangle;
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let cross = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    0.5 * (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt()
}

#[test]
fn clip_triangles_keeps_triangle_below_plane() {
    let triangle = [[0.0, 0.0, 0.0], [2.0, 0.0, 1.0], [0.0, 2.0, 2.0]];
    let clipped = clip_triangles_by_z(&[triangle], 2.5);
    assert_eq!(clipped.len(), 1, "нижний треугольник должен остаться");
    assert_eq!(clipped[0], triangle, "вершины ниже плоскости не меняются");
    assert_eq!(clipped[0].len(), 3);
}

#[test]
fn clip_triangles_drops_triangles_above_plane() {
    let triangle = [[0.0, 0.0, 3.0], [2.0, 0.0, 4.0], [0.0, 2.0, 5.0]];
    assert!(
        clip_triangles_by_z(&[triangle], 2.0).is_empty(),
        "треугольник выше плоскости должен исчезнуть"
    );
    // Треугольник целиком на плоскости (z == clip) остаётся на границе.
    let flat = [[0.0, 0.0, 2.0], [2.0, 0.0, 2.0], [0.0, 2.0, 2.0]];
    assert_eq!(clip_triangles_by_z(&[flat], 2.0).len(), 1);
}

#[test]
fn clip_triangles_interpolates_crossing_triangle() {
    let triangle = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 2.0]];
    let clipped = clip_triangles_by_z(&[triangle], 1.0);
    assert_eq!(clipped.len(), 2, "разрезанный пополам треугольник даёт два");
    let mut area = 0.0;
    for clipped_triangle in &clipped {
        for vertex in clipped_triangle {
            assert!(
                vertex[2] <= 1.0 + 1e-6,
                "вершина выше плоскости разреза: {vertex:?}"
            );
        }
        area += triangle_area(*clipped_triangle);
    }
    let vertex_count: usize = clipped.iter().map(|triangle| triangle.len()).sum();
    assert_eq!(vertex_count, 6, "два треугольника по три вершины");
    // Исходная площадь 2√2, после среза на z=1 — 1.5√2.
    assert!(
        (area - 1.5 * 2.0_f32.sqrt()).abs() < 1e-4,
        "площадь среза {area}"
    );
}

#[test]
fn clip_triangles_handles_empty_and_boundary_cases() {
    assert!(clip_triangles_by_z(&[], 0.0).is_empty());

    // Одна вершина на плоскости, две ниже — треугольник остаётся целиком.
    let touching_below = [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    assert_eq!(clip_triangles_by_z(&[touching_below], 1.0).len(), 1);

    // Две вершины на плоскости, третья выше — от треугольника остаётся ребро.
    let touching_above = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 2.0]];
    assert!(clip_triangles_by_z(&[touching_above], 1.0).is_empty());

    // Неконечная плоскость не обрезает треугольники.
    assert_eq!(clip_triangles_by_z(&[touching_above], f32::NAN).len(), 1);
}

#[test]
fn default_section_z_is_middle_of_bbox() {
    let bbox = ([-1.0, -2.0, -3.0], [5.0, 6.0, 9.0]);
    assert!((default_section_z(bbox) - 3.0).abs() < 1e-6);
    // Перепутанные min/max дают ту же середину.
    let swapped = ([5.0, 6.0, 9.0], [-1.0, -2.0, -3.0]);
    assert!((default_section_z(swapped) - 3.0).abs() < 1e-6);
    // Неконечный габарит — безопасный ноль.
    let broken = ([0.0, 0.0, f32::NAN], [0.0, 0.0, f32::INFINITY]);
    assert_eq!(default_section_z(broken), 0.0);
}

#[test]
fn section_clips_displayed_mesh_and_ui_pass_survives() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON)
        .expect("куб должен загружаться");
    let full = app.mesh().expect("сетка куба").clone();
    let min_z = full
        .positions
        .iter()
        .map(|position| position[2])
        .fold(f32::INFINITY, f32::min);
    let max_z = full
        .positions
        .iter()
        .map(|position| position[2])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(min_z < max_z, "куб должен иметь толщину по Z");

    app.set_section_enabled(true);
    assert!(app.section_enabled());
    let mid_z = default_section_z(([-1.0, -1.0, min_z], [1.0, 1.0, max_z]));
    assert!(
        (app.section_z() - mid_z).abs() < 1e-4,
        "при включении z — середина габарита: {} vs {mid_z}",
        app.section_z()
    );

    let clipped = app.displayed_mesh().expect("обрезанная сетка");
    assert!(!clipped.is_empty());
    assert_eq!(clipped.positions.len(), clipped.normals.len());
    assert_eq!(clipped.indices.len() % 3, 0);
    assert!(
        clipped
            .positions
            .iter()
            .all(|position| position[2] <= app.section_z() + 1e-4),
        "в обрезанной сетке не должно быть вершин выше плоскости"
    );
    assert!(
        clipped
            .positions
            .iter()
            .any(|position| (position[2] - app.section_z()).abs() <= 1e-4),
        "на срезе должны появиться вершины с z = section_z"
    );

    app.set_section_z(min_z - 100.0);
    assert!(
        (app.section_z() - min_z).abs() < 1e-4,
        "z зажимается в габарит детали"
    );
    app.set_section_z(max_z);
    let whole = app.displayed_mesh().expect("сетка на максимуме");
    assert_eq!(
        whole.triangle_count(),
        full.triangle_count(),
        "на z = max деталь целая"
    );

    app.set_section_z(mid_z);
    app.ui_pass();

    app.set_section_enabled(false);
    assert!(!app.section_enabled());
    let restored = app.displayed_mesh().expect("полная сетка");
    assert_eq!(restored.positions.len(), full.positions.len());
}

// ==================== Параметры и выражения в GUI ====================

#[test]
fn gui_add_parameter_and_expression_rebuilds_part() {
    let mut app = QcApp::new(None);
    app.load_part_str(CUBE_JSON).expect("куб загружается");
    assert!((app.volume().expect("объём") - 1000.0).abs() < 1e-6);

    app.set_parameter("width", "20")
        .expect("параметр width добавляется");
    assert_eq!(
        app.part().expect("деталь").parameters.get("width"),
        Some(&ParamValue::Number(20.0))
    );
    assert!((app.volume().expect("объём") - 1000.0).abs() < 1e-6);

    app.set_feature_expression(0, "size_x", "width")
        .expect("выражение size_x сохраняется");
    assert!(
        (app.volume().expect("объём с выражением") - 2000.0).abs() < 1e-6,
        "объём: {:?}",
        app.volume()
    );
    let json = app.part().expect("деталь").to_json().expect("to_json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("валидный JSON");
    assert_eq!(value["features"][0]["size"][0], "width");

    app.set_parameter("width", "30")
        .expect("изменение параметра пересчитывает фичу");
    assert!(
        (app.volume().expect("объём после правки") - 3000.0).abs() < 1e-6,
        "объём: {:?}",
        app.volume()
    );
    let json = app.part().expect("деталь").to_json().expect("to_json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("валидный JSON");
    assert_eq!(value["features"][0]["size"][0], "width");
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Box { size, .. } => assert!((size[0] - 30.0).abs() < 1e-9, "{size:?}"),
        other => panic!("ожидался Box, получено {other:?}"),
    }
}

#[test]
fn gui_change_parameter_recomputes_expressions_and_preserves_them() {
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    assert!((app.volume().expect("объём") - 64000.0).abs() < 1e-6);

    app.set_parameter("width", "120")
        .expect("параметр меняется");
    assert!(
        matches!(app.status(), Status::Ok(_)),
        "статус: {:?}",
        app.status()
    );
    assert!(
        (app.volume().expect("объём после правки") - 96000.0).abs() < 1e-6,
        "объём: {:?}",
        app.volume()
    );
    let json = app.part().expect("деталь").to_json().expect("to_json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("валидный JSON");
    assert_eq!(value["parameters"]["width"], serde_json::json!(120.0));
    assert_eq!(
        value["features"][0]["size"][1],
        serde_json::json!("width/2"),
        "выражение фичи не теряется: {json}"
    );
    match &app.part().expect("деталь").features[0].kind {
        FeatureKind::Box { size, .. } => {
            assert!((size[1] - 60.0).abs() < 1e-9, "width/2 от 120: {size:?}");
        }
        other => panic!("ожидался Box, получено {other:?}"),
    }
    assert!(
        app.part()
            .expect("деталь")
            .feature_expression_source(1)
            .is_some()
    );
}

#[test]
fn gui_parameter_errors_keep_model_intact() {
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    let before = app.part().expect("деталь").clone();
    let volume_before = app.volume().expect("объём");

    let err = app
        .set_parameter("bad", "widht / 2")
        .expect_err("неизвестный параметр в выражении должен отвергаться");
    assert!(err.to_string().contains("E030"), "{err}");
    match app.status() {
        Status::Error(message) => assert!(message.contains("E030"), "{message}"),
        other => panic!("ожидалась ошибка, статус {other:?}"),
    }
    assert_eq!(app.part().expect("деталь"), &before);
    assert!(!app.part().expect("деталь").parameters.contains_key("bad"));
    assert!((app.volume().expect("объём") - volume_before).abs() < 1e-9);

    let err = app
        .set_parameter("2bad", "1")
        .expect_err("недопустимое имя параметра");
    assert!(err.to_string().contains("E034"), "{err}");
    assert_eq!(app.part().expect("деталь"), &before);

    let err = app
        .set_parameter("bad", "1 +")
        .expect_err("синтаксическая ошибка выражения");
    assert!(err.to_string().contains("E036"), "{err}");
    assert_eq!(app.part().expect("деталь"), &before);

    app.set_parameter("half", "width / 2")
        .expect("зависимый параметр добавляется");
    let with_half = app.part().expect("деталь").clone();
    let err = app
        .set_parameter("width", "half * 2")
        .expect_err("цикл параметров должен отвергаться");
    assert!(err.to_string().contains("E031"), "{err}");
    assert_eq!(app.part().expect("деталь"), &with_half);
}

#[test]
fn gui_remove_parameter_checks_references() {
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    let before = app.part().expect("деталь").clone();
    let volume_before = app.volume().expect("объём");

    let err = app
        .remove_parameter("width")
        .expect_err("используемый параметр не удаляется");
    assert!(err.to_string().contains("E030"), "{err}");
    assert_eq!(app.part().expect("деталь"), &before);
    assert!(app.part().expect("деталь").parameters.contains_key("width"));
    assert!((app.volume().expect("объём") - volume_before).abs() < 1e-9);

    app.set_parameter("spare", "7")
        .expect("неиспользуемый параметр добавляется");
    app.set_parameter("half", "width / 2")
        .expect("производный параметр добавляется");
    app.remove_parameter("half")
        .expect("half никто не использует — удаляется");
    assert!(!app.part().expect("деталь").parameters.contains_key("half"));
    app.remove_parameter("spare").expect("spare удаляется");
    assert_eq!(app.part().expect("деталь").parameters.len(), 1);
    assert!((app.volume().expect("объём") - volume_before).abs() < 1e-9);

    assert!(
        app.remove_parameter("nope").is_err(),
        "несуществующий параметр — ошибка"
    );
    app.set_parameter("half", "width / 2")
        .expect("снова зависимый параметр");
    let before_remove = app.part().expect("деталь").clone();
    assert!(
        app.remove_parameter("width").is_err(),
        "width используется в half и фиче"
    );
    assert_eq!(app.part().expect("деталь"), &before_remove);
}

#[test]
fn gui_feature_expression_roundtrip_save_reload() {
    let dir = scratch_dir("expr-roundtrip");
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    app.set_feature_expression(0, "size_z", "width / 8")
        .expect("выражение size_z сохраняется");
    assert!(
        (app.volume().expect("объём") - 32000.0).abs() < 1e-6,
        "объём: {:?}",
        app.volume()
    );

    let json = app.part().expect("деталь").to_json().expect("to_json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("валидный JSON");
    assert_eq!(value["features"][0]["size"][1], "width/2");
    assert_eq!(
        value["features"][0]["size"][2],
        serde_json::json!("width / 8")
    );
    let source = app
        .part()
        .expect("деталь")
        .feature_expression_source(1)
        .expect("источник выражения");
    assert_eq!(source["size"][1], "width/2");
    assert_eq!(source["size"][2], "width / 8");

    let path = dir.join("expr.json");
    app.save_part(&path).expect("сохранение детали");
    let text = std::fs::read_to_string(&path).expect("чтение part.json");
    let saved: serde_json::Value = serde_json::from_str(&text).expect("JSON файла");
    assert_eq!(saved["features"][0]["size"][2], "width / 8");

    let mut reloaded = QcApp::new(None);
    reloaded
        .load_part_str(&text)
        .expect("повторная загрузка детали");
    assert!(
        (reloaded.volume().expect("объём после чтения") - 32000.0).abs() < 1e-6,
        "объём: {:?}",
        reloaded.volume()
    );
    let reloaded_json = reloaded.part().expect("деталь").to_json().expect("to_json");
    let rv: serde_json::Value = serde_json::from_str(&reloaded_json).expect("валидный JSON");
    assert_eq!(rv["features"][0]["size"][1], "width/2");
    assert_eq!(rv["features"][0]["size"][2], "width / 8");
    assert!(
        reloaded
            .part()
            .expect("деталь")
            .feature_expression_source(1)
            .is_some(),
        "после чтения источник выражения восстановлен"
    );
}

#[test]
fn gui_feature_expression_errors_are_reported_without_loss() {
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    let before = app.part().expect("деталь").clone();
    let volume_before = app.volume().expect("объём");

    let err = app
        .set_feature_expression(0, "size_y", "widht / 2")
        .expect_err("неизвестный параметр в поле фичи");
    assert!(err.to_string().contains("E030"), "{err}");
    assert!(err.to_string().contains("widht"), "{err}");
    match app.status() {
        Status::Error(message) => {
            assert!(message.contains("E030"), "{message}");
            assert!(message.contains("widht"), "{message}");
        }
        other => panic!("ожидалась ошибка, статус {other:?}"),
    }
    assert_eq!(app.part().expect("деталь"), &before);
    assert!((app.volume().expect("объём") - volume_before).abs() < 1e-9);
    assert_eq!(
        app.part()
            .expect("деталь")
            .feature_expression_source(1)
            .and_then(|source| source["size"][1].as_str()),
        Some("width/2"),
        "старое выражение не теряется"
    );

    let err = app
        .set_feature_expression(0, "size_y", "1 +")
        .expect_err("синтаксическая ошибка в поле фичи");
    assert!(err.to_string().contains("E036"), "{err}");
    assert_eq!(app.part().expect("деталь"), &before);

    let err = app
        .set_feature_expression(0, "size_y", "width / 0")
        .expect_err("деление на ноль в поле фичи");
    assert!(err.to_string().contains("E032"), "{err}");
    assert_eq!(app.part().expect("деталь"), &before);
}

#[test]
fn gui_numeric_field_edit_replaces_expression() {
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    app.set_feature_expression(0, "size_z", "width / 4")
        .expect("второе выражение в фиче");
    app.set_feature_expression(0, "size_y", "50")
        .expect("числовая строка заменяет выражение");
    assert!(
        (app.volume().expect("объём") - 80.0 * 50.0 * 20.0).abs() < 1e-6,
        "объём: {:?}",
        app.volume()
    );
    let json = app.part().expect("деталь").to_json().expect("to_json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("валидный JSON");
    assert_eq!(value["features"][0]["size"][1], serde_json::json!(50.0));
    assert!(value["features"][0]["size"][1].is_number());
    assert_eq!(
        value["features"][0]["size"][2], "width / 4",
        "выражение в другом поле сохраняется: {json}"
    );

    // set_feature_param (числовая правка) тоже заменяет выражение и чистит источник.
    let mut app2 = QcApp::new(None);
    app2.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    app2.set_feature_param(0, "size_y", 60.0)
        .expect("числовая правка применяется");
    let json2 = app2.part().expect("деталь").to_json().expect("to_json");
    let value2: serde_json::Value = serde_json::from_str(&json2).expect("валидный JSON");
    assert_eq!(value2["features"][0]["size"][1], serde_json::json!(60.0));
    assert!(value2["features"][0]["size"][1].is_number());
    assert!(
        app2.part()
            .expect("деталь")
            .feature_expression_source(1)
            .is_none(),
        "числовая правка очищает источник выражения"
    );
}

#[test]
fn gui_params_and_expression_ui_pass_does_not_panic() {
    let mut app = QcApp::new(None);
    app.load_part_str(PARAM_BOX_JSON)
        .expect("деталь с выражением загружается");
    app.set_feature_expression(0, "size_z", "width / 4")
        .expect("выражение в поле фичи");
    app.select_feature(Some(0)).expect("выбор фичи");
    app.open_parameters_dialog();
    app.ui_pass();
    app.set_parameter("width", "100")
        .expect("правка параметра из окна");
    app.open_parameters_dialog();
    app.ui_pass();
    app.select_feature(Some(0))
        .expect("ошибка ввода не ломает выбор");
    app.ui_pass();
}

// ==================== Защита несохранённого и недавние файлы ====================

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[test]
fn window_title_marks_unsaved_and_clears_after_save() {
    let dir = scratch_dir("title");
    let path = dir.join("cube.json");
    std::fs::write(&path, CUBE_JSON).expect("записать cube.json");
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.join("recent.json"));
    app.load_part(&path).expect("куб загружается");

    let clean = app.window_title();
    assert!(clean.contains("cube.json"), "{clean}");
    assert!(!clean.contains('*'), "{clean}");
    assert!(!clean.contains("не сохранено"), "{clean}");
    assert!(!app.has_unsaved_changes());

    app.set_feature_param(0, "size_x", 12.0)
        .expect("правка размера");
    assert!(app.has_unsaved_changes());
    let dirty = app.window_title();
    assert!(dirty.contains("cube.json"), "{dirty}");
    assert!(dirty.contains('*'), "{dirty}");
    assert!(dirty.contains("не сохранено"), "{dirty}");

    app.save_part(&path).expect("сохранение");
    assert!(!app.has_unsaved_changes());
    let saved = app.window_title();
    assert!(saved.contains("cube.json"), "{saved}");
    assert!(!saved.contains('*'), "{saved}");
    assert!(!saved.contains("не сохранено"), "{saved}");

    // Новая деталь без файла: имя «Без имени» и звёздочка до сохранения.
    let mut fresh = QcApp::new(None);
    fresh.request_new_part().expect("новая деталь");
    assert!(fresh.has_unsaved_changes());
    let untitled = fresh.window_title();
    assert!(untitled.contains("Без имени"), "{untitled}");
    assert!(untitled.contains('*'), "{untitled}");
}

#[test]
fn reload_import_and_template_requests_preserve_unsaved_edits() {
    let (mut app, dir) = app_with_templates("guard-all-opens");
    let path = dir.join("body.json");
    std::fs::write(&path, CUBE_JSON).unwrap();
    app.set_recent_path(dir.join("recent.json"));
    app.load_part(&path).unwrap();
    app.set_feature_param(0, "size_x", 14.0).unwrap();
    let before = app.volume();
    app.reload().unwrap();
    assert!(app.pending_unsaved().is_some());
    assert_eq!(app.volume(), before);
    app.confirm_unsaved(UnsavedDecision::Cancel).unwrap();

    app.request_import_step(&dir.join("missing.step")).unwrap();
    assert!(app.pending_unsaved().unwrap().contains("STEP"));
    assert!(app.confirm_unsaved(UnsavedDecision::Discard).is_err());
    assert!(app.has_unsaved_changes());
    assert_eq!(app.volume(), before);

    app.template_create("gridfinity-box", &BTreeMap::new())
        .unwrap();
    assert!(app.pending_unsaved().is_some());
    assert_eq!(app.volume(), before);
    app.confirm_unsaved(UnsavedDecision::Cancel).unwrap();
    assert_eq!(app.undo_count(), 1);
    app.reload().unwrap();
    app.confirm_unsaved(UnsavedDecision::Discard).unwrap();
    assert!(!app.has_unsaved_changes());
    assert!((app.volume().unwrap() - 1000.0).abs() < 1e-6);
}

#[test]
fn save_refuses_busy_changed_deleted_and_unrelated_targets_without_losing_work() {
    let dir = scratch_dir("safe-save");
    let path = dir.join("body.json");
    let copy = dir.join("copy.json");
    let backup = autosave_path_for(&path);
    std::fs::write(&path, CUBE_JSON).unwrap();
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.join("recent.json"));
    app.load_part(&path).unwrap();
    app.set_feature_param(0, "size_x", 14.0).unwrap();
    write_autosave(app.part().unwrap(), &backup).unwrap();
    let lock = qubite_cad::atomic::PartLock::acquire(&path).unwrap();
    app.request_close();
    assert!(app.confirm_unsaved(UnsavedDecision::Save).is_err());
    assert!(app.pending_unsaved().is_some());
    assert!(!app.close_approved());
    assert!(lock.path().is_file());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), CUBE_JSON);
    app.confirm_unsaved(UnsavedDecision::Cancel).unwrap();
    drop(lock);
    std::fs::write(&path, CYLINDER_JSON).unwrap();
    assert!(app.save_part(&path).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), CYLINDER_JSON);
    std::fs::remove_file(&path).unwrap();
    assert!(app.save_part(&path).is_err());
    assert!(!path.exists());
    std::fs::write(&copy, CYLINDER_JSON).unwrap();
    assert!(app.save_part(&copy).is_err());
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), CYLINDER_JSON);
    assert!(app.has_unsaved_changes() && backup.is_file());
    assert_eq!(app.undo_count(), 1);
    let recovered = dir.join("recovered.json");
    app.save_part(&recovered).unwrap();
    assert!(!app.has_unsaved_changes());
    app.reload().unwrap();
    assert!(app.window_title().contains("recovered.json"));
    assert!((app.volume().unwrap() - 1400.0).abs() < 1e-6);
}

#[test]
fn undecided_recovery_copy_survives_save_and_save_as() {
    let dir = scratch_dir("unresolved-recovery");
    let path = dir.join("body.json");
    let backup = autosave_path_for(&path);
    std::fs::write(&path, CUBE_JSON).unwrap();
    std::fs::write(&backup, CYLINDER_JSON).unwrap();
    set_mtime(&path, SystemTime::now() - Duration::from_secs(120));
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.join("recent.json"));
    app.load_part(&path).unwrap();
    assert!(app.has_restore_banner());
    app.set_feature_param(0, "size_x", 14.0).unwrap();
    assert!(app.save_part(&path).is_err());
    assert!(app.has_restore_banner() && app.has_unsaved_changes());
    app.save_part(&dir.join("recovered.json")).unwrap();
    assert!(!app.has_restore_banner() && !app.has_unsaved_changes());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), CUBE_JSON);
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), CYLINDER_JSON);
}

#[test]
fn failed_feature_preview_cannot_be_exported_as_complete_model() {
    let dir = scratch_dir("prefix-export");
    let path = dir.join("output.stl");
    std::fs::write(&path, b"previous").unwrap();
    let mut app = QcApp::new(None);
    app.load_part_str(
        r#"{
        "schema_version":2, "name":"broken", "units":"mm",
        "features":[
            {"id":1,"type":"box","size":[10,10,10],"mode":"add"},
            {"id":2,"type":"fillet_all","radius":100}
        ]
    }"#,
    )
    .unwrap();
    assert!(app.solid().is_some(), "префикс нужен для диагностики");
    assert!(app.export_stl(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"previous");
    app.select_feature(Some(1)).unwrap();
    app.delete_selected_feature().unwrap();
    app.export_stl(&path).unwrap();
    assert!(path.metadata().unwrap().len() > 84);
}

#[test]
fn request_open_cancel_keeps_part_and_discard_switches() {
    let dir = scratch_dir("pending-open");
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    std::fs::write(&a, CUBE_JSON).expect("записать a.json");
    std::fs::write(&b, CYLINDER_JSON).expect("записать b.json");
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.join("recent.json"));
    app.load_part(&a).expect("a загружается");
    app.set_feature_param(0, "size_x", 12.0).expect("правка a");
    assert!(app.has_unsaved_changes());

    app.request_open(&b).expect("запрос открытия b");
    let pending = app.pending_unsaved().expect("диалог подтверждения");
    assert!(pending.contains("b.json"), "{pending}");
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("куб"));
    assert!(app.has_unsaved_changes());

    app.confirm_unsaved(UnsavedDecision::Cancel)
        .expect("отмена");
    assert!(app.pending_unsaved().is_none());
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("куб"));
    assert!(app.has_unsaved_changes());
    assert!(app.window_title().contains('*'));

    app.request_open(&b).expect("повторный запрос b");
    assert!(app.pending_unsaved().is_some());
    app.confirm_unsaved(UnsavedDecision::Discard)
        .expect("не сохранять");
    assert!(app.pending_unsaved().is_none());
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("цилиндр"));
    assert!(!app.has_unsaved_changes());
    assert!(!app.window_title().contains('*'));
    assert_eq!(app.recent_files().first(), Some(&canonical(&b)));
}

#[test]
fn request_open_save_writes_current_and_switches() {
    let dir = scratch_dir("pending-save");
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    std::fs::write(&a, CUBE_JSON).expect("записать a.json");
    std::fs::write(&b, CYLINDER_JSON).expect("записать b.json");
    let recent_path = dir.join("recent.json");
    let mut app = QcApp::new(None);
    app.set_recent_path(recent_path.clone());
    app.load_part(&a).expect("a загружается");
    app.set_feature_param(0, "size_z", 30.0).expect("правка a");

    app.request_open(&b).expect("запрос открытия b");
    assert!(app.pending_unsaved().is_some());
    app.confirm_unsaved(UnsavedDecision::Save)
        .expect("сохранить и открыть");
    assert!(app.pending_unsaved().is_none());
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("цилиндр"));
    assert!(!app.has_unsaved_changes());

    let saved = Part::from_file(&a).expect("a.json читается");
    match &saved.features[0].kind {
        FeatureKind::Box { size, .. } => {
            assert!((size[2] - 30.0).abs() < 1e-12, "{size:?}");
        }
        other => panic!("ожидался Box, получено {other:?}"),
    }
    let recent = RecentFiles::load(recent_path);
    assert_eq!(recent.entries().first(), Some(&canonical(&b)));
    assert!(recent.entries().contains(&canonical(&a)));
}

#[test]
fn unsaved_confirmation_guards_new_example_and_close() {
    let dir = scratch_dir("pending-guards");
    let a = dir.join("a.json");
    std::fs::write(&a, CUBE_JSON).expect("записать a.json");
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.join("recent.json"));
    app.load_part(&a).expect("a загружается");
    app.set_feature_param(0, "size_x", 15.0).expect("правка a");

    app.request_new_part().expect("запрос новой детали");
    assert!(app.pending_unsaved().is_some());
    app.confirm_unsaved(UnsavedDecision::Cancel)
        .expect("отмена");
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("куб"));
    assert!(app.has_unsaved_changes());

    app.open_example("cube").expect("запрос примера");
    let pending = app.pending_unsaved().expect("подтверждение примера");
    assert!(pending.contains("примера"), "{pending}");
    app.confirm_unsaved(UnsavedDecision::Cancel)
        .expect("отмена примера");
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("куб"));

    app.request_new_part().expect("снова новая деталь");
    app.confirm_unsaved(UnsavedDecision::Discard)
        .expect("не сохранять");
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("Деталь"));
    assert!(app.has_unsaved_changes(), "новая деталь ещё не сохранена");

    app.request_close();
    let pending = app.pending_unsaved().expect("подтверждение выхода");
    assert!(pending.contains("закрытие"), "{pending}");
    assert!(!app.close_approved());
    app.confirm_unsaved(UnsavedDecision::Cancel)
        .expect("отмена выхода");
    assert!(!app.close_approved());
    assert!(app.part().is_some());

    app.request_close();
    app.confirm_unsaved(UnsavedDecision::Discard)
        .expect("не сохранять и выйти");
    assert!(app.pending_unsaved().is_none());
    assert!(app.close_approved());

    let mut clean = QcApp::new(None);
    clean.request_close();
    assert!(clean.close_approved(), "без правок выход не спрашивает");
}

#[test]
fn ui_pass_with_pending_draws_dialog_without_side_effects() {
    let dir = scratch_dir("pending-ui");
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    std::fs::write(&a, CUBE_JSON).expect("записать a.json");
    std::fs::write(&b, CYLINDER_JSON).expect("записать b.json");
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.join("recent.json"));
    app.load_part(&a).expect("a загружается");
    app.set_feature_param(0, "size_x", 14.0).expect("правка a");
    app.request_open(&b).expect("запрос открытия b");
    assert!(app.pending_unsaved().is_some());

    app.ui_pass();
    assert!(app.pending_unsaved().is_some(), "диалог ждёт решения");
    assert_eq!(app.part().map(|part| part.name.as_str()), Some("куб"));

    app.confirm_unsaved(UnsavedDecision::Cancel)
        .expect("отмена");
    app.ui_pass();
    assert!(app.pending_unsaved().is_none());
}

#[test]
fn recent_files_limit_dedupe_save_load_and_missing_filter() {
    let dir = scratch_dir("recent-files");
    let config_dir = dir.join("config");
    let recent_path = config_dir.join("recent.json");
    let mut files = Vec::new();
    for index in 0..12 {
        let path = dir.join(format!("part-{index:02}.json"));
        std::fs::write(&path, CUBE_JSON).expect("записать файл");
        files.push(path);
    }

    let mut recent = RecentFiles::load(&recent_path);
    assert!(recent.entries().is_empty(), "файла ещё нет");
    assert!(!recent.add(Path::new("")), "пустой путь не добавляется");
    for file in &files {
        assert!(recent.add(file));
    }
    assert_eq!(recent.entries().len(), RECENT_FILES_LIMIT);
    assert_eq!(recent.entries().first(), Some(&canonical(&files[11])));
    assert_eq!(recent.entries().last(), Some(&canonical(&files[2])));

    // Дубль переносится наверх и не увеличивает список.
    assert!(recent.add(&files[5]));
    assert_eq!(recent.entries().len(), RECENT_FILES_LIMIT);
    assert_eq!(recent.entries().first(), Some(&canonical(&files[5])));
    assert_eq!(
        recent
            .entries()
            .iter()
            .filter(|entry| **entry == canonical(&files[5]))
            .count(),
        1
    );

    recent.save().expect("recent.json записан");
    let names: Vec<String> = std::fs::read_dir(&config_dir)
        .expect("read_dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec!["recent.json".to_string()],
        "атомарная запись не оставляет временных файлов"
    );
    let reloaded = RecentFiles::load(&recent_path);
    assert_eq!(reloaded.entries(), recent.entries());

    // Отсутствующие файлы отфильтровываются для показа.
    std::fs::remove_file(&files[5]).expect("удалить файл");
    let existing = recent.existing();
    assert_eq!(existing.len(), RECENT_FILES_LIMIT - 1);
    assert!(!existing.contains(&canonical(&files[5])));
    assert!(
        recent.entries().contains(&canonical(&files[5])),
        "все записи списка сохраняются"
    );
}

#[test]
fn app_recent_files_remember_open_and_save_and_filter_missing() {
    let dir = scratch_dir("app-recent");
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    std::fs::write(&a, CUBE_JSON).expect("записать a.json");
    let recent_path = dir.join("recent.json");
    let mut app = QcApp::new(None);
    app.set_recent_path(recent_path.clone());
    app.load_part(&a).expect("a загружается");
    assert_eq!(app.recent_files(), vec![canonical(&a)]);

    app.save_part(&b).expect("сохранение как b.json");
    let expected = vec![canonical(&b), canonical(&a)];
    assert_eq!(app.recent_files(), expected);
    assert_eq!(RecentFiles::load(&recent_path).entries(), expected);

    std::fs::remove_file(&a).expect("удалить a.json");
    assert_eq!(app.recent_files(), vec![canonical(&b)]);
    assert_eq!(app.recent_files_all(), expected.as_slice());
}

#[test]
fn app_profile_wizard_lists_profiles_and_writes_slicer_json() {
    let dir = scratch_dir("app-profiles");
    let profiles_dir = dir.join("profiles");
    let vendor = profiles_dir.join("FakeVendor");
    std::fs::create_dir_all(vendor.join("machine")).expect("каталог machine");
    std::fs::create_dir_all(vendor.join("process")).expect("каталог process");
    std::fs::create_dir_all(vendor.join("filament")).expect("каталог filament");
    std::fs::write(
        vendor.join("machine/printer.json"),
        r#"{"type":"machine","name":"Fake Printer","nozzle_diameter":"0.4","printable_area":["0x0","220x0","220x220","0x220"],"max_print_height":"250"}"#,
    )
    .expect("machine");
    std::fs::write(
        vendor.join("process/process.json"),
        r#"{"type":"process","name":"0.20mm Standard"}"#,
    )
    .expect("process");
    std::fs::write(
        vendor.join("filament/filament.json"),
        r#"{"type":"filament","name":"PLA Basic"}"#,
    )
    .expect("filament");

    let mut app = QcApp::new(None);
    let config_path = dir.join("slicer.json");
    app.set_slicer_config_path(config_path.clone());
    let count = app
        .load_profiles_from_dir(&profiles_dir)
        .expect("профили загружаются");
    assert_eq!(count, 3);

    let message = app
        .apply_profiles(
            Some("Fake Printer"),
            Some("0.20mm Standard"),
            Some("PLA Basic"),
        )
        .expect("применить профили");
    assert!(message.contains("стол 220x220x250"), "{message}");
    assert_eq!(app.profile_status(), Some(message.as_str()));

    let text = std::fs::read_to_string(&config_path).expect("slicer.json записан");
    let value: serde_json::Value = serde_json::from_str(&text).expect("slicer.json — JSON");
    assert_eq!(value["bed"], "220x220x250");
    assert!(value["printer_profile"].as_str().is_some_and(|path| {
        path.ends_with("machine/printer.json") && Path::new(path).is_absolute()
    }));
    assert!(
        value["process_profile"]
            .as_str()
            .is_some_and(|path| path.ends_with("process/process.json"))
    );
    assert!(
        value["filament_profile"]
            .as_str()
            .is_some_and(|path| path.ends_with("filament/filament.json"))
    );

    let err = app
        .apply_profiles(Some("Нет такого"), None, None)
        .expect_err("неизвестный профиль — ошибка");
    assert!(err.contains("не найден"), "{err}");
}

// ==================== плита: несколько деталей на столе ====================

fn example_part(name: &str) -> PathBuf {
    PathBuf::from("examples/parts").join(format!("{name}.json"))
}

const BIG_PLATE_JSON: &str = r#"{
    "schema_version": 1,
    "name": "big",
    "units": "mm",
    "features": [
        { "type": "box", "mode": "add", "size": [200, 200, 10], "at": [0, 0, 0] }
    ]
}"#;

const HUGE_PLATE_JSON: &str = r#"{
    "schema_version": 1,
    "name": "huge",
    "units": "mm",
    "features": [
        { "type": "box", "mode": "add", "size": [300, 300, 10], "at": [0, 0, 0] }
    ]
}"#;

#[test]
fn app_plate_add_cube_reports_name_and_size() {
    let mut app = QcApp::new(None);
    app.plate_set_bed((250.0, 210.0));
    assert_eq!(app.plate_len(), 0);
    assert!(app.plate_items().is_empty());
    assert!(app.plate_bounds().is_none());
    assert!(app.plate_mesh().is_none());

    app.plate_add(&example_part("cube"))
        .expect("cube.json добавляется на плиту");

    assert_eq!(app.plate_len(), 1);
    let item = &app.plate_items()[0];
    assert_eq!(item.name, "cube");
    assert!((item.size[0] - 20.0).abs() < 1e-6, "size={:?}", item.size);
    assert!((item.size[1] - 20.0).abs() < 1e-6, "size={:?}", item.size);
    assert!((item.size[2] - 20.0).abs() < 1e-6, "size={:?}", item.size);
    assert!(
        item.volume > 7999.0 && item.volume < 8001.0,
        "{}",
        item.volume
    );
    assert!(item.placement.is_some(), "автораскладка ставит деталь");
    let bounds = app.plate_bounds().expect("габарит плиты");
    assert!(bounds.1[0] <= 250.0 + 1e-6);
    assert!(bounds.1[1] <= 210.0 + 1e-6);
}

#[test]
fn app_plate_add_two_and_auto_layout_within_bed() {
    let mut app = QcApp::new(None);
    app.plate_set_bed((250.0, 210.0));
    app.plate_add(&example_part("cube")).expect("cube");
    app.plate_add(&example_part("plate_hole"))
        .expect("plate_hole");
    assert_eq!(app.plate_len(), 2);
    // Имена уникальны; детали разные.
    let names: Vec<&str> = app
        .plate_items()
        .iter()
        .map(|item| item.name.as_str())
        .collect();
    assert_eq!(names, vec!["cube", "plate_hole"]);

    app.plate_auto_layout().expect("раскладка помещается");
    for item in app.plate_items() {
        let placement = item.placement.expect("позиция после раскладки");
        let (width, depth) = item.placed_size();
        assert!(placement.x >= 0.0 && placement.y >= 0.0, "{placement:?}");
        assert!(
            placement.x + width <= 250.0 + 1e-6,
            "{} выходит за стол по X",
            item.name
        );
        assert!(
            placement.y + depth <= 210.0 + 1e-6,
            "{} выходит за стол по Y",
            item.name
        );
    }
    let bounds = app.plate_bounds().expect("габарит плиты");
    assert!(bounds.0[0] >= 0.0 && bounds.0[1] >= 0.0);
    assert!(bounds.1[0] <= 250.0 + 1e-6);
    assert!(bounds.1[1] <= 210.0 + 1e-6);
    assert!(app.plate_message().is_some());
}

#[test]
fn app_plate_combines_mesh_and_duplicate_names_get_suffix() {
    let mut app = QcApp::new(None);
    app.plate_set_bed((250.0, 210.0));
    app.plate_add(&example_part("cube")).expect("cube");
    app.plate_add(&example_part("cube"))
        .expect("cube второй раз");
    let names: Vec<&str> = app
        .plate_items()
        .iter()
        .map(|item| item.name.as_str())
        .collect();
    assert_eq!(names, vec!["cube", "cube_2"]);

    let expected_triangles: usize = app
        .plate_items()
        .iter()
        .map(|item| item.mesh.triangle_count())
        .sum();
    let expected_vertices: usize = app
        .plate_items()
        .iter()
        .map(|item| item.mesh.vertex_count())
        .sum();
    let mesh = app.plate_mesh().expect("сводная сетка плиты");
    assert_eq!(mesh.triangle_count(), expected_triangles);
    assert_eq!(mesh.vertex_count(), expected_vertices);
    // Сводная сетка плиты — то, что показывается во вьюпорте.
    assert_eq!(
        app.displayed_mesh().map(|mesh| mesh.triangle_count()),
        Some(expected_triangles)
    );
    // Две детали не накладываются друг на друга.
    let first = app.plate_items()[0].placement.expect("p0");
    let second = app.plate_items()[1].placement.expect("p1");
    assert!(
        first.x != second.x || first.y != second.y,
        "детали не должны стоять в одной точке: {first:?} {second:?}"
    );
}

#[test]
fn app_plate_export_3mf_writes_zip_with_two_objects() {
    let dir = scratch_dir("plate-export");
    let out = dir.join("plate.3mf");
    let mut app = QcApp::new(None);
    app.plate_set_bed((250.0, 210.0));
    app.plate_add(&example_part("cube")).expect("cube");
    app.plate_add(&example_part("plate_hole"))
        .expect("plate_hole");
    app.plate_auto_layout().expect("раскладка");

    let stats = app.plate_export_3mf(&out).expect("3MF плиты записан");
    assert!(stats.written);
    assert!(stats.fits_bed);
    assert_eq!(stats.objects, 2);
    assert_eq!(stats.placements.len(), 2);
    assert!(stats.bytes > 0);
    assert!(stats.triangles > 0);

    let bytes = std::fs::read(&out).expect("чтение 3MF");
    assert_eq!(bytes.len() as u64, stats.bytes);
    assert!(bytes.len() > 4);
    assert_eq!(&bytes[..2], b"PK", "3MF — это ZIP-архив");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("3D/3dmodel.model"), "нет модели в архиве");
    assert!(text.contains("name=\"cube\""), "нет объекта cube");
    assert!(
        text.contains("name=\"plate_hole\""),
        "нет объекта plate_hole"
    );
    assert!(text.contains("<item objectid=\"1\"/>"));
    assert!(text.contains("<item objectid=\"2\"/>"));
}

#[test]
fn app_plate_remove_and_clear() {
    let mut app = QcApp::new(None);
    app.plate_set_bed((250.0, 210.0));
    app.plate_add(&example_part("cube")).expect("cube");
    app.plate_add(&example_part("plate_hole"))
        .expect("plate_hole");
    assert_eq!(app.plate_len(), 2);

    app.plate_remove(0).expect("убрать первую деталь");
    assert_eq!(app.plate_len(), 1);
    assert_eq!(app.plate_items()[0].name, "plate_hole");
    assert!(app.plate_items()[0].placement.is_some());
    assert!(app.plate_mesh().is_some());
    assert!(app.plate_remove(5).is_err(), "нет такого индекса");

    app.plate_remove(0).expect("убрать последнюю");
    assert_eq!(app.plate_len(), 0);
    assert!(app.plate_bounds().is_none());
    assert!(app.plate_mesh().is_none());
    assert!(app.displayed_mesh().is_none());

    app.plate_add(&example_part("cube")).expect("cube");
    app.plate_clear();
    assert_eq!(app.plate_len(), 0);
    assert!(app.plate_bounds().is_none());
    assert!(app.plate_mesh().is_none());
}

#[test]
fn plate_settings_relayout_preview_and_export_together() {
    let dir = scratch_dir("plate-settings");
    let path = dir.join("cube.json");
    let output = dir.join("plate.3mf");
    std::fs::write(&path, CUBE_JSON).unwrap();
    let mut app = QcApp::new(None);
    app.plate_set_bed((50.0, 15.0));
    app.plate_add(&path).unwrap();
    app.plate_add(&path).unwrap();
    app.plate_set_gap(12.0);
    let position = app.plate_items()[1].placement.unwrap();
    assert!((position.x - 22.0).abs() < 1e-4);
    let mesh = app.plate_mesh().unwrap();
    let z_min = mesh
        .positions
        .iter()
        .map(|p| p[2])
        .fold(f32::INFINITY, f32::min);
    assert!(z_min.abs() < 1e-5, "деталь должна стоять на столе: {z_min}");
    let stats = app.plate_export_3mf(&output).unwrap();
    assert!((stats.bbox_max[0] - stats.bbox_min[0] - 32.0).abs() < 1e-4);
    let original = std::fs::read(&output).unwrap();
    app.plate_set_bed((25.0, 15.0));
    assert!(app.plate_bounds().is_none() && app.plate_mesh().is_none());
    assert!(app.plate_items().iter().all(|i| i.placement.is_none()));
    assert!(app.plate_export_3mf(&output).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), original);
    app.plate_set_gap(2.0);
    assert!(app.plate_mesh().is_some());
    assert!(app.plate_export_3mf(&path).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), CUBE_JSON);
}

#[test]
fn plate_add_template_that_does_not_fit_keeps_original_layout() {
    let (mut app, dir) = app_with_templates("plate-staging");
    let path = dir.join("cube.json");
    std::fs::write(&path, CUBE_JSON).unwrap();
    app.plate_set_bed((40.0, 40.0));
    app.plate_add(&path).unwrap();
    let before = app.plate_bounds();
    let original = app.plate_items()[0].placement;
    let mesh = app.plate_mesh().unwrap().positions.clone();
    assert!(
        app.template_plate_add("enclosure", &BTreeMap::new())
            .is_err()
    );
    assert_eq!(app.plate_len(), 1);
    assert_eq!(app.plate_bounds(), before);
    assert_eq!(app.plate_items()[0].placement, original);
    assert_eq!(app.plate_mesh().unwrap().positions, mesh);
}

#[test]
fn app_plate_overflow_returns_error() {
    let dir = scratch_dir("plate-overflow");
    let big_path = dir.join("big.json");
    let huge_path = dir.join("huge.json");
    std::fs::write(&big_path, BIG_PLATE_JSON).expect("записать big.json");
    std::fs::write(&huge_path, HUGE_PLATE_JSON).expect("записать huge.json");

    let mut app = QcApp::new(None);
    app.plate_set_bed((250.0, 210.0));
    app.plate_add(&big_path).expect("первая большая плита");
    app.plate_add(&big_path).expect("вторая большая плита");
    assert_eq!(app.plate_len(), 2);
    let err = app
        .plate_auto_layout()
        .expect_err("две плиты 200×200 не влезают в 250×210");
    assert!(err.contains("не помещаются"), "{err}");
    assert!(err.contains("big"), "{err}");
    let message = app.plate_message().expect("сообщение окна");
    assert!(message.starts_with("Ошибка"), "{message}");

    app.plate_clear();
    app.plate_add(&huge_path)
        .expect("огромная деталь добавляется");
    let err = app
        .plate_auto_layout()
        .expect_err("300×300 больше стола 250×210");
    assert!(err.contains("«huge»"), "{err}");
    assert!(
        err.contains("больше стола") || err.contains("не помещаются"),
        "{err}"
    );
}

#[test]
fn app_plate_missing_file_and_empty_export_are_errors() {
    let dir = scratch_dir("plate-errors");
    let mut app = QcApp::new(None);
    let missing = dir.join("no_such_part.json");
    let err = app.plate_add(&missing).expect_err("нет файла");
    assert!(!err.is_empty());
    assert_eq!(app.plate_len(), 0);

    let out = dir.join("empty.3mf");
    let err = app
        .plate_export_3mf(&out)
        .expect_err("пустую плиту экспортировать нельзя");
    assert!(err.contains("пуста"), "{err}");
    assert!(!out.exists(), "файл не должен создаваться");
    let message = app.plate_message().expect("сообщение об ошибке");
    assert!(message.starts_with("Ошибка"), "{message}");
}

/// Каталог встроенных шаблонов в исходниках крейта.
fn template_catalog_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/templates")
}

/// Приложение с каталогом шаблонов и отдельным каталогом раскрытия.
fn app_with_templates(name: &str) -> (QcApp, PathBuf) {
    let out = scratch_dir(name);
    let mut app = QcApp::new(None);
    app.set_templates_directory(template_catalog_dir());
    app.set_template_output_dir(out.clone());
    (app, out)
}

#[test]
fn gui_templates_list_shows_builtin_templates() {
    let (mut app, _out) = app_with_templates("templates-list");
    let cards = app.templates_list().expect("каталог шаблонов");
    assert!(!cards.is_empty());
    let names: Vec<&str> = cards.iter().map(|card| card.name.as_str()).collect();
    assert!(names.contains(&"enclosure"), "{names:?}");
    assert!(names.contains(&"gridfinity-box"), "{names:?}");

    let enclosure = cards
        .iter()
        .find(|card| card.name == "enclosure")
        .expect("карточка enclosure");
    assert!(enclosure.title.contains("Корпус"), "{}", enclosure.title);
    assert!(!enclosure.description.is_empty());
    assert_eq!(enclosure.parts, vec!["body.json", "lid.json"]);
    let length = enclosure
        .params
        .iter()
        .find(|param| param.name == "length")
        .expect("параметр length");
    assert_eq!(length.default, 100.0);
    assert_eq!(length.min, Some(60.0));
    assert_eq!(length.max, Some(220.0));
    assert!(!length.label.is_empty());

    let grid = cards
        .iter()
        .find(|card| card.name == "gridfinity-box")
        .expect("карточка gridfinity-box");
    assert_eq!(grid.parts, vec!["box.json"]);
    assert!(
        grid.variants
            .iter()
            .any(|variant| variant.name == "variant"
                && variant.options.contains(&"plain".to_string())),
        "{:?}",
        grid.variants
    );
}

#[test]
fn gui_template_create_enclosure_writes_two_parts_and_opens_body() {
    let (mut app, _out) = app_with_templates("templates-enclosure");
    let paths = app
        .template_create("enclosure", &BTreeMap::new())
        .expect("создать enclosure");
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(paths.iter().all(|path| path.is_file()), "{paths:?}");
    let names: Vec<String> = paths
        .iter()
        .map(|path| {
            path.file_name()
                .expect("имя файла")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec!["body.json", "lid.json"]);
    let manifest = paths[0]
        .parent()
        .expect("каталог раскрытия")
        .join("manifest.json");
    assert!(manifest.is_file(), "{}", manifest.display());

    let part = app.part().expect("body открыт как текущая деталь");
    assert_eq!(part.name, "enclosure_body");
    let volume = app.volume().expect("объём body");
    assert!(volume > 30_000.0 && volume < 45_000.0, "{volume}");
}

#[test]
fn gui_template_create_changed_length_changes_volume_and_manifest() {
    let (mut app, _out) = app_with_templates("templates-length");
    app.template_create("enclosure", &BTreeMap::new())
        .expect("default");
    let default_volume = app.volume().expect("объём default");

    let mut params = BTreeMap::new();
    params.insert("length".to_string(), 120.0);
    let paths = app
        .template_create("enclosure", &params)
        .expect("length=120");
    let changed_volume = app.volume().expect("объём length=120");
    assert!(
        (changed_volume - default_volume).abs() > 1_000.0,
        "default {default_volume}, length=120 {changed_volume}"
    );
    assert!(
        changed_volume > default_volume,
        "длиннее корпус — больше объём"
    );
    let manifest_path = paths[0]
        .parent()
        .expect("каталог раскрытия")
        .join("manifest.json");
    let text = std::fs::read_to_string(&manifest_path).expect("manifest.json");
    let value: serde_json::Value = serde_json::from_str(&text).expect("JSON манифеста");
    assert_eq!(value["params"]["length"], serde_json::json!(120.0));
    assert_eq!(app.part().expect("body открыт").name, "enclosure_body");
}

#[test]
fn gui_template_plate_add_enclosure_adds_two_parts_to_plate() {
    let (mut app, _out) = app_with_templates("templates-plate");
    app.plate_set_bed((250.0, 210.0));
    let paths = app
        .template_plate_add("enclosure", &BTreeMap::new())
        .expect("на плиту");
    assert_eq!(paths.len(), 2);
    assert_eq!(app.plate_len(), 2);
    assert!(app.part().is_none(), "текущая деталь не меняется");
    let names: Vec<&str> = app
        .plate_items()
        .iter()
        .map(|item| item.name.as_str())
        .collect();
    assert_eq!(names, vec!["enclosure_body", "enclosure_lid"]);
    for item in app.plate_items() {
        assert!(item.placement.is_some(), "деталь разложена: {}", item.name);
    }
    let bounds = app.plate_bounds().expect("габарит плиты");
    assert!(
        bounds.1[0] <= 250.0 + 1e-6 && bounds.1[1] <= 210.0 + 1e-6,
        "{bounds:?}"
    );
    assert!(app.plate_mesh().is_some());
}

#[test]
fn gui_template_create_gridfinity_opens_box_and_plain_variant_differs() {
    let (mut app, _out) = app_with_templates("templates-gridfinity");
    let paths = app
        .template_create("gridfinity-box", &BTreeMap::new())
        .expect("gridfinity");
    assert_eq!(paths.len(), 1);
    assert_eq!(
        paths[0].file_name().expect("имя файла"),
        std::ffi::OsStr::new("box.json")
    );
    assert_eq!(app.part().expect("box открыт").name, "gridfinity_box");
    let magnet_volume = app.volume().expect("объём magnet");

    let mut variants = BTreeMap::new();
    variants.insert("variant".to_string(), "plain".to_string());
    app.template_create_with("gridfinity-box", &BTreeMap::new(), &variants)
        .expect("variant=plain");
    let plain_volume = app.volume().expect("объём plain");
    assert!(
        (plain_volume - magnet_volume).abs() > 100.0,
        "magnet {magnet_volume}, plain {plain_volume}"
    );
}

#[test]
fn gui_template_errors_keep_part_and_plate_unchanged() {
    let (mut app, out) = app_with_templates("templates-errors");
    app.load_part_str(CUBE_JSON).expect("куб");
    let before_volume = app.volume().expect("объём куба");
    let before_name = app.part().expect("куб").name.clone();

    let err = app
        .template_create("no-such-template", &BTreeMap::new())
        .expect_err("неизвестный шаблон");
    assert!(err.contains("не найден"), "{err}");

    let mut bad_param = BTreeMap::new();
    bad_param.insert("unknown_param".to_string(), 1.0);
    let err = app
        .template_create("enclosure", &bad_param)
        .expect_err("неизвестный параметр");
    assert!(err.contains("unknown_param"), "{err}");

    let mut out_of_range = BTreeMap::new();
    out_of_range.insert("length".to_string(), 10.0);
    let err = app
        .template_create("enclosure", &out_of_range)
        .expect_err("параметр вне диапазона");
    assert!(err.contains("length"), "{err}");

    let err = app
        .template_plate_add("no-such-template", &BTreeMap::new())
        .expect_err("неизвестный шаблон на плиту");
    assert!(err.contains("не найден"), "{err}");

    assert_eq!(
        app.part().map(|part| part.name.as_str()),
        Some(before_name.as_str())
    );
    let after_volume = app.volume().expect("объём куба после ошибок");
    assert!((after_volume - before_volume).abs() < 1e-6);
    assert_eq!(app.plate_len(), 0);

    app.set_templates_directory(out.join("no-such-catalog"));
    let err = app.templates_list().expect_err("нет каталога шаблонов");
    assert!(!err.is_empty());
}

#[test]
fn gui_templates_dialog_ui_pass_does_not_panic() {
    let (mut app, _out) = app_with_templates("templates-ui");
    app.open_templates_dialog();
    app.ui_pass();
    let cards = app.templates_list().expect("карточки после UI-прохода");
    assert!(cards.iter().any(|card| card.name == "enclosure"));

    app.template_create("gridfinity-box", &BTreeMap::new())
        .expect("создать бокс");
    app.open_templates_dialog();
    app.ui_pass();
    assert_eq!(app.part().expect("бокс открыт").name, "gridfinity_box");
}

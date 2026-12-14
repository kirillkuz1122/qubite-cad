//! Интеграционные тесты GUI-слоя (feature `gui`).
//!
//! Окно eframe не запускается (на headless-сервере нет X/Wayland): проверяется
//! логика приложения — создание, загрузка детали, ошибки разбора и экспорт.
#![cfg(feature = "gui")]

use std::path::{Path, PathBuf};

use qubite_cad::gui::{QcApp, Status};
use qubite_cad::part::{FeatureKind, Part};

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

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-gui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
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

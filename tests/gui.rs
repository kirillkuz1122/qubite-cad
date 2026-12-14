//! Интеграционные тесты GUI-слоя (feature `gui`).
//!
//! Окно eframe не запускается (на headless-сервере нет X/Wayland): проверяется
//! логика приложения — создание, загрузка детали, ошибки разбора и экспорт.
#![cfg(feature = "gui")]

use std::path::{Path, PathBuf};

use qubite_cad::gui::{QcApp, Status};

/// Куб 10×10×10 с центром в начале координат.
const CUBE_JSON: &str = r#"{
    "schema_version": 1,
    "name": "куб",
    "units": "mm",
    "features": [
        { "type": "box", "size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" }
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

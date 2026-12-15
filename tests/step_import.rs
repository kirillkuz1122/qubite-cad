//! Тесты импорта STEP как готового тела (фича `step`, `qc import`, MCP).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::Solid;
use qubite_cad::cadrum::DVec3;
use qubite_cad::error::CadError;
use qubite_cad::io::{export_step, export_stl};
use qubite_cad::part::Part;

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-step-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

fn cube_step(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    let cube = Solid::cube(
        DVec3::new(-10.0, -10.0, -10.0),
        DVec3::new(10.0, 10.0, 10.0),
    );
    export_step(&cube, &path).expect("экспортировать куб в STEP");
    path
}

fn step_feature(path: &str, mode: &str) -> serde_json::Value {
    serde_json::json!({
        "id": 1,
        "name": "imported",
        "type": "step",
        "path": path,
        "at": [0, 0, 0],
        "mode": mode
    })
}

fn part_json(features: Vec<serde_json::Value>) -> String {
    serde_json::json!({
        "schema_version": 2,
        "name": "step-part",
        "units": "mm",
        "features": features
    })
    .to_string()
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: получено {actual}, ожидалось {expected} (±{tolerance})"
    );
}

fn assert_bbox_is_20(solid: &Solid) {
    let [min, max] = solid.bounding_box();
    for (lo, hi) in [(min.x, max.x), (min.y, max.y), (min.z, max.z)] {
        assert_close(lo, -10.0, 1e-6, "min bbox");
        assert_close(hi, 10.0, 1e-6, "max bbox");
        assert_close(hi - lo, 20.0, 1e-6, "размер bbox");
    }
}

fn parse_stdout_json(output: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout не JSON: {err}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn step_import_cube_matches_original_volume_and_bbox() {
    let dir = temp_dir("cube");
    let step = cube_step(&dir, "block.stp");
    let json = part_json(vec![step_feature(&step.to_string_lossy(), "add")]);
    let part = Part::from_json(&json).expect("part.json с фичей step должен разбираться");
    let solid = part.evaluate().expect("STEP должен построиться");
    assert_close(solid.volume(), 8000.0, 1e-4, "объём импортированного куба");
    assert_bbox_is_20(&solid);

    // Сверяем с оригиналом из examples/parts/cube.json (как qc info).
    let original = Part::from_json(include_str!("../examples/parts/cube.json")).expect("cube.json");
    let original_solid = original.evaluate().expect("оригинал строится");
    assert_close(
        solid.volume(),
        original_solid.volume(),
        1e-4,
        "объём совпадает с оригиналом",
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn step_import_supports_features_on_top_and_export() {
    let dir = temp_dir("cut");
    let step = cube_step(&dir, "block.stp");
    let json = part_json(vec![
        step_feature(&step.to_string_lossy(), "add"),
        serde_json::json!({
            "id": 2,
            "name": "bore",
            "type": "cylinder",
            "radius": 4.0,
            "height": 30.0,
            "at": [0.0, 0.0, -15.0],
            "mode": "cut"
        }),
    ]);
    let part = Part::from_json(&json).expect("разбор");
    let solid = part.evaluate().expect("вырез поверх импорта");
    let expected = 8000.0 - std::f64::consts::PI * 16.0 * 20.0;
    assert!(
        solid.volume() < 8000.0,
        "объём должен уменьшиться: {}",
        solid.volume()
    );
    assert_close(solid.volume(), expected, 0.5, "объём с отверстием");

    let out_step = dir.join("cut.step");
    export_step(&solid, &out_step).expect("экспорт STEP");
    let text = fs::read_to_string(&out_step).expect("прочитать STEP");
    assert!(text.starts_with("ISO-10303-21;"));
    let out_stl = dir.join("cut.stl");
    export_stl(&solid, &out_stl, 0.1).expect("экспорт STL");
    assert!(fs::metadata(&out_stl).expect("метаданные STL").len() > 84);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn step_import_errors_are_clean() {
    let dir = temp_dir("errors");

    let missing = dir.join("missing.stp");
    let json = part_json(vec![step_feature(&missing.to_string_lossy(), "add")]);
    let part = Part::from_json(&json).expect("разбор");
    let err = part.evaluate().expect_err("отсутствующий STEP — ошибка");
    match err {
        CadError::StepImport(message) => {
            assert!(
                message.contains("missing.stp"),
                "в ошибке нет пути: {message}"
            );
        }
        other => panic!("ожидалась StepImport, получено: {other:?}"),
    }

    let broken = dir.join("broken.stp");
    fs::write(&broken, "это не STEP\n").expect("записать битый файл");
    let json = part_json(vec![step_feature(&broken.to_string_lossy(), "add")]);
    let part = Part::from_json(&json).expect("разбор");
    let err = part.evaluate().expect_err("битый STEP — ошибка без паники");
    match err {
        CadError::StepImport(message) => {
            assert!(!message.is_empty(), "пустое сообщение об ошибке");
            assert!(
                message.contains("broken.stp"),
                "в ошибке нет пути: {message}"
            );
        }
        other => panic!("ожидалась StepImport, получено: {other:?}"),
    }

    let json = part_json(vec![step_feature("", "add")]);
    let part = Part::from_json(&json).expect("разбор");
    assert!(matches!(
        part.evaluate().expect_err("пустой path — InvalidParameter"),
        CadError::InvalidParameter(_)
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn step_path_is_relative_to_part_json_directory() {
    let root = temp_dir("relative");
    let dir = root.join("out").join("dir");
    fs::create_dir_all(&dir).expect("создать каталог part.json");
    cube_step(&dir, "block.stp");
    fs::write(
        dir.join("part.json"),
        part_json(vec![step_feature("block.stp", "add")]),
    )
    .expect("записать part.json");

    // Запускаем из корня, а не из каталога part.json: путь block.stp должен
    // искаться рядом с part.json.
    let output = Command::new(BIN)
        .current_dir(&root)
        .args(["info", "out/dir/part.json", "--json"])
        .output()
        .expect("запустить qc info");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let value = parse_stdout_json(&output);
    assert_eq!(value["evaluated"], serde_json::json!(true), "{value}");
    assert_close(
        value["volume"].as_f64().expect("volume"),
        8000.0,
        1e-4,
        "объём qc info",
    );
    let bbox = &value["bounding_box"];
    for axis in ["min", "max"] {
        for (i, expected) in [-10.0, -10.0, -10.0].iter().enumerate() {
            assert_close(
                bbox[axis][i].as_f64().expect("координата bbox"),
                if axis == "min" { *expected } else { -*expected },
                1e-6,
                "bbox qc info",
            );
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn qc_import_creates_part_json_and_copies_step() {
    let root = temp_dir("cli");
    let src_dir = root.join("src");
    fs::create_dir_all(&src_dir).expect("создать src");
    let src_step = cube_step(&src_dir, "block.stp");

    let output = Command::new(BIN)
        .current_dir(&root)
        .args([
            "import",
            "src/block.stp",
            "-o",
            "out/part.json",
            "--name",
            "imported",
        ])
        .output()
        .expect("запустить qc import");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Объём"), "нет объёма в выводе: {stdout}");
    assert!(stdout.contains("Габариты"), "нет габаритов: {stdout}");
    assert!(stdout.contains("Граней"), "нет граней: {stdout}");

    let part_path = root.join("out").join("part.json");
    let part_text = fs::read_to_string(&part_path).expect("part.json создан");
    let value: serde_json::Value = serde_json::from_str(&part_text).expect("JSON");
    assert_eq!(value["name"], "imported");
    let features = value["features"].as_array().expect("features");
    assert_eq!(features.len(), 1);
    assert_eq!(features[0]["type"], "step");
    assert_eq!(features[0]["path"], "block.stp");
    let copied = root.join("out").join("block.stp");
    assert!(
        copied.is_file(),
        "STEP должен быть скопирован рядом с part.json"
    );
    assert_eq!(
        fs::read(&copied).expect("прочитать копию"),
        fs::read(&src_step).expect("прочитать исходник")
    );

    let info = Command::new(BIN)
        .current_dir(&root)
        .args(["info", "out/part.json", "--json"])
        .output()
        .expect("запустить qc info");
    assert!(
        info.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&info.stdout),
        String::from_utf8_lossy(&info.stderr)
    );
    let info_value = parse_stdout_json(&info);
    assert_eq!(info_value["step_import"], serde_json::json!(true));
    assert_close(
        info_value["volume"].as_f64().expect("volume"),
        8000.0,
        1e-4,
        "объём после qc import",
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn qc_import_refuses_different_step_overwrite_and_allows_identical() {
    let root = temp_dir("overwrite");
    let src_a = root.join("a");
    let src_b = root.join("b");
    let src_c = root.join("c");
    for dir in [&src_a, &src_b, &src_c] {
        fs::create_dir_all(dir).expect("создать каталог исходников");
    }
    // a/part.stp и c/part.stp — одинаковый куб; b/part.stp — другой куб.
    let step_a = cube_step(&src_a, "part.stp");
    fs::copy(&step_a, src_c.join("part.stp")).expect("скопировать STEP");
    let small = Solid::cube(DVec3::new(-5.0, -5.0, -5.0), DVec3::new(5.0, 5.0, 5.0));
    export_step(&small, &src_b.join("part.stp")).expect("экспортировать другой STEP");

    let first = Command::new(BIN)
        .current_dir(&root)
        .args(["import", "a/part.stp", "-o", "out/part.json"])
        .output()
        .expect("запустить qc import");
    assert!(
        first.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let dest = root.join("out").join("part.stp");
    let original = fs::read(&dest).expect("прочитать скопированный STEP");

    // Другой part.stp с тем же именем: ошибка, существующий файл не тронут.
    let different = Command::new(BIN)
        .current_dir(&root)
        .args(["import", "b/part.stp", "-o", "out/part.json"])
        .output()
        .expect("запустить qc import");
    assert!(
        !different.status.success(),
        "импорт другого STEP не должен молча перезаписывать файл: stdout {}",
        String::from_utf8_lossy(&different.stdout)
    );
    let stderr = String::from_utf8_lossy(&different.stderr);
    assert!(stderr.contains("уже существует"), "{stderr}");
    assert!(
        stderr.contains("--name") || stderr.contains("каталог"),
        "нет подсказки в ошибке: {stderr}"
    );
    assert_eq!(
        fs::read(&dest).expect("прочитать STEP после ошибки"),
        original,
        "существующий STEP изменён после ошибки импорта"
    );

    // Одинаковое содержимое: импорт разрешён.
    let same = Command::new(BIN)
        .current_dir(&root)
        .args(["import", "c/part.stp", "-o", "out/part.json"])
        .output()
        .expect("запустить qc import");
    assert!(
        same.status.success(),
        "импорт с тем же содержимым STEP должен проходить: stdout {}\nstderr {}",
        String::from_utf8_lossy(&same.stdout),
        String::from_utf8_lossy(&same.stderr)
    );
    assert_eq!(
        fs::read(&dest).expect("прочитать STEP после успешного импорта"),
        original
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rebase_preserves_relative_step_after_changing_expression_parameters() {
    use qubite_cad::part::ParamValue;
    let root = temp_dir("rebase-expression");
    let source = root.join("source");
    fs::create_dir_all(&source).unwrap();
    let step = cube_step(&source, "plate.step");
    let input = source.join("part.json");
    let feature = serde_json::json!({
        "id": 11, "type": "step", "path": "plate.step", "scale": "ratio"
    });
    let text = serde_json::json!({
        "schema_version": 2, "name": "Assembly fixture", "units": "mm",
        "parameters": {"ratio": 1},
        "features": [feature]
    })
    .to_string();
    fs::write(&input, &text).unwrap();
    let original = Part::from_file(&input).unwrap();
    let original_volume = original.evaluate().unwrap().volume();
    let target = root.join("folder-that-does-not-exist").join("models");
    let mut relocated = original.clone();
    relocated.rebase_step_paths(&target);
    fs::create_dir_all(&target).unwrap();
    relocated
        .set_parameters(std::collections::BTreeMap::from([(
            "ratio".into(),
            ParamValue::Number(2.0),
        )]))
        .unwrap();
    let out = target.join("part.json");
    fs::write(&out, relocated.to_json().unwrap()).unwrap();
    let restored = Part::from_file(&out).unwrap();
    assert!((restored.evaluate().unwrap().volume() - original_volume * 8.0).abs() <= 1e-6);
    let value = restored.to_value().unwrap();
    assert_eq!(value["features"][0]["scale"], "ratio");
    let resolved = target.join(value["features"][0]["path"].as_str().unwrap());
    assert_eq!(
        fs::canonicalize(resolved).unwrap(),
        fs::canonicalize(step).unwrap()
    );
    assert_eq!(
        original.to_value().unwrap()["features"][0]["path"],
        "plate.step"
    );
}

#[cfg(unix)]
#[test]
fn rebase_does_not_flatten_a_parent_after_a_symlink() {
    use std::os::unix::fs::symlink;
    let root = temp_dir("rebase-symlink");
    let source = root.join("source");
    let supplier = root.join("supplier");
    let destination = root.join("storage").join("deep");
    for dir in [&source, &supplier.join("subdir"), &destination] {
        fs::create_dir_all(dir).unwrap();
    }
    let body = cube_step(&supplier, "body.step");
    // A different local part with the same basename proves a wrong path
    // can't pass simply because either path happened to exist.
    qubite_cad::io::export_step(
        &Solid::cube(DVec3::ZERO, DVec3::splat(1.0)),
        &source.join("body.step"),
    )
    .unwrap();
    symlink(supplier.join("subdir"), source.join("linked")).unwrap();
    let alias = root.join("shortcut");
    symlink(&destination, &alias).unwrap();
    let input = source.join("part.json");
    fs::write(
        &input,
        part_json(vec![step_feature("linked/../body.step", "add")]),
    )
    .unwrap();
    let mut part = Part::from_file(&input).unwrap();
    let expected = part.evaluate().unwrap().volume();
    let dest = alias.join("not-created");
    part.rebase_step_paths(&dest);
    fs::create_dir_all(&dest).unwrap();
    let value = part.to_value().unwrap();
    let path = dest.join(value["features"][0]["path"].as_str().unwrap());
    assert_eq!(
        fs::canonicalize(path).unwrap(),
        fs::canonicalize(body).unwrap()
    );
    assert!((part.evaluate().unwrap().volume() - expected).abs() <= 1e-6);
}

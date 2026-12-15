//! Интеграционные тесты пакетных команд: `qc batch` и `qc csv`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::part::Part;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

const CUBE: &str = r#"{
  "schema_version": 1,
  "name": "cube",
  "units": "mm",
  "features": [
    {"type": "box", "mode": "add", "name": "body", "size": [20, 20, 20], "at": [0, 0, 0]}
  ]
}"#;

const PARAMETRIC_PART: &str = r#"{
  "schema_version": 2,
  "name": "plate",
  "units": "mm",
  "parameters": {
    "wall": 2.5,
    "width": 80,
    "hole": "width/4"
  },
  "features": [
    {"id": 1, "name": "plate", "type": "box", "size": ["width", "width", 6], "at": [0, 0, 3], "mode": "add"},
    {"id": 2, "name": "bore", "type": "cylinder", "radius": "hole", "height": 8, "at": [0, 0, 0], "mode": "cut"}
  ]
}"#;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-batch-{}-{tag}-{n}", std::process::id()));
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("запустить бинарь qc")
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn project_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
}

fn write_file(path: &Path, body: &str) {
    fs::write(path, body).expect("записать файл");
}

fn expected_volume(width: f64) -> f64 {
    let radius = width / 4.0;
    width * width * 6.0 - std::f64::consts::PI * radius * radius * 6.0
}

/// Ищет запись отчёта по имени детали.
fn find_row<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("нет строки «{name}» в отчёте: {rows:?}"))
}

#[test]
fn batch_directory_reports_valid_and_broken_parts() {
    let dir = temp_dir("dir");
    write_file(&dir.join("cube.json"), CUBE);
    write_file(
        &dir.join("second.json"),
        r#"{"schema_version":1,"name":"second","units":"mm","features":[
            {"type":"box","mode":"add","size":[10,10,10],"at":[0,0,0]}]}"#,
    );
    write_file(
        &dir.join("broken.json"),
        "{\"schema_version\": 1, \"name\": \"broken\", \"features\": [",
    );

    let output = run(&["batch", as_arg(&dir), "--json"]);
    assert_exit(&output, 5);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("batch --json — массив");
    assert_eq!(rows.len(), 3, "{rows:?}");

    let cube = find_row(&rows, "cube");
    assert_eq!(cube["status"], "ok");
    assert_eq!(cube["features"], 1);
    assert!((cube["volume_mm3"].as_f64().unwrap() - 8000.0).abs() < 1e-6);
    assert!((cube["mass_pla_g"].as_f64().unwrap() - 9.92).abs() < 1e-6);
    let bbox_min = cube["bbox"]["min"].as_array().expect("bbox.min");
    let bbox_max = cube["bbox"]["max"].as_array().expect("bbox.max");
    for axis in 0..3 {
        assert!(
            (bbox_min[axis].as_f64().unwrap() + 10.0).abs() < 1e-4,
            "{cube}"
        );
        assert!(
            (bbox_max[axis].as_f64().unwrap() - 10.0).abs() < 1e-4,
            "{cube}"
        );
    }
    assert!(cube["error"].is_null());
    assert!(cube["path"].as_str().unwrap().ends_with("cube.json"));

    let second = find_row(&rows, "second");
    assert_eq!(second["status"], "ok");
    assert!((second["volume_mm3"].as_f64().unwrap() - 1000.0).abs() < 1e-6);

    let broken = find_row(&rows, "broken");
    assert_eq!(broken["status"], "error");
    assert!(!broken["error"].as_str().unwrap().is_empty());
    assert!(broken["volume_mm3"].is_null());
    assert!(broken["mass_pla_g"].is_null());
    assert!(broken["bbox"].is_null());

    // Человеческая таблица и итог.
    let output = run(&["batch", as_arg(&dir)]);
    assert_exit(&output, 5);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for header in ["Имя", "Фич", "Объём см³", "Масса г", "Статус"] {
        assert!(stdout.contains(header), "нет заголовка {header}: {stdout}");
    }
    assert!(stdout.contains("cube"), "{stdout}");
    assert!(stdout.contains("ошибка:"), "{stdout}");
    assert!(
        stdout.contains("3 деталей, 1 с ошибками"),
        "нет итога: {stdout}"
    );

    // CSV-вывод: заголовок + по строке на файл.
    let output = run(&["batch", as_arg(&dir), "--csv"]);
    assert_exit(&output, 5);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 4, "{stdout}");
    assert!(lines[0].starts_with("path,name,status,features,volume_mm3,mass_pla_g,error"));
    let cube_line = lines
        .iter()
        .find(|line| line.contains(",cube,ok,"))
        .unwrap_or_else(|| panic!("нет CSV-строки cube: {stdout}"));
    let cube_fields: Vec<&str> = cube_line.split(',').collect();
    assert_eq!(cube_fields[2], "ok");
    assert_eq!(cube_fields[3], "1");
    let cube_volume: f64 = cube_fields[4].parse().expect("volume_mm3");
    let cube_mass: f64 = cube_fields[5].parse().expect("mass_pla_g");
    assert!((cube_volume - 8000.0).abs() < 1e-6);
    assert!((cube_mass - 9.92).abs() < 1e-9);
    let broken_line = lines
        .iter()
        .find(|line| line.contains(",broken,error,"))
        .unwrap_or_else(|| panic!("нет CSV-строки broken: {stdout}"));
    let broken_fields: Vec<&str> = broken_line.split(',').collect();
    assert_eq!(broken_fields[2], "error");
    assert_eq!(broken_fields[4], "");
    assert_eq!(broken_fields[5], "");
    assert!(!broken_fields[6].is_empty(), "{broken_line}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_examples_parts_all_ok() {
    let parts = project_path("examples/parts");
    let output = run(&["batch", as_arg(&parts), "--json"]);
    assert_exit(&output, 0);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON-массив");
    assert_eq!(rows.len(), 16, "в examples/parts должно быть 16 файлов");
    for row in &rows {
        assert_eq!(row["status"], "ok", "{row}");
        assert!(
            !row["name"].as_str().unwrap_or_default().is_empty(),
            "{row}"
        );
        assert!(row["volume_mm3"].as_f64().unwrap() > 0.0, "{row}");
        assert!(row["mass_pla_g"].as_f64().unwrap() > 0.0, "{row}");
        assert!(row["features"].as_u64().unwrap_or(0) > 0, "{row}");
        assert!(row["bbox"].is_object(), "{row}");
    }
}

#[test]
fn batch_not_part_default_skips_and_strict_fails() {
    let dir = temp_dir("strict");
    write_file(&dir.join("cube.json"), CUBE);
    write_file(&dir.join("notes.json"), r#"{"title": "не деталь"}"#);

    let output = run(&["batch", as_arg(&dir), "--json"]);
    assert_exit(&output, 0);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON-массив");
    assert_eq!(rows.len(), 2);
    let notes = find_row(&rows, "notes");
    assert_eq!(notes["status"], "not_part");
    assert!(notes["error"].is_null());

    let report = dir.join("reports").join("batch.md");
    let output = run(&["batch", as_arg(&dir), "--report", as_arg(&report)]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("2 деталей, 0 с ошибками"), "{text}");
    let markdown = fs::read_to_string(&report).expect("отчёт Markdown");
    assert!(markdown.contains("| Имя | Путь |"), "{markdown}");
    assert!(markdown.contains("2 деталей, 0 с ошибками"), "{markdown}");

    let output = run(&["batch", as_arg(&dir), "--strict", "--json"]);
    assert_exit(&output, 5);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON-массив");
    let notes = find_row(&rows, "notes");
    assert_eq!(notes["status"], "error");
    assert!(notes["error"].as_str().unwrap().contains("не part"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_through_limits_evaluated_features() {
    let dir = temp_dir("through");
    let path = dir.join("plate.json");
    write_file(&path, PARAMETRIC_PART);

    // --through 0: только первая фича (box 80×80×6), без отверстия.
    let output = run(&["batch", as_arg(&path), "--through", "0", "--json"]);
    assert_exit(&output, 0);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON");
    let row = &rows[0];
    assert_eq!(row["status"], "ok");
    assert!((row["volume_mm3"].as_f64().unwrap() - 38_400.0).abs() < 0.5);

    // --through 1: активны обе фичи (0-based включительно, как в measure/MCP).
    let output = run(&["batch", as_arg(&path), "--through", "1", "--json"]);
    assert_exit(&output, 0);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON");
    let row = &rows[0];
    assert_eq!(row["status"], "ok");
    assert!((row["volume_mm3"].as_f64().unwrap() - expected_volume(80.0)).abs() < 0.5);

    // --through за пределами истории — ошибка строки, а не молчаливый обрез.
    let output = run(&["batch", as_arg(&path), "--through", "5", "--json"]);
    assert_exit(&output, 5);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(rows[0]["status"], "error");
    assert!(
        rows[0]["error"].as_str().unwrap().contains("вне диапазона"),
        "{}",
        rows[0]
    );

    let output = run(&["batch", as_arg(&path), "--json"]);
    assert_exit(&output, 0);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON");
    assert!((rows[0]["volume_mm3"].as_f64().unwrap() - expected_volume(80.0)).abs() < 0.5);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_bad_input_exits_2() {
    let output = run(&["batch"]);
    assert_exit(&output, 2);

    let missing = project_path("examples/parts/does-not-exist.json");
    let output = run(&["batch", as_arg(&missing)]);
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("не найден"), "{stderr}");
}

#[test]
fn csv_matrix_builds_named_parts_and_volumes() {
    let dir = temp_dir("csv");
    let base = dir.join("base.json");
    let csv = dir.join("params.csv");
    let out_dir = dir.join("out");
    write_file(&base, PARAMETRIC_PART);
    write_file(&csv, "width,name\n80,a\n120,b\n");

    let output = run(&[
        "csv",
        as_arg(&base),
        as_arg(&csv),
        "-o",
        as_arg(&out_dir),
        "--json",
    ]);
    assert_exit(&output, 0);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON-массив");
    assert_eq!(rows.len(), 2, "{rows:?}");

    let a = find_row(&rows, "a");
    let b = find_row(&rows, "b");
    assert_eq!(a["row"], 1);
    assert_eq!(b["row"], 2);
    assert_eq!(a["status"], "ok");
    assert_eq!(b["status"], "ok");
    assert!(a["error"].is_null());
    assert_eq!(a["out_path"], as_arg(&out_dir.join("a.json")));
    assert_eq!(b["out_path"], as_arg(&out_dir.join("b.json")));

    let expected_a = expected_volume(80.0);
    let expected_b = expected_volume(120.0);
    assert!(
        (a["volume_mm3"].as_f64().unwrap() - expected_a).abs() < 0.5,
        "{a}"
    );
    assert!(
        (b["volume_mm3"].as_f64().unwrap() - expected_b).abs() < 0.5,
        "{b}"
    );
    assert!((a["mass_g"].as_f64().unwrap() - expected_a / 1000.0 * 1.24).abs() < 1e-6);
    assert!((b["mass_g"].as_f64().unwrap() - expected_b / 1000.0 * 1.24).abs() < 1e-6);

    // В файлах сохранены параметры и выражения фич.
    for (name, width, expected) in [("a", 80.0, expected_a), ("b", 120.0, expected_b)] {
        let path = out_dir.join(format!("{name}.json"));
        let text = fs::read_to_string(&path).expect("созданный part.json");
        let value: Value = serde_json::from_str(&text).expect("валидный JSON");
        assert_eq!(value["parameters"]["width"], serde_json::json!(width));
        assert_eq!(value["parameters"]["hole"], "width/4");
        assert_eq!(value["features"][0]["size"][0], "width");
        assert_eq!(value["features"][1]["radius"], "hole");
        let solid = Part::from_file(&path)
            .expect("разбор созданной детали")
            .evaluate()
            .expect("сборка созданной детали");
        assert!((solid.volume() - expected).abs() < 0.5);
    }

    // Текстовый вывод и итог.
    let out_text = dir.join("out_text");
    let output = run(&["csv", as_arg(&base), as_arg(&csv), "-o", as_arg(&out_text)]);
    assert_exit(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("2 деталей, 0 с ошибками"), "{stdout}");
    assert!(stdout.contains('a') && stdout.contains('b'), "{stdout}");

    // Каталог по умолчанию — `out` в текущем каталоге.
    let output = Command::new(BIN)
        .args(["csv", as_arg(&base), as_arg(&csv)])
        .current_dir(&dir)
        .output()
        .expect("запустить qc csv");
    assert_exit(&output, 0);
    assert!(dir.join("out").join("a.json").is_file());
    assert!(dir.join("out").join("b.json").is_file());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn csv_invalid_values_are_row_errors_exit_5() {
    let dir = temp_dir("csv-bad");
    let base = dir.join("base.json");
    let csv = dir.join("params.csv");
    let out_dir = dir.join("out");
    write_file(&base, PARAMETRIC_PART);
    write_file(&csv, "width,name\nabc,bad\n1e999,inf\n80,good\n");

    let output = run(&[
        "csv",
        as_arg(&base),
        as_arg(&csv),
        "-o",
        as_arg(&out_dir),
        "--json",
    ]);
    assert_exit(&output, 5);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON-массив");
    assert_eq!(rows.len(), 3, "{rows:?}");

    let bad = find_row(&rows, "bad");
    assert_eq!(bad["status"], "error");
    assert!(bad["out_path"].is_null());
    assert!(bad["error"].as_str().unwrap().contains("E030"), "{bad}");
    assert!(!out_dir.join("bad.json").exists());

    let inf = find_row(&rows, "inf");
    assert_eq!(inf["status"], "error");
    assert!(inf["out_path"].is_null());
    assert!(inf["error"].as_str().unwrap().contains("E032"), "{inf}");
    assert!(!out_dir.join("inf.json").exists());

    let good = find_row(&rows, "good");
    assert_eq!(good["status"], "ok");
    assert!(good["error"].is_null());
    assert!(out_dir.join("good.json").is_file());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn csv_late_column_error_is_detected_before_writing_any_rows() {
    let dir = temp_dir("csv-late-columns");
    let base = dir.join("base.json");
    let params = dir.join("params.csv");
    let out = dir.join("out");
    write_file(&base, PARAMETRIC_PART);
    write_file(&params, "width,name\n80,first\n20\n");
    let result = run(&["csv", as_arg(&base), as_arg(&params), "-o", as_arg(&out)]);
    assert_exit(&result, 2);
    assert!(!out.exists(), "даже первый вариант не должен записываться");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn csv_does_not_replace_input_invalid_or_locked_variants() {
    let dir = temp_dir("csv-safe-output");
    let base = dir.join("base.json");
    let params = dir.join("params.csv");
    let bad = dir.join("bad.json");
    let locked = dir.join("busy.json");
    let model = r#"{
        "schema_version":2,"name":"block","units":"mm","parameters":{"r":1},
        "features":[
            {"id":1,"type":"box","size":[10,10,10],"mode":"add"},
            {"id":2,"type":"fillet_all","radius":"r"}
        ]
    }"#;
    write_file(&base, model);
    write_file(&bad, CUBE);
    write_file(&locked, CUBE);
    let guard = qubite_cad::atomic::PartLock::acquire(&locked).unwrap();
    write_file(&params, "r,name\n1,base\n100,bad\n1,busy\n2,good\n");
    let result = run(&[
        "csv",
        as_arg(&base),
        as_arg(&params),
        "-o",
        as_arg(&dir),
        "--json",
    ]);
    assert_exit(&result, 5);
    let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
    for name in ["base", "bad", "busy"] {
        let row = find_row(&rows, name);
        assert_eq!(row["status"], "error", "{row}");
        assert!(row["out_path"].is_null(), "{row}");
    }
    assert_eq!(find_row(&rows, "good")["status"], "ok");
    assert_eq!(fs::read_to_string(&base).unwrap(), model);
    assert_eq!(fs::read_to_string(&bad).unwrap(), CUBE);
    assert_eq!(fs::read_to_string(&locked).unwrap(), CUBE);
    assert!(guard.path().is_file());
    drop(guard);
    Part::from_file(&dir.join("good.json"))
        .unwrap()
        .evaluate()
        .unwrap();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn csv_input_structure_errors_exit_2() {
    let dir = temp_dir("csv-input");
    let base = dir.join("base.json");
    write_file(&base, PARAMETRIC_PART);

    let missing_column = dir.join("missing.csv");
    write_file(&missing_column, "width,name\n80\n");
    let output = run(&["csv", as_arg(&base), as_arg(&missing_column)]);
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("колонок"), "{stderr}");

    let with_name = dir.join("ok.csv");
    write_file(&with_name, "width,name\n80,a\n");
    let output = run(&[
        "csv",
        as_arg(&base),
        as_arg(&with_name),
        "--name-col",
        "absent",
    ]);
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("нет колонки"), "{stderr}");

    let empty = dir.join("empty.csv");
    write_file(&empty, "");
    let output = run(&["csv", as_arg(&base), as_arg(&empty)]);
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("CSV"), "{stderr}");

    // Пользовательская колонка имени.
    let custom = dir.join("custom.csv");
    write_file(&custom, "role,width\nfirst,80\n");
    let out_dir = dir.join("out");
    let output = run(&[
        "csv",
        as_arg(&base),
        as_arg(&custom),
        "-o",
        as_arg(&out_dir),
        "--name-col",
        "role",
    ]);
    assert_exit(&output, 0);
    assert!(out_dir.join("first.json").is_file());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_skips_autosave_json_and_symlink_dirs() {
    let dir = temp_dir("autosave");
    write_file(&dir.join("cube.json"), CUBE);
    write_file(&dir.join("cube.autosave.json"), CUBE);

    let output = run(&["batch", as_arg(&dir), "--json"]);
    assert_exit(&output, 0);
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON-массив");
    assert_eq!(
        rows.len(),
        1,
        "autosave не должна считаться деталью: {rows:?}"
    );
    assert_eq!(rows[0]["name"], "cube");
    assert_eq!(rows[0]["status"], "ok");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).expect("создать подкаталог");
        symlink(&dir, sub.join("loop")).expect("создать симлинк на родителя");
        let output = run(&["batch", as_arg(&dir), "--json"]);
        assert_exit(&output, 0);
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout).expect("JSON-массив");
        assert_eq!(
            rows.len(),
            1,
            "симлинк-каталог не должен обходиться: {rows:?}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

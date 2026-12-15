//! Интеграционные тесты CLI `qc`: запускают собранный бинарь и проверяют
//! коды возврата, файлы и машинный вывод.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

/// Путь к собранному бинарю `qubite-cad` (имя пакета).
const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

/// Уникальный временный каталог: pid процесса + счётчик + метка теста.
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-cli-{}-{tag}-{n}", std::process::id()));
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

/// Запускает `qc` с аргументами.
fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("запустить бинарь qc")
}

/// Проверяет код возврата, печатая вывод при расхождении.
fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Путь к файлу в репозитории.
fn project_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

/// Строковый путь для аргументов команды.
fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
}

/// Проверяет, что файл существует и непуст.
fn assert_non_empty_file(path: &Path) {
    let meta = fs::metadata(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    assert!(meta.is_file(), "{} не файл", path.display());
    assert!(meta.len() > 0, "{} пуст", path.display());
}

#[test]
fn demo_writes_step_and_stl() {
    let dir = temp_dir("demo");
    let output = run(&["demo", "--out-dir", as_arg(&dir)]);
    assert_exit(&output, 0);

    assert_non_empty_file(&dir.join("demo.stp"));
    assert_non_empty_file(&dir.join("demo.stl"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn build_writes_step() {
    let dir = temp_dir("build");
    let part = project_path("examples/parts/cube.json");
    let out = dir.join("cube.stp");

    let output = run(&["build", as_arg(&part), "-o", as_arg(&out)]);
    assert_exit(&output, 0);
    assert_non_empty_file(&out);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_rejects_source_collisions_before_publishing_any_output() {
    let dir = temp_dir("output-collisions");
    let part = dir.join("body.json");
    let alias = dir.join("same.json");
    let out = dir.join("result.step");
    let original = fs::read(project_path("examples/parts/cube.json")).unwrap();
    fs::write(&part, &original).unwrap();
    fs::hard_link(&part, &alias).unwrap();
    let source = as_arg(&part);
    let output = as_arg(&out);
    for args in [
        vec!["build", source, "-o", source],
        vec!["build", source, "-o", output, "--stl", as_arg(&alias)],
        vec!["build", source, "-o", output, "--stl", output],
        vec![
            "build",
            source,
            "-o",
            output,
            "--stl",
            "unused.stl",
            "--stl-tolerance",
            "0",
        ],
        vec!["export", source, "-f", "3mf", "-o", source],
        vec!["plate", source, "-o", source],
        vec!["drawing", source, "-o", source],
    ] {
        let result = Command::new(BIN)
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap();
        assert_exit(&result, 2);
        assert_eq!(fs::read(&part).unwrap(), original);
        assert_eq!(fs::read(&alias).unwrap(), original);
        assert!(!out.exists());
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn info_json_has_name() {
    let part = project_path("examples/parts/flange.json");
    let output = run(&["info", as_arg(&part), "--json"]);
    assert_exit(&output, 0);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["name"].as_str(), Some("flange"));
    assert_eq!(value["evaluated"], serde_json::Value::Bool(true));
    assert!(value["features"].as_u64().unwrap_or(0) > 0);
}

#[test]
fn verbose_prints_timings_to_stderr() {
    let part = project_path("examples/parts/cube.json");
    let output = run(&["--verbose", "info", as_arg(&part)]);
    assert_exit(&output, 0);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("[qc] команда info:"), "stderr: {stderr}");
    assert!(stderr.contains("мс"), "stderr: {stderr}");
    assert!(stderr.contains("evaluate"), "stderr: {stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Имя: cube"), "stdout: {stdout}");
    assert!(
        !stdout.contains("[qc]"),
        "тайминг не должен попасть в stdout: {stdout}"
    );
}

#[test]
fn verbose_keeps_json_stdout_valid() {
    let part = project_path("examples/parts/cube.json");
    let output = run(&["--verbose", "info", as_arg(&part), "--json"]);
    assert_exit(&output, 0);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен остаться валидным JSON");
    assert_eq!(value["name"].as_str(), Some("cube"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("[qc] команда info:"), "stderr: {stderr}");
    assert!(stderr.contains("мс"), "stderr: {stderr}");
}

#[test]
fn default_output_has_no_timing_noise() {
    let part = project_path("examples/parts/cube.json");
    let output = run(&["info", as_arg(&part)]);
    assert_exit(&output, 0);
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("[qc]"),
        "без --verbose stderr должен быть пустым: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn validate_broken_json_exits_2() {
    let dir = temp_dir("broken");
    let path = dir.join("broken.json");
    fs::write(&path, "{ \"name\": \"broken\", \"features\": [").expect("записать битый JSON");

    let output = run(&["validate", as_arg(&path)]);
    assert!(!output.stderr.is_empty(), "ошибка должна попасть в stderr");
    assert_exit(&output, 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn help_lists_build() {
    let output = run(&["--help"]);
    assert_exit(&output, 0);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("build"), "в --help нет build:\n{stdout}");
}

#[test]
fn validate_good_part_exits_0() {
    let part = project_path("examples/parts/cube.json");
    let output = run(&["validate", as_arg(&part)]);
    assert_exit(&output, 0);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("OK"), "нет подтверждения: {stdout}");
}

#[test]
fn validate_flags_json_schema_ok() {
    let part = project_path("examples/parts/cube.json");
    let output = run(&[
        "validate",
        as_arg(&part),
        "--strict",
        "--geometry",
        "--json",
    ]);
    assert_exit(&output, 0);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["ok"], serde_json::Value::Bool(true));
    assert_eq!(value["verdict"], "ok");
    assert_eq!(
        value["problems"].as_array().map(Vec::len),
        Some(0),
        "у куба нет проблем: {value}"
    );
}

#[test]
fn validate_warnings_and_strict_exit_codes() {
    let dir = temp_dir("validate-warn");
    let path = dir.join("empty_name.json");
    fs::write(
        &path,
        r#"{"schema_version":2,"name":"","units":"mm","features":[{"id":1,"type":"box","size":[10,10,10]}]}"#,
    )
    .expect("записать деталь");

    let output = run(&["validate", as_arg(&path), "--json"]);
    assert_exit(&output, 0);
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["ok"], serde_json::Value::Bool(true));
    assert_eq!(value["verdict"], "warnings");
    let problems = value["problems"].as_array().expect("problems");
    assert_eq!(problems.len(), 1, "одно предупреждение: {value}");
    assert_eq!(problems[0]["severity"], "warning");
    assert_eq!(problems[0]["path"], "/name");
    assert!(!problems[0]["message"].as_str().unwrap_or("").is_empty());

    let strict = run(&[
        "validate",
        as_arg(&path),
        "--strict",
        "--geometry",
        "--json",
    ]);
    assert_exit(&strict, 2);
    let value: serde_json::Value =
        serde_json::from_slice(&strict.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["ok"], serde_json::Value::Bool(false));
    assert_eq!(value["verdict"], "errors");
    let problems = value["problems"].as_array().expect("problems");
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0]["severity"], "error");
    assert_eq!(problems[0]["path"], "/name");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn validate_geometry_error_json_and_exit_3() {
    let dir = temp_dir("validate-geo");
    let path = dir.join("bad_fillet.json");
    fs::write(
        &path,
        r#"{"schema_version":2,"name":"bad","units":"mm","features":[
            {"id":1,"type":"box","size":[20,20,20]},
            {"id":2,"type":"fillet_all","radius":100}]}"#,
    )
    .expect("записать деталь");

    let output = run(&[
        "validate",
        as_arg(&path),
        "--geometry",
        "--strict",
        "--json",
    ]);
    assert_exit(&output, 3);
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["ok"], serde_json::Value::Bool(false));
    assert_eq!(value["verdict"], "errors");
    let problems = value["problems"].as_array().expect("problems");
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0]["severity"], "error");
    assert!(!problems[0]["message"].as_str().unwrap_or("").is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn validate_broken_json_with_json_flag_reports_errors() {
    let dir = temp_dir("validate-json-broken");
    let path = dir.join("broken.json");
    fs::write(&path, "{ \"name\": \"broken\", \"features\": [").expect("записать битый JSON");

    let output = run(&["validate", as_arg(&path), "--json"]);
    assert_exit(&output, 2);
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON-отчётом");
    assert_eq!(value["ok"], serde_json::Value::Bool(false));
    assert_eq!(value["verdict"], "errors");
    assert_eq!(
        value["problems"].as_array().map(Vec::len),
        Some(1),
        "одна проблема: {value}"
    );

    let missing = run(&["validate", as_arg(&dir.join("nope.json")), "--json"]);
    assert_exit(&missing, 4);
    let value: serde_json::Value =
        serde_json::from_slice(&missing.stdout).expect("stdout должен быть JSON-отчётом");
    assert_eq!(value["verdict"], "errors");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_stl_with_explicit_format() {
    let dir = temp_dir("export");
    let part = project_path("examples/parts/flange.json");
    let out = dir.join("flange.stl");

    let output = run(&[
        "export",
        as_arg(&part),
        "--format",
        "stl",
        "-o",
        as_arg(&out),
    ]);
    assert_exit(&output, 0);
    assert_non_empty_file(&out);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parallel_feature_add_keeps_both_features() {
    let dir = temp_dir("parallel");
    let src = project_path("examples/parts/cube.json");
    let path = dir.join("cube.json");
    fs::copy(&src, &path).expect("скопировать cube.json");
    let p = as_arg(&path);

    // Два процесса одновременно читают и мутируют один part.json. Lock-файл
    // сериализует read-modify-write, поэтому обе фичи должны сохраниться.
    let first = Command::new(BIN)
        .args([
            "feature",
            "add",
            p,
            "--type",
            "box",
            "--mode",
            "cut",
            "--name",
            "extra-one",
            "--param",
            "size_x=4",
            "--param",
            "size_y=4",
            "--param",
            "size_z=4",
            "--param",
            "at_x=5",
            "--json",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("запустить первый qc feature add");
    let second = Command::new(BIN)
        .args([
            "feature",
            "add",
            p,
            "--type",
            "cylinder",
            "--mode",
            "cut",
            "--name",
            "extra-two",
            "--param",
            "radius=2",
            "--param",
            "height=30",
            "--param",
            "at_x=-5",
            "--json",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("запустить второй qc feature add");

    let out1 = first.wait_with_output().expect("дождаться первого");
    let out2 = second.wait_with_output().expect("дождаться второго");
    assert_exit(&out1, 0);
    assert_exit(&out2, 0);

    let text = fs::read_to_string(&path).expect("прочитать part.json");
    let value: serde_json::Value = serde_json::from_str(&text).expect("part.json — валидный JSON");
    let features = value["features"].as_array().expect("features — массив");
    assert_eq!(
        features.len(),
        3,
        "обе параллельные фичи должны сохраниться: {text}"
    );
    let names: Vec<&str> = features
        .iter()
        .filter_map(|feature| feature["name"].as_str())
        .collect();
    assert!(names.contains(&"body"), "исходная фича потеряна: {names:?}");
    assert!(
        names.contains(&"extra-one"),
        "потеряна extra-one: {names:?}"
    );
    assert!(
        names.contains(&"extra-two"),
        "потеряна extra-two: {names:?}"
    );

    // После мутаций не должно оставаться lock/temp файлов.
    let mut entries: Vec<String> = fs::read_dir(&dir)
        .expect("read_dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec!["cube.json".to_string()],
        "остались служебные файлы: {entries:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

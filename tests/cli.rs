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

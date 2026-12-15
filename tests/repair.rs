//! Интеграционные тесты CLI `qc repair`: диагностика, безопасные починки
//! с бэкапом, миграция v1→v2, отказ чинить битые выражения и STEP-пути,
//! JSON-схема и коды возврата.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

/// Путь к собранному бинарю `qubite-cad` (имя пакета).
const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

/// Уникальный временный каталог: pid + счётчик + метка теста.
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-repair-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

/// Строковый путь для аргументов команды.
fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
}

/// Запускает `qc` с аргументами.
fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("запустить бинарь qc")
}

/// Запускает `qc repair <path>` с дополнительными флагами.
fn run_repair(path: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.arg("repair").arg(path).args(args);
    command.output().expect("запустить qc repair")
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

/// Разбирает stdout как JSON.
fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout не JSON: {err}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

/// Путь бэкапа рядом с файлом.
fn bak(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

/// Записывает JSON-файл и возвращает исходный текст.
fn write_part(dir: &Path, name: &str, text: &str) -> (PathBuf, String) {
    let path = dir.join(name);
    fs::write(&path, text).expect("записать part.json");
    (path, text.to_string())
}

#[test]
fn repair_fixes_duplicate_ids_next_and_rollback_with_backup() {
    let dir = temp_dir("fix");
    let text = r#"{
  "schema_version": 2,
  "name": "repair_me",
  "units": "mm",
  "features": [
    {"id": 1, "type": "box", "mode": "add", "size": [20, 20, 20], "at": [0, 0, 0]},
    {"id": 1, "type": "cylinder", "mode": "cut", "radius": 5, "height": 30, "at": [0, 0, -15]},
    {"id": 0, "type": "box", "mode": "cut", "size": [5, 5, 5], "at": [5, 0, 0]}
  ],
  "next_feature_id": 0,
  "rollback": 99
}"#;
    let (path, original) = write_part(&dir, "broken.json", text);

    // До починки файл не читается Part::from_json (повторный id).
    let broken = run(&["validate", as_arg(&path)]);
    assert_exit(&broken, 2);

    // Диагностика без --write: только отчёт, код 5, файл не тронут.
    let diag = run_repair(&path, &["--json"]);
    assert_exit(&diag, 5);
    let report = stdout_json(&diag);
    assert_eq!(report["ok"], Value::Bool(false));
    let problems = report["problems"].as_array().expect("problems — массив");
    let codes: Vec<&str> = problems
        .iter()
        .filter_map(|problem| problem["code"].as_str())
        .collect();
    for expected in ["duplicate_id", "invalid_id", "next_feature_id", "rollback"] {
        assert!(
            codes.contains(&expected),
            "нет проблемы {expected}; есть: {codes:?}"
        );
    }
    assert_eq!(report["fixed"].as_array().map(Vec::len), Some(0));
    assert!(!bak(&path).exists(), "без --write бэкап не создаётся");
    assert_eq!(fs::read_to_string(&path).expect("файл на месте"), original);

    // --write применяет безопасные починки и делает бэкап.
    let fixed = run_repair(&path, &["--write", "--json"]);
    assert_exit(&fixed, 0);
    let report = stdout_json(&fixed);
    assert_eq!(report["ok"], Value::Bool(true), "отчёт: {report}");
    assert_eq!(
        report["problems"].as_array().map(Vec::len),
        Some(0),
        "после починки проблем нет: {report}"
    );
    assert!(
        report["fixed"]
            .as_array()
            .is_some_and(|fixed| !fixed.is_empty()),
        "fixed должен перечислить починки: {report}"
    );

    let backup = bak(&path);
    assert!(backup.is_file(), "нет резервной копии {}", backup.display());
    assert_eq!(
        fs::read_to_string(&backup).expect("прочитать бэкап"),
        original,
        "бэкап должен совпадать с исходным файлом"
    );

    let repaired = fs::read_to_string(&path).expect("прочитать починенный файл");
    let value: Value = serde_json::from_str(&repaired).expect("починенный файл — JSON");
    let ids: Vec<u64> = value["features"]
        .as_array()
        .expect("features")
        .iter()
        .map(|feature| feature["id"].as_u64().expect("id"))
        .collect();
    assert_eq!(ids, vec![1, 2, 3], "id должны стать уникальными: {ids:?}");
    assert_eq!(value["next_feature_id"].as_u64(), Some(4));
    assert_eq!(value["rollback"].as_u64(), Some(3));

    // Файл читается Part::from_json и тело собирается.
    let validated = run(&["validate", as_arg(&path), "--json"]);
    assert_exit(&validated, 0);
    let info = run(&["info", as_arg(&path), "--json"]);
    assert_exit(&info, 0);
    let info_value = stdout_json(&info);
    assert!(
        info_value["volume"]
            .as_f64()
            .is_some_and(|volume| volume > 0.0),
        "evaluate должен собрать тело: {info_value}"
    );

    // Повторная диагностика чиста.
    let clean = run_repair(&path, &["--json"]);
    assert_exit(&clean, 0);
    let clean_report = stdout_json(&clean);
    assert_eq!(clean_report["ok"], Value::Bool(true));
    assert_eq!(clean_report["problems"].as_array().map(Vec::len), Some(0));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn repair_does_not_fix_broken_expressions() {
    let dir = temp_dir("expr");

    // Битые parameters: синтаксис, неизвестный параметр, цикл.
    let params_text = r#"{
  "schema_version": 2,
  "name": "broken_params",
  "units": "mm",
  "parameters": {"bad_syntax": "1 +", "unknown_ref": "nope + 1", "a": "b + 1", "b": "a + 1"},
  "features": [{"id": 1, "type": "box", "size": [10, 10, 10]}],
  "next_feature_id": 2
}"#;
    let (params_path, original) = write_part(&dir, "params.json", params_text);
    let diag = run_repair(&params_path, &["--json"]);
    assert_exit(&diag, 5);
    let report = stdout_json(&diag);
    assert_eq!(report["ok"], Value::Bool(false));
    let problems = report["problems"].as_array().expect("problems");
    assert!(
        problems
            .iter()
            .all(|problem| problem["code"] == "expression"),
        "ожидались ошибки выражений: {report}"
    );
    assert!(
        problems.iter().any(|problem| problem["message"]
            .as_str()
            .is_some_and(|m| m.contains("E036"))),
        "нет синтаксической ошибки E036: {report}"
    );
    assert!(
        problems.iter().any(|problem| problem["message"]
            .as_str()
            .is_some_and(|m| m.contains("E030"))),
        "нет неизвестного параметра E030: {report}"
    );
    assert!(
        problems.iter().any(|problem| problem["message"]
            .as_str()
            .is_some_and(|m| m.contains("E031"))),
        "нет цикла E031: {report}"
    );

    let write = run_repair(&params_path, &["--write", "--json"]);
    assert_exit(&write, 5);
    let report = stdout_json(&write);
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        report["fixed"]
            .as_array()
            .is_some_and(|fixed| fixed.is_empty()),
        "битые parameters не чинятся: {report}"
    );
    assert!(!bak(&params_path).exists(), "бэкап не нужен без записи");
    assert_eq!(
        fs::read_to_string(&params_path).expect("файл на месте"),
        original
    );

    // Битое выражение в числовом поле фичи.
    let feature_text = r#"{
  "schema_version": 2,
  "name": "broken_field",
  "units": "mm",
  "parameters": {"width": 10},
  "features": [{"id": 1, "type": "box", "size": ["width +", 10, 10]}],
  "next_feature_id": 2
}"#;
    let (feature_path, _) = write_part(&dir, "field.json", feature_text);
    let diag = run_repair(&feature_path, &["--json"]);
    assert_exit(&diag, 5);
    let report = stdout_json(&diag);
    let problems = report["problems"].as_array().expect("problems");
    assert_eq!(problems.len(), 1, "одна проблема: {report}");
    assert_eq!(problems[0]["code"], "expression");
    assert_eq!(problems[0]["path"], "/features[0].size[0]");

    let write = run_repair(&feature_path, &["--write", "--json"]);
    assert_exit(&write, 5);
    assert_eq!(
        fs::read_to_string(&feature_path).expect("файл на месте"),
        feature_text
    );

    // Битое выражение + дубли id: безопасные id чинятся, но код 5 и
    // выражение остаётся строкой как было.
    let mixed_text = r#"{
  "schema_version": 2,
  "name": "mixed",
  "units": "mm",
  "parameters": {"width": 10},
  "features": [
    {"id": 1, "type": "box", "size": ["width +", 10, 10]},
    {"id": 1, "type": "box", "mode": "cut", "size": [3, 3, 3], "at": [0, 0, 0]}
  ],
  "next_feature_id": 3
}"#;
    let (mixed_path, _) = write_part(&dir, "mixed.json", mixed_text);
    let write = run_repair(&mixed_path, &["--write", "--json"]);
    assert_exit(&write, 5);
    let report = stdout_json(&write);
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        report["fixed"]
            .as_array()
            .is_some_and(|fixed| !fixed.is_empty()),
        "дубли id должны починиться: {report}"
    );
    assert!(
        report["problems"]
            .as_array()
            .expect("problems")
            .iter()
            .any(|problem| problem["code"] == "expression"),
        "битое выражение остаётся проблемой: {report}"
    );
    assert!(bak(&mixed_path).is_file(), "бэкап перед записью есть");
    let saved = fs::read_to_string(&mixed_path).expect("прочитать файл");
    assert!(
        saved.contains("width +"),
        "выражение не должно чиниться молча"
    );
    let value: Value = serde_json::from_str(&saved).expect("JSON");
    assert_eq!(value["features"][1]["id"].as_u64(), Some(2));
    let validated = run(&["validate", as_arg(&mixed_path)]);
    assert_exit(&validated, 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn repair_migrates_v1_to_v2() {
    let dir = temp_dir("v1");
    let v1_text = r#"{
  "schema_version": 1,
  "name": "old_part",
  "units": "mm",
  "features": [
    {"type": "box", "mode": "add", "size": [10, 10, 10], "at": [0, 0, 0]},
    {"type": "box", "mode": "cut", "size": [4, 4, 4], "at": [0, 0, 0], "enabled": false}
  ]
}"#;
    let (path, original) = write_part(&dir, "v1.json", v1_text);

    let diag = run_repair(&path, &["--json"]);
    assert_exit(&diag, 5);
    let report = stdout_json(&diag);
    let problems = report["problems"].as_array().expect("problems");
    assert!(
        problems
            .iter()
            .any(|problem| problem["code"] == "schema_v1"),
        "должна быть проблема schema_v1: {report}"
    );
    assert_eq!(report["fixed"].as_array().map(Vec::len), Some(0));
    assert_eq!(fs::read_to_string(&path).expect("файл на месте"), original);

    let write = run_repair(&path, &["--write", "--json"]);
    assert_exit(&write, 0);
    let report = stdout_json(&write);
    assert_eq!(report["ok"], Value::Bool(true), "отчёт: {report}");
    assert_eq!(
        report["problems"].as_array().map(Vec::len),
        Some(0),
        "после миграции проблем нет: {report}"
    );
    assert!(bak(&path).is_file(), "бэкап v1-файла создан");
    assert_eq!(
        fs::read_to_string(bak(&path)).expect("прочитать бэкап"),
        original
    );

    let migrated = fs::read_to_string(&path).expect("прочитать v2");
    let value: Value = serde_json::from_str(&migrated).expect("JSON");
    assert_eq!(value["schema_version"].as_u64(), Some(2));
    let features = value["features"].as_array().expect("features");
    let ids: Vec<u64> = features
        .iter()
        .map(|feature| feature["id"].as_u64().expect("id"))
        .collect();
    assert_eq!(ids, vec![1, 2]);
    assert_eq!(value["next_feature_id"].as_u64(), Some(3));
    for feature in features {
        assert_ne!(feature["enabled"], Value::Bool(false));
    }

    // Мигрированный файл читается и собирается.
    let validated = run(&["validate", as_arg(&path), "--json"]);
    assert_exit(&validated, 0);
    let info = run(&["info", as_arg(&path), "--json"]);
    assert_exit(&info, 0);
    assert!(
        stdout_json(&info)["volume"]
            .as_f64()
            .is_some_and(|volume| volume > 0.0)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn repair_clean_file_is_ok_and_makes_no_backup() {
    let dir = temp_dir("clean");
    let clean = r#"{
  "schema_version": 2,
  "name": "clean_box",
  "units": "mm",
  "features": [{"id": 1, "type": "box", "mode": "add", "size": [10, 10, 10], "at": [0, 0, 0]}],
  "next_feature_id": 2
}"#;
    let (path, original) = write_part(&dir, "clean.json", clean);

    let diag = run_repair(&path, &["--json"]);
    assert_exit(&diag, 0);
    let report = stdout_json(&diag);
    assert_eq!(report["ok"], Value::Bool(true));
    assert_eq!(report["problems"].as_array().map(Vec::len), Some(0));
    assert_eq!(report["fixed"].as_array().map(Vec::len), Some(0));
    assert!(!bak(&path).exists());

    let write = run_repair(&path, &["--write", "--json"]);
    assert_exit(&write, 0);
    assert_eq!(
        fs::read_to_string(&path).expect("файл на месте"),
        original,
        "чистый файл не перезаписывается"
    );
    assert!(!bak(&path).exists(), "для чистого файла бэкап не нужен");

    let text = run_repair(&path, &[]);
    assert_exit(&text, 0);
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("Проблем нет"), "текст: {stdout}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn repair_json_schema_and_strict_warnings() {
    let dir = temp_dir("schema");
    let text = r#"{
  "schema_version": 2,
  "name": "  ",
  "units": "mm",
  "extra_field": true,
  "features": [{"id": 1, "type": "box", "mode": "add", "size": [10, 10, 10], "at": [0, 0, 0]}],
  "next_feature_id": 2
}"#;
    let (path, original) = write_part(&dir, "warnings.json", text);

    let output = run_repair(&path, &["--json"]);
    assert_exit(&output, 0);
    let report = stdout_json(&output);
    let object = report.as_object().expect("отчёт — объект");
    assert_eq!(object.len(), 3, "поля отчёта: {report}");
    assert!(object.contains_key("ok"));
    assert!(object.contains_key("problems"));
    assert!(object.contains_key("fixed"));
    assert_eq!(report["ok"], Value::Bool(true));
    assert_eq!(report["fixed"].as_array().map(Vec::len), Some(0));

    let problems = report["problems"].as_array().expect("problems");
    assert_eq!(problems.len(), 2, "два предупреждения: {report}");
    let mut codes = Vec::new();
    for problem in problems {
        let item = problem.as_object().expect("проблема — объект");
        assert_eq!(item.len(), 4, "поля проблемы: {problem}");
        for field in ["code", "severity", "message", "path"] {
            assert!(
                item.get(field)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty()),
                "нет поля {field}: {problem}"
            );
        }
        assert_eq!(problem["severity"], "warning");
        codes.push(problem["code"].as_str().expect("code").to_string());
    }
    assert!(codes.iter().any(|code| code == "empty_name"), "{codes:?}");
    assert!(
        codes.iter().any(|code| code == "unknown_field"),
        "{codes:?}"
    );

    // --strict превращает предупреждения в ошибки и даёт код 5.
    let strict = run_repair(&path, &["--strict", "--json"]);
    assert_exit(&strict, 5);
    let report = stdout_json(&strict);
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        report["problems"]
            .as_array()
            .expect("problems")
            .iter()
            .all(|problem| problem["severity"] == "error"),
        "все предупреждения стали ошибками: {report}"
    );

    // Без --strict --write ничего не меняет и не создаёт бэкап.
    let write = run_repair(&path, &["--write", "--json"]);
    assert_exit(&write, 0);
    assert!(!bak(&path).exists());
    assert_eq!(fs::read_to_string(&path).expect("файл на месте"), original);

    let write_strict = run_repair(&path, &["--write", "--strict", "--json"]);
    assert_exit(&write_strict, 5);
    assert!(!bak(&path).exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn repair_reports_missing_step_path_without_fixing() {
    let dir = temp_dir("step");
    let missing_text = r#"{
  "schema_version": 2,
  "name": "step_missing",
  "units": "mm",
  "features": [{"id": 1, "type": "step", "mode": "add", "path": "missing.stp"}],
  "next_feature_id": 2
}"#;
    let (path, original) = write_part(&dir, "missing.json", missing_text);

    let diag = run_repair(&path, &["--json"]);
    assert_exit(&diag, 5);
    let report = stdout_json(&diag);
    let problems = report["problems"].as_array().expect("problems");
    assert_eq!(problems.len(), 1, "одна проблема: {report}");
    assert_eq!(problems[0]["code"], "step_path");
    assert_eq!(problems[0]["path"], "/features[0].path");
    assert!(
        problems[0]["message"]
            .as_str()
            .is_some_and(|message| message.contains("missing.stp")),
        "сообщение должно называть путь: {report}"
    );

    let write = run_repair(&path, &["--write", "--json"]);
    assert_exit(&write, 5);
    let report = stdout_json(&write);
    assert_eq!(report["ok"], Value::Bool(false));
    assert_eq!(report["fixed"].as_array().map(Vec::len), Some(0));
    assert!(!bak(&path).exists(), "STEP-путь не чинится и не пишется");
    assert_eq!(fs::read_to_string(&path).expect("файл на месте"), original);

    // Файл рядом с part.json существует — проблема исчезает.
    fs::write(
        dir.join("present.stp"),
        "ISO-10303-21;\nEND-ISO-10303-21;\n",
    )
    .expect("создать STEP рядом");
    let present_text = r#"{
  "schema_version": 2,
  "name": "step_present",
  "units": "mm",
  "features": [{"id": 1, "type": "step", "mode": "add", "path": "present.stp"}],
  "next_feature_id": 2
}"#;
    let (present_path, _) = write_part(&dir, "present.json", present_text);
    let ok = run_repair(&present_path, &["--json"]);
    assert_exit(&ok, 0);
    let report = stdout_json(&ok);
    assert_eq!(report["problems"].as_array().map(Vec::len), Some(0));

    let _ = fs::remove_dir_all(&dir);
}

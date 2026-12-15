//! Интеграционные тесты CLI `qc doctor`: JSON-схема, текстовый вывод,
//! коды возврата и безопасные `--fix`-починки в изолированном окружении.

use std::fs;
use std::os::unix::fs::PermissionsExt;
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
    let dir = std::env::temp_dir().join(format!("qc-doctor-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

/// Запускает `qc doctor` в каталоге `cwd` с изолированным конфигом.
fn run_doctor(cwd: &Path, args: &[&str], config_dir: &Path) -> Output {
    Command::new(BIN)
        .arg("doctor")
        .args(args)
        .current_dir(cwd)
        .env("QC_CONFIG_DIR", config_dir)
        .env_remove("QUBITE_CAD_CONFIG_DIR")
        .env_remove("QC_SLICER_CONFIG")
        .output()
        .expect("запустить бинарь qc doctor")
}

/// Проверяет, что код возврата — 0 или 5 (зависит от окружения).
fn assert_doctor_exit(output: &Output) -> i32 {
    let code = output.status.code().expect("код возврата есть");
    assert!(
        code == 0 || code == 5,
        "ожидался код 0 или 5, получено {code}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    code
}

/// Разбирает stdout как JSON-массив проверок.
fn stdout_checks(output: &Output) -> Vec<Value> {
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout не JSON: {err}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    value
        .as_array()
        .expect("вывод doctor --json должен быть массивом")
        .clone()
}

#[test]
fn doctor_json_is_valid_array_with_stable_fields() {
    let cwd = temp_dir("json-cwd");
    let config_dir = cwd.join("config-not-created");

    let output = run_doctor(&cwd, &["--json"], &config_dir);
    assert_doctor_exit(&output);
    let checks = stdout_checks(&output);
    assert!(!checks.is_empty(), "список проверок не должен быть пустым");

    let mut ids = Vec::new();
    for check in &checks {
        let object = check.as_object().expect("проверка — объект");
        for field in ["id", "status", "title", "detail", "hint"] {
            assert!(
                object.contains_key(field),
                "в проверке нет поля {field}: {check}"
            );
        }
        let id = check["id"].as_str().expect("id — строка");
        assert!(!id.is_empty());
        ids.push(id.to_string());
        let status = check["status"].as_str().expect("status — строка");
        assert!(
            matches!(status, "ok" | "warn" | "fail"),
            "неизвестный статус {status} в проверке {id}"
        );
        assert!(!check["title"].as_str().expect("title — строка").is_empty());
        assert!(
            !check["detail"]
                .as_str()
                .expect("detail — строка")
                .is_empty()
        );
        assert!(
            check["hint"].is_null() || check["hint"].is_string(),
            "hint должен быть строкой или null: {check}"
        );
    }
    for expected in [
        "version",
        "cwd-read",
        "cwd-write",
        "examples",
        "templates",
        "config-dir",
        "config",
        "slicer",
        "glibc",
        "disk",
    ] {
        assert!(
            ids.iter().any(|id| id == expected),
            "нет проверки {expected}; есть: {ids:?}"
        );
    }

    let _ = fs::remove_dir_all(&cwd);
}

#[test]
fn doctor_text_prints_table_and_summary() {
    let cwd = temp_dir("text-cwd");
    let config_dir = cwd.join("config-not-created");

    let output = run_doctor(&cwd, &[], &config_dir);
    assert_doctor_exit(&output);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("[OK]") || text.contains("[WARN]") || text.contains("[FAIL]"),
        "в тексте нет таблицы статусов: {text}"
    );
    assert!(text.contains("Версия qc"), "нет проверки версии: {text}");
    assert!(text.contains("Итог:"), "нет итоговой строки: {text}");
    assert!(text.contains("проверок"), "нет числа проверок: {text}");

    let _ = fs::remove_dir_all(&cwd);
}

#[test]
fn doctor_config_check_reports_valid_and_broken_files() {
    let cwd = temp_dir("config-cwd");
    let config_dir = temp_dir("config-dir");
    let config_path = config_dir.join("slicer.json");

    fs::write(&config_path, "{\"orca_path\": \"/opt/orca-slicer\"}").expect("записать конфиг");
    let output = run_doctor(&cwd, &["--json"], &config_dir);
    assert_doctor_exit(&output);
    let checks = stdout_checks(&output);
    let config = checks
        .iter()
        .find(|check| check["id"] == "config")
        .expect("проверка config");
    assert_eq!(config["status"], "ok", "валидный конфиг: {config}");

    fs::write(&config_path, "{ not json").expect("записать битый конфиг");
    let output = run_doctor(&cwd, &["--json"], &config_dir);
    assert_doctor_exit(&output);
    let checks = stdout_checks(&output);
    let config = checks
        .iter()
        .find(|check| check["id"] == "config")
        .expect("проверка config");
    assert_eq!(config["status"], "warn", "битый конфиг: {config}");
    assert!(
        config["hint"].as_str().is_some_and(|hint| !hint.is_empty()),
        "у битого конфига должна быть подсказка: {config}"
    );

    let _ = fs::remove_dir_all(&cwd);
    let _ = fs::remove_dir_all(&config_dir);
}

#[test]
fn doctor_fix_creates_config_dir_700_and_removes_stale_lock() {
    let cwd = temp_dir("fix-cwd");
    let config_dir = cwd.join("qubite-config");
    assert!(!config_dir.exists());

    // Заведомо несуществующий PID: в /proc такого процесса нет.
    let dead_pid = 2_147_483_647u32;
    assert!(
        !Path::new(&format!("/proc/{dead_pid}")).exists(),
        "PID {dead_pid} неожиданно существует"
    );
    let lock = cwd.join("part.json.lock");
    fs::write(&lock, format!("{dead_pid}\n")).expect("записать lock");

    let output = run_doctor(&cwd, &["--fix", "--json"], &config_dir);
    assert_doctor_exit(&output);
    let _ = stdout_checks(&output);

    assert!(config_dir.is_dir(), "каталог конфига не создан");
    let mode = fs::metadata(&config_dir)
        .expect("метаданные каталога конфига")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700, "права каталога конфига: {mode:o}");
    assert!(!lock.exists(), "осиротевший lock должен быть удалён");

    let _ = fs::remove_dir_all(&cwd);
}

#[test]
fn doctor_fix_keeps_live_lock_and_old_empty_lock() {
    let cwd = temp_dir("live-cwd");
    let config_dir = cwd.join("qubite-config");

    // PID жив (это сам тестовый процесс) — lock трогать нельзя.
    let lock = cwd.join("part.json.lock");
    fs::write(&lock, format!("{}\n", std::process::id())).expect("записать lock");
    let output = run_doctor(&cwd, &["--fix", "--json"], &config_dir);
    assert_doctor_exit(&output);
    assert!(lock.exists(), "lock живого процесса не должен удаляться");
    assert_eq!(
        fs::read_to_string(&lock).expect("прочитать lock").trim(),
        std::process::id().to_string()
    );

    // Пустой свежий lock (младше 60 с) — тоже не трогаем.
    fs::write(&lock, "").expect("записать пустой lock");
    let output = run_doctor(&cwd, &["--fix", "--json"], &config_dir);
    assert_doctor_exit(&output);
    assert!(lock.exists(), "свежий пустой lock не должен удаляться");

    let _ = fs::remove_dir_all(&cwd);
}

#[test]
fn doctor_returns_exit_5_when_cwd_not_writable() {
    let cwd = temp_dir("readonly-cwd");
    let config_dir = temp_dir("readonly-config");
    fs::set_permissions(&cwd, fs::Permissions::from_mode(0o555)).expect("сделать каталог readonly");

    let output = run_doctor(&cwd, &["--json"], &config_dir);
    let code = assert_doctor_exit(&output);
    assert_eq!(code, 5, "при fail проверки cwd-write нужен код 5");
    let checks = stdout_checks(&output);
    let write = checks
        .iter()
        .find(|check| check["id"] == "cwd-write")
        .expect("проверка cwd-write");
    assert_eq!(write["status"], "fail", "cwd-write: {write}");

    fs::set_permissions(&cwd, fs::Permissions::from_mode(0o755)).expect("вернуть права");
    let _ = fs::remove_dir_all(&cwd);
    let _ = fs::remove_dir_all(&config_dir);
}

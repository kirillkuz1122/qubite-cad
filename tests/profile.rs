//! Тесты мастера профилей печати: поиск/классификация профилей OrcaSlicer,
//! `qc profile list/set`, запись `slicer.json` и подхват профилей нарезкой.
//! Реальная OrcaSlicer не нужна — используется фейковый каталог профилей.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::slicer::{self, ProfileKind};

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-profile-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

fn project_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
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

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("каталог файла");
    }
    fs::write(path, text).expect("записать файл");
}

/// Фейковый каталог `resources/profiles` в структуре OrcaSlicer:
/// `<vendor>/<vendor>.json` (индекс), `machine/`, `process/`, `filament/`.
fn write_fake_profiles(root: &Path) {
    let vendor = root.join("FakeVendor");
    write_file(
        &vendor.join("FakeVendor.json"),
        r#"{"type":"vendor","name":"FakeVendor","version":"1.0"}"#,
    );
    write_file(&vendor.join("broken.json"), "{ это не json");
    write_file(
        &vendor.join("machine/fake_printer.json"),
        r#"{
            "type": "machine",
            "name": "Fake Printer 0.4",
            "nozzle_diameter": "0.4",
            "printable_area": ["0x0", "220x0", "220x220", "0x220"],
            "max_print_height": "250"
        }"#,
    );
    write_file(
        &vendor.join("machine/dual.json"),
        r#"{
            "type": "machine",
            "name": "Fake Dual 0.4",
            "nozzle_diameter": ["0.4", "0.6"],
            "bed_shape": ["0x0", "300x0", "300x300", "0x300"],
            "max_print_height": 320
        }"#,
    );
    write_file(
        &vendor.join("machine/nobed.json"),
        r#"{"type": "machine", "name": "No Bed Printer", "nozzle_diameter": "0.4"}"#,
    );
    write_file(
        &vendor.join("process/fast.json"),
        r#"{"type": "process", "name": "0.20mm Standard", "inherits": "0.20mm"}"#,
    );
    write_file(
        &vendor.join("process/slow.json"),
        r#"{"type": "process", "name": "0.28mm Standard"}"#,
    );
    write_file(
        &vendor.join("process/fallback.json"),
        r#"{"name": "Fallback Process"}"#,
    );
    write_file(
        &vendor.join("filament/pla.json"),
        r#"{"type": "filament", "name": "PLA Basic"}"#,
    );
    write_file(
        &vendor.join("filament/filament_petg.json"),
        r#"{"name": "PETG Basic"}"#,
    );
}

fn count_kind(entries: &[slicer::ProfileEntry], kind: ProfileKind) -> usize {
    entries.iter().filter(|entry| entry.kind == kind).count()
}

fn run_qc(args: &[&str], config: Option<&Path>, home: &Path) -> Output {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .env("HOME", home)
        .env_remove("QC_PROFILES_DIR")
        .env_remove("QC_ORCA_SLICER")
        .env_remove("QUBITE_SLICER_PATH")
        .env_remove("ORCASLICER_PATH")
        .env_remove("QUBITE_CAD_CONFIG_DIR")
        .env_remove("QC_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME");
    match config {
        Some(path) => {
            command.env("QC_SLICER_CONFIG", path);
        }
        None => {
            command.env_remove("QC_SLICER_CONFIG");
        }
    }
    command.output().expect("запустить qc")
}

#[test]
fn list_profiles_classifies_fake_orca_profiles() {
    let dir = temp_dir("list-lib");
    let profiles_dir = dir.join("profiles");
    write_fake_profiles(&profiles_dir);

    let entries = slicer::list_profiles(&profiles_dir).expect("список профилей");
    assert_eq!(entries.len(), 8, "{entries:#?}");
    assert_eq!(count_kind(&entries, ProfileKind::Printer), 3);
    assert_eq!(count_kind(&entries, ProfileKind::Process), 3);
    assert_eq!(count_kind(&entries, ProfileKind::Filament), 2);

    let printer = entries
        .iter()
        .find(|entry| entry.name == "Fake Printer 0.4")
        .expect("принтер Fake Printer 0.4");
    assert_eq!(printer.kind, ProfileKind::Printer);
    assert_eq!(printer.vendor.as_deref(), Some("FakeVendor"));
    assert_eq!(printer.nozzle, Some(0.4));
    assert_eq!(printer.bed.as_deref(), Some("220x220x250"));
    assert!(printer.path.ends_with("machine/fake_printer.json"));
    assert!(printer.bed.is_some());

    let dual = entries
        .iter()
        .find(|entry| entry.name == "Fake Dual 0.4")
        .expect("принтер Fake Dual 0.4");
    assert_eq!(dual.nozzle, Some(0.4));
    assert_eq!(dual.bed.as_deref(), Some("300x300x320"));

    let nobed = entries
        .iter()
        .find(|entry| entry.name == "No Bed Printer")
        .expect("принтер без стола");
    assert_eq!(nobed.bed, None);

    let fast = entries
        .iter()
        .find(|entry| entry.name == "0.20mm Standard")
        .expect("процесс 0.20mm Standard");
    assert_eq!(fast.kind, ProfileKind::Process);
    assert_eq!(fast.inherits.as_deref(), Some("0.20mm"));

    let fallback = entries
        .iter()
        .find(|entry| entry.name == "Fallback Process")
        .expect("процесс без поля type");
    assert_eq!(fallback.kind, ProfileKind::Process);

    let petg = entries
        .iter()
        .find(|entry| entry.name == "PETG Basic")
        .expect("филамент без поля type");
    assert_eq!(petg.kind, ProfileKind::Filament);

    assert!(
        entries.iter().all(|entry| entry.name != "FakeVendor"),
        "vendor-индекс не должен попадать в список"
    );

    // Точное совпадение, регистр, имя файла, путь и неоднозначность.
    let by_name = slicer::resolve_profile_entry(&entries, ProfileKind::Printer, "fake printer 0.4")
        .expect("точное имя без учёта регистра");
    assert_eq!(by_name.path, printer.path);
    let by_stem = slicer::resolve_profile_entry(&entries, ProfileKind::Process, "fast")
        .expect("имя файла без расширения");
    assert_eq!(by_stem.name, "0.20mm Standard");
    let by_path =
        slicer::resolve_profile_entry(&entries, ProfileKind::Printer, as_arg(&printer.path))
            .expect("путь к профилю");
    assert_eq!(by_path.name, "Fake Printer 0.4");
    let ambiguous = slicer::resolve_profile_entry(&entries, ProfileKind::Process, "Standard")
        .expect_err("подстрока Standard неоднозначна");
    let message = ambiguous.to_string();
    assert!(message.contains("неоднозначн"), "{message}");
    assert!(message.contains("0.20mm Standard"), "{message}");
    assert!(message.contains("0.28mm Standard"), "{message}");
    let unknown = slicer::resolve_profile_entry(&entries, ProfileKind::Filament, "ABS")
        .expect_err("неизвестный филамент");
    assert!(unknown.to_string().contains("не найден"), "{unknown}");
    let mismatch =
        slicer::resolve_profile_entry(&entries, ProfileKind::Printer, as_arg(&petg.path))
            .expect_err("филамент не принтер");
    assert!(
        mismatch.to_string().contains("filament") && mismatch.to_string().contains("printer"),
        "{mismatch}"
    );

    let missing = slicer::list_profiles(&dir.join("nope")).expect_err("нет каталога");
    assert!(missing.to_string().contains("каталог профилей не найден"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn profile_list_cli_text_and_json() {
    let dir = temp_dir("list-cli");
    let profiles_dir = dir.join("profiles");
    let home = dir.join("home");
    fs::create_dir_all(&home).expect("home");
    write_fake_profiles(&profiles_dir);

    let output = run_qc(
        &["profile", "list", "--profiles-dir", as_arg(&profiles_dir)],
        None,
        &home,
    );
    assert_exit(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Принтеры (3)"), "{stdout}");
    assert!(stdout.contains("Процессы (3)"), "{stdout}");
    assert!(stdout.contains("Филаменты (2)"), "{stdout}");
    assert!(stdout.contains("Fake Printer 0.4"), "{stdout}");
    assert!(stdout.contains("0.20mm Standard"), "{stdout}");
    assert!(stdout.contains("PLA Basic"), "{stdout}");
    assert!(stdout.contains("стол 220x220x250"), "{stdout}");

    let output = run_qc(
        &[
            "profile",
            "list",
            "--profiles-dir",
            as_arg(&profiles_dir),
            "--json",
        ],
        None,
        &home,
    );
    assert_exit(&output, 0);
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout profile list — JSON");
    assert_eq!(value["command"], "profile");
    assert_eq!(value["action"], "list");
    assert_eq!(
        value["profiles_dir"].as_str().map(PathBuf::from),
        Some(profiles_dir.clone())
    );
    assert_eq!(value["counts"]["printer"], 3);
    assert_eq!(value["counts"]["process"], 3);
    assert_eq!(value["counts"]["filament"], 2);
    let profiles = value["profiles"].as_array().expect("profiles — массив");
    assert_eq!(profiles.len(), 8);
    let printer = profiles
        .iter()
        .find(|entry| entry["name"] == "Fake Printer 0.4")
        .expect("принтер в JSON");
    assert_eq!(printer["kind"], "printer");
    assert_eq!(printer["vendor"], "FakeVendor");
    assert_eq!(printer["nozzle"], 0.4);
    assert_eq!(printer["bed"], "220x220x250");
    assert!(
        printer["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("machine/fake_printer.json"))
    );

    let missing = dir.join("no-such-profiles");
    let output = run_qc(
        &["profile", "list", "--profiles-dir", as_arg(&missing)],
        None,
        &home,
    );
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("каталог профилей не найден"), "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn profile_set_writes_slicer_config_and_preserves_other_fields() {
    let dir = temp_dir("set-cli");
    let profiles_dir = dir.join("profiles");
    let home = dir.join("home");
    fs::create_dir_all(&home).expect("home");
    write_fake_profiles(&profiles_dir);
    let config = dir.join("config").join("slicer.json");
    write_file(
        &config,
        r#"{"schema_version":1,"orca_path":"/opt/fake/orca","timeout_sec":42}"#,
    );

    let output = run_qc(
        &[
            "profile",
            "set",
            "--profiles-dir",
            as_arg(&profiles_dir),
            "--printer",
            "Fake Printer 0.4",
            "--process",
            "fast",
            "--filament",
            "PLA Basic",
        ],
        Some(&config),
        &home,
    );
    assert_exit(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Записано в"), "{stdout}");
    assert!(stdout.contains("Fake Printer 0.4"), "{stdout}");
    assert!(stdout.contains("стол: 220x220x250"), "{stdout}");

    let text = fs::read_to_string(&config).expect("slicer.json записан");
    let value: serde_json::Value = serde_json::from_str(&text).expect("slicer.json — JSON");
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["orca_path"], "/opt/fake/orca");
    assert_eq!(value["timeout_sec"], 42);
    assert_eq!(
        value["printer_profile"].as_str().map(PathBuf::from),
        Some(fs::canonicalize(profiles_dir.join("FakeVendor/machine/fake_printer.json")).unwrap())
    );
    assert_eq!(
        value["process_profile"].as_str().map(PathBuf::from),
        Some(fs::canonicalize(profiles_dir.join("FakeVendor/process/fast.json")).unwrap())
    );
    assert_eq!(
        value["filament_profile"].as_str().map(PathBuf::from),
        Some(fs::canonicalize(profiles_dir.join("FakeVendor/filament/pla.json")).unwrap())
    );
    assert_eq!(value["bed"], "220x220x250");
    assert!(
        value["printer_profile"]
            .as_str()
            .is_some_and(|path| Path::new(path).is_absolute()),
        "путь профиля должен быть абсолютным"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn profile_set_json_schema_and_bed_warning() {
    let dir = temp_dir("set-json");
    let profiles_dir = dir.join("profiles");
    let home = dir.join("home");
    fs::create_dir_all(&home).expect("home");
    write_fake_profiles(&profiles_dir);
    let config = dir.join("slicer.json");

    let output = run_qc(
        &[
            "profile",
            "set",
            "--profiles-dir",
            as_arg(&profiles_dir),
            "--printer",
            "Fake Dual 0.4",
            "--json",
        ],
        Some(&config),
        &home,
    );
    assert_exit(&output, 0);
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout profile set — JSON");
    assert_eq!(value["command"], "profile");
    assert_eq!(value["action"], "set");
    assert_eq!(value["written"], true);
    assert_eq!(
        value["config"].as_str().map(PathBuf::from),
        Some(config.clone())
    );
    assert_eq!(value["bed"], "300x300x320");
    assert_eq!(value["profiles"]["printer"]["name"], "Fake Dual 0.4");
    assert_eq!(
        value["profiles"]["printer"]["path"]
            .as_str()
            .map(PathBuf::from),
        Some(fs::canonicalize(profiles_dir.join("FakeVendor/machine/dual.json")).unwrap())
    );
    assert!(value["profiles"]["process"].is_null());
    assert!(value["profiles"]["filament"].is_null());
    assert_eq!(value["warnings"].as_array().map(Vec::len), Some(0));

    let output = run_qc(
        &[
            "profile",
            "set",
            "--profiles-dir",
            as_arg(&profiles_dir),
            "--printer",
            "No Bed Printer",
            "--json",
        ],
        Some(&config),
        &home,
    );
    assert_exit(&output, 0);
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout profile set без стола — JSON");
    assert!(value["bed"].is_null());
    let warnings = value["warnings"].as_array().expect("warnings — массив");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.as_str().is_some_and(|text| text.contains("стол"))),
        "нет предупреждения о столе: {warnings:?}"
    );

    let text = fs::read_to_string(&config).expect("slicer.json записан");
    let saved: serde_json::Value = serde_json::from_str(&text).expect("slicer.json — JSON");
    assert!(
        saved.get("bed").is_none(),
        "старый стол должен быть убран: {saved}"
    );
    assert_eq!(
        saved["printer_profile"].as_str().map(PathBuf::from),
        Some(fs::canonicalize(profiles_dir.join("FakeVendor/machine/nobed.json")).unwrap())
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn profile_set_ambiguous_unknown_and_missing_input_errors() {
    let dir = temp_dir("set-errors");
    let profiles_dir = dir.join("profiles");
    let home = dir.join("home");
    fs::create_dir_all(&home).expect("home");
    write_fake_profiles(&profiles_dir);
    let config = dir.join("slicer.json");

    let output = run_qc(
        &[
            "profile",
            "set",
            "--profiles-dir",
            as_arg(&profiles_dir),
            "--process",
            "Standard",
        ],
        Some(&config),
        &home,
    );
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("неоднозначн"), "{stderr}");
    assert!(stderr.contains("0.20mm Standard"), "{stderr}");
    assert!(stderr.contains("0.28mm Standard"), "{stderr}");
    assert!(!config.exists(), "при ошибке slicer.json не создаётся");

    let output = run_qc(
        &[
            "profile",
            "set",
            "--profiles-dir",
            as_arg(&profiles_dir),
            "--printer",
            "Нет такого принтера",
        ],
        Some(&config),
        &home,
    );
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("не найден"), "{stderr}");
    assert!(stderr.contains("Fake Printer 0.4"), "{stderr}");
    assert!(!config.exists());

    let output = run_qc(
        &["profile", "set", "--profiles-dir", as_arg(&profiles_dir)],
        Some(&config),
        &home,
    );
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("не выбран ни один профиль"), "{stderr}");
    assert!(!config.exists());

    let output = run_qc(
        &[
            "profile",
            "set",
            "--profiles-dir",
            as_arg(&dir.join("missing")),
            "--printer",
            "Fake Printer 0.4",
        ],
        Some(&config),
        &home,
    );
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("каталог профилей не найден"), "{stderr}");
    assert!(!config.exists());

    let _ = fs::remove_dir_all(&dir);
}

/// Простой фейковый OrcaSlicer: пишет argv в лог и минимальный G-code.
const FAKE_ORCA: &str = r#"#!/bin/sh
help=0
for arg in "$@"; do
  case "$arg" in
    --help|-h|--version) help=1 ;;
  esac
done
if [ "$help" = "1" ]; then
  printf '%s\n' "OrcaSlicer 2.5.3"
  printf '%s\n' "Usage: orca-slicer --slice --outputdir DIR"
  exit 0
fi
prev=""
outdir=""
for arg in "$@"; do
  if [ "$prev" = "--outputdir" ]; then
    outdir="$arg"
  fi
  prev=""
  if [ "$arg" = "--outputdir" ]; then
    prev="--outputdir"
  fi
done
if [ -n "$QC_FAKE_ARGS_LOG" ]; then
  printf '%s\n' "$@" > "$QC_FAKE_ARGS_LOG"
fi
if [ ! -f "$1" ]; then
  printf '%s\n' "fake-orca: model file not found: $1" >&2
  exit 3
fi
if [ -z "$outdir" ]; then
  printf '%s\n' "fake-orca: --outputdir is missing" >&2
  exit 2
fi
printf ';Z:0.2\nG1 X10 Y0 E1.0\n' > "$outdir/plate_1.gcode"
exit 0
"#;

fn write_fake_orca(dir: &Path) -> PathBuf {
    let script = dir.join("fake-orca");
    fs::write(&script, FAKE_ORCA).expect("записать фейковый Orca");
    let mut permissions = fs::metadata(&script).expect("метаданные").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script, permissions).expect("chmod +x");
    script
}

#[test]
fn slice_uses_profiles_from_slicer_config_after_profile_set() {
    let dir = temp_dir("set-then-slice");
    let profiles_dir = dir.join("profiles");
    let home = dir.join("home");
    fs::create_dir_all(&home).expect("home");
    write_fake_profiles(&profiles_dir);
    let config = dir.join("slicer.json");
    let script = write_fake_orca(&dir);
    let empty_path = dir.join("empty-path");
    fs::create_dir_all(&empty_path).expect("пустой PATH");

    let output = run_qc(
        &[
            "profile",
            "set",
            "--profiles-dir",
            as_arg(&profiles_dir),
            "--printer",
            "Fake Printer 0.4",
            "--process",
            "0.20mm Standard",
            "--filament",
            "PLA Basic",
        ],
        Some(&config),
        &home,
    );
    assert_exit(&output, 0);

    let args_log = dir.join("args.log");
    let out = dir.join("cube.gcode");
    let part = project_path("examples/parts/cube.json");
    let output = Command::new(BIN)
        .args([
            "slice",
            as_arg(&part),
            "--out",
            as_arg(&out),
            "--timeout",
            "30",
        ])
        .env("QC_ORCA_SLICER", &script)
        .env("QC_SLICER_CONFIG", &config)
        .env("QC_FAKE_ARGS_LOG", &args_log)
        .env("HOME", &home)
        .env("PATH", &empty_path)
        .env_remove("QC_PROFILES_DIR")
        .env_remove("QUBITE_CAD_CONFIG_DIR")
        .env_remove("QC_CONFIG_DIR")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("QUBITE_SLICER_PATH")
        .env_remove("ORCASLICER_PATH")
        .output()
        .expect("запустить qc slice");
    assert_exit(&output, 0);
    assert!(out.is_file(), "G-code не создан");
    let log = fs::read_to_string(&args_log).expect("лог аргументов Orca");
    let args: Vec<&str> = log.lines().collect();
    let expected_settings = format!(
        "{};{}",
        fs::canonicalize(profiles_dir.join("FakeVendor/machine/fake_printer.json"))
            .unwrap()
            .display(),
        fs::canonicalize(profiles_dir.join("FakeVendor/process/fast.json"))
            .unwrap()
            .display()
    );
    let expected_filament = fs::canonicalize(profiles_dir.join("FakeVendor/filament/pla.json"))
        .unwrap()
        .display()
        .to_string();
    let after = |flag: &str| {
        let index = args.iter().position(|arg| *arg == flag)?;
        args.get(index + 1).copied()
    };
    assert_eq!(
        after("--load-settings"),
        Some(expected_settings.as_str()),
        "{args:?}"
    );
    assert_eq!(
        after("--load-filaments"),
        Some(expected_filament.as_str()),
        "{args:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

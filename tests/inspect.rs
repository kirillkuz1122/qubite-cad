//! Интеграционные тесты CLI `qc`: `measure`, `materials`, `report`, `diff`.
//!
//! Запускают собранный бинарь `qubite-cad` и проверяют числа, JSON, Markdown
//! и коды возврата.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

/// Путь к собранному бинарю `qubite-cad` (имя пакета).
const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

/// Куб 20×20×20 с центром на высоте 10 мм (z = 0..20).
const CUBE_AT_10: &str = r#"{
  "schema_version": 1,
  "name": "cube10",
  "units": "mm",
  "features": [
    {"type": "box", "mode": "add", "name": "body", "size": [20, 20, 20], "at": [0, 0, 10]}
  ]
}"#;

/// Уникальный временный каталог: pid + счётчик + метка теста.
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-inspect-{}-{tag}-{n}", std::process::id()));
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

/// Строковый путь для аргументов команды.
fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
}

/// Записывает файл детали и возвращает его путь.
fn write_part(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("записать part.json");
    path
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

/// Число в пределах допуска.
fn assert_close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "ожидалось {expected} ± {tolerance}, получено {actual}"
    );
}

// ==================== qc measure ====================

#[test]
fn measure_cube_json_has_volume_area_com_and_default_mass() {
    let dir = temp_dir("measure-json");
    let part = write_part(&dir, "cube10.json", CUBE_AT_10);

    let output = run(&["measure", as_arg(&part), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);

    assert_close(value["volume_mm3"].as_f64().unwrap(), 8000.0, 1e-2);
    assert_close(value["volume_cm3"].as_f64().unwrap(), 8.0, 1e-5);
    assert_close(value["area_mm2"].as_f64().unwrap(), 2400.0, 1e-2);
    assert_close(value["area_cm2"].as_f64().unwrap(), 24.0, 1e-4);
    let com = value["center_of_mass_mm"].as_array().expect("com");
    assert_eq!(com.len(), 3);
    assert_close(com[0].as_f64().unwrap(), 0.0, 1e-4);
    assert_close(com[1].as_f64().unwrap(), 0.0, 1e-4);
    assert_close(com[2].as_f64().unwrap(), 10.0, 1e-4);
    // Материал по умолчанию — PLA 1.24 г/см³: 8 см³ × 1.24 = 9.92 г.
    assert_close(value["mass_g"].as_f64().unwrap(), 9.92, 1e-6);
    assert_close(value["density_g_cm3"].as_f64().unwrap(), 1.24, 1e-9);
    assert_eq!(value["material"]["id"], "pla");
    // Габариты: z от 0 до 20 при at [0,0,10].
    let min = value["bbox"]["min"].as_array().unwrap();
    let max = value["bbox"]["max"].as_array().unwrap();
    assert_close(min[2].as_f64().unwrap(), 0.0, 1e-4);
    assert_close(max[2].as_f64().unwrap(), 20.0, 1e-4);
    assert_eq!(value["faces"], 6);
    assert_eq!(value["edges"], 12);
    assert_eq!(value["units"]["volume"], "mm3");
    assert_eq!(value["units"]["area"], "mm2");
    assert_eq!(value["units"]["mass"], "g");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn measure_density_flag_and_legacy_material() {
    let dir = temp_dir("measure-density");
    let part = write_part(&dir, "cube10.json", CUBE_AT_10);

    let output = run(&["measure", as_arg(&part), "--density", "2.0", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_close(value["mass_g"].as_f64().unwrap(), 16.0, 1e-6);
    assert_close(value["density_g_cm3"].as_f64().unwrap(), 2.0, 1e-9);

    // Старый формат material.density_g_cm3 без id работает как раньше.
    let legacy = r#"{
      "schema_version": 1,
      "name": "steel_cube",
      "units": "mm",
      "material": {"density_g_cm3": 7.85},
      "features": [
        {"type": "box", "mode": "add", "size": [20, 20, 20], "at": [0, 0, 10]}
      ]
    }"#;
    let legacy_path = write_part(&dir, "steel.json", legacy);
    let output = run(&["measure", as_arg(&legacy_path), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_close(value["mass_g"].as_f64().unwrap(), 62.8, 1e-6);
    assert_close(value["density_g_cm3"].as_f64().unwrap(), 7.85, 1e-9);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn measure_through_limits_history_and_rejects_out_of_range() {
    let dir = temp_dir("measure-through");
    let body = r#"{
      "schema_version": 1,
      "name": "holed",
      "units": "mm",
      "features": [
        {"type": "box", "mode": "add", "name": "body", "size": [20, 20, 20], "at": [0, 0, 10]},
        {"type": "cylinder", "mode": "cut", "name": "bore", "radius": 5, "height": 30, "at": [0, 0, 0]}
      ]
    }"#;
    let part = write_part(&dir, "holed.json", body);

    let output = run(&["measure", as_arg(&part), "--through", "0", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_close(value["volume_mm3"].as_f64().unwrap(), 8000.0, 1e-2);

    let output = run(&["measure", as_arg(&part), "--through", "1", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    let expected = 8000.0 - std::f64::consts::PI * 25.0 * 20.0;
    assert_close(value["volume_mm3"].as_f64().unwrap(), expected, 0.1);
    assert!(value["volume_mm3"].as_f64().unwrap() < 8000.0);

    let output = run(&["measure", as_arg(&part), "--through", "5"]);
    assert_exit(&output, 2);
    assert!(!output.stderr.is_empty(), "ошибка должна попасть в stderr");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn measure_text_output_has_units() {
    let dir = temp_dir("measure-text");
    let part = write_part(&dir, "cube10.json", CUBE_AT_10);

    let output = run(&["measure", as_arg(&part)]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    for needle in [
        "Объём",
        "мм³",
        "см³",
        "Площадь поверхности",
        "мм²",
        "Центр масс",
        "Масса: 9.920 г",
        "Габариты",
        "PLA",
    ] {
        assert!(text.contains(needle), "нет «{needle}» в выводе:\n{text}");
    }

    let _ = fs::remove_dir_all(&dir);
}

// ==================== qc materials ====================

#[test]
fn materials_lists_eight_entries_with_reference_prices() {
    let output = run(&["materials"]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    for needle in [
        "PLA",
        "PETG",
        "ABS",
        "ASA",
        "TPU",
        "Nylon/PA",
        "PC",
        "Resin",
        "1.24",
        "1200",
        "справочн",
    ] {
        assert!(text.contains(needle), "нет «{needle}» в выводе:\n{text}");
    }

    let output = run(&["materials", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["price_reference"], true);
    assert!(
        value["price_note"]
            .as_str()
            .unwrap_or("")
            .contains("справочн"),
        "нет пометки о справочных ценах: {value}"
    );
    let materials = value["materials"].as_array().expect("materials");
    assert_eq!(materials.len(), 8, "материалов: {materials:?}");
    let find = |id: &str| {
        materials
            .iter()
            .find(|item| item["id"] == id)
            .unwrap_or_else(|| panic!("нет материала {id}: {value}"))
    };
    assert_close(find("pla")["density_g_cm3"].as_f64().unwrap(), 1.24, 1e-9);
    assert_close(
        find("pla")["price_per_kg_rub"].as_f64().unwrap(),
        1200.0,
        1e-9,
    );
    assert_close(find("petg")["density_g_cm3"].as_f64().unwrap(), 1.27, 1e-9);
    assert_close(
        find("petg")["price_per_kg_rub"].as_f64().unwrap(),
        1400.0,
        1e-9,
    );
    assert_close(find("nylon")["density_g_cm3"].as_f64().unwrap(), 1.14, 1e-9);
    assert_close(
        find("resin")["price_per_kg_rub"].as_f64().unwrap(),
        3000.0,
        1e-9,
    );
}

// ==================== qc report ====================

#[test]
fn report_markdown_default_contains_table_and_numbers() {
    let dir = temp_dir("report-md");
    let part = write_part(&dir, "cube10.json", CUBE_AT_10);

    let output = run(&["report", as_arg(&part)]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    for needle in [
        "# Отчёт о детали «cube10»",
        "| Параметр | Значение |",
        "| Материал | PLA (`pla`) |",
        "| Объём | 8.000 см³ (8000.000 мм³) |",
        "| Масса | 9.920 г |",
        "| Стоимость материала (оценка) | 11.90 ₽ |",
        "| Габариты | 20.00 × 20.00 × 20.00 мм |",
        "| Граней | 6 |",
        "| Треугольников",
        "| Оценка времени печати | ≈ 24 мин |",
        "8.5 мм³/с",
        "SHA-256",
    ] {
        assert!(text.contains(needle), "нет «{needle}» в отчёте:\n{text}");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn report_json_parses_and_cost_is_correct() {
    let dir = temp_dir("report-json");
    let part = write_part(&dir, "cube10.json", CUBE_AT_10);

    let output = run(&["report", as_arg(&part), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);

    assert_eq!(value["command"], "report");
    assert_eq!(value["name"], "cube10");
    assert_close(value["volume_cm3"].as_f64().unwrap(), 8.0, 1e-5);
    assert_close(value["mass_g"].as_f64().unwrap(), 9.92, 1e-6);
    assert_close(value["cost_rub"].as_f64().unwrap(), 11.904, 1e-6);
    assert_close(value["time_estimate_min"].as_f64().unwrap(), 23.686, 1e-2);
    assert_eq!(value["triangles"], 12);
    assert_eq!(value["faces"], 6);
    assert_eq!(value["features"], 1);
    assert_eq!(value["material"]["id"], "pla");
    assert_eq!(value["material"]["price_reference"], true);
    let sha = value["sha256"].as_str().expect("sha256");
    assert_eq!(sha.len(), 64, "sha256: {sha}");
    assert!(sha.chars().all(|c| c.is_ascii_hexdigit()), "sha256: {sha}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn report_out_file_material_override_and_density() {
    let dir = temp_dir("report-out");
    let part = write_part(&dir, "cube10.json", CUBE_AT_10);

    // --out FILE.md пишет Markdown в файл.
    let md_path = dir.join("out").join("cube.md");
    let output = run(&["report", as_arg(&part), "--out", as_arg(&md_path)]);
    assert_exit(&output, 0);
    let text = fs::read_to_string(&md_path).expect("прочитать отчёт");
    assert!(text.contains("# Отчёт о детали «cube10»"), "{text}");
    assert!(text.contains("| Масса | 9.920 г |"), "{text}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Отчёт записан"), "stdout: {stdout}");

    // --out - печатает в stdout.
    let output = run(&["report", as_arg(&part), "--out", "-"]);
    assert_exit(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("# Отчёт о детали «cube10»"), "{stdout}");

    // --material petg: плотность 1.27, цена 1400.
    let output = run(&["report", as_arg(&part), "--material", "petg", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["material"]["id"], "petg");
    assert_close(value["density_g_cm3"].as_f64().unwrap(), 1.27, 1e-9);
    assert_close(value["mass_g"].as_f64().unwrap(), 10.16, 1e-6);
    assert_close(value["cost_rub"].as_f64().unwrap(), 14.224, 1e-6);

    // --density 2.0: масса 16 г, стоимость 19.2 ₽ (PLA 1200 ₽/кг).
    let output = run(&["report", as_arg(&part), "--density", "2.0", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_close(value["mass_g"].as_f64().unwrap(), 16.0, 1e-6);
    assert_close(value["cost_rub"].as_f64().unwrap(), 19.2, 1e-6);

    // Неизвестный материал — ошибка модели, код 2.
    let output = run(&["report", as_arg(&part), "--material", "unobtainium"]);
    assert_exit(&output, 2);
    assert!(!output.stderr.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

// ==================== qc diff ====================

#[test]
fn diff_identical_parts_same_true_and_text_says_no_changes() {
    let dir = temp_dir("diff-same");
    let part = write_part(&dir, "cube10.json", CUBE_AT_10);

    let output = run(&["diff", as_arg(&part), as_arg(&part), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["same"], true);
    assert_eq!(value["verdict"], "ok");
    assert_eq!(value["volume"]["delta"], 0.0);
    assert_eq!(value["features"]["changed"].as_array().unwrap().len(), 0);

    let output = run(&["diff", as_arg(&part), as_arg(&part), "--exit-code"]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("без изменений"), "вывод:\n{text}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn diff_reordered_features_with_same_ids_is_same() {
    let dir = temp_dir("diff-reorder");
    let a = r#"{
      "schema_version": 2,
      "name": "two_boxes",
      "units": "mm",
      "features": [
        {"id": 1, "name": "big", "type": "box", "size": [20, 20, 20], "at": [0, 0, 10], "mode": "add"},
        {"id": 2, "name": "small", "type": "box", "size": [10, 10, 10], "at": [0, 0, 10], "mode": "add"}
      ]
    }"#;
    let b = r#"{
      "schema_version": 2,
      "name": "two_boxes",
      "units": "mm",
      "features": [
        {"id": 2, "name": "small", "type": "box", "size": [10, 10, 10], "at": [0, 0, 10], "mode": "add"},
        {"id": 1, "name": "big", "type": "box", "size": [20, 20, 20], "at": [0, 0, 10], "mode": "add"}
      ]
    }"#;
    let path_a = write_part(&dir, "a.json", a);
    let path_b = write_part(&dir, "b.json", b);

    let output = run(&["diff", as_arg(&path_a), as_arg(&path_b), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(
        value["same"], true,
        "перестановка фич с теми же id не должна давать ложных изменений: {value}"
    );
    assert_eq!(value["features"]["added"].as_array().unwrap().len(), 0);
    assert_eq!(value["features"]["removed"].as_array().unwrap().len(), 0);
    assert_eq!(value["features"]["changed"].as_array().unwrap().len(), 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn diff_changed_size_reports_delta_and_warning() {
    let dir = temp_dir("diff-size");
    let a = r#"{
      "schema_version": 1, "name": "cube", "units": "mm",
      "features": [
        {"type": "box", "mode": "add", "name": "body", "size": [20, 20, 20], "at": [0, 0, 10]}
      ]
    }"#;
    let b = r#"{
      "schema_version": 1, "name": "cube", "units": "mm",
      "features": [
        {"type": "box", "mode": "add", "name": "body", "size": [20, 20, 30], "at": [0, 0, 10]}
      ]
    }"#;
    let path_a = write_part(&dir, "a.json", a);
    let path_b = write_part(&dir, "b.json", b);

    let output = run(&["diff", as_arg(&path_a), as_arg(&path_b), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["same"], false);
    assert_eq!(value["geometry_same"], false);
    assert_eq!(value["verdict"], "warning");
    assert_close(value["volume"]["old"].as_f64().unwrap(), 8000.0, 1e-2);
    assert_close(value["volume"]["new"].as_f64().unwrap(), 12000.0, 1e-2);
    assert_close(value["volume"]["delta"].as_f64().unwrap(), 4000.0, 1e-2);
    assert_close(value["volume"]["delta_pct"].as_f64().unwrap(), 50.0, 1e-2);
    assert_close(value["mass"]["new"].as_f64().unwrap(), 14.88, 1e-5);
    let changed = value["features"]["changed"].as_array().expect("changed");
    assert_eq!(changed.len(), 1, "changed: {changed:?}");
    assert_eq!(changed[0]["id"], 1);
    assert_eq!(changed[0]["name"], "body");
    let keys = changed[0]["keys"].as_array().expect("keys");
    assert!(
        keys.iter().any(|key| key == "size"),
        "в изменённых ключах нет size: {keys:?}"
    );

    let output = run(&["diff", as_arg(&path_a), as_arg(&path_b)]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Вердикт: warning"), "{text}");
    assert!(text.contains("+50.00 %"), "{text}");
    assert!(text.contains("#1 box «body»: size"), "{text}");

    // С --exit-code различия дают код 1.
    let output = run(&["diff", as_arg(&path_a), as_arg(&path_b), "--exit-code"]);
    assert_exit(&output, 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn diff_reports_added_removed_features_and_parameters() {
    let dir = temp_dir("diff-features");
    let a = r#"{
      "schema_version": 2,
      "name": "part",
      "units": "mm",
      "parameters": {"width": 20, "removed_param": 5},
      "features": [
        {"id": 1, "name": "body", "type": "box", "size": ["width", 20, 20], "at": [0, 0, 10], "mode": "add"},
        {"id": 2, "name": "pocket", "type": "box", "size": [4, 4, 4], "at": [0, 0, 10], "mode": "cut"}
      ]
    }"#;
    let b = r#"{
      "schema_version": 2,
      "name": "part",
      "units": "mm",
      "parameters": {"width": 30, "added_param": 7},
      "features": [
        {"id": 1, "name": "body", "type": "box", "size": ["width", 20, 20], "at": [0, 0, 10], "mode": "add"},
        {"id": 3, "name": "bore", "type": "cylinder", "radius": 2, "height": 30, "at": [0, 0, 0], "mode": "cut"}
      ]
    }"#;
    let path_a = write_part(&dir, "a.json", a);
    let path_b = write_part(&dir, "b.json", b);

    let output = run(&["diff", as_arg(&path_a), as_arg(&path_b), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["same"], false);

    let added = value["features"]["added"].as_array().expect("added");
    assert_eq!(added.len(), 1, "added: {added:?}");
    assert_eq!(added[0]["id"], 3);
    assert_eq!(added[0]["type"], "cylinder");

    let removed = value["features"]["removed"].as_array().expect("removed");
    assert_eq!(removed.len(), 1, "removed: {removed:?}");
    assert_eq!(removed[0]["id"], 2);

    let changed = value["features"]["changed"].as_array().expect("changed");
    assert_eq!(changed.len(), 1, "changed: {changed:?}");
    assert_eq!(changed[0]["id"], 1);
    let keys = changed[0]["keys"].as_array().expect("keys");
    assert!(keys.iter().any(|key| key == "size"), "keys: {keys:?}");

    let params = &value["parameters"];
    let param_changed = params["changed"].as_array().expect("changed params");
    assert_eq!(param_changed.len(), 1, "{params}");
    assert_eq!(param_changed[0]["name"], "width");
    assert_close(param_changed[0]["old"].as_f64().unwrap(), 20.0, 1e-9);
    assert_close(param_changed[0]["new"].as_f64().unwrap(), 30.0, 1e-9);
    assert_eq!(params["added"][0]["name"], "added_param");
    assert_eq!(params["removed"][0]["name"], "removed_param");

    let output = run(&["diff", as_arg(&path_a), as_arg(&path_b)]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("добавлены: #3 cylinder «bore»"), "{text}");
    assert!(text.contains("удалены: #2 box «pocket»"), "{text}");
    assert!(text.contains("width: 20 → 30"), "{text}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn diff_missing_file_is_io_error() {
    let dir = temp_dir("diff-missing");
    let part = write_part(&dir, "a.json", CUBE_AT_10);
    let missing = dir.join("missing.json");

    let output = run(&["diff", as_arg(&part), as_arg(&missing)]);
    assert_exit(&output, 4);
    assert!(!output.stderr.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn material_survives_cli_feature_rename_and_csv() {
    let dir = temp_dir("material");

    // Копия flange.json с материалом petg: любая CLI-мутация сохраняет material.
    let flange_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parts/flange.json");
    let flange = fs::read_to_string(&flange_path).expect("прочитать flange.json");
    let mut value: Value = serde_json::from_str(&flange).expect("flange.json — валидный JSON");
    value["material"] = serde_json::json!({"id": "petg"});
    let mat_part = write_part(&dir, "mat.json", &value.to_string());

    let output = run(&[
        "feature",
        "rename",
        as_arg(&mat_part),
        "--id",
        "1",
        "--name",
        "Фланец",
    ]);
    assert_exit(&output, 0);
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(&mat_part).expect("прочитать mat.json"))
            .expect("mat.json после rename — JSON");
    assert_eq!(
        saved["material"],
        serde_json::json!({"id": "petg"}),
        "material потерян после qc feature rename"
    );
    assert_eq!(saved["features"][0]["name"], "Фланец");

    // qc csv наследует материал базовой детали в каждый выходной part.json.
    let base = write_part(
        &dir,
        "base.json",
        r#"{
          "schema_version": 2,
          "name": "base",
          "units": "mm",
          "material": {"id": "petg", "density_g_cm3": 1.27, "note": "keep"},
          "parameters": {"width": 10},
          "features": [
            {"id": 1, "type": "box", "mode": "add", "size": ["width", 10, 10], "at": [0, 0, 0]}
          ]
        }"#,
    );
    let csv = dir.join("params.csv");
    fs::write(&csv, "width,name\n10,small\n").expect("записать CSV");
    let out_dir = dir.join("out");
    let output = run(&["csv", as_arg(&base), as_arg(&csv), "-o", as_arg(&out_dir)]);
    assert_exit(&output, 0);

    let generated_path = out_dir.join("small.json");
    let generated: Value =
        serde_json::from_str(&fs::read_to_string(&generated_path).expect("прочитать small.json"))
            .expect("small.json — JSON");
    assert_eq!(
        generated["material"],
        serde_json::json!({"id": "petg", "density_g_cm3": 1.27, "note": "keep"}),
        "material потерян в qc csv"
    );

    // Материал из сохранённой детали доходит до qc measure.
    let output = run(&["measure", as_arg(&generated_path), "--json"]);
    assert_exit(&output, 0);
    let measured = stdout_json(&output);
    assert_eq!(measured["material"]["id"], "petg");
    assert_close(measured["density_g_cm3"].as_f64().unwrap(), 1.27, 1e-9);

    let _ = fs::remove_dir_all(&dir);
}

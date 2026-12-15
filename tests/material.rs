//! Интеграционные тесты материала как первоклассного поля:
//! `qc set-material`, наследование в `qc csv`/`qc batch`, `--material` в
//! `qc measure`/`qc report`, масса/цена по материалу каждой детали.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

/// Куб 20×20×20 (объём 8000 мм³ = 8 см³), параметр `width` для CSV.
const CUBE_WITH_WIDTH: &str = r#"{
  "schema_version": 2,
  "name": "cube",
  "units": "mm",
  "parameters": {"width": 20},
  "features": [
    {"id": 1, "name": "body", "type": "box", "size": ["width", 20, 20], "at": [0, 0, 0], "mode": "add"}
  ]
}"#;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-material-{}-{tag}-{n}", std::process::id()));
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

fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
}

fn write_file(path: &Path, body: &str) {
    fs::write(path, body).expect("записать файл");
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("прочитать файл")).expect("валидный JSON")
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout не JSON: {err}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn assert_close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "ожидалось {expected} ± {tolerance}, получено {actual}"
    );
}

fn find_row<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("нет строки «{name}» в отчёте: {rows:?}"))
}

fn part_with_material(material: Option<&str>) -> String {
    let mut value: Value = serde_json::from_str(CUBE_WITH_WIDTH).expect("шаблон");
    if let Some(id) = material {
        value["material"] = json!({"id": id});
    }
    value.to_string()
}

#[test]
fn csv_inherits_material_and_counts_mass_by_it() {
    let dir = temp_dir("csv");
    let csv = dir.join("params.csv");
    write_file(&csv, "width,name\n20,wide\n10,narrow\n");

    // Базовая деталь из PETG: материал должен попасть в каждый out/*.json,
    // а масса — считаться по 1.27 г/см³, а не по PLA 1.24.
    let base_petg = dir.join("base_petg.json");
    write_file(&base_petg, &part_with_material(Some("petg")));
    let out_petg = dir.join("out_petg");
    let output = run(&[
        "csv",
        as_arg(&base_petg),
        as_arg(&csv),
        "-o",
        as_arg(&out_petg),
        "--json",
    ]);
    assert_exit(&output, 0);
    let rows_petg = stdout_json(&output);
    let rows = rows_petg.as_array().expect("JSON-массив");
    assert_eq!(rows.len(), 2, "{rows_petg}");
    let wide = find_row(rows, "wide");
    let narrow = find_row(rows, "narrow");
    assert_eq!(wide["material"], "petg");
    assert_eq!(narrow["material"], "petg");
    assert_close(wide["mass_g"].as_f64().unwrap(), 8.0 * 1.27, 1e-6);
    assert_close(narrow["mass_g"].as_f64().unwrap(), 4.0 * 1.27, 1e-6);

    let generated = read_json(&out_petg.join("wide.json"));
    assert_eq!(generated["material"], json!({"id": "petg"}));
    assert_eq!(generated["parameters"]["width"].as_f64(), Some(20.0));
    assert_eq!(generated["features"][0]["size"][0], "width");

    // Та же таблица с PLA: масса заметно меньше (1.24 vs 1.27).
    let base_pla = dir.join("base_pla.json");
    write_file(&base_pla, &part_with_material(None));
    let out_pla = dir.join("out_pla");
    let output = run(&[
        "csv",
        as_arg(&base_pla),
        as_arg(&csv),
        "-o",
        as_arg(&out_pla),
        "--json",
    ]);
    assert_exit(&output, 0);
    let rows_pla = stdout_json(&output);
    let rows = rows_pla.as_array().expect("JSON-массив");
    let wide_pla = find_row(rows, "wide");
    assert_eq!(wide_pla["material"], "pla");
    assert_close(wide_pla["mass_g"].as_f64().unwrap(), 8.0 * 1.24, 1e-6);
    let petg_mass = wide["mass_g"].as_f64().unwrap();
    let pla_mass = wide_pla["mass_g"].as_f64().unwrap();
    assert!(
        (petg_mass - pla_mass).abs() > 0.2,
        "масса PETG и PLA должна различаться: {petg_mass} vs {pla_mass}"
    );

    // Человекочитаемая таблица тоже показывает материал.
    let output = run(&[
        "csv",
        as_arg(&base_petg),
        as_arg(&csv),
        "-o",
        as_arg(&dir.join("out_text")),
    ]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Материал"), "{text}");
    assert!(text.contains("petg"), "{text}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn measure_material_flag_overrides_part_and_rejects_unknown() {
    let dir = temp_dir("measure");
    let part = dir.join("cube.json");
    write_file(&part, &part_with_material(Some("pla")));

    let output = run(&["measure", as_arg(&part), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["material"]["id"], "pla");
    assert_close(value["mass_g"].as_f64().unwrap(), 9.92, 1e-6);

    // --material petg переопределяет материал и плотность (1.27).
    let output = run(&["measure", as_arg(&part), "--material", "petg", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["material"]["id"], "petg");
    assert_close(value["density_g_cm3"].as_f64().unwrap(), 1.27, 1e-9);
    assert_close(value["mass_g"].as_f64().unwrap(), 10.16, 1e-6);

    // --density по-прежнему сильнее материала.
    let output = run(&[
        "measure",
        as_arg(&part),
        "--material",
        "petg",
        "--density",
        "2.0",
        "--json",
    ]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["material"]["id"], "petg");
    assert_close(value["mass_g"].as_f64().unwrap(), 16.0, 1e-6);

    let output = run(&["measure", as_arg(&part), "--material", "unobtainium"]);
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("неизвестный материал"), "{stderr}");
    assert!(stderr.contains("pla, petg"), "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_uses_each_part_material_for_mass_and_price() {
    let dir = temp_dir("batch");
    write_file(&dir.join("pla_cube.json"), &part_with_material(None));
    write_file(
        &dir.join("petg_cube.json"),
        &part_with_material(Some("petg")),
    );

    let output = run(&["batch", as_arg(&dir), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    let rows = value.as_array().expect("JSON-массив");
    assert_eq!(rows.len(), 2, "{value}");

    // Имя у обеих деталей «cube» — различаем по пути.
    let pla = rows
        .iter()
        .find(|row| row["path"].as_str().unwrap().ends_with("pla_cube.json"))
        .unwrap_or_else(|| panic!("нет строки pla_cube: {value}"));
    let petg = rows
        .iter()
        .find(|row| row["path"].as_str().unwrap().ends_with("petg_cube.json"))
        .unwrap_or_else(|| panic!("нет строки petg_cube: {value}"));

    assert_eq!(pla["material"], "pla");
    assert_close(pla["mass_g"].as_f64().unwrap(), 9.92, 1e-6);
    assert_close(pla["mass_pla_g"].as_f64().unwrap(), 9.92, 1e-6);
    assert_close(pla["cost_rub"].as_f64().unwrap(), 11.904, 1e-6);

    assert_eq!(petg["material"], "petg");
    assert_close(petg["mass_g"].as_f64().unwrap(), 10.16, 1e-6);
    assert_close(petg["mass_pla_g"].as_f64().unwrap(), 10.16, 1e-6);
    assert_close(petg["cost_rub"].as_f64().unwrap(), 14.224, 1e-6);

    // CSV: старые колонки на месте, material/mass_g/cost_rub добавлены в конец.
    let output = run(&["batch", as_arg(&dir), "--csv"]);
    assert_exit(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "{stdout}");
    assert!(lines[0].starts_with("path,name,status,features,volume_mm3,mass_pla_g,error"));
    assert!(
        lines[0].ends_with(",material,mass_g,cost_rub"),
        "заголовок CSV: {}",
        lines[0]
    );
    let petg_line = lines
        .iter()
        .find(|line| line.contains("petg_cube.json"))
        .unwrap_or_else(|| panic!("нет CSV-строки petg: {stdout}"));
    let fields: Vec<&str> = petg_line.split(',').collect();
    assert_eq!(fields.len(), 10, "{petg_line}");
    assert_eq!(fields[2], "ok");
    assert_eq!(fields[7], "petg");
    assert_close(fields[8].parse().expect("mass_g"), 10.16, 1e-6);
    assert_close(fields[9].parse().expect("cost_rub"), 14.224, 1e-6);

    // Таблица и Markdown-отчёт показывают материал и цену.
    let report = dir.join("report.md");
    let output = run(&["batch", as_arg(&dir), "--report", as_arg(&report)]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Материал"), "{text}");
    assert!(text.contains("petg"), "{text}");
    assert!(text.contains("14.22"), "{text}");
    let markdown = fs::read_to_string(&report).expect("Markdown-отчёт");
    assert!(markdown.contains("| Имя | Путь |"), "{markdown}");
    assert!(markdown.contains("| petg | 14.22 |"), "{markdown}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_unknown_material_is_row_error() {
    let dir = temp_dir("batch-bad-material");
    write_file(&dir.join("good.json"), &part_with_material(None));
    write_file(
        &dir.join("bad.json"),
        &part_with_material(Some("unobtainium")),
    );

    let output = run(&["batch", as_arg(&dir), "--json"]);
    assert_exit(&output, 5);
    let value = stdout_json(&output);
    let rows = value.as_array().expect("JSON-массив");
    let bad = rows
        .iter()
        .find(|row| row["path"].as_str().unwrap().ends_with("bad.json"))
        .unwrap_or_else(|| panic!("нет строки bad: {value}"));
    assert_eq!(bad["status"], "error");
    assert!(bad["material"].is_null());
    assert!(
        bad["error"]
            .as_str()
            .unwrap_or("")
            .contains("неизвестный id"),
        "{bad}"
    );
    let good = rows
        .iter()
        .find(|row| row["path"].as_str().unwrap().ends_with("good.json"))
        .unwrap_or_else(|| panic!("нет строки good: {value}"));
    assert_eq!(good["status"], "ok");
    assert_eq!(good["material"], "pla");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn set_material_sets_updates_clears_and_roundtrips() {
    let dir = temp_dir("set-material");
    let part = dir.join("part.json");
    write_file(
        &part,
        r#"{
          "schema_version": 2,
          "name": "mat_part",
          "units": "mm",
          "parameters": {"width": 20},
          "material": {"id": "pla", "note": "keep"},
          "features": [
            {"id": 1, "name": "body", "type": "box", "size": ["width", 20, 20], "at": [0, 0, 0], "mode": "add"}
          ]
        }"#,
    );

    // Установка/смена материала с переопределениями плотности и цены.
    let output = run(&[
        "set-material",
        as_arg(&part),
        "petg",
        "--density",
        "1.3",
        "--price",
        "2000",
        "--json",
    ]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["command"], "set-material");
    assert_eq!(value["material"]["id"], "petg");
    assert_eq!(value["material"]["density_g_cm3"], 1.3);
    assert_eq!(value["material"]["price_per_kg_rub"], 2000.0);
    assert_eq!(value["cleared"], false);
    assert_eq!(value["written"], true);

    let saved = read_json(&part);
    assert_eq!(
        saved["material"],
        json!({"id": "petg", "density_g_cm3": 1.3, "price_per_kg_rub": 2000.0})
    );
    assert_eq!(saved["parameters"]["width"].as_f64(), Some(20.0));
    assert_eq!(saved["features"][0]["size"][0], "width");
    assert_eq!(saved["name"], "mat_part");

    // Масса/цена в measure идут по сохранённому материалу.
    let output = run(&["measure", as_arg(&part), "--json"]);
    assert_exit(&output, 0);
    let measured = stdout_json(&output);
    assert_eq!(measured["material"]["id"], "petg");
    assert_close(measured["density_g_cm3"].as_f64().unwrap(), 1.3, 1e-9);
    assert_close(measured["mass_g"].as_f64().unwrap(), 8.0 * 1.3, 1e-6);

    // Неизвестный ID — ошибка модели (код 2), файл не меняется.
    let before = fs::read_to_string(&part).expect("прочитать part.json");
    let output = run(&["set-material", as_arg(&part), "unobtainium"]);
    assert_exit(&output, 2);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("неизвестный материал"), "{stderr}");
    assert!(stderr.contains("pla, petg"), "{stderr}");
    assert_eq!(
        fs::read_to_string(&part).expect("прочитать part.json"),
        before
    );

    // Некорректная плотность/цена отвергается.
    for args in [
        vec!["set-material", as_arg(&part), "petg", "--density=0"],
        vec!["set-material", as_arg(&part), "petg", "--price=-5"],
    ] {
        let output = run(&args);
        assert_exit(&output, 2);
        assert!(!output.stderr.is_empty());
    }

    // Обновление того же материала сохраняет блок и меняет только цену.
    let output = run(&["set-material", as_arg(&part), "petg", "--price", "1800"]);
    assert_exit(&output, 0);
    let saved = read_json(&part);
    assert_eq!(saved["material"]["id"], "petg");
    assert_eq!(saved["material"]["density_g_cm3"], 1.3);
    assert_eq!(saved["material"]["price_per_kg_rub"], 1800.0);

    // Round-trip через qc feature не теряет материал.
    let output = run(&[
        "feature",
        "rename",
        as_arg(&part),
        "--id",
        "1",
        "--name",
        "Тело",
    ]);
    assert_exit(&output, 0);
    let saved = read_json(&part);
    assert_eq!(saved["material"]["id"], "petg");
    assert_eq!(saved["material"]["density_g_cm3"], 1.3);
    assert_eq!(saved["material"]["price_per_kg_rub"], 1800.0);
    assert_eq!(saved["features"][0]["name"], "Тело");
    assert_eq!(saved["parameters"]["width"].as_f64(), Some(20.0));

    // 3MF получает метаданные материала из part.json.
    let three_mf = dir.join("part.3mf");
    let output = run(&[
        "export",
        as_arg(&part),
        "-f",
        "3mf",
        "-o",
        as_arg(&three_mf),
    ]);
    assert_exit(&output, 0);
    let archive = String::from_utf8_lossy(&fs::read(&three_mf).expect("3MF")).into_owned();
    assert!(
        archive.contains("<metadata name=\"Material\">petg</metadata>"),
        "в 3MF нет Material"
    );
    assert!(
        archive.contains("<metadata name=\"Density\">1.3</metadata>"),
        "в 3MF нет Density"
    );

    // --clear убирает блок material, сохраняя остальные поля.
    let output = run(&["set-material", as_arg(&part), "--clear", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["cleared"], true);
    assert!(value["material"].is_null());
    let text = fs::read_to_string(&part).expect("прочитать part.json");
    let saved: Value = serde_json::from_str(&text).expect("JSON");
    assert!(saved.get("material").is_none(), "material не убран: {text}");
    assert_eq!(saved["parameters"]["width"].as_f64(), Some(20.0));
    assert_eq!(saved["features"][0]["name"], "Тело");

    // `none` — то же, что --clear.
    let output = run(&["set-material", as_arg(&part), "pla"]);
    assert_exit(&output, 0);
    assert_eq!(read_json(&part)["material"], json!({"id": "pla"}));
    let output = run(&["set-material", as_arg(&part), "none", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["cleared"], true);
    assert!(read_json(&part).get("material").is_none());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn report_uses_material_from_part_json() {
    let dir = temp_dir("report");
    let part = dir.join("cube_petg.json");
    write_file(&part, &part_with_material(Some("petg")));

    // Markdown: материал, плотность и цена берутся из part.json.
    let output = run(&["report", as_arg(&part)]);
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    for needle in [
        "| Материал | PETG (`petg`) |",
        "| Плотность | 1.27 г/см³ |",
        "| Цена материала (справочная) | 1400 ₽/кг |",
        "| Масса | 10.160 г |",
        "| Стоимость материала (оценка) | 14.22 ₽ |",
    ] {
        assert!(text.contains(needle), "нет «{needle}» в отчёте:\n{text}");
    }

    let output = run(&["report", as_arg(&part), "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["material"]["id"], "petg");
    assert_eq!(value["material"]["name"], "PETG");
    assert_close(value["density_g_cm3"].as_f64().unwrap(), 1.27, 1e-9);
    assert_close(value["mass_g"].as_f64().unwrap(), 10.16, 1e-6);
    assert_close(value["cost_rub"].as_f64().unwrap(), 14.224, 1e-6);

    // --material pla переопределяет материал детали.
    let output = run(&["report", as_arg(&part), "--material", "pla", "--json"]);
    assert_exit(&output, 0);
    let value = stdout_json(&output);
    assert_eq!(value["material"]["id"], "pla");
    assert_close(value["mass_g"].as_f64().unwrap(), 9.92, 1e-6);
    assert_close(value["cost_rub"].as_f64().unwrap(), 11.904, 1e-6);

    let _ = fs::remove_dir_all(&dir);
}

//! Интеграционные тесты шаблонов печати: каталог, `qc template list/info/expand/check`,
//! `qc plate` (несколько разных деталей в один 3MF) и эталонные объёмы.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::error::CadError;
use qubite_cad::kernel::make_box;
use qubite_cad::template::{Catalog, expand};
use qubite_cad::threemf::export_3mf_meshes;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

/// Золотые объёмы при параметрах по умолчанию (измерены `qc template expand`,
/// допуск в тестах 5 % — как в `VOLUME_TOLERANCE_PERCENT`).
const GOLDEN_BODY_MM3: f64 = 36_358.0; // 36.36 см³
const GOLDEN_LID_MM3: f64 = 17_542.0; // 17.54 см³
const GOLDEN_GRID_1X1_MM3: f64 = 17_581.0; // 17.58 см³
const GOLDEN_PAIR_MM3: f64 = GOLDEN_BODY_MM3 + GOLDEN_LID_MM3; // 53.90 см³

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-templates-{}-{tag}-{n}", std::process::id()));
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

fn assert_non_empty_file(path: &Path) {
    let meta = fs::metadata(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    assert!(meta.is_file(), "{} не файл", path.display());
    assert!(meta.len() > 0, "{} пуст", path.display());
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
    if expected.abs() < 1e-12 {
        assert!(
            actual.abs() <= tolerance,
            "{what}: {actual:.6} vs {expected:.6} (допуск {tolerance})"
        );
        return;
    }
    let relative = (actual - expected).abs() / expected.abs();
    assert!(
        relative <= tolerance,
        "{what}: {actual:.3} vs {expected:.3} (отклонение {:.2} %, допуск {:.2} %)",
        relative * 100.0,
        tolerance * 100.0
    );
}

fn info_json(path: &Path) -> Value {
    let output = run(&["info", as_arg(path), "--json"]);
    assert_exit(&output, 0);
    serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON")
}

fn bbox_size(value: &Value) -> [f64; 3] {
    let min = value["bounding_box"]["min"].as_array().expect("bbox.min");
    let max = value["bounding_box"]["max"].as_array().expect("bbox.max");
    let axis = |index: usize| -> f64 {
        max[index].as_f64().expect("max") - min[index].as_f64().expect("min")
    };
    [axis(0), axis(1), axis(2)]
}

fn manifest(dir: &Path) -> Value {
    let text = fs::read_to_string(dir.join("manifest.json")).expect("manifest.json");
    serde_json::from_str(&text).expect("manifest.json — валидный JSON")
}

/// Вытаскивает XML модели из несжатого 3MF (stored: XML лежит как есть).
fn model_xml(archive: &[u8]) -> String {
    let text = String::from_utf8_lossy(archive).into_owned();
    let start = text.find("<model").expect("в 3MF нет <model");
    let end = text.rfind("</model>").expect("в 3MF нет </model>") + "</model>".len();
    text[start..end].to_string()
}

fn attr_value<'a>(line: &'a str, name: &str) -> &'a str {
    let needle = format!("{name}=\"");
    let start = line
        .find(&needle)
        .unwrap_or_else(|| panic!("нет атрибута {name} в {line}"))
        + needle.len();
    let rest = &line[start..];
    let end = rest.find('"').expect("незакрытая кавычка");
    &rest[..end]
}

/// Границы всех вершин XML модели.
fn vertex_bounds(xml: &str) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for line in xml.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("<vertex ") else {
            continue;
        };
        let vertex = [
            attr_value(rest, "x").parse::<f64>().expect("x"),
            attr_value(rest, "y").parse::<f64>().expect("y"),
            attr_value(rest, "z").parse::<f64>().expect("z"),
        ];
        for axis in 0..3 {
            min[axis] = min[axis].min(vertex[axis]);
            max[axis] = max[axis].max(vertex[axis]);
        }
    }
    assert!(min[0].is_finite(), "в XML нет вершин");
    (min, max)
}

#[test]
fn template_list_json_shows_both_templates_with_parts() {
    let output = run(&["template", "list", "--json"]);
    assert_exit(&output, 0);
    let value: Value = serde_json::from_slice(&output.stdout).expect("JSON списка");

    let templates = value["templates"].as_array().expect("templates");
    let names: Vec<&str> = templates
        .iter()
        .map(|template| template["name"].as_str().expect("name"))
        .collect();
    assert!(names.contains(&"enclosure"), "нет enclosure: {names:?}");
    assert!(
        names.contains(&"gridfinity-box"),
        "нет gridfinity-box: {names:?}"
    );

    let enclosure = templates
        .iter()
        .find(|template| template["name"] == "enclosure")
        .expect("enclosure");
    let files: Vec<&str> = enclosure["parts"]
        .as_array()
        .expect("parts")
        .iter()
        .map(|part| part["file"].as_str().expect("file"))
        .collect();
    assert_eq!(files, vec!["body.json", "lid.json"]);

    let grid = templates
        .iter()
        .find(|template| template["name"] == "gridfinity-box")
        .expect("gridfinity-box");
    assert_eq!(grid["kind"], "gridfinity");

    assert!(
        value["warnings"].as_array().expect("warnings").is_empty(),
        "неожиданные предупреждения: {}",
        value["warnings"]
    );
}

#[test]
fn template_info_json_exposes_parameters_ranges_and_expect() {
    let output = run(&["template", "info", "enclosure", "--json"]);
    assert_exit(&output, 0);
    let value: Value = serde_json::from_slice(&output.stdout).expect("JSON info");
    assert_eq!(value["template_version"], 1);
    assert_eq!(value["kind"], "enclosure");

    let length = &value["parameters"]["length"];
    assert_eq!(length["default"], 100.0);
    assert_eq!(length["min"], 60.0);
    assert_eq!(length["max"], 220.0);
    assert!(length["label"].as_str().unwrap_or("").contains("Длина"));
    assert_eq!(value["parameters"]["screw_diameter"]["default"], 3.0);
    assert_eq!(value["parameters"]["screw_diameter"]["min"], 2.0);
    assert_eq!(value["parameters"]["screw_diameter"]["max"], 3.0);

    let parts = value["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["id"], "body");
    assert_eq!(parts[1]["id"], "lid");
    assert_close(
        value["expect"]["volumes_mm3"]["body"]
            .as_f64()
            .expect("body"),
        GOLDEN_BODY_MM3,
        0.05,
        "expect body",
    );

    let grid = run(&["template", "info", "gridfinity-box", "--json"]);
    assert_exit(&grid, 0);
    let grid_value: Value = serde_json::from_slice(&grid.stdout).expect("JSON info grid");
    let options = grid_value["variants"]["variant"]["options"]
        .as_array()
        .expect("options");
    for expected in ["magnet", "plain", "screw"] {
        assert!(
            options.iter().any(|option| option == expected),
            "нет варианта {expected}"
        );
    }
    assert_eq!(grid_value["variants"]["variant"]["default"], "magnet");
}

#[test]
fn expand_enclosure_default_builds_two_parts_with_golden_volumes() {
    let dir = temp_dir("enc-default");
    let output = run(&["template", "expand", "enclosure", "--out", as_arg(&dir)]);
    assert_exit(&output, 0);

    let body = dir.join("body.json");
    let lid = dir.join("lid.json");
    let manifest_path = dir.join("manifest.json");
    for path in [&body, &lid, &manifest_path] {
        assert_non_empty_file(path);
    }

    let body_info = info_json(&body);
    assert_eq!(body_info["evaluated"], true, "body: {body_info}");
    assert_eq!(body_info["schema_version"], 2);
    assert_eq!(body_info["name"], "enclosure_body");
    assert_close(
        body_info["volume"].as_f64().expect("volume"),
        GOLDEN_BODY_MM3,
        0.05,
        "объём корпуса",
    );
    let body_size = bbox_size(&body_info);
    assert_close(body_size[0], 100.0, 0.01, "body X");
    assert_close(body_size[1], 70.0, 0.01, "body Y");
    assert_close(body_size[2], 30.0, 0.01, "body Z");

    let lid_info = info_json(&lid);
    assert_eq!(lid_info["evaluated"], true, "lid: {lid_info}");
    assert_eq!(lid_info["schema_version"], 2);
    assert_eq!(lid_info["name"], "enclosure_lid");
    assert_close(
        lid_info["volume"].as_f64().expect("volume"),
        GOLDEN_LID_MM3,
        0.05,
        "объём крышки",
    );
    let lid_size = bbox_size(&lid_info);
    assert_close(lid_size[0], 100.0, 0.01, "lid X");
    assert_close(lid_size[1], 70.0, 0.01, "lid Y");
    assert_close(lid_size[2], 4.0, 0.02, "lid Z (плита 2.4 + юбка 1.6)");

    let manifest_value = manifest(&dir);
    assert_eq!(manifest_value["template"], "enclosure");
    assert_eq!(manifest_value["params"]["length"], 100.0);
    assert_eq!(manifest_value["params"]["width"], 70.0);
    assert_eq!(manifest_value["params"]["height"], 30.0);
    let parts = manifest_value["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["id"], "body");
    assert_eq!(parts[0]["file"], "body.json");
    assert_eq!(parts[1]["id"], "lid");
    assert_eq!(parts[1]["file"], "lid.json");
    let sha = parts[0]["sha256"].as_str().expect("sha256");
    assert_eq!(sha.len(), 64);
    assert_eq!(
        sha,
        qubite_cad::template::sha256_hex(&fs::read(&body).expect("body.json")),
        "sha256 в manifest не совпадает с файлом"
    );

    // Детерминированность: повторный expand даёт побайтово те же part.json.
    let dir2 = temp_dir("enc-default-repeat");
    let output = run(&["template", "expand", "enclosure", "--out", as_arg(&dir2)]);
    assert_exit(&output, 0);
    assert_eq!(
        fs::read(&body).expect("body1"),
        fs::read(dir2.join("body.json")).expect("body2"),
        "body.json не воспроизводится побайтово"
    );
    assert_eq!(
        fs::read(&lid).expect("lid1"),
        fs::read(dir2.join("lid.json")).expect("lid2"),
        "lid.json не воспроизводится побайтово"
    );

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn expand_enclosure_custom_params_rebuilds_both_parts() {
    let dir = temp_dir("enc-custom");
    let output = run(&[
        "template",
        "expand",
        "enclosure",
        "--param",
        "length=120",
        "--param",
        "width=80",
        "--param",
        "height=35",
        "--param",
        "screw_diameter=3",
        "--out",
        as_arg(&dir),
    ]);
    assert_exit(&output, 0);

    let body = info_json(&dir.join("body.json"));
    assert_eq!(body["evaluated"], true, "body: {body}");
    let size = bbox_size(&body);
    assert_close(size[0], 120.0, 0.01, "body X");
    assert_close(size[1], 80.0, 0.01, "body Y");
    assert_close(size[2], 35.0, 0.01, "body Z");
    let body_volume = body["volume"].as_f64().expect("volume");
    assert!(
        body_volume > GOLDEN_BODY_MM3 * 1.15,
        "объём 120×80×35 ({body_volume}) должен заметно превышать default"
    );

    let lid = info_json(&dir.join("lid.json"));
    assert_eq!(lid["evaluated"], true, "lid: {lid}");
    let lid_size = bbox_size(&lid);
    assert_close(lid_size[0], 120.0, 0.01, "lid X");
    assert_close(lid_size[1], 80.0, 0.01, "lid Y");

    let manifest_value = manifest(&dir);
    assert_eq!(manifest_value["params"]["length"], 120.0);
    assert_eq!(manifest_value["params"]["width"], 80.0);
    assert_eq!(manifest_value["params"]["height"], 35.0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unknown_template_and_bad_params_exit_2() {
    let dir = temp_dir("errors");
    let out = dir.join("out");

    let unknown = run(&["template", "expand", "nope", "--out", as_arg(&out)]);
    assert_exit(&unknown, 2);
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("не найден"),
        "stderr: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );
    assert!(!out.exists(), "при неизвестном шаблоне ничего не пишется");

    let out_of_range = run(&[
        "template",
        "expand",
        "enclosure",
        "--param",
        "length=40",
        "--out",
        as_arg(&out),
    ]);
    assert_exit(&out_of_range, 2);
    let stderr = String::from_utf8_lossy(&out_of_range.stderr);
    assert!(
        stderr.contains("parameters.length"),
        "в ошибке нет пути parameters.length: {stderr}"
    );
    assert!(stderr.contains("60"), "нет допустимого диапазона: {stderr}");
    assert!(!out.exists(), "при ошибке параметра файлы не пишутся");

    let unknown_param = run(&[
        "template",
        "expand",
        "enclosure",
        "--param",
        "nope=1",
        "--out",
        as_arg(&out),
    ]);
    assert_exit(&unknown_param, 2);
    assert!(
        String::from_utf8_lossy(&unknown_param.stderr).contains("parameters.nope"),
        "stderr: {}",
        String::from_utf8_lossy(&unknown_param.stderr)
    );

    let bad_variant = run(&[
        "template",
        "expand",
        "gridfinity-box",
        "--variant",
        "banana",
        "--out",
        as_arg(&out),
    ]);
    assert_exit(&bad_variant, 2);
    assert!(
        String::from_utf8_lossy(&bad_variant.stderr).contains("variants.variant"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_variant.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn expand_gridfinity_default_is_1x1x6u_with_golden_volume() {
    let dir = temp_dir("grid-default");
    let output = run(&[
        "template",
        "expand",
        "gridfinity-box",
        "--out",
        as_arg(&dir),
    ]);
    assert_exit(&output, 0);

    let boxed = dir.join("box.json");
    assert_non_empty_file(&boxed);
    assert_non_empty_file(&dir.join("manifest.json"));

    let info = info_json(&boxed);
    assert_eq!(info["evaluated"], true, "box: {info}");
    assert_eq!(info["schema_version"], 2);
    assert_eq!(info["name"], "gridfinity_box");
    assert_close(
        info["volume"].as_f64().expect("volume"),
        GOLDEN_GRID_1X1_MM3,
        0.05,
        "объём Gridfinity 1×1×6U",
    );
    let size = bbox_size(&info);
    assert_close(size[0], 41.5, 0.01, "box X (42 − 0.5)");
    assert_close(size[1], 41.5, 0.01, "box Y (42 − 0.5)");
    assert_close(size[2], 42.0, 0.01, "box Z (6U × 7)");

    let manifest_value = manifest(&dir);
    assert_eq!(manifest_value["template"], "gridfinity-box");
    assert_eq!(manifest_value["variant"]["variant"], "magnet");
    assert_eq!(manifest_value["params"]["nx"], 1.0);
    assert_eq!(manifest_value["params"]["ny"], 1.0);
    assert_eq!(manifest_value["params"]["units_z"], 6.0);
    assert_eq!(manifest_value["params"]["wall"], 1.6);
    assert_eq!(manifest_value["params"]["floor"], 1.2);
    let parts = manifest_value["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["id"], "box");
    assert_eq!(parts[0]["file"], "box.json");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gridfinity_variants_change_only_magnet_or_screw_holes() {
    let root = project_path("examples/templates");
    let catalog = Catalog::load(&root).expect("каталог шаблонов");
    let grid = catalog.get("gridfinity-box").expect("gridfinity-box");

    let build = |variant: &str| -> (usize, f64) {
        let mut variants = BTreeMap::new();
        variants.insert("variant".to_string(), variant.to_string());
        let parts = expand(&grid.def, &BTreeMap::new(), &variants).expect("expand");
        let solid = parts[0].evaluate().expect("body builds");
        (parts[0].features.len(), solid.volume())
    };

    let (magnet_features, magnet_volume) = build("magnet");
    let (plain_features, plain_volume) = build("plain");
    let (screw_features, screw_volume) = build("screw");

    assert_eq!(
        plain_features + 4,
        magnet_features,
        "magnet добавляет 4 отверстия на ячейку"
    );
    assert_eq!(screw_features, magnet_features);
    assert!(
        plain_volume > magnet_volume,
        "plain ({plain_volume}) должен быть тяжелее magnet ({magnet_volume})"
    );
    assert!(plain_volume > screw_volume);

    let magnet_holes = 4.0 * std::f64::consts::PI * (6.5 / 2.0_f64).powi(2) * 2.4;
    assert_close(
        plain_volume - magnet_volume,
        magnet_holes,
        0.01,
        "4 магнита Ø6.5×2.4",
    );

    // Отверстия под винт M3 режутся до верха дна (5.95 мм от низа): 4·π·1.5²·5.95.
    let screw_holes = 4.0 * std::f64::consts::PI * 1.5_f64.powi(2) * 5.95;
    assert_close(plain_volume - screw_volume, screw_holes, 0.02, "4 винта M3");

    // nx=2, ny=2: 2 общих фичи (плита + полость) + 13 фич на ячейку.
    let mut params = BTreeMap::new();
    params.insert("nx".to_string(), 2.0);
    params.insert("ny".to_string(), 2.0);
    let parts = expand(&grid.def, &params, &BTreeMap::new()).expect("expand 2×2");
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].features.len(), 2 + 13 * 4);
}

#[test]
fn template_check_json_reports_ok_and_volumes() {
    let output = run(&["template", "check", "--json"]);
    assert_exit(&output, 0);
    let value: Value = serde_json::from_slice(&output.stdout).expect("JSON check");
    assert_eq!(value["ok"], true, "check не ok: {value}");

    let templates = value["templates"].as_array().expect("templates");
    assert!(templates.len() >= 2);
    let names: Vec<&str> = templates
        .iter()
        .map(|template| template["name"].as_str().expect("name"))
        .collect();
    assert!(names.contains(&"enclosure"));
    assert!(names.contains(&"gridfinity-box"));

    for template in templates {
        assert_eq!(
            template["ok"], true,
            "шаблон {} не прошёл: {}",
            template["name"], template["error"]
        );
        let parts = template["parts"].as_array().expect("parts");
        assert!(!parts.is_empty());
        for part in parts {
            assert!(
                part["volume_mm3"].as_f64().expect("volume") > 0.0,
                "нет объёма у {}",
                part["file"]
            );
            assert_eq!(part["fits_bed"], true);
            let deviation = part["deviation_percent"].as_f64().expect("deviation");
            assert!(
                deviation.abs() <= 1.0,
                "{}: отклонение {deviation} % от эталона",
                part["file"]
            );
        }
    }

    let enclosure = templates
        .iter()
        .find(|template| template["name"] == "enclosure")
        .expect("enclosure");
    assert_eq!(enclosure["parts"].as_array().expect("parts").len(), 2);
    let body = &enclosure["parts"][0];
    assert_eq!(body["id"], "body");
    assert_close(
        body["volume_mm3"].as_f64().expect("volume"),
        GOLDEN_BODY_MM3,
        0.02,
        "check body",
    );

    // Текстовый вывод тоже успешен и упоминает шаблоны.
    let text = run(&["template", "check"]);
    assert_exit(&text, 0);
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("OK   enclosure"), "stdout: {stdout}");
    assert!(stdout.contains("OK   gridfinity-box"), "stdout: {stdout}");

    // Предупреждений о README в списке нет.
    let list = run(&["template", "list", "--json"]);
    assert_exit(&list, 0);
    let list_value: Value = serde_json::from_slice(&list.stdout).expect("list JSON");
    assert!(
        list_value["warnings"]
            .as_array()
            .expect("warnings")
            .is_empty(),
        "warnings: {}",
        list_value["warnings"]
    );
}

#[test]
fn plate_pair_writes_valid_3mf_with_two_objects() {
    let dir = temp_dir("plate");
    let expand_output = run(&["template", "expand", "enclosure", "--out", as_arg(&dir)]);
    assert_exit(&expand_output, 0);
    let body = dir.join("body.json");
    let lid = dir.join("lid.json");
    let out = dir.join("plate.3mf");

    let output = run(&[
        "plate",
        as_arg(&body),
        as_arg(&lid),
        "-o",
        as_arg(&out),
        "--json",
    ]);
    assert_exit(&output, 0);
    let value: Value = serde_json::from_slice(&output.stdout).expect("JSON plate");
    assert_eq!(value["command"], "plate");
    assert_eq!(value["objects"], 2);
    assert_eq!(value["copies"], 1);
    assert_eq!(value["fits_bed"], true);
    assert_eq!(value["written"], true);
    assert_close(
        value["volume_mm3"].as_f64().expect("volume"),
        GOLDEN_PAIR_MM3,
        0.05,
        "суммарный объём пары",
    );
    assert!(
        value["mass_g"].as_f64().expect("mass_g") > 60.0,
        "масса монолита пары занижена"
    );
    assert!(value["time_min"].as_f64().expect("time_min") > 90.0);
    let bbox = &value["bbox"];
    let size = [
        bbox["max"][0].as_f64().expect("max x") - bbox["min"][0].as_f64().expect("min x"),
        bbox["max"][1].as_f64().expect("max y") - bbox["min"][1].as_f64().expect("min y"),
        bbox["max"][2].as_f64().expect("max z") - bbox["min"][2].as_f64().expect("min z"),
    ];
    assert_close(size[0], 205.0, 0.02, "стол по X: 100 + 5 + 100");
    assert_close(size[1], 70.0, 0.02, "стол по Y");
    assert_close(size[2], 30.0, 0.02, "стол по Z");

    let placements = value["placements"].as_array().expect("placements");
    assert_eq!(placements.len(), 2);
    let names: Vec<&str> = placements
        .iter()
        .map(|placement| placement["name"].as_str().expect("name"))
        .collect();
    assert!(names.contains(&"enclosure_body"));
    assert!(names.contains(&"enclosure_lid"));
    let body_placement = placements
        .iter()
        .find(|placement| placement["name"] == "enclosure_body")
        .expect("body placement");
    let lid_placement = placements
        .iter()
        .find(|placement| placement["name"] == "enclosure_lid")
        .expect("lid placement");
    assert_close(
        lid_placement["x"].as_f64().expect("lid x")
            - body_placement["x"].as_f64().expect("body x")
            - body_placement["size_mm"][0].as_f64().expect("body size"),
        5.0,
        0.01,
        "зазор между корпусом и крышкой",
    );
    let output_file = value["output"]["path"].as_str().expect("path");
    assert_eq!(output_file, as_arg(&out));
    assert!(value["output"]["bytes"].as_u64().expect("bytes") > 0);

    assert_non_empty_file(&out);
    let bytes = fs::read(&out).expect("plate.3mf");
    assert_eq!(&bytes[..4], b"PK\x03\x04", "нет сигнатуры ZIP");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("[Content_Types].xml"));
    assert!(text.contains("_rels/.rels"));
    assert!(text.contains("3D/3dmodel.model"));

    let xml = model_xml(&bytes);
    assert_eq!(xml.matches("<object ").count(), 2, "ожидалось 2 объекта");
    assert_eq!(xml.matches("<item ").count(), 2, "ожидалось 2 item");
    assert_eq!(xml.matches("<mesh>").count(), 2);
    assert!(xml.contains("name=\"enclosure_body\""), "нет имени корпуса");
    assert!(xml.contains("name=\"enclosure_lid\""), "нет имени крышки");
    assert!(xml.contains("unit=\"millimeter\""));
    let triangle_count = xml.matches("<triangle ").count();
    assert!(
        triangle_count > 1000,
        "подозрительно мало треугольников: {triangle_count}"
    );
    assert_eq!(
        triangle_count as u64,
        value["triangles"].as_u64().expect("triangles")
    );

    // Координаты вершин уже на столе: min_z = 0, габарит 205×70×30.
    let (min, max) = vertex_bounds(&xml);
    assert!(min[0].abs() < 1e-3, "min_x = {}", min[0]);
    assert!(min[1].abs() < 1e-3, "min_y = {}", min[1]);
    assert!(min[2].abs() < 1e-3, "min_z = {}", min[2]);
    assert_close(max[2], 30.0, 0.01, "max_z корпуса");
    assert_close(max[0] - min[0], 205.0, 0.02, "габарит стола X");
    assert_close(max[1] - min[1], 70.0, 0.02, "габарит стола Y");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn plate_small_bed_exits_5_and_writes_no_file() {
    let dir = temp_dir("plate-small");
    let expand_output = run(&["template", "expand", "enclosure", "--out", as_arg(&dir)]);
    assert_exit(&expand_output, 0);
    let out = dir.join("small.3mf");

    let output = run(&[
        "plate",
        as_arg(&dir.join("body.json")),
        as_arg(&dir.join("lid.json")),
        "-o",
        as_arg(&out),
        "--bed",
        "150x100",
        "--json",
    ]);
    assert_exit(&output, 5);
    assert!(!out.exists(), "при малом столе 3MF не должен создаваться");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("не помещаются") || stderr.contains("fits_bed"),
        "stderr: {stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_3mf_meshes_packs_different_parts_copies_and_bed_overflow() {
    let dir = temp_dir("meshes");
    let small = make_box([20.0, 20.0, 20.0], [0.0, 0.0, 10.0]).expect("коробка 20");
    let wide = make_box([30.0, 10.0, 5.0], [0.0, 0.0, 2.5]).expect("коробка 30×10×5");
    let path = dir.join("two.3mf");

    let stats = export_3mf_meshes(
        &[("alpha", &small), ("beta", &wide)],
        &path,
        0.1,
        5.0,
        true,
        Some([100.0, 50.0, 50.0]),
        2,
    )
    .expect("export_3mf_meshes");
    assert_eq!(stats.objects, 4);
    assert!(stats.written);
    assert!(stats.fits_bed);
    assert_eq!(stats.placements.len(), 4);
    assert!(stats.volume_mm3 > 0.0);
    assert!(
        stats.bbox_min[2].abs() < 1e-6,
        "min_z = {}, детали не на столе",
        stats.bbox_min[2]
    );
    let names: Vec<&str> = stats
        .placements
        .iter()
        .map(|placement| placement.name.as_str())
        .collect();
    assert_eq!(names, vec!["alpha", "beta", "alpha_2", "beta_2"]);
    // Полки: сначала оба alpha (глубина 20), затем beta (глубина 10); beta_2
    // не влезает в первый ряд и уходит на второй с Y = 20 + 5 = 25.
    let alpha = stats
        .placements
        .iter()
        .find(|placement| placement.name == "alpha")
        .expect("alpha");
    let beta = stats
        .placements
        .iter()
        .find(|placement| placement.name == "beta")
        .expect("beta");
    let beta_2 = stats
        .placements
        .iter()
        .find(|placement| placement.name == "beta_2")
        .expect("beta_2");
    assert_close(beta.y, 0.0, 0.001, "beta в первом ряду");
    assert_close(beta_2.y, alpha.y + 20.0 + 5.0, 0.01, "Y второго ряда");
    // Без пересечений: beta не заходит на alpha_2.
    let alpha_2 = stats
        .placements
        .iter()
        .find(|placement| placement.name == "alpha_2")
        .expect("alpha_2");
    assert!(
        beta.x >= alpha.x + 20.0 + 5.0 - 1e-6 && beta.x >= alpha_2.x + 20.0 + 5.0 - 1e-6,
        "beta пересекает alpha/alpha_2: {beta:?} {alpha_2:?}"
    );

    let bytes = fs::read(&path).expect("two.3mf");
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    let xml = model_xml(&bytes);
    assert_eq!(xml.matches("<object ").count(), 4);
    assert_eq!(xml.matches("<item ").count(), 4);
    for name in ["alpha", "beta", "alpha_2", "beta_2"] {
        assert!(
            xml.contains(&format!("name=\"{name}\"")),
            "нет объекта {name}"
        );
    }
    let (min, max) = vertex_bounds(&xml);
    assert!(min[2].abs() < 1e-3);
    assert!(max[0] <= 100.0 + 1e-3);
    assert!(max[1] <= 50.0 + 1e-3);

    // Маленький стол: 20 + 5 + 30 = 55 > 40, второй ряд 20 + 5 + 10 = 35 > 30.
    let bad_path = dir.join("bad.3mf");
    let stats = export_3mf_meshes(
        &[("alpha", &small), ("beta", &wide)],
        &bad_path,
        0.1,
        5.0,
        true,
        Some([40.0, 30.0, 50.0]),
        1,
    )
    .expect("export в маленький стол не ошибка, а fits_bed=false");
    assert!(!stats.fits_bed);
    assert!(!stats.written);
    assert_eq!(stats.objects, 2);
    assert_eq!(stats.bytes, 0);
    assert!(
        !bad_path.exists(),
        "файл не должен создаваться при overflow"
    );

    let error = export_3mf_meshes(&[], &bad_path, 0.1, 5.0, true, None, 1)
        .expect_err("пустой список — ошибка");
    assert!(matches!(error, CadError::InvalidParameter(_)), "{error:?}");
    let error = export_3mf_meshes(&[("alpha", &small)], &bad_path, 0.1, 5.0, true, None, 0)
        .expect_err("copies=0 — ошибка");
    assert!(matches!(error, CadError::InvalidParameter(_)), "{error:?}");
    assert!(!bad_path.exists());

    let _ = fs::remove_dir_all(&dir);
}

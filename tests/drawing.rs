//! Интеграционные тесты `qc drawing`: SVG-чертёж A4 с тремя видами и штампом,
//! `--hidden`, `--views`, `--scale`, `--json` и ошибки.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-drawing-{}-{tag}-{n}", std::process::id()));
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

fn project_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn parse_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout не JSON: {err}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

/// Проверяет SVG как XML через python3 `xml.etree.ElementTree`.
fn assert_valid_xml(svg: &Path) {
    let script = "import sys, xml.etree.ElementTree as ET; ET.parse(sys.argv[1])";
    match Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(svg)
        .output()
    {
        Ok(output) => assert!(
            output.status.success(),
            "{}: невалидный XML: {}",
            svg.display(),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Без python3 достаточно структурных проверок в тестах.
        }
        Err(err) => panic!("запустить python3: {err}"),
    }
}

/// Точки из `d` видимой части группы вида.
fn view_points(svg: &str, view: &str) -> Vec<(f64, f64)> {
    let marker = format!("id=\"view-{view}\"");
    let start = svg
        .find(&marker)
        .unwrap_or_else(|| panic!("нет группы {view}"));
    let rest = &svg[start..];
    let end = rest.find("</g>").expect("нет конца группы");
    let group = &rest[..end];
    let path_start = group.find("class=\"visible\"").expect("нет видимого пути");
    let path = &group[path_start..];
    let d_start = path.find("d=\"").expect("нет d") + 3;
    let d_end = path[d_start..].find('"').expect("нет конца d") + d_start;
    let mut points = Vec::new();
    for token in path[d_start..d_end].split_whitespace() {
        let coords = token.trim_start_matches(['M', 'L']);
        let (x, y) = coords
            .split_once(',')
            .unwrap_or_else(|| panic!("плохая точка «{token}»"));
        points.push((x.parse::<f64>().expect("x"), y.parse::<f64>().expect("y")));
    }
    points
}

fn bbox(points: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(x, y) in points {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    (min_x, min_y, max_x, max_y)
}

#[test]
fn cube_drawing_has_three_views_xml_and_stamp() {
    let dir = temp_dir("cube");
    let out = dir.join("cube.svg");
    let part = project_path("examples/parts/cube.json");
    let output = run(&["drawing", as_arg(&part), "-o", as_arg(&out), "--json"]);
    assert_exit(&output, 0);
    let json = parse_json(&output);

    assert_eq!(json["command"], "drawing");
    assert_eq!(json["format"], "svg");
    assert_eq!(json["name"], "cube");
    assert_eq!(json["method"], "mesh-silhouette");
    assert_eq!(json["scale"], 1.0);
    assert_eq!(json["scale_label"], "1:1");
    assert_eq!(json["file"], out.display().to_string());
    assert!(json["output"]["bytes"].as_u64().unwrap() > 0);
    assert_eq!(json["views"].as_array().unwrap().len(), 3);
    let names: Vec<&str> = json["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|view| view["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["front", "top", "right"]);
    for view in json["views"].as_array().unwrap() {
        assert_eq!(view["visible_lines"], 4);
        assert_eq!(json["visible_lines"], 12);
    }
    let size = json["size_mm"].as_array().unwrap();
    assert!((size[0].as_f64().unwrap() - 20.0).abs() < 0.01);
    assert!((size[1].as_f64().unwrap() - 20.0).abs() < 0.01);
    assert!((size[2].as_f64().unwrap() - 20.0).abs() < 0.01);
    assert!((json["bbox"]["min"][0].as_f64().unwrap() + 10.0).abs() < 0.01);

    let svg = fs::read_to_string(&out).expect("прочитать SVG");
    assert_valid_xml(&out);
    assert!(svg.starts_with("<?xml"), "нет XML-декларации");
    assert!(svg.contains("width=\"297mm\" height=\"210mm\""));
    assert!(svg.contains("viewBox=\"0 0 297 210\""));
    assert!(svg.contains("id=\"frame\""));
    assert!(svg.contains("id=\"stamp\""));
    assert!(svg.contains("id=\"view-front\""));
    assert!(svg.contains("id=\"view-top\""));
    assert!(svg.contains("id=\"view-right\""));
    assert!(svg.contains("cube"));
    assert!(svg.contains("Габариты: 20.00 × 20.00 × 20.00 мм"));
    assert!(svg.contains("Масштаб 1:1"));
    assert!(svg.contains("Масса:"));
    assert!(
        !svg.contains("stroke-dasharray"),
        "без --hidden скрытых линий нет"
    );

    // Вид спереди куба — квадрат 20×20 мм в масштабе 1:1.
    let points = view_points(&svg, "front");
    let (min_x, min_y, max_x, max_y) = bbox(&points);
    assert!(
        (max_x - min_x - 20.0).abs() < 0.05,
        "ширина {}",
        max_x - min_x
    );
    assert!(
        (max_y - min_y - 20.0).abs() < 0.05,
        "высота {}",
        max_y - min_y
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn drawing_hidden_views_scale_and_iso_flags_work() {
    let dir = temp_dir("flags");
    let out = dir.join("cube.svg");
    let part = project_path("examples/parts/cube.json");
    let output = run(&[
        "drawing",
        as_arg(&part),
        "-o",
        as_arg(&out),
        "--views",
        "front,iso",
        "--scale",
        "2",
        "--hidden",
        "--json",
    ]);
    assert_exit(&output, 0);
    let json = parse_json(&output);
    assert_eq!(json["hidden"], true);
    assert_eq!(json["scale"], 2.0);
    assert_eq!(json["scale_label"], "2:1");
    let names: Vec<&str> = json["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|view| view["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["front", "iso"]);
    assert_eq!(json["hidden_lines"], 7);
    assert_eq!(json["visible_lines"], 13);

    let svg = fs::read_to_string(&out).expect("прочитать SVG");
    assert_valid_xml(&out);
    assert!(svg.contains("id=\"view-front\""));
    assert!(svg.contains("id=\"view-iso\""));
    assert!(!svg.contains("id=\"view-top\""));
    assert!(svg.contains("class=\"hidden\""));
    assert!(svg.contains("stroke-dasharray"));
    // Масштаб 2:1: квадрат спереди 40×40 мм на листе.
    let points = view_points(&svg, "front");
    let (min_x, min_y, max_x, max_y) = bbox(&points);
    assert!((max_x - min_x - 40.0).abs() < 0.05);
    assert!((max_y - min_y - 40.0).abs() < 0.05);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn plate_hole_has_more_lines_and_hidden_option() {
    let dir = temp_dir("plate");
    let cube_out = dir.join("cube.svg");
    let cube_part = project_path("examples/parts/cube.json");
    let cube = run(&[
        "drawing",
        as_arg(&cube_part),
        "-o",
        as_arg(&cube_out),
        "--json",
    ]);
    assert_exit(&cube, 0);
    let cube_json = parse_json(&cube);

    let plate_part = project_path("examples/parts/plate_hole.json");
    let plate_out = dir.join("plate.svg");
    let plate = run(&[
        "drawing",
        as_arg(&plate_part),
        "-o",
        as_arg(&plate_out),
        "--json",
    ]);
    assert_exit(&plate, 0);
    let plate_json = parse_json(&plate);
    assert!(
        plate_json["visible_lines"].as_u64().unwrap()
            > cube_json["visible_lines"].as_u64().unwrap(),
        "у пластины с отверстием должно быть больше линий: {} vs {}",
        plate_json["visible_lines"],
        cube_json["visible_lines"]
    );
    // Вид сверху пластины 80×60 с кругом отверстия.
    let top = plate_json["views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["name"] == "top")
        .unwrap();
    assert!(top["visible_lines"].as_u64().unwrap() > 8);
    let svg = fs::read_to_string(&plate_out).expect("прочитать SVG");
    assert_valid_xml(&plate_out);
    assert!(svg.contains("plate_hole"));
    assert!(svg.contains("Габариты: 80.00 × 60.00 × 2.00 мм"));

    let plate_hidden_out = dir.join("plate_hidden.svg");
    let plate_hidden = run(&[
        "drawing",
        as_arg(&plate_part),
        "-o",
        as_arg(&plate_hidden_out),
        "--hidden",
        "--json",
    ]);
    assert_exit(&plate_hidden, 0);
    let hidden_json = parse_json(&plate_hidden);
    assert!(hidden_json["hidden_lines"].as_u64().unwrap() > 0);
    assert!(
        hidden_json["lines"].as_u64().unwrap() > plate_json["lines"].as_u64().unwrap(),
        "--hidden должен добавлять линии"
    );
    let hidden_svg = fs::read_to_string(&plate_hidden_out).expect("прочитать SVG");
    assert!(hidden_svg.contains("class=\"hidden\""));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn flange_drawing_shows_material_mass_and_hidden_dashes() {
    let dir = temp_dir("flange");
    let out = dir.join("flange.svg");
    let part = project_path("examples/parts/flange.json");
    let output = run(&[
        "drawing",
        as_arg(&part),
        "-o",
        as_arg(&out),
        "--hidden",
        "--json",
    ]);
    assert_exit(&output, 0);
    let json = parse_json(&output);
    assert_eq!(json["name"], "flange");
    assert_eq!(json["hidden"], true);
    assert!(json["hidden_lines"].as_u64().unwrap() > 0);
    // Фланец Ø80×10: масштаб 1:1, три вида.
    assert_eq!(json["scale"], 1.0);
    assert_eq!(json["views"].as_array().unwrap().len(), 3);
    let mass = json["mass_g"].as_f64().unwrap();
    assert!((mass - 352.166).abs() < 0.5, "масса {mass}");

    let svg = fs::read_to_string(&out).expect("прочитать SVG");
    assert_valid_xml(&out);
    assert!(svg.contains("flange"));
    assert!(svg.contains("Габариты: 80.00 × 80.00 × 10.00 мм"));
    assert!(svg.contains("Масса: 352.17 г"));
    assert!(svg.contains("stroke-dasharray"));
    // Группы видов со своими подписями.
    for (id, title) in [
        ("view-front", "Спереди"),
        ("view-top", "Сверху"),
        ("view-right", "Справа"),
    ] {
        assert!(svg.contains(&format!("id=\"{id}\"")), "нет {id}");
        assert!(svg.contains(title), "нет подписи {title}");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn drawing_reports_model_view_and_scale_errors() {
    let dir = temp_dir("errors");
    let broken = dir.join("broken.json");
    fs::write(&broken, "{ not json").expect("записать битый JSON");
    let out = dir.join("broken.svg");
    let output = run(&["drawing", as_arg(&broken), "-o", as_arg(&out)]);
    assert_exit(&output, 2);
    assert!(!out.exists(), "при ошибке модели SVG не должен создаваться");

    let cube = project_path("examples/parts/cube.json");
    let bad_view = run(&[
        "drawing",
        as_arg(&cube),
        "-o",
        as_arg(&dir.join("bad.svg")),
        "--views",
        "front,banana",
    ]);
    assert_exit(&bad_view, 2);
    assert!(
        String::from_utf8_lossy(&bad_view.stderr).contains("--views"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_view.stderr)
    );

    let bad_scale = run(&[
        "drawing",
        as_arg(&cube),
        "-o",
        as_arg(&dir.join("bad_scale.svg")),
        "--scale",
        "0",
    ]);
    assert_exit(&bad_scale, 2);
    assert!(
        String::from_utf8_lossy(&bad_scale.stderr).contains("--scale"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_scale.stderr)
    );

    let missing = run(&[
        "drawing",
        as_arg(&dir.join("nope.json")),
        "-o",
        as_arg(&dir.join("missing.svg")),
    ]);
    assert_exit(&missing, 4);

    let _ = fs::remove_dir_all(&dir);
}

//! Интеграционные тесты печати: экспорт 3MF и `qc check-print`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::check::check_mesh;
use qubite_cad::error::CadError;
use qubite_cad::io::{export_stl, tessellate_mesh};
use qubite_cad::kernel::make_box;
use qubite_cad::threemf::{export_3mf, export_3mf_parts};

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-print-{}-{tag}-{n}", std::process::id()));
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

fn cube_20() -> cadrum::Solid {
    make_box([20.0, 20.0, 20.0], [0.0, 0.0, 0.0]).expect("куб 20³ должен строиться")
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

/// Вытаскивает XML модели из несжатого 3MF (stored: XML лежит как есть).
fn model_xml(archive: &[u8]) -> String {
    let text = String::from_utf8_lossy(archive).into_owned();
    let start = text.find("<model").expect("в 3MF нет <model");
    let end = text.rfind("</model>").expect("в 3MF нет </model>") + "</model>".len();
    text[start..end].to_string()
}

/// Мини-разбор XML модели: вершины и треугольники (индексы) первого объекта.
fn parse_model(xml: &str) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
    let mut vertices = Vec::new();
    for line in xml.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("<vertex ") {
            let x = attr_f64(rest, "x");
            let y = attr_f64(rest, "y");
            let z = attr_f64(rest, "z");
            vertices.push([x, y, z]);
        }
    }
    let mut triangles = Vec::new();
    for line in xml.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("<triangle ") {
            let v1 = attr_u32(rest, "v1");
            let v2 = attr_u32(rest, "v2");
            let v3 = attr_u32(rest, "v3");
            triangles.push([v1, v2, v3]);
        }
    }
    (vertices, triangles)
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

fn attr_f64(line: &str, name: &str) -> f64 {
    attr_value(line, name)
        .parse()
        .unwrap_or_else(|err| panic!("плохое число в {name}: {err}"))
}

fn attr_u32(line: &str, name: &str) -> u32 {
    attr_value(line, name)
        .parse()
        .unwrap_or_else(|err| panic!("плохой индекс в {name}: {err}"))
}

fn signed_volume(vertices: &[[f64; 3]], triangles: &[[u32; 3]]) -> f64 {
    let mut volume = 0.0;
    for t in triangles {
        let a = vertices[t[0] as usize];
        let b = vertices[t[1] as usize];
        let c = vertices[t[2] as usize];
        volume += (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
    }
    volume
}

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

#[test]
fn export_3mf_cube_package_structure_and_volume() {
    let dir = temp_dir("3mf");
    let path = dir.join("cube.3mf");
    let stl_path = dir.join("cube.stl");
    let cube = cube_20();

    let stats = export_3mf(&cube, "cube", &path, 0.05).expect("export_3mf failed");
    export_stl(&cube, &stl_path, 0.05).expect("export_stl failed");

    let bytes = fs::read(&path).expect("3mf не найден");
    assert_eq!(&bytes[..4], b"PK\x03\x04", "нет сигнатуры ZIP local header");

    let text = String::from_utf8_lossy(&bytes);
    // Имена файлов пакета лежат в Central Directory (stored, без сжатия).
    assert!(text.contains("[Content_Types].xml"));
    assert!(text.contains("_rels/.rels"));
    assert!(text.contains("3D/3dmodel.model"));

    let xml = model_xml(&bytes);
    assert!(xml.contains("<model"), "нет <model");
    assert!(xml.contains("unit=\"millimeter\""), "нет unit=millimeter");
    assert!(xml.contains("<resources>"));
    assert!(xml.contains("<mesh>"));
    assert!(xml.contains("<vertices>"));
    assert!(xml.contains("<triangles>"));
    assert!(xml.contains("<build>"));
    assert!(xml.contains("<item objectid=\"1\"/>"));

    let (vertices, triangles) = parse_model(&xml);
    assert!(!vertices.is_empty(), "в 3MF нет вершин");
    let tri_tag_count = count_occurrences(&xml, "<triangle ");
    assert_eq!(tri_tag_count, triangles.len());
    assert!(tri_tag_count > 0, "в 3MF нет треугольников");

    // Число треугольников совпадает с STL того же допуска.
    let stl = fs::read(&stl_path).expect("stl не найден");
    let mut count_bytes = [0u8; 4];
    count_bytes.copy_from_slice(&stl[80..84]);
    let stl_triangles = u32::from_le_bytes(count_bytes) as usize;
    assert_eq!(
        triangles.len(),
        stl_triangles,
        "3MF и STL дали разное число треугольников"
    );
    assert_eq!(stats.triangles, triangles.len());

    // Знаковый объём сетки 20³ ≈ 8000 мм³, обход наружу (> 0).
    let volume = signed_volume(&vertices, &triangles);
    assert!(volume > 0.0, "обход сетки не наружу: объём {volume}");
    assert!(
        (volume - 8000.0).abs() / 8000.0 < 0.01,
        "объём сетки {volume} не ≈ 8000"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_3mf_parts_makes_four_objects_with_transforms() {
    let dir = temp_dir("3mf-parts");
    let path = dir.join("cube4.3mf");
    let cube = cube_20();

    let stats = export_3mf_parts(&cube, "cube", &path, 0.05, 4, 5.0, true)
        .expect("export_3mf_parts failed");
    assert_eq!(stats.objects, 4);

    let bytes = fs::read(&path).expect("3mf не найден");
    let xml = model_xml(&bytes);
    assert_eq!(count_occurrences(&xml, "<object "), 4);
    assert_eq!(count_occurrences(&xml, "<item "), 4);
    assert_eq!(count_occurrences(&xml, "type=\"model\""), 4);
    assert!(xml.contains("name=\"cube\""));
    assert!(xml.contains("name=\"cube_2\""));
    assert!(xml.contains("name=\"cube_3\""));
    assert!(xml.contains("name=\"cube_4\""));
    // Сетка 2×2 с шагом 20 + 5 = 25 мм.
    assert!(
        xml.contains("transform=\"1 0 0 0 1 0 0 0 1 25 25 0\""),
        "нет transform для последней копии"
    );

    // Копии стоят на столе: min_z = 0 у каждого объекта.
    let (vertices, _) = parse_model(&xml);
    let min_z = vertices.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
    assert!(min_z.abs() < 1e-6, "min_z = {min_z}, ожидалось 0");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_3mf_place_on_bed_does_not_shift_x() {
    let dir = temp_dir("3mf-place-x");
    let path = dir.join("asym.3mf");
    // Асимметричная деталь: x∈[100,120], y∈[-5,5], z∈[-10,10].
    let solid = make_box([20.0, 10.0, 20.0], [110.0, 0.0, 0.0]).expect("бокс");

    export_3mf_parts(&solid, "asym", &path, 0.05, 1, 5.0, true).expect("export_3mf_parts failed");
    let bytes = fs::read(&path).expect("3mf не найден");
    let xml = model_xml(&bytes);
    let (vertices, _) = parse_model(&xml);

    let min_x = vertices.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
    let max_x = vertices
        .iter()
        .map(|v| v[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = vertices.iter().map(|v| v[1]).fold(f64::INFINITY, f64::min);
    let max_y = vertices
        .iter()
        .map(|v| v[1])
        .fold(f64::NEG_INFINITY, f64::max);
    let min_z = vertices.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);

    assert!(
        (min_x - 100.0).abs() < 1e-6,
        "min_x сдвинулся: {min_x} (ожидалось 100)"
    );
    assert!(
        (max_x - 120.0).abs() < 1e-6,
        "max_x сдвинулся: {max_x} (ожидалось 120)"
    );
    assert!((min_y + 5.0).abs() < 1e-6, "min_y = {min_y}");
    assert!((max_y - 5.0).abs() < 1e-6, "max_y = {max_y}");
    assert!(min_z.abs() < 1e-6, "min_z = {min_z}, ожидалось 0");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_3mf_rejects_bad_tolerance_and_parts() {
    let dir = temp_dir("3mf-bad");
    let cube = cube_20();
    let path = dir.join("bad.3mf");

    for tolerance in [0.0, -1.0, f64::NAN] {
        let err = export_3mf(&cube, "cube", &path, tolerance).expect_err("плохой допуск");
        assert!(matches!(err, CadError::InvalidParameter(_)), "{err:?}");
        assert!(!path.exists(), "файл не должен создаваться");
    }
    let err = export_3mf_parts(&cube, "cube", &path, 0.05, 0, 5.0, false).expect_err("parts=0");
    assert!(matches!(err, CadError::InvalidParameter(_)), "{err:?}");
    let err = export_3mf_parts(&cube, "cube", &path, 0.05, 501, 5.0, false).expect_err("parts>500");
    assert!(matches!(err, CadError::InvalidParameter(_)), "{err:?}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_mesh_cube_ok_and_holed_fail() {
    let cube = cube_20();
    let mesh = tessellate_mesh(&cube, 0.05).expect("тесселяция");

    let report = check_mesh(&mesh.positions, &mesh.indices, Some(cube.volume()));
    assert!(report.ok, "куб должен быть ок: {report:?}");
    assert_eq!(report.open_edges, 0);
    assert_eq!(report.non_manifold_edges, 0);
    assert_eq!(report.degenerate_triangles, 0);
    assert_eq!(report.winding, "outward");
    assert!((report.mesh_volume_mm3 - 8000.0).abs() / 8000.0 < 0.01);

    // Искусственная дыра: убираем один треугольник → 3 открытых ребра.
    let holey: Vec<u32> = mesh.indices[..mesh.indices.len() - 3].to_vec();
    let broken = check_mesh(&mesh.positions, &holey, Some(cube.volume()));
    assert!(!broken.ok, "сетка с дырой должна провалиться");
    assert_eq!(broken.open_edges, 3, "дыра должна дать 3 открытых ребра");
}

#[test]
fn cli_export_3mf_writes_archive() {
    let dir = temp_dir("cli-3mf");
    let part = project_path("examples/parts/cube.json");
    let out = dir.join("cube.3mf");

    let output = run(&[
        "export",
        as_arg(&part),
        "-f",
        "3mf",
        "-o",
        as_arg(&out),
        "--json",
    ]);
    assert_exit(&output, 0);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["format"].as_str(), Some("3mf"));
    assert_eq!(value["objects"].as_u64(), Some(1));

    let bytes = fs::read(&out).expect("3mf не найден");
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    let xml = model_xml(&bytes);
    assert!(xml.contains("<mesh>"));
    assert!(xml.contains("name=\"cube\""));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_export_3mf_parts_json_reports_objects() {
    let dir = temp_dir("cli-3mf-parts");
    let part = project_path("examples/parts/cube.json");
    let out = dir.join("cube4.3mf");

    let output = run(&[
        "export",
        as_arg(&part),
        "-f",
        "3mf",
        "--parts",
        "4",
        "--place-on-bed",
        "-o",
        as_arg(&out),
        "--json",
    ]);
    assert_exit(&output, 0);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["objects"].as_u64(), Some(4));
    assert_eq!(value["place_on_bed"], serde_json::Value::Bool(true));
    assert_eq!(value["format"].as_str(), Some("3mf"));

    let bytes = fs::read(&out).expect("3mf не найден");
    let xml = model_xml(&bytes);
    assert_eq!(count_occurrences(&xml, "<object "), 4);
    assert_eq!(count_occurrences(&xml, "<item "), 4);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_export_stl_rejects_parts() {
    let dir = temp_dir("cli-stl-parts");
    let part = project_path("examples/parts/cube.json");
    let out = dir.join("cube.stl");

    let output = run(&[
        "export",
        as_arg(&part),
        "-f",
        "stl",
        "--parts",
        "2",
        "-o",
        as_arg(&out),
    ]);
    assert_exit(&output, 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_export_stl_ascii_and_binary_header_name() {
    let dir = temp_dir("cli-stl-ascii");
    let part = project_path("examples/parts/cube.json");
    let ascii_path = dir.join("cube-ascii.stl");
    let bin_path = dir.join("cube-bin.stl");

    let ascii = run(&[
        "export",
        as_arg(&part),
        "-f",
        "stl",
        "--stl-ascii",
        "-o",
        as_arg(&ascii_path),
    ]);
    assert_exit(&ascii, 0);
    let text = fs::read_to_string(&ascii_path).expect("ascii stl не читается");
    assert!(text.starts_with("solid cube\n"), "нет заголовка solid cube");
    assert!(text.contains("facet normal"));
    assert!(text.trim_end().ends_with("endsolid cube"));
    let facets = text.matches("endfacet").count();
    assert!(facets >= 12, "ожидалось >= 12 граней, получено {facets}");

    let binary = run(&[
        "export",
        as_arg(&part),
        "-f",
        "stl",
        "-o",
        as_arg(&bin_path),
    ]);
    assert_exit(&binary, 0);
    let bytes = fs::read(&bin_path).expect("binary stl не читается");
    assert!(bytes.len() > 84);
    assert_eq!(&bytes[..4], b"cube", "имя модели не в 80-байтном заголовке");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_check_print_cube_json_ok() {
    let part = project_path("examples/parts/cube.json");
    let output = run(&["check-print", as_arg(&part), "--json"]);
    assert_exit(&output, 0);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["command"].as_str(), Some("check-print"));
    assert_eq!(value["ok"], serde_json::Value::Bool(true));
    let verdict = value["verdict"].as_str().expect("verdict");
    assert!(
        verdict == "ok" || verdict == "warning",
        "неожиданный вердикт: {verdict}"
    );
    let mesh = &value["checks"]["mesh"];
    assert_eq!(mesh["open_edges"].as_u64(), Some(0));
    assert_eq!(mesh["non_manifold_edges"].as_u64(), Some(0));
    assert!(mesh["triangles"].as_u64().unwrap_or(0) > 0);
    assert!(mesh["mesh_volume_mm3"].as_f64().unwrap_or(0.0) > 7900.0);
    let size = &value["checks"]["size"];
    assert_eq!(size["fits_bed"], serde_json::Value::Bool(true));
    for axis in 0..3 {
        let v = size["size_mm"][axis].as_f64().unwrap_or(0.0);
        assert!((v - 20.0).abs() < 0.01, "габарит по оси {axis}: {v}");
    }

    let human = run(&["check-print", as_arg(&part)]);
    assert_exit(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("сетка:"), "нет строки сетки:\n{stdout}");
    assert!(stdout.contains("манифолд"), "нет слова манифолд:\n{stdout}");
}

#[test]
fn cli_check_print_bed_too_small_exits_5() {
    let part = project_path("examples/parts/cube.json");
    let output = run(&["check-print", as_arg(&part), "--bed", "10x10x10", "--json"]);
    assert_exit(&output, 5);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout должен быть JSON");
    assert_eq!(value["verdict"].as_str(), Some("fail"));
    assert_eq!(value["ok"], serde_json::Value::Bool(false));
    assert_eq!(
        value["checks"]["size"]["fits_bed"],
        serde_json::Value::Bool(false)
    );
    assert!(!value["errors"].as_array().unwrap_or(&vec![]).is_empty());
}

#[test]
fn cli_check_print_broken_json_exits_2() {
    let dir = temp_dir("cli-check-bad");
    let path = dir.join("broken.json");
    fs::write(&path, "{ \"name\": \"broken\", \"features\": [").expect("записать битый JSON");

    let output = run(&["check-print", as_arg(&path)]);
    assert!(!output.stderr.is_empty(), "ошибка должна попасть в stderr");
    assert_exit(&output, 2);

    let _ = fs::remove_dir_all(&dir);
}

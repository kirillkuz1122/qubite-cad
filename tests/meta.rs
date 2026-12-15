//! T-616: метаданные материала (`Material`/`Density`) в 3MF.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::kernel::make_box;
use qubite_cad::threemf::{export_3mf, export_3mf_parts_with_meta};

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-meta-{}-{tag}-{n}", std::process::id()));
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

/// Вытаскивает XML модели из несжатого 3MF (stored: XML лежит как есть).
fn model_xml(archive: &[u8]) -> String {
    let text = String::from_utf8_lossy(archive).into_owned();
    let start = text.find("<model").expect("в 3MF нет <model");
    let end = text.rfind("</model>").expect("в 3MF нет </model>") + "</model>".len();
    text[start..end].to_string()
}

#[test]
fn export_3mf_with_meta_writes_material_and_density() {
    let dir = temp_dir("api");
    let cube = make_box([20.0, 20.0, 20.0], [0.0, 0.0, 0.0]).expect("куб строится");

    let plain_path = dir.join("plain.3mf");
    export_3mf(&cube, "cube", &plain_path, 0.05).expect("export_3mf");

    let meta_path = dir.join("meta.3mf");
    let stats = export_3mf_parts_with_meta(
        &cube,
        "cube",
        &meta_path,
        0.05,
        1,
        5.0,
        false,
        &[("Material", "petg"), ("Density", "1.27")],
    )
    .expect("export_3mf_parts_with_meta");
    assert_eq!(stats.objects, 1);

    let meta_xml = model_xml(&fs::read(&meta_path).expect("3mf"));
    assert!(meta_xml.contains("<metadata name=\"Application\">Qubite CAD</metadata>"));
    assert!(meta_xml.contains("<metadata name=\"Material\">petg</metadata>"));
    assert!(meta_xml.contains("<metadata name=\"Density\">1.27</metadata>"));

    let plain_xml = model_xml(&fs::read(&plain_path).expect("3mf"));
    assert!(!plain_xml.contains("name=\"Material\""));
    assert!(!plain_xml.contains("name=\"Density\""));

    // Пустой список метаданных не меняет файл ни на байт.
    let empty_path = dir.join("empty.3mf");
    export_3mf_parts_with_meta(&cube, "cube", &empty_path, 0.05, 1, 5.0, false, &[])
        .expect("export_3mf_parts_with_meta empty");
    assert_eq!(
        fs::read(&plain_path).expect("plain"),
        fs::read(&empty_path).expect("empty")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_export_3mf_material_flag_adds_metadata() {
    let dir = temp_dir("cli-flag");
    let part = project_path("examples/parts/cube.json");
    let out = dir.join("cube.3mf");

    let output = run(&[
        "export",
        as_arg(&part),
        "-f",
        "3mf",
        "--material",
        "petg",
        "-o",
        as_arg(&out),
    ]);
    assert_exit(&output, 0);

    let xml = model_xml(&fs::read(&out).expect("3mf не найден"));
    assert!(xml.contains("<metadata name=\"Material\">petg</metadata>"));
    assert!(xml.contains("<metadata name=\"Density\">1.27</metadata>"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_export_3mf_material_from_part_json() {
    let dir = temp_dir("cli-json");
    let value: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(project_path("examples/parts/cube.json")).unwrap(),
    )
    .unwrap();
    let mut value = value;
    value["material"] = serde_json::json!({ "id": "pla" });
    let part = dir.join("cube_pla.json");
    fs::write(&part, serde_json::to_string(&value).unwrap()).expect("записать part.json");
    let out = dir.join("cube_pla.3mf");

    let output = run(&["export", as_arg(&part), "-f", "3mf", "-o", as_arg(&out)]);
    assert_exit(&output, 0);

    let xml = model_xml(&fs::read(&out).expect("3mf не найден"));
    assert!(xml.contains("<metadata name=\"Material\">pla</metadata>"));
    assert!(xml.contains("<metadata name=\"Density\">1.24</metadata>"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_export_3mf_without_material_keeps_old_output() {
    let dir = temp_dir("cli-plain");
    let part = project_path("examples/parts/cube.json");
    let out = dir.join("cube.3mf");

    let output = run(&["export", as_arg(&part), "-f", "3mf", "-o", as_arg(&out)]);
    assert_exit(&output, 0);

    let xml = model_xml(&fs::read(&out).expect("3mf не найден"));
    assert!(!xml.contains("name=\"Material\""));
    assert!(!xml.contains("name=\"Density\""));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_export_3mf_unknown_material_exits_2() {
    let dir = temp_dir("cli-unknown");
    let part = project_path("examples/parts/cube.json");
    let out = dir.join("cube.3mf");

    let output = run(&[
        "export",
        as_arg(&part),
        "-f",
        "3mf",
        "--material",
        "unobtanium",
        "-o",
        as_arg(&out),
    ]);
    assert_exit(&output, 2);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("неизвестный материал"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

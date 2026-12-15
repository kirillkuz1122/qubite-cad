//! Явный диапазон CLI не должен выдавать частичную геометрию за полную.

use std::{fs, path::PathBuf, process::Command};

#[test]
fn explicit_prefix_measure_and_print_fail_on_active_broken_feature() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("strict-prefix-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let model = dir.join("part.json");
    fs::write(
        &model,
        r#"{
        "schema_version": 2, "name": "Box", "units": "mm",
        "rollback": 1,
        "features": [
            {"id": 1, "type": "box", "size": [10,10,10], "mode": "add"},
            {"id": 2, "type": "fillet_all", "radius": 100}
        ]
    }"#,
    )
    .unwrap();
    let binary = env!("CARGO_BIN_EXE_qubite-cad");
    let measure = |last: &str| {
        Command::new(binary)
            .arg("measure")
            .arg(&model)
            .args(["--through", last, "--json"])
            .output()
            .unwrap()
    };
    let correct = measure("0");
    assert!(correct.status.success(), "{correct:?}");
    let report: serde_json::Value = serde_json::from_slice(&correct.stdout).unwrap();
    assert!((report["volume_mm3"].as_f64().unwrap() - 1000.0).abs() <= 1e-8);
    let broken = measure("1");
    assert_eq!(broken.status.code(), Some(3), "{broken:?}");
    assert!(broken.stdout.is_empty());

    let target = dir.join("print");
    let print = |last: &str| {
        Command::new(binary)
            .arg("print")
            .arg(&model)
            .arg("-o")
            .arg(&target)
            .args(["--through", last, "--no-slice", "--json"])
            .output()
            .unwrap()
    };
    assert!(!target.exists());
    let broken = print("1");
    assert_eq!(broken.status.code(), Some(5), "{broken:?}");
    assert!(!target.exists());
    let correct = print("0");
    assert!(correct.status.success(), "{correct:?}");
    let report = target.join("report.json");
    let original = fs::read(&report).unwrap();
    assert!(target.join("part.3mf").is_file());
    assert_eq!(print("1").status.code(), Some(5));
    assert_eq!(fs::read(report).unwrap(), original);
}

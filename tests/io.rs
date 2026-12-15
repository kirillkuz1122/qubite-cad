//! Интеграционные тесты экспорта STEP/STL.

use std::path::{Path, PathBuf};

use cadrum::Solid;

use qubite_cad::error::CadError;
use qubite_cad::io::{export_step, export_stl};
use qubite_cad::kernel::make_box;

/// Единичный куб [0,1]^3 через ядро.
fn unit_cube() -> Solid {
    make_box([1.0, 1.0, 1.0], [0.5, 0.5, 0.5]).expect("единичный куб должен строиться")
}

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("qc-io-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
}

#[test]
fn export_step_writes_parseable_file() {
    let dir = scratch_dir("step");
    let path = dir.join("cube.step");
    let cube = unit_cube();

    export_step(&cube, &path).expect("export_step failed");

    let meta = std::fs::metadata(&path).expect("step file not found");
    assert!(meta.is_file());
    assert!(meta.len() > 0, "step file is empty");
    println!("step size: {} bytes", meta.len());

    let step_string = std::fs::read_to_string(&path).expect("step file is not utf-8");
    assert!(
        step_string.starts_with("ISO-10303-21;"),
        "bad step preamble"
    );
    assert!(
        step_string.contains("MANIFOLD_SOLID_BREP")
            || step_string.contains("ADVANCED_BREP_SHAPE_REPRESENTATION"),
        "no brep representation in step file"
    );

    // Файл должен читаться обратно и содержать непустой список тел.
    let mut reader = std::fs::File::open(&path).expect("reopen step file");
    let solids = qubite_cad::io::read_step(&mut reader).expect("step file does not read back");
    assert!(!solids.is_empty(), "step file contains no solids");
    assert_eq!(solids.len(), 1);
    assert!(
        (solids[0].volume() - 1.0).abs() <= 1e-9,
        "volume changed after STEP round-trip: {}",
        solids[0].volume()
    );
}

#[test]
fn parallel_step_roundtrips_preserve_independent_geometry() {
    let dir = scratch_dir("step-parallel");
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for i in 1..=4 {
            let path = dir.join(format!("body-{i}.step"));
            let start = &start;
            scope.spawn(move || {
                start.wait();
                let side = f64::from(i);
                let body = make_box([side; 3], [0.0; 3]).unwrap();
                for _ in 0..3 {
                    export_step(&body, &path).unwrap();
                    let mut reader = std::fs::File::open(&path).unwrap();
                    let bodies = qubite_cad::io::read_step(&mut reader).unwrap();
                    assert_eq!(bodies.len(), 1);
                    assert!((bodies[0].volume() - side.powi(3)).abs() <= 1e-8);
                }
            });
        }
    });
    assert!(temp_entries(&dir).is_empty());
}

#[test]
fn export_stl_writes_binary_mesh() {
    let dir = scratch_dir("stl");
    let path = dir.join("cube.stl");
    let cube = unit_cube();

    export_stl(&cube, &path, 0.01).expect("export_stl failed");

    let bytes = std::fs::read(&path).expect("stl file not found");
    println!("stl size: {} bytes", bytes.len());
    assert!(bytes.len() > 84, "stl file is too small: {}", bytes.len());
    assert!(
        !bytes.starts_with(b"solid"),
        "stl file should be binary, not ascii"
    );

    let mut count_bytes = [0u8; 4];
    count_bytes.copy_from_slice(&bytes[80..84]);
    let triangles = u32::from_le_bytes(count_bytes) as usize;
    println!("stl triangles: {triangles}");
    assert!(triangles > 0, "stl contains no triangles");
    assert_eq!(
        bytes.len(),
        84 + 50 * triangles,
        "binary stl size does not match its triangle count"
    );
    // Куб из шести плоских граней: минимум по два треугольника на грань.
    assert!(triangles >= 12, "cube mesh is unexpectedly coarse");
}

#[test]
fn export_stl_rejects_non_positive_tolerance() {
    let dir = scratch_dir("stl-tol");
    let cube = unit_cube();

    for tolerance in [0.0, -1.0, f64::NEG_INFINITY, f64::NAN] {
        let path = dir.join("bad.stl");
        let err = export_stl(&cube, &path, tolerance).expect_err("tolerance must be rejected");
        assert!(
            matches!(err, CadError::InvalidParameter(_)),
            "unexpected error for tolerance {tolerance}: {err:?}"
        );
        assert!(!path.exists(), "no file must be written on bad tolerance");
    }
}

#[test]
fn export_creates_missing_parent_directories() {
    let dir = scratch_dir("mkdir");
    let nested = dir.join("deep").join("nested").join("out");
    assert!(!nested.exists());

    export_step(&unit_cube(), &nested.join("cube.step")).expect("export_step failed");
    export_stl(&unit_cube(), &nested.join("cube.stl"), 0.05).expect("export_stl failed");

    assert!(nested.is_dir(), "parent directories were not created");
    assert!(nested.join("cube.step").is_file());
    assert!(nested.join("cube.stl").is_file());
}

/// Имена временных файлов (`*.tmp-*`), оставшиеся в каталоге.
fn temp_entries(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect()
}

#[test]
fn export_step_failure_leaves_no_partial_or_temp() {
    let dir = scratch_dir("step-fail");
    let target = dir.join("blocked.step");
    std::fs::create_dir(&target).expect("каталог-цель");

    let err = export_step(&unit_cube(), &target)
        .expect_err("rename поверх каталога должен вернуть ошибку");
    assert!(
        matches!(err, CadError::Io { .. }),
        "неожиданная ошибка: {err:?}"
    );
    assert!(target.is_dir(), "цель не должна подменяться файлом");
    assert!(
        temp_entries(&dir).is_empty(),
        "после ошибки остались temp: {:?}",
        temp_entries(&dir)
    );
    let entries: Vec<String> = std::fs::read_dir(&dir)
        .expect("read_dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["blocked.step".to_string()]);
}

#[test]
fn export_stl_failure_leaves_no_partial_or_temp() {
    let dir = scratch_dir("stl-fail");
    let target = dir.join("blocked.stl");
    std::fs::create_dir(&target).expect("каталог-цель");

    let err = export_stl(&unit_cube(), &target, 0.05)
        .expect_err("rename поверх каталога должен вернуть ошибку");
    assert!(
        matches!(err, CadError::Io { .. }),
        "неожиданная ошибка: {err:?}"
    );
    assert!(target.is_dir(), "цель не должна подменяться файлом");
    assert!(
        temp_entries(&dir).is_empty(),
        "после ошибки остались temp: {:?}",
        temp_entries(&dir)
    );
    let entries: Vec<String> = std::fs::read_dir(&dir)
        .expect("read_dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["blocked.stl".to_string()]);
}

#[test]
fn export_stl_ascii_failure_leaves_no_partial_or_temp() {
    let dir = scratch_dir("stl-ascii-fail");
    let target = dir.join("blocked.stl");
    std::fs::create_dir(&target).expect("каталог-цель");

    let err = qubite_cad::io::export_stl_ascii(&unit_cube(), "cube", &target, 0.05)
        .expect_err("rename поверх каталога должен вернуть ошибку");
    assert!(
        matches!(err, CadError::Io { .. }),
        "неожиданная ошибка: {err:?}"
    );
    assert!(target.is_dir());
    assert!(
        temp_entries(&dir).is_empty(),
        "после ошибки остались temp: {:?}",
        temp_entries(&dir)
    );
}

#[test]
fn export_stl_error_keeps_existing_target_intact() {
    let dir = scratch_dir("stl-keep");
    let path = dir.join("cube.stl");
    std::fs::write(&path, b"old").expect("записать старый файл");

    let err = export_stl(&unit_cube(), &path, 0.0).expect_err("tolerance=0 должен отвергаться");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "неожиданная ошибка: {err:?}"
    );
    assert_eq!(
        std::fs::read(&path).expect("прочитать цель"),
        b"old",
        "существующий файл не должен меняться при ошибке"
    );
    assert!(temp_entries(&dir).is_empty());
}

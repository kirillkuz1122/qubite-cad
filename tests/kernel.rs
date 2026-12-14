//! Интеграционные тесты примитивов ядра: размеры, позиционирование и валидация.

use std::path::{Path, PathBuf};

use cadrum::{Solid, Step};

use qubite_cad::error::CadError;
use qubite_cad::io::export_step;
use qubite_cad::kernel::{make_box, make_cone, make_cylinder, make_sphere};

/// Габаритный ящик тела: `(min, max)`.
fn bounds(solid: &Solid) -> ([f64; 3], [f64; 3]) {
    let [min, max] = solid.bounding_box();
    ([min.x, min.y, min.z], [max.x, max.y, max.z])
}

/// Сравнение габаритов с ожидаемыми в пределах допуска.
fn assert_bounds(solid: &Solid, expected_min: [f64; 3], expected_max: [f64; 3], tol: f64) {
    let (min, max) = bounds(solid);
    for i in 0..3 {
        assert!(
            (min[i] - expected_min[i]).abs() <= tol,
            "min[{i}] = {}, ожидалось {} (допуск {tol})",
            min[i],
            expected_min[i]
        );
        assert!(
            (max[i] - expected_max[i]).abs() <= tol,
            "max[{i}] = {}, ожидалось {} (допуск {tol})",
            max[i],
            expected_max[i]
        );
    }
}

/// Проверка объёма тела: геометрия построена правильно, а не просто непустая.
fn assert_volume(solid: &Solid, expected: f64, tol: f64) {
    let actual = solid.volume();
    assert!(
        (actual - expected).abs() <= tol,
        "объём {actual}, ожидалось {expected} (допуск {tol})"
    );
}

fn is_invalid_parameter<T: std::fmt::Debug>(result: Result<T, CadError>) -> bool {
    match result {
        Err(CadError::InvalidParameter(_)) => true,
        other => panic!("ожидалась CadError::InvalidParameter, получено {other:?}"),
    }
}

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-kernel-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
}

#[test]
fn box_builds_at_given_center() {
    let solid = make_box([2.0, 1.5, 0.8], [10.0, -3.0, 2.0]).expect("box должен строиться");

    assert_eq!(solid.iter_face().count(), 6, "у параллелепипеда 6 граней");
    assert_eq!(solid.iter_edge().count(), 12, "у параллелепипеда 12 рёбер");
    // at — центр габаритной области.
    assert_bounds(&solid, [9.0, -3.75, 1.6], [11.0, -2.25, 2.4], 1e-6);
    assert_volume(&solid, 2.0 * 1.5 * 0.8, 1e-6);
}

#[test]
fn cylinder_builds_on_base_center() {
    let solid = make_cylinder(1.0, 2.0, 32, [5.0, 5.0, 1.0]).expect("cylinder должен строиться");

    // Дно, бок и верх.
    assert!(
        solid.iter_face().count() >= 3,
        "цилиндр: дно, бок, верх, получено {}",
        solid.iter_face().count()
    );
    // at — центр основания, тело растёт в +Z.
    assert_bounds(&solid, [4.0, 4.0, 1.0], [6.0, 6.0, 3.0], 1e-6);
    assert_volume(&solid, std::f64::consts::PI * 2.0, 1e-6);
}

#[test]
fn sphere_builds_at_given_center() {
    let solid = make_sphere(1.5, 24, [-2.0, 0.0, 4.0]).expect("sphere должен строиться");

    assert!(
        solid.iter_face().count() >= 1,
        "у сферы должна быть хотя бы одна грань"
    );
    assert_bounds(&solid, [-3.5, -1.5, 2.5], [-0.5, 1.5, 5.5], 1e-6);
    assert_volume(
        &solid,
        4.0 / 3.0 * std::f64::consts::PI * 1.5_f64.powi(3),
        1e-6,
    );
}

#[test]
fn cone_builds_on_base_center() {
    let solid = make_cone(1.0, 3.0, 16, [0.0, 0.0, 0.0]).expect("cone должен строиться");

    // Дно и бок.
    assert!(
        solid.iter_face().count() >= 2,
        "конус: минимум дно и бок, получено {}",
        solid.iter_face().count()
    );
    // Основание в z = at.z, вершина в at.z + height.
    assert_bounds(&solid, [-1.0, -1.0, 0.0], [1.0, 1.0, 3.0], 1e-6);
    assert_volume(&solid, std::f64::consts::PI * 3.0 / 3.0, 1e-6);
}

#[test]
fn primitives_respect_offset() {
    // Один и тот же примитив в разных точках: габариты сдвигаются ровно на at.
    let a = make_box([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]).unwrap();
    let b = make_box([1.0, 1.0, 1.0], [7.0, -2.0, 0.5]).unwrap();
    let (min_a, max_a) = bounds(&a);
    let (min_b, max_b) = bounds(&b);
    for i in 0..3 {
        let shift = [7.0, -2.0, 0.5][i];
        assert!((min_b[i] - min_a[i] - shift).abs() <= 1e-9);
        assert!((max_b[i] - max_a[i] - shift).abs() <= 1e-9);
    }
}

#[test]
fn minimal_segments_is_accepted() {
    // Минимально допустимое число сегментов не должно ломать построение.
    assert!(make_cylinder(1.0, 1.0, 3, [0.0; 3]).is_ok());
    assert!(make_sphere(1.0, 3, [0.0; 3]).is_ok());
    assert!(make_cone(1.0, 1.0, 3, [0.0; 3]).is_ok());
}

#[test]
fn box_rejects_bad_size() {
    for size in [
        [0.0, 1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 0.0],
        [f64::NAN, 1.0, 1.0],
        [f64::INFINITY, 1.0, 1.0],
    ] {
        assert!(
            is_invalid_parameter(make_box(size, [0.0; 3])),
            "size = {size:?} должен быть отвергнут"
        );
    }
}

#[test]
fn box_rejects_bad_position() {
    assert!(is_invalid_parameter(make_box(
        [1.0, 1.0, 1.0],
        [0.0, f64::NAN, 0.0]
    )));
    assert!(is_invalid_parameter(make_box(
        [1.0, 1.0, 1.0],
        [f64::INFINITY, 0.0, 0.0]
    )));
}

#[test]
fn cylinder_rejects_bad_parameters() {
    for (radius, height, segments) in [
        (0.0, 1.0, 8),
        (-1.0, 1.0, 8),
        (1.0, 0.0, 8),
        (1.0, -2.0, 8),
        (1.0, 1.0, 0),
        (1.0, 1.0, 2),
        (f64::NAN, 1.0, 8),
        (1.0, f64::INFINITY, 8),
    ] {
        assert!(
            is_invalid_parameter(make_cylinder(radius, height, segments, [0.0; 3])),
            "cylinder({radius}, {height}, {segments}) должен быть отвергнут"
        );
    }
}

#[test]
fn sphere_rejects_bad_parameters() {
    for (radius, segments) in [(0.0, 8), (-0.5, 8), (1.0, 0), (1.0, 2), (f64::NAN, 8)] {
        assert!(
            is_invalid_parameter(make_sphere(radius, segments, [0.0; 3])),
            "sphere({radius}, {segments}) должен быть отвергнут"
        );
    }
}

#[test]
fn cone_rejects_bad_parameters() {
    for (radius, height, segments) in [
        (0.0, 1.0, 8),
        (-1.0, 1.0, 8),
        (1.0, 0.0, 8),
        (1.0, -1.0, 8),
        (1.0, 1.0, 2),
        (f64::NAN, 1.0, 8),
    ] {
        assert!(
            is_invalid_parameter(make_cone(radius, height, segments, [0.0; 3])),
            "cone({radius}, {height}, {segments}) должен быть отвергнут"
        );
    }
}

/// Тело примитива должно выгружаться в STEP и читаться обратно с тем же объёмом.
#[test]
fn primitives_export_to_valid_step() {
    let dir = scratch_dir("step");
    let solids = [
        ("box", make_box([2.0, 1.0, 0.5], [1.0, 2.0, 3.0]).unwrap()),
        (
            "cylinder",
            make_cylinder(1.0, 2.0, 24, [0.0, 0.0, 0.0]).unwrap(),
        ),
        ("sphere", make_sphere(1.0, 24, [0.0, 0.0, 0.0]).unwrap()),
        ("cone", make_cone(1.0, 2.0, 24, [0.0, 0.0, 0.0]).unwrap()),
    ];

    for (name, solid) in solids {
        let path = dir.join(format!("{name}.step"));
        export_step(&solid, &path).unwrap_or_else(|err| panic!("{name}: export_step: {err}"));

        let text = std::fs::read_to_string(&path).expect("STEP должен быть UTF-8");
        assert!(
            text.starts_with("ISO-10303-21;"),
            "{name}: неверная преамбула STEP"
        );
        assert!(
            text.contains("MANIFOLD_SOLID_BREP")
                || text.contains("ADVANCED_BREP_SHAPE_REPRESENTATION"),
            "{name}: в STEP нет B-rep представления"
        );

        let mut reader = std::fs::File::open(&path).unwrap();
        let read_back = Solid::read_step(&mut reader, Step::default())
            .unwrap_or_else(|err| panic!("{name}: STEP не читается обратно: {err}"));
        assert_eq!(
            read_back.len(),
            1,
            "{name}: ожидалось одно тело после чтения"
        );
        assert!(
            (read_back[0].volume() - solid.volume()).abs() <= 1e-6,
            "{name}: объём после round-trip изменился"
        );
    }
}

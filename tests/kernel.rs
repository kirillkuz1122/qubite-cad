//! Интеграционные тесты примитивов ядра: размеры, позиционирование и валидация.

use qubite_cad::error::CadError;
use qubite_cad::kernel::{make_box, make_cone, make_cylinder, make_sphere};
use truck_modeling::*;
use truck_stepio::out;
use truck_topology::compress::CompressedSolid;

/// Число точек выборки на каждом ребре при вычислении габаритов.
const SPAN: usize = 512;

/// Габаритный ящик тела по выборке точек на его рёбрах.
fn bounds(solid: &Solid) -> ([f64; 3], [f64; 3]) {
    let mut bbox = BoundingBox::<Point3>::new();
    for edge in solid.edge_iter() {
        let curve = edge.oriented_curve();
        let (t0, t1) = curve.range_tuple();
        for i in 0..=SPAN {
            let t = t0 + (t1 - t0) * (i as f64 / SPAN as f64);
            bbox.push(curve.subs(t));
        }
    }
    assert!(!bbox.is_empty(), "тело пустое: у него нет рёбер");
    let (min, max) = (bbox.min(), bbox.max());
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

/// Тело должно быть замкнутым, связным и без вырожденных вершин.
fn assert_valid_solid(solid: &Solid) {
    assert!(solid.face_iter().count() > 0, "у тела нет граней");
    assert!(solid.edge_iter().count() > 0, "у тела нет рёбер");
    // Повторная валидация всех оболочек: замкнутость, связность, многообразие.
    let shells = solid.boundaries().clone();
    Solid::try_new(shells).expect("тело должно быть замкнутым многообразием");
}

/// Полная проверка согласованности топологии и геометрии.
///
/// Применима только к телам без вырожденных вершин: в `truck` 0.6 проверка
/// `is_geometric_consistent` уходит в бесконечную рекурсию на телах вращения
/// с полюсом (вершина конуса, полюса сферы), поэтому для них достаточно
/// `Solid::try_new` и выгрузки в STEP.
fn assert_geometrically_consistent(solid: &Solid) {
    assert!(
        solid.is_geometric_consistent(),
        "топология и геометрия тела рассогласованы"
    );
}

fn is_invalid_parameter<T: std::fmt::Debug>(result: std::result::Result<T, CadError>) -> bool {
    match result {
        Err(CadError::InvalidParameter(_)) => true,
        other => panic!("ожидалась CadError::InvalidParameter, получено {other:?}"),
    }
}

#[test]
fn box_builds_at_given_center() {
    let solid = make_box([2.0, 1.5, 0.8], [10.0, -3.0, 2.0]).expect("box должен строиться");

    assert_eq!(solid.face_iter().count(), 6, "у параллелепипеда 6 граней");
    assert!(
        solid.vertex_iter().count() >= 8,
        "у параллелепипеда минимум 8 вершин"
    );
    // at — центр габаритной области.
    assert_bounds(&solid, [9.0, -3.75, 1.6], [11.0, -2.25, 2.4], 1e-9);
    assert_valid_solid(&solid);
    assert_geometrically_consistent(&solid);
}

#[test]
fn cylinder_builds_on_base_center() {
    let solid = make_cylinder(1.0, 2.0, 32, [5.0, 5.0, 1.0]).expect("cylinder должен строиться");

    // Как минимум дно, бок и верх (truck может дробить бок на части).
    assert!(
        solid.face_iter().count() >= 3,
        "цилиндр: дно, бок, верх, получено {}",
        solid.face_iter().count()
    );
    // at — центр основания, тело растёт в +Z.
    assert_bounds(&solid, [4.0, 4.0, 1.0], [6.0, 6.0, 3.0], 1e-3);
    assert_valid_solid(&solid);
    assert_geometrically_consistent(&solid);
}

#[test]
fn sphere_builds_at_given_center() {
    let solid = make_sphere(1.5, 24, [-2.0, 0.0, 4.0]).expect("sphere должен строиться");

    // Как минимум два полюсных куска (truck может дробить на сектора).
    assert!(
        solid.face_iter().count() >= 2,
        "сфера: минимум два куска, получено {}",
        solid.face_iter().count()
    );
    assert_bounds(&solid, [-3.5, -1.5, 2.5], [-0.5, 1.5, 5.5], 1e-3);
    assert_valid_solid(&solid);
}

#[test]
fn cone_builds_on_base_center() {
    let solid = make_cone(1.0, 3.0, 16, [0.0, 0.0, 0.0]).expect("cone должен строиться");

    // Как минимум дно и бок.
    assert!(
        solid.face_iter().count() >= 2,
        "конус: минимум дно и бок, получено {}",
        solid.face_iter().count()
    );
    // Основание в z = at.z, вершина в at.z + height.
    assert_bounds(&solid, [-1.0, -1.0, 0.0], [1.0, 1.0, 3.0], 1e-3);
    assert_valid_solid(&solid);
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

/// Тело примитива должно выгружаться в STEP и разбираться обратно.
#[test]
fn primitives_export_to_valid_step() {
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
        let compressed: CompressedSolid<Point3, Curve, Surface> = solid.compress();
        let step = out::CompleteStepDisplay::new(
            out::StepModel::from(&compressed),
            out::StepHeaderDescriptor {
                organization_system: "Qubite-CAD".to_owned(),
                ..Default::default()
            },
        )
        .to_string();

        assert!(
            step.contains("ADVANCED_BREP_SHAPE_REPRESENTATION"),
            "{name}: в STEP нет B-rep представления"
        );
        ruststep::parser::parse(&step)
            .unwrap_or_else(|err| panic!("{name}: STEP не разобрался: {err:?}"));
    }
}

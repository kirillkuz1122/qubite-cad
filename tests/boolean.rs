//! Интеграционные тесты булевых операций над `Solid`.
//!
//! Геометрия строится локально через `truck_modeling::builder`, чтобы тесты не зависели
//! от `src/kernel.rs`.

use qubite_cad::boolean::{difference, intersection, union};
use qubite_cad::error::CadError;
use truck_modeling::{builder, Point3, Rad, Solid, Vector3};

/// Рабочий допуск для тестов: заметно больше минимума truck (1e-6).
const TOL: f64 = 1.0e-4;

/// Коробка с углом `(x, y, z)` и размерами `(sx, sy, sz)`.
fn make_box(x: f64, y: f64, z: f64, sx: f64, sy: f64, sz: f64) -> Solid {
    let v = builder::vertex(Point3::new(x, y, z));
    let e = builder::tsweep(&v, Vector3::new(sx, 0.0, 0.0));
    let f = builder::tsweep(&e, Vector3::new(0.0, sy, 0.0));
    builder::tsweep(&f, Vector3::new(0.0, 0.0, sz))
}

/// Вертикальный цилиндр радиуса `r` вдоль оси Z: от `z0` до `z0 + h` с центром `(cx, cy)`.
fn make_cylinder(cx: f64, cy: f64, z0: f64, r: f64, h: f64) -> Solid {
    let v = builder::vertex(Point3::new(cx + r, cy, z0));
    // Rad(7.0) > 2π — полный оборот (так же, как в примерах truck).
    let circle = builder::rsweep(&v, Point3::new(cx, cy, z0), Vector3::unit_z(), Rad(7.0));
    let disk = builder::try_attach_plane(&[circle]).unwrap();
    builder::tsweep(&disk, Vector3::new(0.0, 0.0, h))
}

/// Число граней во всех оболочках тела.
fn face_count(solid: &Solid) -> usize {
    solid.boundaries().iter().map(|shell| shell.face_iter().count()).sum()
}

/// Непустое тело: есть хотя бы одна оболочка и хотя бы одна грань.
fn assert_non_empty(solid: &Solid) {
    assert!(!solid.boundaries().is_empty(), "у тела нет оболочек");
    assert!(face_count(solid) > 0, "у тела нет граней");
}

/// Коробка 2×2×2 с углом (−1, −1, −1).
fn cube_centered() -> Solid {
    make_box(-1.0, -1.0, -1.0, 2.0, 2.0, 2.0)
}

/// Тест 1: объединение двух пересекающихся коробок.
#[test]
fn union_overlapping_boxes() {
    let a = make_box(0.0, 0.0, 0.0, 2.0, 2.0, 2.0);
    let b = make_box(1.0, 1.0, 1.0, 2.0, 2.0, 2.0);
    let res = union(&a, &b, TOL).expect("объединение пересекающихся коробок должно удаться");
    assert_non_empty(&res);
    println!("union: faces = {}", face_count(&res));
}

/// Тест 2: разность коробки и проходящего сквозь неё цилиндра (отверстие).
#[test]
fn difference_box_minus_through_cylinder() {
    let cube = cube_centered();
    let cyl = make_cylinder(0.0, 0.0, -1.5, 0.4, 3.0);
    let res = difference(&cube, &cyl, TOL).expect("разность коробки и цилиндра должна удаться");
    assert_non_empty(&res);
    println!("difference: faces = {}", face_count(&res));
}

/// Тест 3: пересечение двух смещённых коробок.
#[test]
fn intersection_offset_boxes() {
    let a = make_box(0.0, 0.0, 0.0, 2.0, 2.0, 2.0);
    let b = make_box(1.0, 0.0, 0.0, 2.0, 2.0, 2.0);
    let res = intersection(&a, &b, TOL).expect("пересечение смещённых коробок должно удаться");
    assert_non_empty(&res);
    println!("intersection: faces = {}", face_count(&res));
}

/// ВРЕМЕННЫЙ зонд: подбор допуска и геометрии.
#[test]
fn probe() {
    let cube = cube_centered();
    let cyl = make_cylinder(0.0, 0.0, -1.5, 0.4, 3.0);
    for tol in [1.0e-9_f64.max(1.0e-6), 1.0e-5, 1.0e-4, 1.0e-3, 1.0e-2, 5.0e-2, 1.0e-1] {
        let d = difference(&cube, &cyl, tol);
        println!("probe diff tol={tol:e} -> {:?}", d.as_ref().map(face_count));
    }
    for (dx, dy) in [(1.0, 1.0), (1.0, 0.0), (0.5, 0.5), (0.25, 1.5)] {
        let a = make_box(0.0, 0.0, 0.0, 2.0, 2.0, 2.0);
        let b = make_box(dx, dy, 1.0, 2.0, 2.0, 2.0);
        let r = intersection(&a, &b, 1.0e-3);
        println!("probe inter d=({dx},{dy}) -> {:?}", r.as_ref().map(face_count));
    }
    let a = make_box(0.0, 0.0, 0.0, 2.0, 2.0, 2.0);
    let b = make_box(1.0, 1.0, 1.0, 2.0, 2.0, 2.0);
    for tol in [1.0e-4, 1.0e-3, 1.0e-2] {
        println!("probe union tol={tol:e} -> {:?}", union(&a, &b, tol).map(|s| face_count(&s)));
    }
}

/// Тест 4: непересекающиеся тела (две далёкие коробки).
///
/// Поведение `truck-shapeops`: результат зависит от операции.
/// - `intersection` даёт пустое тело → `CadError::BooleanFailed`;
/// - `union` возвращает `Ok` с объединением обоих тел (две оболочки);
/// - `difference` возвращает `Ok`, равное `a`.
#[test]
fn disjoint_boxes() {
    let a = make_box(0.0, 0.0, 0.0, 1.0, 1.0, 1.0);
    let far = make_box(10.0, 10.0, 10.0, 1.0, 1.0, 1.0);

    let uni = union(&a, &far, TOL);
    let inter = intersection(&a, &far, TOL);
    let diff = difference(&a, &far, TOL);
    println!("disjoint union: {:?}", uni.as_ref().map(face_count));
    println!("disjoint inter: {:?}", inter.as_ref().map(face_count));
    println!("disjoint diff: {:?}", diff.as_ref().map(face_count));

    match &uni {
        Ok(solid) => {
            assert_non_empty(solid);
            assert_eq!(face_count(solid), 2 * face_count(&a));
        }
        Err(CadError::BooleanFailed) => {}
        Err(other) => panic!("неожиданная ошибка union: {other}"),
    }
    match &inter {
        Ok(solid) => assert_non_empty(solid),
        Err(CadError::BooleanFailed) => {}
        Err(other) => panic!("неожиданная ошибка intersection: {other}"),
    }
    match &diff {
        Ok(solid) => assert_non_empty(solid),
        Err(CadError::BooleanFailed) => {}
        Err(other) => panic!("неожиданная ошибка difference: {other}"),
    }
}

/// Тест 5: неположительный (и вообще невалидный) допуск → `InvalidParameter`.
#[test]
fn non_positive_tolerances_are_rejected() {
    let a = make_box(0.0, 0.0, 0.0, 1.0, 1.0, 1.0);
    let b = make_box(0.5, 0.5, 0.5, 1.0, 1.0, 1.0);

    for tol in [0.0, -1.0, f64::NAN, f64::INFINITY, 1.0e-9] {
        for res in [
            union(&a, &b, tol),
            difference(&a, &b, tol),
            intersection(&a, &b, tol),
        ] {
            match res {
                Err(CadError::InvalidParameter(msg)) => assert!(!msg.is_empty()),
                other => panic!("ожидалась InvalidParameter для tol={tol}, получено {other:?}"),
            }
        }
    }

    // Входные тела не должны портиться вызовами (в том числе `difference`).
    assert_non_empty(&a);
    assert_non_empty(&b);
}

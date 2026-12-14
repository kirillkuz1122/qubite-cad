//! Интеграционные тесты булевых операций над `Solid`.
//!
//! Геометрия строится через `qubite_cad::kernel`, то есть проверяется весь
//! путь «примитив → булева операция → STEP», а не только обёртка над движком.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};

use cadrum::{Solid, Step};
use qubite_cad::boolean::{difference, intersection, union};
use qubite_cad::error::CadError;
use qubite_cad::io::export_step;
use qubite_cad::kernel::{make_box, make_cylinder};

/// Рабочий допуск: в `cadrum` он валидируется, но не используется.
const TOL: f64 = 1.0e-4;

/// Сравнение объёма с ожидаемым.
fn assert_volume(solid: &Solid, expected: f64, tol: f64) {
    let actual = solid.volume();
    assert!(
        (actual - expected).abs() <= tol,
        "объём {actual}, ожидалось {expected} (допуск {tol})"
    );
}

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-bool-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
}

/// Куб 2×2×2 с центром в начале координат.
fn cube_centered() -> Solid {
    make_box([2.0, 2.0, 2.0], [0.0, 0.0, 0.0]).expect("куб должен строиться")
}

/// Тест 1: объединение двух пересекающихся коробок.
#[test]
fn union_overlapping_boxes() {
    let a = make_box([2.0, 2.0, 2.0], [0.0, 0.0, 0.0]).unwrap(); // [-1,1]^3
    let b = make_box([2.0, 2.0, 2.0], [1.0, 1.0, 1.0]).unwrap(); // [0,2]^3
    let res = union(&a, &b, TOL).expect("объединение пересекающихся коробок должно удаться");
    assert!(res.iter_face().count() > 0, "у результата нет граней");
    // 8 + 8 − 1 (общий единичный куб).
    assert_volume(&res, 15.0, 1e-6);
}

/// Тест 2 (главный): разность коробки и проходящего сквозь неё цилиндра.
///
/// Именно эта операция падала в `truck-shapeops` с index out of bounds.
#[test]
fn difference_box_minus_through_cylinder() {
    let cube = cube_centered(); // объём 8
    let cyl = make_cylinder(0.4, 3.0, 48, [0.0, 0.0, -1.5]).unwrap(); // сквозной
    let res = difference(&cube, &cyl, TOL).expect("разность коробки и цилиндра должна удаться");
    assert!(res.iter_face().count() > 0, "у результата нет граней");

    // Вычтено: π·0.4²·2 (высота внутри куба).
    let expected = 8.0 - PI * 0.4_f64.powi(2) * 2.0;
    assert_volume(&res, expected, 1e-6);

    // Результат обязан выгружаться в валидный STEP и читаться обратно.
    let dir = scratch_dir("diff-step");
    let path = dir.join("cube_with_hole.step");
    export_step(&res, &path).expect("STEP с отверстием должен записываться");

    let mut reader = std::fs::File::open(&path).unwrap();
    let read_back = Solid::read_step(&mut reader, Step::default())
        .expect("STEP с отверстием должен читаться обратно");
    assert_eq!(read_back.len(), 1, "ожидалось одно тело после чтения");
    assert_volume(&read_back[0], expected, 1e-6);
}

/// Тест 2б: цилиндр касается боковой грани куба изнутри (касательные грани).
///
/// В `truck-shapeops` касание граней не поддерживалось; OCCT его держит.
#[test]
fn difference_with_tangent_cylinder() {
    let cube = make_box([10.0, 10.0, 10.0], [0.0, 0.0, 0.0]).unwrap(); // объём 1000
    // r = 1, центр (4, 0): окружность касается грани x = 5.
    let cyl = make_cylinder(1.0, 12.0, 32, [4.0, 0.0, -6.0]).unwrap();
    let res =
        difference(&cube, &cyl, TOL).expect("разность с касательным цилиндром должна удаться");
    let expected = 1000.0 - PI * 1.0 * 10.0;
    assert_volume(&res, expected, 1e-3);
}

/// Тест 3: пересечение двух смещённых коробок.
#[test]
fn intersection_offset_boxes() {
    let a = make_box([2.0, 2.0, 2.0], [0.0, 0.0, 0.0]).unwrap(); // [-1,1]^3
    let b = make_box([2.0, 2.0, 2.0], [1.0, 0.0, 0.0]).unwrap(); // [0,2]×[-1,1]²
    let res = intersection(&a, &b, TOL).expect("пересечение смещённых коробок должно удаться");
    // Общий объём: x ∈ [0,1], y,z ∈ [-1,1].
    assert_volume(&res, 4.0, 1e-6);
}

/// Тест 4: непересекающиеся тела.
///
/// `cadrum` возвращает список тел: `union` двух далёких кубов даёт два тела
/// (`NotOne(2)` → `BooleanFailed`), `intersection` — пусто (`NotOne(0)`),
/// `difference` — исходное тело `a`.
#[test]
fn disjoint_boxes() {
    let a = make_box([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]).unwrap();
    let far = make_box([1.0, 1.0, 1.0], [10.5, 10.5, 10.5]).unwrap();

    match union(&a, &far, TOL) {
        Ok(solid) => assert_volume(&solid, 2.0, 1e-9),
        Err(CadError::BooleanFailed) => {}
        Err(other) => panic!("неожиданная ошибка union: {other}"),
    }

    match intersection(&a, &far, TOL) {
        Ok(solid) => assert!(
            solid.iter_face().count() > 0,
            "непустое пересечение должно иметь грани"
        ),
        Err(CadError::BooleanFailed) => {}
        Err(other) => panic!("неожиданная ошибка intersection: {other}"),
    }

    let diff = difference(&a, &far, TOL).expect("разность с далёким телом должна вернуть a");
    assert_volume(&diff, 1.0, 1e-9);
}

/// Тест 5: неположительный (и вообще невалидный) допуск → `InvalidParameter`.
#[test]
fn non_positive_tolerances_are_rejected() {
    let a = make_box([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]).unwrap();
    let b = make_box([1.0, 1.0, 1.0], [0.25, 0.25, 0.25]).unwrap();

    for tol in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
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

    // Входные тела не должны портиться вызовами.
    assert_volume(&a, 1.0, 1e-9);
    assert_volume(&b, 1.0, 1e-9);
}

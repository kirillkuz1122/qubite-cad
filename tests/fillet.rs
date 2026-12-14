//! Интеграционные тесты скруглений и фасок над `Solid`.
//!
//! Геометрия строится через `qubite_cad::kernel`, то есть проверяется весь
//! путь «примитив → fillet/chamfer → STEP», а не только обёртка над движком.

use std::path::{Path, PathBuf};

use cadrum::Solid;
use qubite_cad::error::CadError;
use qubite_cad::fillet::{
    chamfer_all_edges, chamfer_top_edges, fillet_all_edges, fillet_top_edges,
};
use qubite_cad::io::export_step;
use qubite_cad::kernel::make_box;

/// Куб 10×10×10 с центром в начале координат: грани на ±5 по каждой оси.
fn cube() -> Solid {
    make_box([10.0, 10.0, 10.0], [0.0, 0.0, 0.0]).expect("куб должен строиться")
}

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-fillet-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
}

#[test]
fn fillet_all_edges_rounds_cube_and_exports_step() {
    let cube = cube();
    let original_volume = cube.volume();

    let rounded = fillet_all_edges(&cube, 1.0).expect("скругление куба r=1 должно строиться");

    // Скругление срезает материал: объём строго меньше исходного, но не пуст.
    let volume = rounded.volume();
    assert!(
        volume < original_volume && volume > 0.0,
        "объём скруглённого куба {volume}, исходный {original_volume}"
    );

    let dir = scratch_dir("fillet-all");
    let path = dir.join("rounded_cube.step");
    export_step(&rounded, &path).expect("скруглённый куб должен экспортироваться в STEP");
    assert!(
        path.metadata()
            .expect("файл STEP должен существовать")
            .len()
            > 0
    );

    // STEP-круговая проверка: прочитанный обратно куб должен сохранить и
    // объём, и скруглённую геометрию (не 6 плоских граней, а больше).
    let mut reader = std::fs::File::open(&path).expect("STEP открывается на чтение");
    let reloaded = Solid::read_step(&mut reader, cadrum::Step::default())
        .expect("STEP читается обратно")
        .into_iter()
        .next()
        .expect("STEP содержит тело");
    assert!(
        (reloaded.volume() - volume).abs() < 1e-3,
        "объём после круг-трипа: {}, до: {}",
        reloaded.volume(),
        volume
    );
    let faces = reloaded.iter_face().count();
    assert!(
        faces > 6,
        "скруглённый куб должен иметь больше 6 граней, получено {faces}"
    );
}

#[test]
fn chamfer_all_edges_bevels_cube_and_exports_step() {
    let cube = cube();
    let original_volume = cube.volume();

    let beveled = chamfer_all_edges(&cube, 1.0).expect("фаска куба d=1 должна строиться");

    let volume = beveled.volume();
    assert!(
        volume < original_volume && volume > 0.0,
        "объём куба с фаской {volume}, исходный {original_volume}"
    );

    let dir = scratch_dir("chamfer-all");
    let path = dir.join("beveled_cube.step");
    export_step(&beveled, &path).expect("куб с фаской должен экспортироваться в STEP");
    assert!(
        path.metadata()
            .expect("файл STEP должен существовать")
            .len()
            > 0
    );
}

#[test]
fn fillet_top_edges_rounds_only_top() {
    let cube = cube();
    let original_volume = cube.volume();

    // Верхняя грань куба — z = 5.
    let rounded =
        fillet_top_edges(&cube, 1.0, 5.0).expect("скругление верхних рёбер должно строиться");

    let volume = rounded.volume();
    assert!(
        volume < original_volume && volume > 0.0,
        "объём после скругления верхних рёбер {volume}, исходный {original_volume}"
    );

    // Скруглены только 4 верхних ребра: снято меньше материала, чем при
    // скруглении всех 12 рёбер тем же радиусом.
    let all_rounded = fillet_all_edges(&cube, 1.0).expect("скругление всех рёбер должно строиться");
    assert!(
        volume > all_rounded.volume(),
        "верхние рёбра: {volume}, все рёбра: {}",
        all_rounded.volume()
    );

    let dir = scratch_dir("fillet-top");
    let path = dir.join("soft_top_cube.step");
    export_step(&rounded, &path).expect("куб со скруглённым верхом должен экспортироваться в STEP");
}

#[test]
fn chamfer_top_edges_bevels_only_top() {
    let cube = cube();
    let original_volume = cube.volume();

    let beveled = chamfer_top_edges(&cube, 1.0, 5.0).expect("фаска верхних рёбер должна строиться");
    let volume = beveled.volume();
    assert!(
        volume < original_volume && volume > 0.0,
        "объём после фаски верхних рёбер {volume}, исходный {original_volume}"
    );

    let dir = scratch_dir("chamfer-top");
    let path = dir.join("beveled_top_cube.step");
    export_step(&beveled, &path).expect("куб с фаской верха должен экспортироваться в STEP");
}

#[test]
fn non_positive_or_non_finite_parameters_are_rejected() {
    let cube = cube();

    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(
            matches!(
                fillet_all_edges(&cube, bad),
                Err(CadError::InvalidParameter(_))
            ),
            "radius={bad} должен отклоняться как InvalidParameter"
        );
        assert!(
            matches!(
                chamfer_all_edges(&cube, bad),
                Err(CadError::InvalidParameter(_))
            ),
            "distance={bad} должен отклоняться как InvalidParameter"
        );
        assert!(
            matches!(
                fillet_top_edges(&cube, bad, 5.0),
                Err(CadError::InvalidParameter(_))
            ),
            "radius={bad} (верхние рёбра) должен отклоняться как InvalidParameter"
        );
        assert!(
            matches!(
                chamfer_top_edges(&cube, bad, 5.0),
                Err(CadError::InvalidParameter(_))
            ),
            "distance={bad} (верхние рёбра) должен отклоняться как InvalidParameter"
        );
    }
}

#[test]
fn oversized_radius_errs_without_panic() {
    let cube = cube();

    // Радиус больше половины стороны куба (6 > 5): геометрия на пределе.
    // OpenCASCADE такой радиус ещё принимает, поэтому проверяем главное —
    // операция обязана НЕ паниковать и вернуть корректный Result.
    let result = std::panic::catch_unwind(|| fillet_all_edges(&cube, 6.0));
    let result = result.expect("fillet при r=6 не должен паниковать");
    if let Ok(rounded) = result {
        // Если движок построил тело — геометрия должна быть невырожденной.
        assert!(rounded.volume() > 0.0, "скругление дало пустое тело");
    }

    let result = std::panic::catch_unwind(|| chamfer_all_edges(&cube, 6.0));
    let result = result.expect("chamfer при d=6 не должен паниковать");
    assert!(
        result.is_err(),
        "chamfer при d=6 должен вернуть Err, получено Ok"
    );

    // Заведомо невмещающийся радиус/фаска: чистая ошибка, без паники.
    let result = std::panic::catch_unwind(|| fillet_all_edges(&cube, 10.0));
    let result = result.expect("fillet при r=10 не должен паниковать");
    assert!(
        matches!(result, Err(CadError::BooleanFailed)),
        "fillet при r=10 должен вернуть BooleanFailed, получено {result:?}"
    );
}

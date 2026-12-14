//! Тесты продвинутых операций: loft, sweep, coil.
//!
//! Проверяются аналитические объёмы, валидация ошибок, анти-twist loft,
//! JSON round-trip и повторный разбор STEP.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use qubite_cad::Solid;
use qubite_cad::cadrum::Step;
use qubite_cad::error::CadError;
use qubite_cad::io::export_step;
use qubite_cad::part::Part;

static STEP_LOCK: Mutex<()> = Mutex::new(());

fn step_lock() -> MutexGuard<'static, ()> {
    STEP_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-advanced-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("не удалось создать каталог");
    dir
}

fn evaluate(json: &str) -> Solid {
    let part = Part::from_json(json).expect("part JSON должен разбираться");
    part.evaluate().expect("деталь должна строиться")
}

fn assert_volume(solid: &Solid, expected: f64, rel_tol: f64) {
    let actual = solid.volume();
    let error = (actual - expected).abs();
    assert!(
        error <= expected.abs() * rel_tol + 1e-6,
        "объём {actual:.6} != ожидаемый {expected:.6} (разница {error:.6}, допуск {}%)",
        rel_tol * 100.0
    );
}

fn assert_invalid(json: &str) {
    let part = Part::from_json(json).expect("part JSON должен разбираться");
    let err = part
        .evaluate()
        .expect_err("ожидалась ошибка InvalidParameter");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "ожидалась InvalidParameter, получено {err:?}"
    );
}

/// Фактические габариты по тесселяции: `Solid::bounding_box()` для
/// BSpline-поверхностей sweep/coil даёт завышенную оценку по полюсам.
fn mesh_bounds(solid: &Solid) -> [qubite_cad::cadrum::DVec3; 2] {
    let mesh = Solid::mesh([solid], Default::default()).expect("тесселяция");
    let mut min = qubite_cad::cadrum::DVec3::splat(f64::INFINITY);
    let mut max = qubite_cad::cadrum::DVec3::splat(f64::NEG_INFINITY);
    for vertex in &mesh.vertices {
        min = min.min(*vertex);
        max = max.max(*vertex);
    }
    [min, max]
}

fn assert_close(actual: f64, expected: f64, tol: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{what}: {actual} != {expected} (±{tol})"
    );
}

fn assert_step_roundtrip(solid: &Solid, expected: f64, rel_tol: f64, tag: &str) {
    let _guard = step_lock();
    let path = scratch_dir(tag).join("part.step");
    export_step(solid, &path).expect("экспорт STEP");
    let mut file = std::fs::File::open(&path).expect("открыть STEP");
    let solids = Solid::read_step(&mut file, Step::default()).expect("разобрать STEP");
    assert!(!solids.is_empty(), "STEP должен содержать тело");
    assert_volume(&solids[0], expected, rel_tol);
}

fn part_json(feature: &str) -> String {
    format!(
        r#"{{"schema_version": 1, "name": "advanced", "units": "mm", "features": [{feature}]}}"#
    )
}

// ==================== Loft ====================

#[test]
fn loft_circle_to_circle_volume() {
    let json = part_json(
        r#"{"type":"loft","mode":"add","ruled":false,"sections":[
            {"profile":{"type":"circle","radius":20},"at":[0,0,0]},
            {"profile":{"type":"circle","radius":20},"at":[0,0,30]}
        ]}"#,
    );
    let solid = evaluate(&json);
    let expected = PI * 400.0 * 30.0;
    println!("loft круг→круг: объём {}", solid.volume());
    assert_volume(&solid, expected, 0.01);
    assert_step_roundtrip(&solid, expected, 0.01, "loft-circle");
}

#[test]
fn loft_square_to_square_volume() {
    for ruled in ["false", "true"] {
        let json = part_json(&format!(
            r#"{{"type":"loft","mode":"add","ruled":{ruled},"sections":[
                {{"profile":{{"type":"polygon","points":[[-15,-15],[15,-15],[15,15],[-15,15]]}},"at":[0,0,0]}},
                {{"profile":{{"type":"polygon","points":[[-15,-15],[15,-15],[15,15],[-15,15]]}},"at":[0,0,30]}}
            ]}}"#
        ));
        let solid = evaluate(&json);
        println!(
            "loft квадрат→квадрат (ruled={ruled}): объём {}",
            solid.volume()
        );
        assert_volume(&solid, 27000.0, 0.01);
    }
}

#[test]
fn loft_square_to_circle_builds() {
    let json = part_json(
        r#"{"type":"loft","mode":"add","ruled":false,"sections":[
            {"profile":{"type":"polygon","points":[[-15,-15],[15,-15],[15,15],[-15,15]]},"at":[0,0,0]},
            {"profile":{"type":"circle","radius":15},"at":[0,0,30]}
        ]}"#,
    );
    let part = Part::from_json(&json).expect("JSON");
    match part.evaluate() {
        Ok(solid) => {
            println!("loft квадрат→круг: объём {}", solid.volume());
            assert!(solid.volume() > 0.0);
            // Объём между объёмом квадратной призмы и круговой; OCCT строит
            // морфинг с разным числом рёбер.
            let lower = PI * 15.0 * 15.0 * 30.0;
            let upper = 30.0 * 30.0 * 30.0;
            assert!(
                solid.volume() > lower * 0.8 && solid.volume() < upper * 1.2,
                "объём {} вне разумного диапазона [{lower}, {upper}]",
                solid.volume()
            );
        }
        Err(err) => {
            // Если конкретная сборка OCCT не поддерживает разное число точек —
            // ошибка должна быть геометрической, без паники.
            println!("loft квадрат→круг отвергнут OCCT: {err}");
            assert!(matches!(
                err,
                CadError::InvalidParameter(_) | CadError::BooleanFailed
            ));
        }
    }
}

#[test]
fn loft_antitwist_preserves_volume() {
    // Вторая секция — тот же квадрат, но список вершин циклически сдвинут на 2.
    // Без анти-twist OCCT скрутил бы его и объём отличался бы от 8000.
    let json = part_json(
        r#"{"type":"loft","mode":"add","ruled":false,"sections":[
            {"profile":{"type":"polygon","points":[[-10,-10],[10,-10],[10,10],[-10,10]]},"at":[0,0,0]},
            {"profile":{"type":"polygon","points":[[10,10],[-10,10],[-10,-10],[10,-10]]},"at":[0,0,20]}
        ]}"#,
    );
    let solid = evaluate(&json);
    println!("loft анти-twist: объём {}", solid.volume());
    assert_volume(&solid, 8000.0, 0.01);
}

#[test]
fn loft_rejects_invalid_sections() {
    // Меньше двух секций.
    assert_invalid(&part_json(
        r#"{"type":"loft","sections":[{"profile":{"type":"circle","radius":10},"at":[0,0,0]}]}"#,
    ));
    // Пустой профиль-полигон.
    assert_invalid(&part_json(
        r#"{"type":"loft","sections":[
            {"profile":{"type":"polygon","points":[]},"at":[0,0,0]},
            {"profile":{"type":"circle","radius":10},"at":[0,0,10]}
        ]}"#,
    ));
    // Разное число точек у polygon-секций.
    assert_invalid(&part_json(
        r#"{"type":"loft","sections":[
            {"profile":{"type":"polygon","points":[[0,0],[10,0],[10,10]]},"at":[0,0,0]},
            {"profile":{"type":"polygon","points":[[0,0],[10,0],[10,10],[0,10]]},"at":[0,0,10]}
        ]}"#,
    ));
    // Вырожденная секция: нулевой радиус круга.
    assert_invalid(&part_json(
        r#"{"type":"loft","sections":[
            {"profile":{"type":"circle","radius":0},"at":[0,0,0]},
            {"profile":{"type":"circle","radius":10},"at":[0,0,10]}
        ]}"#,
    ));
    // Вырожденная секция: полигон нулевой площади.
    assert_invalid(&part_json(
        r#"{"type":"loft","sections":[
            {"profile":{"type":"polygon","points":[[0,0],[10,0],[20,0]]},"at":[0,0,0]},
            {"profile":{"type":"circle","radius":10},"at":[0,0,10]}
        ]}"#,
    ));
    // Plate с отверстиями не является одним контуром.
    assert_invalid(&part_json(
        r#"{"type":"loft","sections":[
            {"profile":{"type":"plate","outer":[[-10,-10],[10,-10],[10,10],[-10,10]],"holes":[{"radius":2,"center":[0,0]}]},"at":[0,0,0]},
            {"profile":{"type":"circle","radius":10},"at":[0,0,10]}
        ]}"#,
    ));
}

// ==================== Sweep ====================

fn u_path_length(corner_radius: f64) -> f64 {
    // [[0,0,0],[0,20,0],[10,20,0]]: прямой 90° угол, radius r.
    let r = corner_radius;
    (20.0 - r) + r * std::f64::consts::FRAC_PI_2 + (10.0 - r)
}

#[test]
fn sweep_u_pipe_volume() {
    let json = part_json(
        r#"{"type":"sweep","mode":"add",
            "profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,20,0],[10,20,0]],"corner_radius":5},
            "frame":{"type":"up","axis":[0,0,1]}}"#,
    );
    let solid = evaluate(&json);
    let expected = PI * 9.0 * u_path_length(5.0);
    println!(
        "sweep U-труба: объём {}, ожидалось {expected}",
        solid.volume()
    );
    assert_volume(&solid, expected, 0.05);
    let [min, max] = solid.bounding_box();
    println!("sweep U-труба bbox: {min:?} .. {max:?}");
    assert_step_roundtrip(&solid, expected, 0.05, "sweep-u");
}

#[test]
fn sweep_auto_frame_matches_explicit_up() {
    let json = part_json(
        r#"{"type":"sweep","mode":"add",
            "profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,20,0],[10,20,0]],"corner_radius":5}}"#,
    );
    let solid = evaluate(&json);
    let expected = PI * 9.0 * u_path_length(5.0);
    println!("sweep авто-frame: объём {}", solid.volume());
    assert_volume(&solid, expected, 0.05);
}

#[test]
fn sweep_straight_line_volume() {
    let json = part_json(
        r#"{"type":"sweep","mode":"add",
            "profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,20,0]]}}"#,
    );
    let solid = evaluate(&json);
    let expected = PI * 9.0 * 20.0;
    println!("sweep прямой отрезок: объём {}", solid.volume());
    assert_volume(&solid, expected, 0.01);
}

#[test]
fn sweep_polygon_profile_along_z() {
    let json = part_json(
        r#"{"type":"sweep","mode":"add",
            "profile":{"type":"polygon","points":[[-5,-5],[5,-5],[5,5],[-5,5]]},
            "path":{"type":"polyline","points":[[0,0,0],[0,0,10]]}}"#,
    );
    let solid = evaluate(&json);
    println!("sweep квадрат по Z: объём {}", solid.volume());
    assert_volume(&solid, 1000.0, 0.01);
}

#[test]
fn sweep_helix_path_builds() {
    let json = part_json(
        r#"{"type":"sweep","mode":"add",
            "profile":{"type":"circle","radius":1},
            "path":{"type":"helix","radius":10,"pitch":3,"height":18}}"#,
    );
    let solid = evaluate(&json);
    let expected = PI * 1.0 * 6.0 * ((2.0 * PI * 10.0).powi(2) + 3.0_f64.powi(2)).sqrt();
    println!("sweep helix: объём {}", solid.volume());
    assert_volume(&solid, expected, 0.03);
}

#[test]
fn sweep_rejects_invalid_path_and_profile() {
    // Одна точка пути.
    assert_invalid(&part_json(
        r#"{"type":"sweep","profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0]]}}"#,
    ));
    // Нулевое звено.
    assert_invalid(&part_json(
        r#"{"type":"sweep","profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,0,0],[10,0,0]]}}"#,
    ));
    // Радиус скругления больше доступной длины звена.
    assert_invalid(&part_json(
        r#"{"type":"sweep","profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,20,0],[10,20,0]],"corner_radius":20}}"#,
    ));
    // Отрицательный радиус профиля.
    assert_invalid(&part_json(
        r#"{"type":"sweep","profile":{"type":"circle","radius":-1},
            "path":{"type":"polyline","points":[[0,0,0],[0,10,0]]}}"#,
    ));
    // Нулевой вектор frame.axis.
    assert_invalid(&part_json(
        r#"{"type":"sweep","profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,10,0]]},
            "frame":{"type":"up","axis":[0,0,0]}}"#,
    ));
}

#[test]
fn sweep_sharp_corner_is_rejected_cleanly() {
    // Резкий излом без corner_radius MakePipeShell строит с самопересечением,
    // поэтому отклоняется InvalidParameter (без паники).
    let json = part_json(
        r#"{"type":"sweep","profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,20,0],[10,20,0]]}}"#,
    );
    assert_invalid(&json);
    // Коллинеарные точки — это прямая, corner_radius не нужен.
    let straight = evaluate(&part_json(
        r#"{"type":"sweep","profile":{"type":"circle","radius":3},
            "path":{"type":"polyline","points":[[0,0,0],[0,10,0],[0,20,0]]}}"#,
    ));
    assert_volume(&straight, PI * 9.0 * 20.0, 0.01);
}

// ==================== Coil ====================

fn coil_expected_volume(radius: f64, wire_radius: f64, pitch: f64, turns: f64) -> f64 {
    PI * wire_radius * wire_radius * turns * ((2.0 * PI * radius).powi(2) + pitch * pitch).sqrt()
}

#[test]
fn coil_volume_and_height() {
    let json = part_json(
        r#"{"type":"coil","mode":"add",
            "radius":10,"wire_radius":1.0,"pitch":3.0,"turns":6.0,
            "at":[0,0,0],"axis":"z","handedness":"right"}"#,
    );
    let solid = evaluate(&json);
    let expected = coil_expected_volume(10.0, 1.0, 3.0, 6.0);
    let [min, max] = mesh_bounds(&solid);
    println!(
        "coil: объём {} (ожидалось {expected}), сетка {:?} .. {:?}, высота по Z {}",
        solid.volume(),
        min,
        max,
        max.z - min.z
    );
    assert_volume(&solid, expected, 0.03);
    // Спираль поднимается на pitch*turns = 18; круглая труба добавляет по
    // wire_radius сверху и снизу: полная высота тела ≈ 20.
    assert_close(max.z - min.z, 20.0, 0.15, "высота coil по Z");
    assert_close(min.z, -1.0, 0.15, "низ coil");
    assert_close(max.z, 19.0, 0.15, "верх coil");
    assert_close(max.x, 11.0, 0.1, "радиус coil по X");
    assert_close(min.x, -11.0, 0.1, "радиус coil по -X");
    assert_close(max.y, 11.0, 0.1, "радиус coil по Y");
    assert_close(min.y, -11.0, 0.1, "радиус coil по -Y");
    assert_step_roundtrip(&solid, expected, 0.03, "coil");
}

#[test]
fn coil_left_handedness_builds_with_same_volume() {
    let right = evaluate(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":1.0,"pitch":3.0,"turns":6.0,
            "axis":"z","handedness":"right"}"#,
    ));
    let left = evaluate(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":1.0,"pitch":3.0,"turns":6.0,
            "axis":"z","handedness":"left"}"#,
    ));
    println!(
        "coil left/right объёмы: {} / {}",
        left.volume(),
        right.volume()
    );
    let expected = coil_expected_volume(10.0, 1.0, 3.0, 6.0);
    assert_volume(&left, expected, 0.03);
    assert!((left.volume() - right.volume()).abs() <= expected * 0.01);
}

#[test]
fn coil_axis_x_orientation() {
    let json = part_json(
        r#"{"type":"coil","radius":10,"wire_radius":1.0,"pitch":3.0,"turns":6.0,
            "at":[5,0,0],"axis":"x","handedness":"right"}"#,
    );
    let solid = evaluate(&json);
    let expected = coil_expected_volume(10.0, 1.0, 3.0, 6.0);
    let [min, max] = mesh_bounds(&solid);
    println!(
        "coil ось X: объём {}, сетка {:?} .. {:?}",
        solid.volume(),
        min,
        max
    );
    assert_volume(&solid, expected, 0.03);
    // Ось X: высота вдоль X ≈ 18 + 2*wire_radius, центр сдвинут на at.x = 5.
    assert_close(max.x - min.x, 20.0, 0.15, "высота вдоль X");
    assert_close((min.x + max.x) / 2.0, 14.0, 0.15, "центр вдоль X");
    assert_close(max.y, 11.0, 0.1, "радиус по Y");
    assert_close(min.y, -11.0, 0.1, "радиус по -Y");
    assert_close(max.z, 11.0, 0.1, "радиус по Z");
    assert_close(min.z, -11.0, 0.1, "радиус по -Z");
}

#[test]
fn coil_left_handedness_mirrors_geometry() {
    // Четверть витка: правая спираль уходит в +Y, левая — в -Y.
    let right = evaluate(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":0.5,"pitch":3.0,"turns":0.25,
            "axis":"z","handedness":"right"}"#,
    ));
    let left = evaluate(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":0.5,"pitch":3.0,"turns":0.25,
            "axis":"z","handedness":"left"}"#,
    ));
    let [rmin, rmax] = mesh_bounds(&right);
    let [lmin, lmax] = mesh_bounds(&left);
    println!("coil right: {rmin:?} .. {rmax:?}; left: {lmin:?} .. {lmax:?}");
    assert!(rmax.y > 9.5, "правая спираль должна уходить в +Y: {rmax:?}");
    assert!(
        rmin.y > -1.0,
        "правая спираль не должна уходить в -Y: {rmin:?}"
    );
    assert!(lmin.y < -9.5, "левая спираль должна уходить в -Y: {lmin:?}");
    assert!(
        lmax.y < 1.0,
        "левая спираль не должна уходить в +Y: {lmax:?}"
    );
}

#[test]
fn coil_rejects_self_intersecting_and_bad_params() {
    // Шаг меньше диаметра провода.
    assert_invalid(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":1.0,"pitch":1.5,"turns":6}"#,
    ));
    // Ноль/отрицательные витки.
    assert_invalid(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":1.0,"pitch":3.0,"turns":0}"#,
    ));
    assert_invalid(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":1.0,"pitch":3.0,"turns":-2}"#,
    ));
    // Нулевой радиус провода/спирали.
    assert_invalid(&part_json(
        r#"{"type":"coil","radius":10,"wire_radius":0,"pitch":3.0,"turns":6}"#,
    ));
    assert_invalid(&part_json(
        r#"{"type":"coil","radius":0,"wire_radius":1.0,"pitch":3.0,"turns":6}"#,
    ));
}

// ==================== JSON / примеры ====================

#[test]
fn advanced_features_json_roundtrip() {
    let examples = [
        ("loft", include_str!("../examples/parts/loft.json")),
        ("sweep", include_str!("../examples/parts/sweep_u.json")),
        ("coil", include_str!("../examples/parts/coil.json")),
    ];
    for (type_name, json) in examples {
        let part = Part::from_json(json).expect("пример разбирается");
        assert_eq!(part.features[0].kind.type_name(), type_name);
        let encoded = part.to_json().expect("сериализация");
        assert!(
            encoded.contains(&format!("\"type\":\"{type_name}\"")),
            "{encoded}"
        );
        let decoded = Part::from_json(&encoded).expect("round-trip разбирается");
        assert_eq!(part, decoded);
        let solid = decoded.evaluate().expect("пример строится");
        assert!(solid.volume() > 0.0);
    }
}

#[test]
fn examples_volumes_match_analytic() {
    let loft = evaluate(include_str!("../examples/parts/loft.json"));
    assert_volume(&loft, PI * 400.0 * 30.0, 0.01);

    let sweep = evaluate(include_str!("../examples/parts/sweep_u.json"));
    assert_volume(&sweep, PI * 9.0 * u_path_length(5.0), 0.05);

    let coil = evaluate(include_str!("../examples/parts/coil.json"));
    assert_volume(&coil, coil_expected_volume(10.0, 1.0, 3.0, 6.0), 0.03);
}

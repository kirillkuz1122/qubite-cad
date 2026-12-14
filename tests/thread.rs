//! Тесты резьбы `thread`: наружная и внутренняя, стандарты `M3`…`M20`,
//! явные `diameter`+`pitch`, валидация, объём/габариты, JSON и STEP.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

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
        .join(format!("qc-thread-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("не удалось создать каталог");
    dir
}

fn part_json(features: &str) -> String {
    format!(r#"{{"schema_version": 1, "name": "thread", "units": "mm", "features": [{features}]}}"#)
}

fn evaluate(json: &str) -> Solid {
    let part = Part::from_json(json).expect("part JSON должен разбираться");
    part.evaluate().expect("деталь должна строиться")
}

/// Фактические габариты по тесселяции: `bounding_box()` для BSpline-поверхностей
/// sweep даёт завышенную оценку по полюсам.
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

fn assert_invalid(json: &str) {
    let err = match Part::from_json(json) {
        Err(err) => err,
        Ok(part) => part
            .evaluate()
            .expect_err("ожидалась ошибка InvalidParameter"),
    };
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "ожидалась InvalidParameter, получено {err:?}"
    );
}

// ==================== Наружная резьба ====================

#[test]
fn external_m10_volume_bbox_and_time() {
    let json = part_json(
        r#"{"type":"thread","kind":"external","standard":"M10x1.5","length":12,
            "at":[0,0,0],"axis":"z","handedness":"right"}"#,
    );
    let started = Instant::now();
    let solid = evaluate(&json);
    let elapsed = started.elapsed();
    let volume = solid.volume();
    let full_cylinder = PI * 5.0 * 5.0 * 12.0;
    let ratio = volume / full_cylinder;
    let [min, max] = mesh_bounds(&solid);
    println!(
        "thread M10x1.5: объём {volume:.3} (полный цилиндр Ø10×12 = {full_cylinder:.3}, \
         доля {ratio:.3}), габарит {min:?} .. {max:?}, время {elapsed:?}"
    );
    assert!(
        elapsed.as_secs_f64() < 5.0,
        "M10x1.5 строится дольше 5 с: {elapsed:?}"
    );
    // Реальная резьба снимает материал между впадинами и вершинами: объём
    // меньше полного цилиндра Ø10, но больше цилиндра по впадинам.
    assert!(
        volume > full_cylinder * 0.7 && volume < full_cylinder * 1.2,
        "объём {volume} вне разумного диапазона 0.7..1.2 от {full_cylinder}"
    );
    assert_close(max.x - min.x, 10.0, 0.15, "наружный диаметр по X");
    assert_close(max.y - min.y, 10.0, 0.15, "наружный диаметр по Y");
    assert_close(max.z - min.z, 12.0, 0.05, "длина резьбы по Z");
    assert_close(min.z, 0.0, 0.05, "начало резьбы");
    assert_close(max.z, 12.0, 0.05, "конец резьбы");
}

#[test]
fn standard_m8_pitch_is_1_25() {
    // M8 без шага должен дать тот же объём, что M8x1.25 и явные 8 + 1.25.
    let by_standard = evaluate(&part_json(
        r#"{"type":"thread","kind":"external","standard":"M8","length":8}"#,
    ));
    let by_full = evaluate(&part_json(
        r#"{"type":"thread","kind":"external","standard":"M8x1.25","length":8}"#,
    ));
    let by_dims = evaluate(&part_json(
        r#"{"type":"thread","kind":"external","diameter":8,"pitch":1.25,"length":8}"#,
    ));
    let v0 = by_standard.volume();
    println!(
        "M8: standard {v0:.3}, M8x1.25 {:.3}, diameter+pitch {:.3}",
        by_full.volume(),
        by_dims.volume()
    );
    assert!((v0 - by_full.volume()).abs() <= v0 * 0.005);
    assert!((v0 - by_dims.volume()).abs() <= v0 * 0.005);
    let [min, max] = mesh_bounds(&by_standard);
    assert_close(max.x - min.x, 8.0, 0.15, "M8 диаметр X");
    assert_close(max.z - min.z, 8.0, 0.05, "M8 длина");
}

#[test]
fn external_custom_diameter_pitch_length_axis_left() {
    // Явные diameter+pitch, ось X и левая навивка.
    let part = part_json(
        r#"{"type":"thread","kind":"external","diameter":6,"pitch":1.0,"length":9,
            "at":[10,0,0],"axis":"x","handedness":"left"}"#,
    );
    let solid = evaluate(&part);
    let volume = solid.volume();
    let [min, max] = mesh_bounds(&solid);
    println!("thread M6x1 ось X left: объём {volume:.3}, bbox {min:?} .. {max:?}");
    assert!(volume > 0.0);
    assert_close(max.x - min.x, 9.0, 0.05, "длина вдоль X");
    assert_close(min.x, 10.0, 0.05, "начало по X");
    assert_close(max.y - min.y, 6.0, 0.15, "диаметр по Y");
    assert_close(max.z - min.z, 6.0, 0.15, "диаметр по Z");
}

#[test]
fn invalid_standard_and_parameters_are_rejected() {
    // Невалидный standard ловится уже при from_json.
    for standard in ["M7", "M2", "abc", "M10x", "M10x0", "M10x-1.5", "M0"] {
        let json = part_json(&format!(
            r#"{{"type":"thread","kind":"external","standard":"{standard}","length":10}}"#
        ));
        let err =
            Part::from_json(&json).expect_err(&format!("standard {standard} должен отклоняться"));
        assert!(
            matches!(err, CadError::InvalidParameter(_)),
            "standard {standard}: ожидалась InvalidParameter, получено {err:?}"
        );
    }
    // Без standard нужны оба поля diameter и pitch.
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","length":10}"#,
    ));
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","diameter":10,"length":10}"#,
    ));
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","pitch":1.5,"length":10}"#,
    ));
    // d > 0, P > 0, length > 0, P < d.
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","diameter":-10,"pitch":1.5,"length":10}"#,
    ));
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","diameter":10,"pitch":0,"length":10}"#,
    ));
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","diameter":10,"pitch":1.5,"length":0}"#,
    ));
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","diameter":4,"pitch":4,"length":10}"#,
    ));
    // Режим зафиксирован типом: external не может быть cut.
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","standard":"M8","length":10,"mode":"cut"}"#,
    ));
    // Внутренняя резьба не может быть первой фичей.
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"internal","standard":"M8","length":10}"#,
    ));
    // Отрицательный clearance.
    assert_invalid(&part_json(
        r#"{"type":"thread","kind":"external","standard":"M8","length":10,"clearance":-0.1}"#,
    ));
}

// ==================== Внутренняя резьба ====================

#[test]
fn internal_m8_cuts_into_existing_hole() {
    // Отверстие под метчик M8 — Ø6.8 (между впадиной и наружным диаметром).
    let base = part_json(
        r#"{"type":"box","size":[30,30,10],"at":[0,0,5],"mode":"add"},
           {"type":"cylinder","radius":3.4,"height":12,"at":[0,0,-1],"mode":"cut"}"#,
    );
    let with_thread = part_json(
        r#"{"type":"box","size":[30,30,10],"at":[0,0,5],"mode":"add"},
           {"type":"cylinder","radius":3.4,"height":12,"at":[0,0,-1],"mode":"cut"},
           {"type":"thread","kind":"internal","standard":"M8","length":10,
            "at":[0,0,0],"axis":"z","handedness":"right"}"#,
    );
    let before = evaluate(&base).volume();
    let started = Instant::now();
    let after_solid = evaluate(&with_thread);
    let elapsed = started.elapsed();
    let after = after_solid.volume();
    println!(
        "internal M8 в отверстии Ø6.8: объём до {before:.3}, после {after:.3}, \
         снято {:.3}, время {elapsed:?}",
        before - after
    );
    assert!(elapsed.as_secs_f64() < 5.0, "internal M8 дольше 5 с");
    assert!(
        after < before - 1.0,
        "внутренняя резьба должна снимать материал: {before} → {after}"
    );
    assert!(
        after > before * 0.9,
        "снято слишком много: {before} → {after}"
    );
}

#[test]
fn internal_m10_clearance_hole_8_5_cuts() {
    // Стандартное сверло под M10 — Ø8.5: инструмент M10+0.1 режет стенки.
    let base = part_json(
        r#"{"type":"box","size":[30,30,10],"at":[0,0,5],"mode":"add"},
           {"type":"cylinder","radius":4.25,"height":12,"at":[0,0,-1],"mode":"cut"}"#,
    );
    let with_thread = part_json(
        r#"{"type":"box","size":[30,30,10],"at":[0,0,5],"mode":"add"},
           {"type":"cylinder","radius":4.25,"height":12,"at":[0,0,-1],"mode":"cut"},
           {"type":"thread","kind":"internal","standard":"M10","length":10,
            "at":[0,0,0],"axis":"z","handedness":"right"}"#,
    );
    let before = evaluate(&base).volume();
    let after = evaluate(&with_thread).volume();
    println!("internal M10 в отверстии Ø8.5: объём до {before:.3}, после {after:.3}");
    assert!(after < before - 1.0, "M10 в Ø8.5 должна снимать материал");
}

// ==================== STEP / JSON ====================

#[test]
fn thread_step_roundtrip() {
    let _guard = step_lock();
    let solid = evaluate(include_str!("../examples/parts/thread_m10.json"));
    let volume = solid.volume();
    let path = scratch_dir("step").join("thread.step");
    export_step(&solid, &path).expect("экспорт STEP");
    let mut file = std::fs::File::open(&path).expect("открыть STEP");
    let solids = Solid::read_step(&mut file, Step::default()).expect("разобрать STEP");
    assert!(!solids.is_empty(), "STEP должен содержать тело");
    let read_volume = solids[0].volume();
    println!(
        "thread STEP round-trip: объём {volume:.3} → {read_volume:.3} ({} тел)",
        solids.len()
    );
    assert!(
        (read_volume - volume).abs() <= volume * 0.02,
        "объём после STEP {read_volume} != {volume}"
    );
}

#[test]
fn thread_json_roundtrip() {
    let json = include_str!("../examples/parts/thread_m10.json");
    let part = Part::from_json(json).expect("пример разбирается");
    assert_eq!(part.features[0].kind.type_name(), "thread");
    let encoded = part.to_json().expect("сериализация");
    assert!(encoded.contains("\"type\":\"thread\""), "{encoded}");
    assert!(encoded.contains("\"standard\":\"M10x1.5\""), "{encoded}");
    assert!(encoded.contains("\"kind\":\"external\""), "{encoded}");
    let decoded = Part::from_json(&encoded).expect("round-trip разбирается");
    assert_eq!(part, decoded);
    let solid = decoded.evaluate().expect("пример строится");
    assert!(solid.volume() > 0.0);
    // Явные diameter+pitch тоже переживают round-trip.
    let explicit = Part::from_json(&part_json(
        r#"{"type":"thread","kind":"external","diameter":5,"pitch":0.8,"length":6}"#,
    ))
    .expect("явные параметры");
    let encoded = explicit.to_json().expect("сериализация");
    let decoded = Part::from_json(&encoded).expect("round-trip явных параметров");
    assert_eq!(explicit, decoded);
}

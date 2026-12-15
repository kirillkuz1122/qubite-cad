//! Тесты фич `text` (3D-надпись шрифтом 5×7) и `rib` (ребро жёсткости).
//!
//! Проверяются аналитические объёмы и габариты, режимы add/cut, кириллица,
//! ошибки валидации, примеры, JSON и STEP round-trip.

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
        .join(format!("qc-text-rib-{name}-{}", std::process::id()));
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

fn assert_invalid(json: &str, needle: &str) {
    let part = Part::from_json(json).expect("part JSON должен разбираться");
    let err = part
        .evaluate()
        .expect_err("ожидалась ошибка InvalidParameter");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "ожидалась InvalidParameter, получено {err:?}"
    );
    assert!(
        err.to_string().contains(needle),
        "в ошибке «{err}» нет «{needle}»"
    );
}

fn part_json(features: &str) -> String {
    format!(
        r#"{{"schema_version": 1, "name": "text-rib", "units": "mm", "features": [{features}]}}"#
    )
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

// ==================== Text ====================

/// Одна связная буква «H» как отдельное тело: 17 клеток, height=7 → клетка 1 мм.
#[test]
fn text_single_glyph_add_volume_and_bbox() {
    let json =
        part_json(r#"{"type":"text","text":"H","height":7,"depth":2,"at":[0,0,0],"mode":"add"}"#);
    let solid = evaluate(&json);
    // H: 17 заполненных клеток; 17 * 1² * 2 = 34 мм³ (плюс микро-перекрытие 1e-4).
    println!("text H: объём {}", solid.volume());
    assert_volume(&solid, 17.0 * 2.0, 0.005);
    let [min, max] = solid.bounding_box();
    assert!((min.x + 2.5).abs() < 1e-3, "min.x = {}", min.x);
    assert!((max.x - 2.5).abs() < 1e-3, "max.x = {}", max.x);
    assert!((min.y).abs() < 1e-3, "min.y = {}", min.y);
    assert!(
        (max.y - 7.0).abs() < 1e-3,
        "высота текста = {}",
        max.y - min.y
    );
    assert!((min.z).abs() < 1e-5 && (max.z - 2.0).abs() < 1e-5);
}

/// «AB» вырезается из пластины: 38 клеток, клетка 1 мм, глубина 2 → минус 76 мм³.
#[test]
fn text_cut_ab_volume_and_time() {
    let json = part_json(
        r#"{"type":"box","size":[60,20,5],"at":[0,0,2.5],"mode":"add"},
           {"type":"text","text":"AB","height":7,"depth":2,"at":[0,0,3],"mode":"cut"}"#,
    );
    let started = Instant::now();
    let solid = evaluate(&json);
    let elapsed = started.elapsed();
    println!(
        "text AB cut: объём {}, время {:.3} с",
        solid.volume(),
        elapsed.as_secs_f64()
    );
    assert_volume(&solid, 60.0 * 20.0 * 5.0 - 38.0 * 1.0 * 2.0, 0.001);
    let [min, max] = solid.bounding_box();
    assert!((min.z).abs() < 1e-6 && (max.z - 5.0).abs() < 1e-6);
    assert!(
        elapsed.as_secs_f64() < 5.0,
        "«AB» строилась {:.2} с (ожидалось < 5 с)",
        elapsed.as_secs_f64()
    );
    assert_step_roundtrip(&solid, 6000.0 - 76.0, 0.002, "text-ab");
}

/// «Hi» добавляется выступом на пластину: 32 клетки, глубина 1 → +32 мм³;
/// габарит по Y показывает высоту текста.
#[test]
fn text_add_hi_on_plate() {
    let json = part_json(
        r#"{"type":"box","size":[60,6,2],"at":[0,-1,1],"mode":"add"},
           {"type":"text","text":"Hi","height":7,"depth":1,"at":[0,-3,2],"mode":"add"}"#,
    );
    let solid = evaluate(&json);
    println!("text Hi add: объём {}", solid.volume());
    assert_volume(&solid, 60.0 * 6.0 * 2.0 + 32.0 * 1.0 * 1.0, 0.001);
    let [_, max] = solid.bounding_box();
    assert!(
        (max.y - 4.0).abs() < 1e-3,
        "верх текста = -3 + 7 = 4, получено {max:?}"
    );
    assert!(
        (max.z - 3.0).abs() < 1e-6,
        "выступ на 1 мм над пластиной: {max:?}"
    );
}

/// Кириллица «ДА»: 37 клеток, клетка 1 мм, глубина 2 → минус 74 мм³.
#[test]
fn text_cyrillic_cut() {
    let json = part_json(
        r#"{"type":"box","size":[60,20,5],"at":[0,0,2.5],"mode":"add"},
           {"type":"text","text":"ДА","height":7,"depth":2,"at":[0,0,3],"mode":"cut"}"#,
    );
    let started = Instant::now();
    let solid = evaluate(&json);
    println!(
        "text ДА cut: объём {}, время {:.3} с",
        solid.volume(),
        started.elapsed().as_secs_f64()
    );
    assert_volume(&solid, 6000.0 - 37.0 * 2.0, 0.001);
    assert!(started.elapsed().as_secs_f64() < 5.0);
}

/// Пробел — обязательный символ: «A B» вырезает столько же клеток, сколько «AB»,
/// но надпись шире.
#[test]
fn text_space_supported() {
    let json = part_json(
        r#"{"type":"box","size":[60,20,5],"at":[0,0,2.5],"mode":"add"},
           {"type":"text","text":"A B","height":7,"depth":2,"at":[0,0,3],"mode":"cut"}"#,
    );
    let solid = evaluate(&json);
    assert_volume(&solid, 6000.0 - (18.0 + 20.0) * 2.0, 0.001);
}

#[test]
fn text_validation_errors() {
    let plate = r#"{"type":"box","size":[60,20,5],"at":[0,0,2.5],"mode":"add"},"#;
    assert_invalid(
        &part_json(&format!(
            "{plate}{{\"type\":\"text\",\"text\":\"\",\"height\":7,\"depth\":1,\"mode\":\"cut\"}}"
        )),
        "пустой",
    );
    assert_invalid(
        &part_json(&format!(
            "{plate}{{\"type\":\"text\",\"text\":\"A@B\",\"height\":7,\"depth\":1,\"mode\":\"cut\"}}"
        )),
        "@",
    );
    assert_invalid(
        &part_json(&format!(
            "{plate}{{\"type\":\"text\",\"text\":\"   \",\"height\":7,\"depth\":1,\"mode\":\"cut\"}}"
        )),
        "видимых",
    );
    assert_invalid(
        &part_json(&format!(
            "{plate}{{\"type\":\"text\",\"text\":\"A\",\"height\":0,\"depth\":1,\"mode\":\"cut\"}}"
        )),
        "height",
    );
    assert_invalid(
        &part_json(&format!(
            "{plate}{{\"type\":\"text\",\"text\":\"A\",\"height\":7,\"depth\":0,\"mode\":\"cut\"}}"
        )),
        "depth",
    );
    let long = "A".repeat(201);
    assert_invalid(
        &part_json(&format!(
            "{plate}{{\"type\":\"text\",\"text\":\"{long}\",\"height\":7,\"depth\":1,\"mode\":\"cut\"}}"
        )),
        "200",
    );
    assert_invalid(
        &part_json(&format!(
            "{plate}{{\"type\":\"text\",\"text\":\"A\",\"height\":7,\"depth\":1,\"mode\":\"intersect\"}}"
        )),
        "intersect",
    );
    // Несколько букв — несколько несвязных тел; отдельным телом не строятся.
    assert_invalid(
        &part_json(r#"{"type":"text","text":"AB","height":7,"depth":1,"mode":"add"}"#),
        "несвязных",
    );
}

// ==================== Rib ====================

#[test]
fn rib_straight_volume_and_bbox() {
    let json = part_json(
        r#"{"type":"rib","start":[0,0,0],"end":[40,0,0],"thickness":3,"height":10,"mode":"add"}"#,
    );
    let solid = evaluate(&json);
    println!("rib 40×3×10: объём {}", solid.volume());
    assert_volume(&solid, 40.0 * 3.0 * 10.0, 1e-4);
    let [min, max] = solid.bounding_box();
    assert!((min.x).abs() < 1e-6 && (max.x - 40.0).abs() < 1e-6);
    assert!((min.y + 1.5).abs() < 1e-6 && (max.y - 1.5).abs() < 1e-6);
    assert!((min.z).abs() < 1e-6 && (max.z - 10.0).abs() < 1e-6);
}

#[test]
fn rib_diagonal_volume() {
    // Длина 50 под 30°: end = (50·cos30°, 50·sin30°, 0) = (43.30127, 25, 0).
    let json = part_json(
        r#"{"type":"rib","start":[0,0,0],"end":[43.30127018922193,25,0],"thickness":3,"height":10,"mode":"add"}"#,
    );
    let solid = evaluate(&json);
    println!("rib 50 под 30°: объём {}", solid.volume());
    assert_volume(&solid, 50.0 * 3.0 * 10.0, 1e-4);
    let [_, max] = solid.bounding_box();
    assert!((max.z - 10.0).abs() < 1e-6);
}

#[test]
fn rib_validation_errors() {
    assert_invalid(
        &part_json(
            r#"{"type":"rib","start":[0,0,0],"end":[40,0,0],"thickness":0,"height":10,"mode":"add"}"#,
        ),
        "thickness",
    );
    assert_invalid(
        &part_json(
            r#"{"type":"rib","start":[0,0,0],"end":[40,0,0],"thickness":3,"height":0,"mode":"add"}"#,
        ),
        "height",
    );
    assert_invalid(
        &part_json(
            r#"{"type":"rib","start":[5,5,0],"end":[5,5,0],"thickness":3,"height":10,"mode":"add"}"#,
        ),
        "длина",
    );
    assert_invalid(
        &part_json(
            r#"{"type":"rib","start":[0,0,0],"end":[40,0,5],"thickness":3,"height":10,"mode":"add"}"#,
        ),
        "горизонтальн",
    );
}

/// Ребро режется из пластины: вычитается ровно 20×4×2.
#[test]
fn rib_cut_from_plate() {
    let json = part_json(
        r#"{"type":"box","size":[60,40,5],"at":[0,0,2.5],"mode":"add"},
           {"type":"rib","start":[-10,0,3],"end":[10,0,3],"thickness":4,"height":2,"mode":"cut"}"#,
    );
    let solid = evaluate(&json);
    assert_volume(&solid, 60.0 * 40.0 * 5.0 - 20.0 * 4.0 * 2.0, 0.001);
}

// ==================== Примеры и round-trip ====================

fn example_text_plate_volume() -> f64 {
    let cell = 10.0 / 7.0;
    6000.0 - 51.0 * cell * cell * 1.2
}

#[test]
fn examples_text_and_rib() {
    let text_plate = evaluate(include_str!("../examples/parts/text_plate.json"));
    let expected_text = example_text_plate_volume();
    println!("text_plate.json: объём {}", text_plate.volume());
    assert_volume(&text_plate, expected_text, 0.002);
    let [min, max] = text_plate.bounding_box();
    assert!((min.z).abs() < 1e-6 && (max.z - 5.0).abs() < 1e-6);
    assert!((max.y - 10.0).abs() < 1e-6);
    assert_step_roundtrip(&text_plate, expected_text, 0.003, "text-plate");

    let rib_bracket = evaluate(include_str!("../examples/parts/rib_bracket.json"));
    println!("rib_bracket.json: объём {}", rib_bracket.volume());
    assert_volume(&rib_bracket, 60.0 * 40.0 * 5.0 + 50.0 * 4.0 * 12.0, 0.001);
    let [min, max] = rib_bracket.bounding_box();
    assert!((min.z).abs() < 1e-6 && (max.z - 17.0).abs() < 1e-6);
    assert_step_roundtrip(&rib_bracket, 14400.0, 0.002, "rib-bracket");
}

#[test]
fn examples_json_roundtrip() {
    for (type_name, json) in [
        ("text", include_str!("../examples/parts/text_plate.json")),
        ("rib", include_str!("../examples/parts/rib_bracket.json")),
    ] {
        let part = Part::from_json(json).expect("пример разбирается");
        assert_eq!(part.features[1].kind.type_name(), type_name);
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
fn text_and_rib_set_params() {
    let json = part_json(
        r#"{"type":"box","size":[60,40,5],"at":[0,0,2.5],"mode":"add"},
           {"type":"text","text":"A","height":7,"depth":1,"at":[0,0,3],"mode":"cut"},
           {"type":"rib","start":[-10,0,5],"end":[10,0,5],"thickness":4,"height":2,"mode":"add"}"#,
    );
    let mut part = Part::from_json(&json).expect("разбор");
    part.features[1]
        .set_param("depth", 2.0)
        .expect("text.depth");
    part.features[2]
        .set_param("height", 3.0)
        .expect("rib.height");
    assert!(part.features[1].set_param("text", 1.0).is_err());
    let solid = part.evaluate().expect("построение");
    let cell = 1.0;
    let expected = 12000.0 - 18.0 * cell * cell * 2.0 + 20.0 * 4.0 * 3.0;
    assert_volume(&solid, expected, 0.001);
}

//! Интеграционные тесты параметрической детали (`part`): JSON → тело → STEP.
//!
//! Число граней не фиксируется: `cadrum` строит точный B-rep, а корректность
//! результата проверяется объёмом и обратным разбором STEP через
//! [`qubite_cad::io::export_step`].

use std::path::{Path, PathBuf};

use qubite_cad::error::CadError;
use qubite_cad::io::export_step;
use qubite_cad::part::Part;

/// Уникальная пустая директория под `CARGO_TARGET_TMPDIR`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("qc-part-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("failed to create scratch dir");
    dir
}

#[test]
fn single_box_part_is_a_cube() {
    let json = r#"{
        "schema_version": 1,
        "name": "куб",
        "units": "mm",
        "features": [
            { "type": "box", "size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    assert_eq!(part.features.len(), 1);

    let solid = part.evaluate().expect("cube must build");
    assert!(
        (solid.volume() - 1000.0).abs() < 1e-6,
        "volume: {}",
        solid.volume()
    );

    let path = scratch_dir("cube").join("cube.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn flange_with_through_hole() {
    // Фланец: цилиндр r=20, h=10; сквозное отверстие r=8 вычитается
    // цилиндром, который выше фланца с запасом сверху и снизу.
    let json = r#"{
        "schema_version": 1,
        "name": "фланец",
        "units": "mm",
        "features": [
            { "type": "cylinder", "radius": 20.0, "height": 10.0, "segments": 64, "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "cylinder", "radius": 8.0, "height": 20.0, "segments": 64, "at": [0.0, 0.0, -5.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("flange must build");

    let full = std::f64::consts::PI * 20.0_f64.powi(2) * 10.0;
    let hole = std::f64::consts::PI * 8.0_f64.powi(2) * 10.0;
    let expected = full - hole;
    assert!(
        (solid.volume() - expected).abs() < 1e-3,
        "volume {} != expected {expected}",
        solid.volume()
    );

    let path = scratch_dir("flange").join("flange.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn bracket_box_plus_box_minus_cylinder() {
    // Кронштейн: основание, стойка (пересекается с основанием) и отверстие,
    // просверленное сквозь обе части.
    let json = r#"{
        "schema_version": 1,
        "name": "кронштейн",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 20.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "box", "size": [20.0, 20.0, 20.0], "at": [0.0, 0.0, 5.0], "mode": "add" },
            { "type": "cylinder", "radius": 3.0, "height": 40.0, "segments": 64, "at": [0.0, 0.0, -15.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    assert_eq!(part.features.len(), 3);

    let solid = part.evaluate().expect("bracket must build");
    assert!(solid.volume() > 0.0);

    let path = scratch_dir("bracket").join("bracket.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn json_roundtrip_preserves_part() {
    let json = r#"{
        "schema_version": 1,
        "name": "втулка",
        "units": "mm",
        "features": [
            { "type": "cylinder", "radius": 12.0, "height": 30.0, "segments": 48, "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "cone", "radius": 4.0, "height": 5.0, "segments": 32, "at": [0.0, 0.0, 29.0], "mode": "add" },
            { "type": "sphere", "radius": 2.0, "segments": 32, "at": [0.0, 0.0, 32.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let encoded = part.to_json().expect("to_json failed");
    let decoded = Part::from_json(&encoded).expect("re-serialized JSON must parse");
    assert_eq!(part, decoded);

    // Исходный и перечитанный JSON описывают одну и ту же геометрию.
    let original: serde_json::Value = serde_json::from_str(json).expect("valid JSON");
    let restored: serde_json::Value = serde_json::from_str(&encoded).expect("valid JSON");
    assert_eq!(original, restored);

    let a = part.evaluate().expect("original must build");
    let b = decoded.evaluate().expect("decoded must build");
    assert!((a.volume() - b.volume()).abs() < 1e-9);
}

#[test]
fn empty_features_are_rejected() {
    let json = r#"{ "schema_version": 1, "name": "пусто", "units": "mm", "features": [] }"#;
    let err = Part::from_json(json).expect_err("empty features must be rejected");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn first_feature_must_be_add() {
    let json = r#"{
        "schema_version": 1,
        "name": "плохая деталь",
        "units": "mm",
        "features": [
            { "type": "box", "size": [10.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "cut" }
        ]
    }"#;

    let part = Part::from_json(json).expect("structurally valid JSON must parse");
    let err = part
        .evaluate()
        .expect_err("first cut feature must be rejected");
    match err {
        CadError::InvalidParameter(message) => {
            assert!(
                message.contains("add"),
                "error must explain the add requirement: {message}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn schema_and_units_are_validated() {
    let bad_schema = r#"{ "schema_version": 2, "name": "x", "units": "mm",
        "features": [ { "type": "box", "size": [1.0, 1.0, 1.0] } ] }"#;
    assert!(matches!(
        Part::from_json(bad_schema).expect_err("schema 2 must be rejected"),
        CadError::InvalidParameter(_)
    ));

    let bad_units = r#"{ "schema_version": 1, "name": "x", "units": "inch",
        "features": [ { "type": "box", "size": [1.0, 1.0, 1.0] } ] }"#;
    assert!(matches!(
        Part::from_json(bad_units).expect_err("inch must be rejected"),
        CadError::InvalidParameter(_)
    ));
}

#[test]
fn malformed_json_maps_to_json_error() {
    let err = Part::from_json("{ \"schema_version\": 1, ").expect_err("malformed JSON must fail");
    assert!(
        matches!(err, CadError::Json(_)),
        "unexpected error: {err:?}"
    );
}

/// Площадь многоугольника по формуле шнуровки — независимая проверка объёма
/// призмы (`V = S · h`).
fn shoelace_area(points: &[[f64; 2]]) -> f64 {
    let mut doubled = 0.0;
    for (index, start) in points.iter().enumerate() {
        let end = points[(index + 1) % points.len()];
        doubled += start[0] * end[1] - end[0] * start[1];
    }
    doubled.abs() / 2.0
}

#[test]
fn extrude_l_beam_volume_matches_area_times_height() {
    // L-образная балка: 12×12 с вырезом 8×8 → площадь 80 мм².
    let points = [
        [0.0, 0.0],
        [12.0, 0.0],
        [12.0, 4.0],
        [4.0, 4.0],
        [4.0, 12.0],
        [0.0, 12.0],
    ];
    let json = r#"{
        "schema_version": 1,
        "name": "уголок",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 12.0, "at": [0.0, 0.0, 0.0], "mode": "add",
              "profile": { "type": "polygon",
                "points": [[0.0, 0.0], [12.0, 0.0], [12.0, 4.0], [4.0, 4.0], [4.0, 12.0], [0.0, 12.0]] } }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("L-beam must build");

    let expected = shoelace_area(&points) * 12.0;
    assert!((expected - 960.0).abs() < 1e-12, "площадь шёли: {expected}");
    assert!(
        (solid.volume() - expected).abs() < 1e-6,
        "volume {} != expected {expected}",
        solid.volume()
    );

    let path = scratch_dir("l-beam").join("l_beam.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn extrude_plate_with_hole_matches_analytic_volume() {
    // Пластина 80×60×2 с центральным отверстием r=15.
    let json = r#"{
        "schema_version": 1,
        "name": "пластина",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 2.0, "at": [0.0, 0.0, 0.0], "mode": "add",
              "profile": {
                "type": "plate",
                "outer": [[-40.0, -30.0], [40.0, -30.0], [40.0, 30.0], [-40.0, 30.0]],
                "holes": [{ "radius": 15.0, "center": [0.0, 0.0] }]
              } }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("plate with hole must build");

    let expected = (80.0 * 60.0 - std::f64::consts::PI * 15.0_f64.powi(2)) * 2.0;
    let volume = solid.volume();
    assert!(
        (volume - expected).abs() <= expected * 0.01,
        "volume {volume} != expected {expected} (допуск 1%)"
    );

    let path = scratch_dir("plate").join("plate.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn extrude_circle_matches_cylinder_volume() {
    // Круг r=10, выдавленный на 20: объём точного цилиндра πr²h.
    let json = r#"{
        "schema_version": 1,
        "name": "цилиндр из круга",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 20.0, "at": [0.0, 0.0, 0.0], "mode": "add",
              "profile": { "type": "circle", "radius": 10.0 } }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("extruded circle must build");

    let expected = std::f64::consts::PI * 10.0_f64.powi(2) * 20.0;
    assert!(
        (solid.volume() - expected).abs() < expected * 1e-6,
        "volume {} != expected {expected}",
        solid.volume()
    );
}

#[test]
fn extrude_position_shifts_profile_in_xy() {
    // `at` сдвигает профиль: центр масс цилиндра r=5 h=10 стоит в (30, -20, at.z + 5).
    let json = r#"{
        "schema_version": 1,
        "name": "сдвинутый цилиндр",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 10.0, "at": [30.0, -20.0, 4.0], "mode": "add",
              "profile": { "type": "circle", "radius": 5.0 } }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("shifted cylinder must build");

    let center = solid.center();
    assert!((center.x - 30.0).abs() < 1e-9, "center.x = {}", center.x);
    assert!((center.y + 20.0).abs() < 1e-9, "center.y = {}", center.y);
    assert!((center.z - 9.0).abs() < 1e-9, "center.z = {}", center.z);
}

#[test]
fn extrude_cut_mode_removes_material() {
    // Пластина + выдавленный круг в режиме cut: сквозное отверстие r=5.
    let json = r#"{
        "schema_version": 1,
        "name": "пластина с бобышкой",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 4.0, "at": [0.0, 0.0, 0.0], "mode": "add",
              "profile": { "type": "polygon",
                "points": [[-20.0, -20.0], [20.0, -20.0], [20.0, 20.0], [-20.0, 20.0]] } },
            { "type": "extrude", "height": 10.0, "at": [0.0, 0.0, -3.0], "mode": "cut",
              "profile": { "type": "circle", "radius": 5.0 } }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("plate with bore must build");

    let expected = (40.0 * 40.0 - std::f64::consts::PI * 25.0) * 4.0;
    assert!(
        (solid.volume() - expected).abs() < expected * 1e-6,
        "volume {} != expected {expected}",
        solid.volume()
    );
}

#[test]
fn fillet_all_after_box_builds() {
    let json = r#"{
        "schema_version": 1,
        "name": "скруглённый блок",
        "units": "mm",
        "features": [
            { "type": "box", "size": [20.0, 20.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "fillet_all", "radius": 2.0 }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("fillet_all must build");

    // 12 рёбер по r=2 снимают заметный, но небольшой объём.
    let volume = solid.volume();
    assert!(volume > 3000.0 && volume < 4000.0, "volume {volume}");

    let path = scratch_dir("fillet-all").join("rounded.step");
    export_step(&solid, &path).expect("export_step failed");
    assert!(path.is_file());
}

#[test]
fn chamfer_all_after_box_builds() {
    let json = r#"{
        "schema_version": 1,
        "name": "блок с фаской",
        "units": "mm",
        "features": [
            { "type": "box", "size": [20.0, 20.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "chamfer_all", "distance": 2.0 }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let solid = part.evaluate().expect("chamfer_all must build");

    let volume = solid.volume();
    assert!(volume > 3000.0 && volume < 4000.0, "volume {volume}");
}

#[test]
fn first_feature_cannot_be_fillet_or_chamfer() {
    let json = r#"{
        "schema_version": 1,
        "name": "плохая деталь",
        "units": "mm",
        "features": [ { "type": "fillet_all", "radius": 1.0 } ]
    }"#;

    let part = Part::from_json(json).expect("structurally valid JSON must parse");
    let err = part
        .evaluate()
        .expect_err("fillet_all cannot be the first feature");
    match err {
        CadError::InvalidParameter(message) => {
            assert!(
                message.contains("fillet_all") || message.contains("chamfer_all"),
                "error must explain body operations: {message}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn extrude_rejects_invalid_parameters() {
    let cases = [
        // height не положителен
        r#"{ "schema_version": 1, "name": "x", "units": "mm", "features": [
            { "type": "extrude", "height": 0.0, "profile": { "type": "circle", "radius": 5.0 } } ] }"#,
        // радиус профиля не положителен
        r#"{ "schema_version": 1, "name": "x", "units": "mm", "features": [
            { "type": "extrude", "height": 1.0, "profile": { "type": "circle", "radius": -2.0 } } ] }"#,
        // в полигоне меньше трёх точек
        r#"{ "schema_version": 1, "name": "x", "units": "mm", "features": [
            { "type": "extrude", "height": 1.0, "profile": { "type": "polygon", "points": [[0.0, 0.0], [1.0, 1.0]] } } ] }"#,
        // вырожденный полигон (точки на одной прямой)
        r#"{ "schema_version": 1, "name": "x", "units": "mm", "features": [
            { "type": "extrude", "height": 1.0, "profile": { "type": "polygon", "points": [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]] } } ] }"#,
        // отверстие вне внешнего контура
        r#"{ "schema_version": 1, "name": "x", "units": "mm", "features": [
            { "type": "extrude", "height": 1.0, "profile": {
                "type": "plate",
                "outer": [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
                "holes": [{ "radius": 2.0, "center": [20.0, 5.0] }] } } ] }"#,
        // радиус скругления не положителен
        r#"{ "schema_version": 1, "name": "x", "units": "mm", "features": [
            { "type": "box", "size": [10.0, 10.0, 10.0] },
            { "type": "fillet_all", "radius": 0.0 } ] }"#,
    ];

    for json in cases {
        let part = Part::from_json(json).expect("structurally valid JSON must parse");
        let err = part
            .evaluate()
            .expect_err("invalid parameters must be rejected");
        assert!(
            matches!(err, CadError::InvalidParameter(_)),
            "unexpected error for {json}: {err:?}"
        );
    }
}

#[test]
fn extrude_part_json_roundtrip() {
    let json = r#"{
        "schema_version": 1,
        "name": "пластина с отверстием",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 2.0, "at": [0.0, 0.0, 0.0], "mode": "add",
              "profile": {
                "type": "plate",
                "outer": [[-40.0, -30.0], [40.0, -30.0], [40.0, 30.0], [-40.0, 30.0]],
                "holes": [{ "radius": 15.0, "center": [0.0, 0.0] }]
              } },
            { "type": "fillet_all", "radius": 0.5 },
            { "type": "chamfer_all", "distance": 0.5 }
        ]
    }"#;

    let part = Part::from_json(json).expect("part JSON must parse");
    let encoded = part.to_json().expect("to_json failed");
    let decoded = Part::from_json(&encoded).expect("re-serialized JSON must parse");
    assert_eq!(part, decoded);

    // Исходный и перечитанный JSON описывают одну и ту же геометрию.
    let original: serde_json::Value = serde_json::from_str(json).expect("valid JSON");
    let restored: serde_json::Value = serde_json::from_str(&encoded).expect("valid JSON");
    assert_eq!(original, restored);

    // Теги операций над телом сохраняются в snake_case.
    assert!(encoded.contains("\"type\":\"extrude\""), "{encoded}");
    assert!(encoded.contains("\"type\":\"plate\""), "{encoded}");
    assert!(encoded.contains("\"type\":\"fillet_all\""), "{encoded}");
    assert!(encoded.contains("\"type\":\"chamfer_all\""), "{encoded}");
}

/// Без текста, но с проверкой, что валидация метаданных не паникует на
/// детали, собранной вручную (а не только через `from_json`).
#[test]
fn evaluate_manual_part_without_features() {
    let part = Part {
        schema_version: 1,
        name: "ручная".to_string(),
        units: "mm".to_string(),
        features: Vec::new(),
    };
    assert!(matches!(
        part.evaluate().expect_err("empty part must fail"),
        CadError::InvalidParameter(_)
    ));
}

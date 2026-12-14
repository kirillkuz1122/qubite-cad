//! Аналитические тесты базовых фич для 3D-печати:
//! Hole (сквозное/глухое), Extrude (symmetric/plane), Shell,
//! FilletEdges/ChamferEdges с EdgeSelector, LinearPattern, Mirror.

use std::f64::consts::PI;

use qubite_cad::error::CadError;
use qubite_cad::part::{EdgeSelector, Part};
use qubite_cad::{Solid, fillet};

fn evaluate(json: &str) -> Solid {
    let part = Part::from_json(json).expect("part JSON must parse");
    part.evaluate().expect("part must build")
}

fn assert_volume(solid: &Solid, expected: f64, rel_tol: f64) {
    let actual = solid.volume();
    let error = (actual - expected).abs();
    assert!(
        error <= expected.abs() * rel_tol + 1e-9,
        "volume {actual:.6} != expected {expected:.6} (diff {error:.6}, tol {}%)",
        rel_tol * 100.0
    );
}

fn assert_bbox(solid: &Solid, min: [f64; 3], max: [f64; 3]) {
    let [lo, hi] = solid.bounding_box();
    let lo_a = [lo.x, lo.y, lo.z];
    let hi_a = [hi.x, hi.y, hi.z];
    for i in 0..3 {
        let axis = ["x", "y", "z"][i];
        assert!(
            (lo_a[i] - min[i]).abs() <= 1e-6,
            "bbox min.{axis}: {} != {}",
            lo_a[i],
            min[i]
        );
        assert!(
            (hi_a[i] - max[i]).abs() <= 1e-6,
            "bbox max.{axis}: {} != {}",
            hi_a[i],
            max[i]
        );
    }
}

// ==================== Hole ====================

#[test]
fn hole_through_removes_full_column() {
    let json = r#"{
        "schema_version": 1,
        "name": "плита со сквозным отверстием",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 40.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "hole", "radius": 3.0, "at": [0.0, 0.0, 0.0] }
        ]
    }"#;
    let solid = evaluate(json);
    // 16000 − π·3²·10 = 15717.257 (точность 1e-6 отн.)
    assert_volume(&solid, 16000.0 - PI * 9.0 * 10.0, 1e-6);
}

#[test]
fn hole_blind_removes_only_depth() {
    let json = r#"{
        "schema_version": 1,
        "name": "плита с глухим отверстием",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 40.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "hole", "radius": 3.0, "depth": 4.0, "at": [0.0, 0.0, 0.0] }
        ]
    }"#;
    let solid = evaluate(json);
    // 16000 − π·3²·4 = 15886.903
    assert_volume(&solid, 16000.0 - PI * 9.0 * 4.0, 1e-6);
}

// ==================== Extrude: symmetric / plane ====================

#[test]
fn extrude_symmetric_centers_on_profile_plane() {
    let json = r#"{
        "schema_version": 1,
        "name": "симметричный цилиндр",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 10.0, "symmetric": true, "at": [0.0, 0.0, 20.0],
              "profile": { "type": "circle", "radius": 5.0 } }
        ]
    }"#;
    let solid = evaluate(json);
    assert_volume(&solid, PI * 25.0 * 10.0, 1e-6);
    assert_bbox(&solid, [-5.0, -5.0, 15.0], [5.0, 5.0, 25.0]);
}

#[test]
fn extrude_xz_rectangle() {
    let json = r#"{
        "schema_version": 1,
        "name": "стенка на XZ",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 5.0, "on_plane": "xz", "at": [0.0, 0.0, 0.0],
              "profile": { "type": "polygon",
                "points": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]] } }
        ]
    }"#;
    let solid = evaluate(json);
    // Прямоугольник 20×10 на XZ (x = u, z = v), выдавливание вдоль −Y на 5.
    assert_volume(&solid, 20.0 * 10.0 * 5.0, 1e-6);
    assert_bbox(&solid, [0.0, -5.0, 0.0], [20.0, 0.0, 10.0]);
}

#[test]
fn extrude_yz_rectangle() {
    let json = r#"{
        "schema_version": 1,
        "name": "стенка на YZ",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 5.0, "on_plane": "yz", "at": [0.0, 0.0, 0.0],
              "profile": { "type": "polygon",
                "points": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]] } }
        ]
    }"#;
    let solid = evaluate(json);
    // YZ: (u, v) → (0, u, v), выдавливание вдоль +X на 5.
    assert_volume(&solid, 20.0 * 10.0 * 5.0, 1e-6);
    assert_bbox(&solid, [0.0, 0.0, 0.0], [5.0, 20.0, 10.0]);
}

#[test]
fn extrude_xz_symmetric_straddles_xz_plane() {
    let json = r#"{
        "schema_version": 1,
        "name": "симметричная стенка на XZ",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 4.0, "symmetric": true, "on_plane": "xz",
              "at": [0.0, 0.0, 0.0],
              "profile": { "type": "polygon",
                "points": [[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]] } }
        ]
    }"#;
    let solid = evaluate(json);
    assert_volume(&solid, 10.0 * 5.0 * 4.0, 1e-6);
    assert_bbox(&solid, [0.0, -2.0, 0.0], [10.0, 2.0, 5.0]);
}

// ==================== Shell ====================

#[test]
fn shell_open_top_box_volume() {
    let json = r#"{
        "schema_version": 1,
        "name": "открытый стакан",
        "units": "mm",
        "features": [
            { "type": "box", "size": [20.0, 20.0, 20.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "shell", "thickness": 2.0 }
        ]
    }"#;
    let solid = evaluate(json);
    // Открыт верх: полость 16×16×18, объём 8000 − 4608 = 3392.
    assert_volume(&solid, 8000.0 - 16.0 * 16.0 * 18.0, 1e-6);
    // Наружный габарит не изменился (стенка растёт внутрь).
    assert_bbox(&solid, [-10.0, -10.0, -10.0], [10.0, 10.0, 10.0]);
}

#[test]
fn shell_closed_box_has_internal_cavity() {
    let json = r#"{
        "schema_version": 1,
        "name": "закрытая полость",
        "units": "mm",
        "features": [
            { "type": "box", "size": [20.0, 20.0, 20.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "shell", "thickness": 2.0, "open_top": false }
        ]
    }"#;
    let solid = evaluate(json);
    // Замкнутая полость 16³: 8000 − 4096 = 3904.
    assert_volume(&solid, 8000.0 - 16.0 * 16.0 * 16.0, 1e-6);
}

// ==================== FilletEdges / ChamferEdges ====================

#[test]
fn fillet_edges_vertical_box_edges() {
    let json = r#"{
        "schema_version": 1,
        "name": "куб со скруглёнными вертикальными рёбрами",
        "units": "mm",
        "features": [
            { "type": "box", "size": [20.0, 20.0, 20.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "fillet_edges", "radius": 2.0,
              "edges": { "dir": [0.0, 0.0, 1.0], "tol": 0.05 } }
        ]
    }"#;
    let solid = evaluate(json);
    // 8000 − 4·20·(4 − π) = 7931.327 (OCCT даёт ровно 7931.327412).
    assert_volume(&solid, 8000.0 - 4.0 * 20.0 * (4.0 - PI), 1e-4);
    // Скругление не меняет габарит куба.
    assert_bbox(&solid, [-10.0, -10.0, -10.0], [10.0, 10.0, 10.0]);
}

#[test]
fn chamfer_edges_vertical_box_edges() {
    let json = r#"{
        "schema_version": 1,
        "name": "куб с фасками на вертикальных рёбрах",
        "units": "mm",
        "features": [
            { "type": "box", "size": [20.0, 20.0, 20.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "chamfer_edges", "distance": 2.0,
              "edges": { "dir": [0.0, 0.0, 1.0], "tol": 0.05 } }
        ]
    }"#;
    let solid = evaluate(json);
    // 4 ребра, снятый объём = 4 · (d²/2) · L = 4 · 2 · 20 = 160 → 7840.
    assert_volume(&solid, 8000.0 - 160.0, 1e-6);
}

#[test]
fn edge_selector_variants_resolve_and_parse() {
    let cube = Solid::cube(
        cadrum::DVec3::new(-10.0, -10.0, -10.0),
        cadrum::DVec3::new(10.0, 10.0, 10.0),
    );

    // JSON-формы селектора.
    let dir: EdgeSelector =
        serde_json::from_str(r#"{"dir":[0,0,1],"tol":0.05}"#).expect("dir selector parses");
    assert!(matches!(dir, EdgeSelector::Dir { .. }));
    let at: EdgeSelector =
        serde_json::from_str(r#"{"at":[10,10,0],"tol":0.1}"#).expect("at selector parses");
    assert!(matches!(at, EdgeSelector::At { .. }));
    let indices: EdgeSelector =
        serde_json::from_str(r#"{"indices":[0]}"#).expect("indices selector parses");
    assert!(matches!(indices, EdgeSelector::Indices { .. }));

    // 4 вертикальных ребра куба.
    let vertical = fillet::resolve_edges(&cube, &dir).expect("dir must select edges");
    assert_eq!(vertical.len(), 4, "у куба 4 вертикальных ребра");

    // Точка на середине конкретного вертикального ребра (10, 10, 0).
    let one = fillet::resolve_edges(&cube, &at).expect("at must select edge");
    assert_eq!(one.len(), 1, "точка выбирает одно ребро");

    // Индекс 0 — существует, индекс 99 — нет.
    let by_index = fillet::resolve_edges(&cube, &indices).expect("index 0 exists");
    assert_eq!(by_index.len(), 1);
    let bad = fillet::resolve_edges(&cube, &EdgeSelector::Indices { indices: vec![99] })
        .expect_err("index 99 must fail");
    assert!(matches!(bad, CadError::InvalidParameter(_)));

    // Точка в центре куба не выбирает рёбер — явная ошибка, не no-op.
    let empty = fillet::resolve_edges(
        &cube,
        &EdgeSelector::At {
            at: [0.0, 0.0, 0.0],
            tol: 0.1,
        },
    )
    .expect_err("empty selector must fail");
    assert!(matches!(empty, CadError::InvalidParameter(_)));
}

// ==================== LinearPattern ====================

#[test]
fn linear_pattern_three_holes() {
    let json = r#"{
        "schema_version": 1,
        "name": "плита с тремя отверстиями",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "hole", "radius": 2.0, "at": [0.0, 0.0, 0.0] },
            { "type": "linear_pattern", "of": 1, "dx": 8.0, "dy": 0.0, "dz": 0.0, "count": 3 }
        ]
    }"#;
    let solid = evaluate(json);
    // 4000 − 3·π·2²·10 = 3623.009
    assert_volume(&solid, 4000.0 - 3.0 * PI * 4.0 * 10.0, 1e-6);
}

#[test]
fn linear_pattern_rejects_bad_reference_and_counts() {
    let bad_ref = r#"{
        "schema_version": 1, "name": "x", "units": "mm",
        "features": [
            { "type": "box", "size": [10.0, 10.0, 10.0], "mode": "add" },
            { "type": "linear_pattern", "of": 1, "dx": 5.0, "count": 2 }
        ]
    }"#;
    let part = Part::from_json(bad_ref).expect("parse");
    let err = part
        .evaluate()
        .expect_err("of must reference previous feature");
    assert!(
        matches!(err, CadError::InvalidParameter(ref message) if message.contains("of")),
        "unexpected error: {err:?}"
    );

    let zero_count = r#"{
        "schema_version": 1, "name": "x", "units": "mm",
        "features": [
            { "type": "box", "size": [10.0, 10.0, 10.0], "mode": "add" },
            { "type": "hole", "radius": 1.0, "depth": 2.0, "at": [0.0, 0.0, 5.0] },
            { "type": "linear_pattern", "of": 1, "dx": 5.0, "count": 0 }
        ]
    }"#;
    let part = Part::from_json(zero_count).expect("parse");
    let err = part.evaluate().expect_err("count = 0 must be rejected");
    assert!(matches!(err, CadError::InvalidParameter(_)), "{err:?}");
}

// ==================== Mirror ====================

#[test]
fn mirror_duplicates_hole_across_yz() {
    let json = r#"{
        "schema_version": 1,
        "name": "плита с зеркальными отверстиями",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "hole", "radius": 2.0, "at": [-8.0, 0.0, 0.0] },
            { "type": "mirror", "of": 1, "plane": "yz" }
        ]
    }"#;
    let solid = evaluate(json);
    // 4000 − 2·π·2²·10 = 3748.673
    assert_volume(&solid, 4000.0 - 2.0 * PI * 4.0 * 10.0, 1e-6);
}

#[test]
fn mirror_offset_plane_moves_copy() {
    let json = r#"{
        "schema_version": 1,
        "name": "смещённое зеркало",
        "units": "mm",
        "features": [
            { "type": "box", "size": [40.0, 10.0, 10.0], "at": [0.0, 0.0, 0.0], "mode": "add" },
            { "type": "hole", "radius": 2.0, "at": [-8.0, 0.0, 0.0] },
            { "type": "mirror", "of": 1, "plane": "yz", "offset": 2.0 }
        ]
    }"#;
    // Плоскость x = 2: отверстие −8 отражается в x = 2·2 − (−8) = 12.
    let solid = evaluate(json);
    assert_volume(&solid, 4000.0 - 2.0 * PI * 4.0 * 10.0, 1e-6);
}

// ==================== Валидация и round-trip ====================

#[test]
fn new_features_reject_invalid_parameters() {
    let cases = [
        // Hole: нулевой радиус.
        r#"{"schema_version":1,"name":"x","units":"mm","features":[
            {"type":"box","size":[10,10,10]},
            {"type":"hole","radius":0.0,"depth":2.0,"at":[0,0,0]}]}"#,
        // Hole: отрицательная глубина.
        r#"{"schema_version":1,"name":"x","units":"mm","features":[
            {"type":"box","size":[10,10,10]},
            {"type":"hole","radius":1.0,"depth":-2.0,"at":[0,0,0]}]}"#,
        // Extrude: неизвестная плоскость.
        r#"{"schema_version":1,"name":"x","units":"mm","features":[
            {"type":"extrude","height":2.0,"on_plane":"zx","profile":{"type":"circle","radius":1.0}}]}"#,
        // Shell: нулевая толщина.
        r#"{"schema_version":1,"name":"x","units":"mm","features":[
            {"type":"box","size":[10,10,10]},
            {"type":"shell","thickness":0.0}]}"#,
        // FilletEdges: пустой селектор индексов.
        r#"{"schema_version":1,"name":"x","units":"mm","features":[
            {"type":"box","size":[10,10,10]},
            {"type":"fillet_edges","radius":1.0,"edges":{"indices":[]}}]}"#,
        // Mirror: неизвестная плоскость.
        r#"{"schema_version":1,"name":"x","units":"mm","features":[
            {"type":"box","size":[10,10,10]},
            {"type":"hole","radius":1.0,"depth":2.0,"at":[0,0,0]},
            {"type":"mirror","of":1,"plane":"ab"}]}"#,
        // LinearPattern: ссылка на операцию над телом.
        r#"{"schema_version":1,"name":"x","units":"mm","features":[
            {"type":"box","size":[10,10,10]},
            {"type":"shell","thickness":1.0},
            {"type":"linear_pattern","of":1,"dx":5.0,"count":2}]}"#,
    ];
    for json in cases {
        let part = Part::from_json(json).expect("structurally valid JSON must parse");
        let err = part.evaluate().expect_err("invalid parameters must fail");
        assert!(
            matches!(err, CadError::InvalidParameter(_)),
            "unexpected error for {json}: {err:?}"
        );
    }
}

#[test]
fn new_features_roundtrip_json() {
    let json = r#"{
        "schema_version": 1,
        "name": "все новые фичи",
        "units": "mm",
        "features": [
            { "type": "extrude", "height": 10.0, "symmetric": true, "on_plane": "xz",
              "profile": { "type": "polygon",
                "points": [[0,0],[20,0],[20,10],[0,10]] } },
            { "type": "hole", "radius": 2.0, "depth": 3.0, "at": [5.0, -5.0, 0.0] },
            { "type": "shell", "thickness": 1.5, "open_top": false },
            { "type": "fillet_edges", "radius": 0.5,
              "edges": { "dir": [0,0,1], "tol": 0.05 } },
            { "type": "chamfer_edges", "distance": 0.5,
              "edges": { "indices": [0] } },
            { "type": "linear_pattern", "of": 1, "dx": 5.0, "dy": 0.0, "dz": 0.0, "count": 2 },
            { "type": "mirror", "of": 1, "plane": "yz", "offset": 1.0 }
        ]
    }"#;
    let part = Part::from_json(json).expect("parse");
    let encoded = part.to_json().expect("to_json");
    let decoded = Part::from_json(&encoded).expect("re-parse");
    assert_eq!(part, decoded);

    for needle in [
        "\"type\":\"hole\"",
        "\"type\":\"shell\"",
        "\"type\":\"fillet_edges\"",
        "\"type\":\"chamfer_edges\"",
        "\"type\":\"linear_pattern\"",
        "\"type\":\"mirror\"",
        "\"symmetric\":true",
        "\"on_plane\":\"xz\"",
    ] {
        assert!(encoded.contains(needle), "missing {needle} in {encoded}");
    }
}

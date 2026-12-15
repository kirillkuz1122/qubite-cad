//! Тесты анализа технологичности (DFM) в `qc check-print`:
//! нависания, ориентация, оценка тонких стенок, JSON-схема и коды возврата.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::check::{DfmOptions, analyze_dfm};

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-dfm-{}-{tag}-{n}", std::process::id()));
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

fn write_part(dir: &Path, name: &str, features: &str) -> PathBuf {
    let path = dir.join(format!("{name}.json"));
    let json = format!(
        "{{\n  \"schema_version\": 1,\n  \"name\": \"{name}\",\n  \"units\": \"mm\",\n  \"features\": [\n{features}\n  ]\n}}\n"
    );
    fs::write(&path, json).expect("записать part.json");
    path
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("запустить бинарь qc")
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
}

fn json_of(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout должен быть JSON: {err}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn cube_20_part(dir: &Path) -> PathBuf {
    write_part(
        dir,
        "cube_20",
        r#"    {"type": "box", "mode": "add", "name": "body", "size": [20, 20, 20], "at": [0, 0, 10]}"#,
    )
}

#[test]
fn cube_has_zero_overhang_and_no_thin_walls() {
    let dir = temp_dir("cube");
    let part = cube_20_part(&dir);
    let output = run(&["check-print", as_arg(&part), "--dfm", "--json"]);
    assert_exit(&output, 0);
    let value = json_of(&output);

    assert_eq!(value["verdict"].as_str(), Some("ok"));
    assert_eq!(value["ok"], serde_json::Value::Bool(true));
    let dfm = &value["dfm"];
    assert_eq!(dfm["overhang_angle_deg"].as_f64(), Some(45.0));
    assert!(
        dfm["overhang_area_mm2"].as_f64().unwrap().abs() < 1e-6,
        "нависаний у куба на столе быть не должно: {}",
        dfm["overhang_area_mm2"]
    );
    assert!(dfm["overhang_percent"].as_f64().unwrap().abs() < 1e-6);
    assert_eq!(dfm["orientation"]["best_axis"].as_str(), Some("+Z"));
    assert_eq!(dfm["orientation"]["current_axis"].as_str(), Some("+Z"));
    assert!(
        dfm["orientation"]["best_overhang_percent"]
            .as_f64()
            .unwrap()
            .abs()
            < 1e-6
    );
    assert!(
        dfm["orientation"]["current_overhang_percent"]
            .as_f64()
            .unwrap()
            .abs()
            < 1e-6
    );
    assert_eq!(
        dfm["orientation"]["candidates"].as_array().unwrap().len(),
        6
    );

    let thin = &dfm["thin_walls"];
    let min_thickness = thin["min_thickness_mm"].as_f64().expect("min_thickness_mm");
    assert!(
        (min_thickness - 20.0).abs() < 0.5,
        "толщина куба должна быть ~20 мм, получено {min_thickness}"
    );
    assert_eq!(thin["segments_below_min"].as_u64(), Some(0));
    assert_eq!(thin["min_wall_mm"].as_f64(), Some(0.8));
    assert!(thin["measured_segments"].as_u64().unwrap_or(0) > 0);
    assert_eq!(
        dfm["small_holes"]["implemented"],
        serde_json::Value::Bool(false)
    );
    assert!(!dfm["limitations"].as_array().unwrap().is_empty());

    let human = run(&["check-print", as_arg(&part), "--dfm"]);
    assert_exit(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        stdout.contains("Технологичность (DFM)"),
        "нет блока DFM:\n{stdout}"
    );
    assert!(
        stdout.contains("нависания"),
        "нет строки нависаний:\n{stdout}"
    );
    assert!(
        stdout.contains("ориентация"),
        "нет строки ориентации:\n{stdout}"
    );
    assert!(
        stdout.contains("тонкие стенки"),
        "нет строки стенок:\n{stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn without_dfm_output_stays_old_and_has_no_dfm_field() {
    let dir = temp_dir("old");
    let part = cube_20_part(&dir);

    let json_out = run(&["check-print", as_arg(&part), "--json"]);
    assert_exit(&json_out, 0);
    let value = json_of(&json_out);
    assert!(
        value.get("dfm").is_none(),
        "без --dfm поля dfm быть не должно: {value}"
    );

    let human = run(&["check-print", as_arg(&part)]);
    assert_exit(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        !stdout.contains("Технологичность"),
        "без --dfm блока DFM быть не должно:\n{stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn overhanging_tee_has_overhang_and_recommends_flip() {
    let dir = temp_dir("tee");
    let part = write_part(
        &dir,
        "tee",
        r#"    {"type": "box", "mode": "add", "name": "stem", "size": [20, 20, 10], "at": [0, 0, 5]},
    {"type": "box", "mode": "add", "name": "cap", "size": [40, 40, 5], "at": [0, 0, 12.5]}"#,
    );
    let output = run(&["check-print", as_arg(&part), "--dfm", "--json"]);
    assert_exit(&output, 0);
    let value = json_of(&output);

    assert_eq!(value["verdict"].as_str(), Some("warning"));
    assert_eq!(value["ok"], serde_json::Value::Bool(true));
    let dfm = &value["dfm"];
    let area = dfm["overhang_area_mm2"].as_f64().unwrap();
    assert!(
        (area - 1200.0).abs() < 60.0,
        "площадь нависаний полки ~1200 мм², получено {area}"
    );
    let percent = dfm["overhang_percent"].as_f64().unwrap();
    assert!(
        (percent - 27.27).abs() < 2.0,
        "доля нависаний ~27.3 %, получено {percent}"
    );
    assert_eq!(dfm["orientation"]["current_axis"].as_str(), Some("+Z"));
    assert_eq!(dfm["orientation"]["best_axis"].as_str(), Some("-Z"));
    assert!(
        dfm["orientation"]["best_overhang_percent"]
            .as_f64()
            .unwrap()
            < 0.5,
        "переворот должен убирать нависания: {}",
        dfm["orientation"]["best_overhang_percent"]
    );
    assert!(
        dfm["orientation"]["current_overhang_percent"]
            .as_f64()
            .unwrap()
            > 20.0
    );
    let candidates = dfm["orientation"]["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 6);
    let plus_z = candidates
        .iter()
        .find(|c| c["axis"].as_str() == Some("+Z"))
        .expect("кандидат +Z");
    let minus_z = candidates
        .iter()
        .find(|c| c["axis"].as_str() == Some("-Z"))
        .expect("кандидат -Z");
    assert!((plus_z["height_mm"].as_f64().unwrap() - 15.0).abs() < 0.1);
    assert!((minus_z["height_mm"].as_f64().unwrap() - 15.0).abs() < 0.1);
    assert!((minus_z["bed_contact_area_mm2"].as_f64().unwrap() - 1600.0).abs() < 60.0);

    let warnings = value["warnings"].as_array().unwrap();
    let text = warnings
        .iter()
        .filter_map(|w| w.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("нависания"),
        "нет предупреждения о нависаниях: {text}"
    );
    assert!(
        text.contains("ориентация") && text.contains("+Z"),
        "нет рекомендации ориентации: {text}"
    );

    let human = run(&["check-print", as_arg(&part), "--dfm"]);
    assert_exit(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        stdout.contains("печатать гранью +Z вниз"),
        "в тексте нет рекомендации перевернуть:\n{stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slanted_loft_part_has_overhang_and_recommends_flip() {
    let dir = temp_dir("slanted");
    let part = write_part(
        &dir,
        "slanted_loft",
        r#"    {"type": "loft", "mode": "add", "name": "body", "ruled": true, "sections": [
      {"profile": {"type": "polygon", "points": [[-5, -5], [5, -5], [5, 5], [-5, 5]]}, "at": [0, 0, 0]},
      {"profile": {"type": "polygon", "points": [[-20, -20], [20, -20], [20, 20], [-20, 20]]}, "at": [0, 0, 10]}
    ]}"#,
    );
    let output = run(&["check-print", as_arg(&part), "--dfm", "--json"]);
    assert_exit(&output, 0);
    let value = json_of(&output);
    let dfm = &value["dfm"];
    let area = dfm["overhang_area_mm2"].as_f64().unwrap();
    assert!(
        area > 100.0,
        "наклонные стенки должны давать нависания: {area}"
    );
    let percent = dfm["overhang_percent"].as_f64().unwrap();
    assert!(
        percent > 10.0,
        "доля нависаний наклонных стенок: {percent} %"
    );
    assert_eq!(dfm["orientation"]["best_axis"].as_str(), Some("-Z"));
    assert!(
        dfm["orientation"]["best_overhang_percent"]
            .as_f64()
            .unwrap()
            < 0.5
    );
    assert!((dfm["orientation"]["current_height_mm"].as_f64().unwrap() - 10.0).abs() < 0.1);
    let warnings = value["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("нависания")),
        "нет предупреждения о нависаниях: {warnings:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn thin_standing_and_flat_plates_are_detected() {
    let dir = temp_dir("thin");
    let standing = write_part(
        &dir,
        "standing_plate",
        r#"    {"type": "box", "mode": "add", "name": "wall", "size": [0.5, 20, 20], "at": [0, 0, 10]}"#,
    );
    let output = run(&["check-print", as_arg(&standing), "--dfm", "--json"]);
    assert_exit(&output, 0);
    let value = json_of(&output);
    assert_eq!(value["verdict"].as_str(), Some("warning"));
    assert_eq!(value["ok"], serde_json::Value::Bool(true));
    let thin = &value["dfm"]["thin_walls"];
    let min_thickness = thin["min_thickness_mm"].as_f64().unwrap();
    assert!(
        (min_thickness - 0.5).abs() < 0.1,
        "толщина стоячей пластины ~0.5 мм, получено {min_thickness}"
    );
    assert!(thin["segments_below_min"].as_u64().unwrap() > 0);
    let warnings = value["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("тонкие стенки")),
        "нет предупреждения о тонких стенках: {warnings:?}"
    );

    // --strict превращает предупреждения DFM в ошибки (код 5).
    let strict = run(&[
        "check-print",
        as_arg(&standing),
        "--dfm",
        "--strict",
        "--json",
    ]);
    assert_exit(&strict, 5);
    let strict_value = json_of(&strict);
    assert_eq!(strict_value["verdict"].as_str(), Some("fail"));
    assert_eq!(strict_value["ok"], serde_json::Value::Bool(false));
    assert!(!strict_value["errors"].as_array().unwrap().is_empty());

    // --min-wall сам включает DFM; порог ниже 0.5 мм — замечаний нет.
    let ok = run(&[
        "check-print",
        as_arg(&standing),
        "--min-wall",
        "0.3",
        "--json",
    ]);
    assert_exit(&ok, 0);
    let ok_value = json_of(&ok);
    assert!(ok_value.get("dfm").is_some());
    assert_eq!(
        ok_value["dfm"]["thin_walls"]["segments_below_min"].as_u64(),
        Some(0)
    );
    assert_eq!(
        ok_value["dfm"]["thin_walls"]["min_wall_mm"].as_f64(),
        Some(0.3)
    );
    assert_eq!(ok_value["verdict"].as_str(), Some("ok"));

    // Лежащая пластина 20×20×0.5 тоже ловится срезами вдоль X/Y.
    let flat = write_part(
        &dir,
        "flat_plate",
        r#"    {"type": "box", "mode": "add", "name": "plate", "size": [20, 20, 0.5], "at": [0, 0, 0.25]}"#,
    );
    let flat_out = run(&["check-print", as_arg(&flat), "--dfm", "--json"]);
    assert_exit(&flat_out, 0);
    let flat_value = json_of(&flat_out);
    let flat_thin = &flat_value["dfm"]["thin_walls"];
    let flat_min = flat_thin["min_thickness_mm"].as_f64().unwrap();
    assert!(
        (flat_min - 0.5).abs() < 0.1,
        "толщина лежащей пластины ~0.5 мм, получено {flat_min}"
    );
    assert!(flat_thin["segments_below_min"].as_u64().unwrap() > 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dfm_json_schema_has_required_fields() {
    let dir = temp_dir("schema");
    let part = write_part(
        &dir,
        "schema_tee",
        r#"    {"type": "box", "mode": "add", "name": "stem", "size": [20, 20, 10], "at": [0, 0, 5]},
    {"type": "box", "mode": "add", "name": "cap", "size": [40, 40, 5], "at": [0, 0, 12.5]}"#,
    );
    let output = run(&[
        "check-print",
        as_arg(&part),
        "--dfm",
        "--overhang-angle",
        "30",
        "--min-wall",
        "1.0",
        "--json",
    ]);
    assert_exit(&output, 0);
    let value = json_of(&output);
    let dfm = value["dfm"].as_object().expect("dfm — объект");

    for key in [
        "overhang_area_mm2",
        "overhang_percent",
        "overhang_angle_deg",
        "total_area_mm2",
        "area_above_bed_mm2",
    ] {
        assert!(
            dfm.get(key).is_some_and(|v| v.is_number()),
            "нет числа {key}"
        );
    }
    assert_eq!(dfm["overhang_angle_deg"].as_f64(), Some(30.0));

    let orientation = dfm["orientation"]
        .as_object()
        .expect("orientation — объект");
    for key in [
        "best_axis",
        "best_overhang_percent",
        "current_overhang_percent",
        "best_overhang_area_mm2",
        "current_overhang_area_mm2",
        "current_height_mm",
        "best_height_mm",
        "candidates",
    ] {
        assert!(orientation.contains_key(key), "нет поля orientation.{key}");
    }
    assert!(orientation["best_axis"].is_string());
    let candidates = orientation["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 6);
    for candidate in candidates {
        for key in [
            "axis",
            "overhang_area_mm2",
            "overhang_percent",
            "bed_contact_area_mm2",
            "height_mm",
        ] {
            assert!(
                candidate.get(key).is_some(),
                "нет поля кандидата {key}: {candidate}"
            );
        }
    }

    let thin = dfm["thin_walls"].as_object().expect("thin_walls — объект");
    for key in [
        "min_wall_mm",
        "min_thickness_mm",
        "segments_below_min",
        "measured_segments",
        "slices_per_axis",
        "note",
    ] {
        assert!(thin.contains_key(key), "нет поля thin_walls.{key}");
    }
    assert_eq!(thin["min_wall_mm"].as_f64(), Some(1.0));
    assert!(thin["note"].as_str().unwrap().contains("оценка"));
    assert!(dfm["small_holes"].is_object());
    assert!(dfm["limitations"].as_array().is_some_and(|l| !l.is_empty()));

    let human = run(&["check-print", as_arg(&part), "--dfm", "--min-wall", "1.0"]);
    assert_exit(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        stdout.contains("оценка по срезам"),
        "нет оговорки об оценке:\n{stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bad_dfm_flags_are_model_errors() {
    let dir = temp_dir("bad");
    let part = cube_20_part(&dir);

    for args in [
        vec![
            "check-print",
            as_arg(&part),
            "--dfm",
            "--overhang-angle",
            "0",
        ],
        vec![
            "check-print",
            as_arg(&part),
            "--dfm",
            "--overhang-angle",
            "100",
        ],
        vec!["check-print", as_arg(&part), "--dfm", "--min-wall", "0"],
        vec!["check-print", as_arg(&part), "--dfm", "--min-wall", "-0.5"],
    ] {
        let output = run(&args);
        assert_exit(&output, 2);
        assert!(!output.stderr.is_empty(), "ошибка должна попасть в stderr");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn overhang_angle_threshold_is_respected_on_sloped_faces() {
    // Два треугольника с нормалями под 30° и 60° к −Z.
    // При пороге 45° нависает только 30°, при 65° — оба.
    let triangle = |theta_deg: f64, x: f64| {
        let theta = theta_deg.to_radians();
        let p0 = [x, 0.0, 10.0];
        let v = [0.0, 1.0, 0.0];
        let u = [theta.cos(), 0.0, theta.sin()];
        // Порядок вершин P0, P0+v, P0+u даёт нормаль v×u = (sinθ, 0, −cosθ).
        let p1 = [p0[0] + v[0], p0[1] + v[1], p0[2] + v[2]];
        let p2 = [p0[0] + u[0], p0[1] + u[1], p0[2] + u[2]];
        ([p0, p1, p2], theta)
    };
    let (t30, _) = triangle(30.0, 0.0);
    let (t60, _) = triangle(60.0, 5.0);
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    for tri in [t30, t60] {
        let base = positions.len() as u32;
        positions.extend(tri);
        indices.extend([base, base + 1, base + 2]);
    }

    let report45 = analyze_dfm(
        &positions,
        &indices,
        &DfmOptions {
            overhang_angle_deg: 45.0,
            ..DfmOptions::default()
        },
    );
    assert!(
        (report45.overhang_area_mm2 - 0.5).abs() < 1e-6,
        "при 45° нависает только грань 30°: {}",
        report45.overhang_area_mm2
    );
    assert!((report45.overhang_percent - 50.0).abs() < 1e-6);

    let report65 = analyze_dfm(
        &positions,
        &indices,
        &DfmOptions {
            overhang_angle_deg: 65.0,
            ..DfmOptions::default()
        },
    );
    assert!(
        (report65.overhang_area_mm2 - 1.0).abs() < 1e-6,
        "при 65° нависают обе грани: {}",
        report65.overhang_area_mm2
    );
    assert!((report65.overhang_percent - 100.0).abs() < 1e-6);

    let report20 = analyze_dfm(
        &positions,
        &indices,
        &DfmOptions {
            overhang_angle_deg: 20.0,
            ..DfmOptions::default()
        },
    );
    assert!(report20.overhang_area_mm2.abs() < 1e-6);
}

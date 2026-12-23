//! Тесты таймлайна: схема v2 (id/name/enabled/rollback), отчёт о построении,
//! команды истории и CLI `timeline`/`feature`/`rollback`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use qubite_cad::error::CadError;
use qubite_cad::history::{self, HistoryCommand};
use qubite_cad::part::{FeatureKind, FeatureStatus, Mode, Part};
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-timeline-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

/// v1-деталь из 4 фич с именами (как examples/parts/bracket.json).
const V1_BRACKET: &str = r#"{
  "schema_version": 1,
  "name": "bracket",
  "units": "mm",
  "material": {"density_g_cm3": 7.85},
  "features": [
    {"type": "box", "mode": "add", "name": "plate", "size": [60, 40, 8], "at": [0.0, 0.0, 4.0]},
    {"type": "box", "mode": "add", "name": "wall", "size": [8, 40, 50], "at": [26.0, 0.0, 32.0]},
    {"type": "cylinder", "mode": "cut", "name": "mount_hole_l", "radius": 4.0, "height": 12.0, "at": [-16.0, 0.0, -1.0]},
    {"type": "cylinder", "mode": "cut", "name": "mount_hole_r", "radius": 4.0, "height": 12.0, "at": [16.0, 0.0, -1.0]}
  ]
}"#;

#[test]
fn v1_is_read_as_v2_with_ids_and_names() {
    let part = Part::from_json(V1_BRACKET).expect("v1 должен читаться");
    assert_eq!(part.schema_version, 2, "в памяти схема уже v2");
    assert_eq!(part.next_feature_id, 5);
    assert_eq!(part.rollback, None);
    let ids: Vec<u32> = part.features.iter().map(|f| f.id).collect();
    assert_eq!(ids, vec![1, 2, 3, 4]);
    assert!(part.features.iter().all(|f| f.enabled));
    assert_eq!(part.features[0].name.as_deref(), Some("plate"));
    assert_eq!(part.features[3].name.as_deref(), Some("mount_hole_r"));

    let encoded = part.to_json().expect("to_json");
    let value: Value = serde_json::from_str(&encoded).expect("valid json");
    assert_eq!(value["schema_version"].as_u64(), Some(2));
    assert_eq!(value["features"][0]["id"].as_u64(), Some(1));
    assert_eq!(value["features"][0]["name"].as_str(), Some("plate"));
}

#[test]
fn v2_roundtrip_preserves_name_enabled_rollback() {
    let json = r#"{
      "schema_version": 2,
      "name": "b",
      "units": "mm",
      "rollback": 1,
      "next_feature_id": 3,
      "features": [
        {"id": 1, "name": "plate", "type": "box", "size": [10, 10, 10], "mode": "add"},
        {"id": 2, "name": "hole", "enabled": false, "type": "cylinder", "radius": 2.0, "height": 20.0, "mode": "cut"}
      ]
    }"#;
    let part = Part::from_json(json).expect("v2 должен читаться");
    assert_eq!(part.rollback, Some(1));
    assert!(!part.features[1].enabled);
    let encoded = part.to_json().expect("to_json");
    let decoded = Part::from_json(&encoded).expect("re-parse");
    assert_eq!(part, decoded);
}

#[test]
fn v2_rejects_bad_ids_rollback_and_versions() {
    // Повторный id.
    let dup = r#"{"schema_version":2,"name":"x","units":"mm","features":[
        {"id":1,"type":"box","size":[1,1,1]},
        {"id":1,"type":"box","size":[1,1,1]}]}"#;
    assert!(matches!(
        Part::from_json(dup).expect_err("повторный id"),
        CadError::InvalidParameter(_)
    ));
    // Нулевой id.
    let zero = r#"{"schema_version":2,"name":"x","units":"mm","features":[
        {"type":"box","size":[1,1,1]}]}"#;
    assert!(matches!(
        Part::from_json(zero).expect_err("нулевой id"),
        CadError::InvalidParameter(_)
    ));
    // rollback больше длины.
    let bad_rb = r#"{"schema_version":2,"name":"x","units":"mm","rollback":5,"features":[
        {"id":1,"type":"box","size":[1,1,1]}]}"#;
    assert!(matches!(
        Part::from_json(bad_rb).expect_err("rollback > len"),
        CadError::InvalidParameter(_)
    ));
    // next_feature_id поднимается до max(id)+1.
    let low_next = r#"{"schema_version":2,"name":"x","units":"mm","next_feature_id":1,"features":[
        {"id":7,"type":"box","size":[1,1,1]}]}"#;
    let part = Part::from_json(low_next).expect("parse");
    assert_eq!(part.next_feature_id, 8);
    // Версия 0 и 3 отвергаются.
    for v in [0, 3] {
        let json = format!(
            r#"{{"schema_version":{v},"name":"x","units":"mm","features":[{{"id":1,"type":"box","size":[1,1,1]}}]}}"#
        );
        assert!(Part::from_json(&json).is_err(), "версия {v}");
    }
}

#[test]
fn move_changes_order_and_geometry() {
    // box(20³, add) + cylinder(r5,h30, cut). Порядок важен: первая фича обязана быть add.
    let json = r#"{
      "schema_version": 2,
      "name": "mv",
      "units": "mm",
      "next_feature_id": 3,
      "features": [
        {"id": 1, "name": "cube", "type": "box", "size": [20, 20, 20], "at": [0, 0, 0], "mode": "add"},
        {"id": 2, "name": "bore", "type": "cylinder", "radius": 5.0, "height": 30.0, "at": [0, 0, -5], "mode": "cut"}
      ]
    }"#;
    let mut part = Part::from_json(json).expect("parse");
    let before = part.evaluate_report();
    assert!(before.solid.is_some());
    let volume_before = before.solid.as_ref().unwrap().volume();

    // Переставляем cut на первое место: первая фича — cut, значит ошибка.
    let change = history::apply(&mut part, HistoryCommand::Move { from: 1, to: 0 }).expect("move");
    assert_eq!(
        part.features.iter().map(|f| f.id).collect::<Vec<_>>(),
        vec![2, 1]
    );
    assert_eq!(change.report.failed_at, Some(0), "ошибка на первой фиче");
    assert!(change.report.solid.is_none());

    // Возвращаем: геометрия и порядок восстановлены, объём прежний.
    let change =
        history::apply(&mut part, HistoryCommand::Move { from: 1, to: 0 }).expect("move back");
    assert_eq!(
        part.features.iter().map(|f| f.id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(change.report.failed_at.is_none());
    let volume_after = change.report.solid.as_ref().unwrap().volume();
    assert!((volume_after - volume_before).abs() < 1e-6);
}

#[test]
fn disabled_feature_is_not_built() {
    let json = r#"{
      "schema_version": 2,
      "name": "dis",
      "units": "mm",
      "next_feature_id": 3,
      "features": [
        {"id": 1, "type": "box", "size": [20, 20, 20], "at": [0, 0, 0], "mode": "add"},
        {"id": 2, "enabled": false, "type": "cylinder", "radius": 5.0, "height": 30.0, "at": [0, 0, -5], "mode": "cut"}
      ]
    }"#;
    let part = Part::from_json(json).expect("parse");
    let report = part.evaluate_report();
    assert!(matches!(report.statuses[0], FeatureStatus::Ok));
    assert!(matches!(report.statuses[1], FeatureStatus::Disabled));
    let volume = report.solid.as_ref().expect("тело").volume();
    assert!(
        (volume - 8000.0).abs() < 1e-3,
        "отверстие не вырезано: {volume}"
    );
    assert!(part.evaluate().is_ok());

    // Все фичи подавлены — пустое тело без ошибки.
    let all_off = r#"{
      "schema_version": 2, "name": "off", "units": "mm",
      "features": [
        {"id": 1, "enabled": false, "type": "box", "size": [10, 10, 10], "mode": "add"}
      ]
    }"#;
    let part = Part::from_json(all_off).expect("parse");
    let report = part.evaluate_report();
    assert!(report.solid.is_none());
    assert!(report.failed_at.is_none());
    assert!(matches!(report.statuses[0], FeatureStatus::Disabled));
    assert!(matches!(
        part.evaluate(),
        Err(CadError::InvalidParameter(_))
    ));
}

#[test]
fn rollback_builds_only_prefix() {
    let mut part = Part::from_json(V1_BRACKET).expect("parse");
    part.rollback = Some(2);
    let report = part.evaluate_report();
    assert_eq!(report.last_applied, Some(1));
    assert!(matches!(report.statuses[0], FeatureStatus::Ok));
    assert!(matches!(report.statuses[1], FeatureStatus::Ok));
    assert!(matches!(report.statuses[2], FeatureStatus::AfterRollback));
    assert!(matches!(report.statuses[3], FeatureStatus::AfterRollback));
    let _prefix_volume = report.solid.as_ref().expect("префикс").volume();

    // rollback = 0 — пустое тело, все за маркером.
    part.rollback = Some(0);
    let report = part.evaluate_report();
    assert!(report.solid.is_none());
    assert!(
        report
            .statuses
            .iter()
            .all(|s| matches!(s, FeatureStatus::AfterRollback))
    );
}

#[test]
fn error_mid_history_keeps_prefix_body() {
    let json = r#"{
      "schema_version": 2,
      "name": "err",
      "units": "mm",
      "next_feature_id": 5,
      "features": [
        {"id": 1, "name": "plate", "type": "box", "size": [40, 40, 10], "at": [0, 0, 0], "mode": "add"},
        {"id": 2, "name": "hole", "type": "cylinder", "radius": 5.0, "height": 30.0, "at": [0, 0, -5], "mode": "cut"},
        {"id": 3, "name": "bad", "type": "fillet_all", "radius": 100.0},
        {"id": 4, "name": "tail", "type": "box", "size": [2, 2, 2], "at": [0, 0, 10], "mode": "add"}
      ]
    }"#;
    let part = Part::from_json(json).expect("parse");
    let report = part.evaluate_report();
    assert_eq!(report.failed_at, Some(2));
    assert_eq!(report.last_applied, Some(1));
    assert!(matches!(report.statuses[0], FeatureStatus::Ok));
    assert!(matches!(report.statuses[1], FeatureStatus::Ok));
    assert!(matches!(report.statuses[2], FeatureStatus::Error { .. }));
    assert!(matches!(report.statuses[3], FeatureStatus::Blocked));
    let solid = report.solid.as_ref().expect("тело-префикс не потеряно");
    assert!(solid.volume() > 0.0, "префикс после cut");

    // rollback=2 убирает ошибку.
    let mut part2 = part.clone();
    part2.rollback = Some(2);
    let report2 = part2.evaluate_report();
    assert!(report2.failed_at.is_none());
    assert!(matches!(report2.statuses[2], FeatureStatus::AfterRollback));
    assert!(matches!(report2.statuses[3], FeatureStatus::AfterRollback));
}

#[test]
fn history_command_rules() {
    let mut part = Part::from_json(V1_BRACKET).expect("parse");
    assert_eq!(part.next_feature_id, 5);

    // Нельзя удалить последнюю фичу.
    let one = r#"{"schema_version":2,"name":"one","units":"mm","features":[
        {"id":1,"type":"box","size":[10,10,10],"mode":"add"}]}"#;
    let mut single = Part::from_json(one).expect("parse");
    let snapshot = single.clone();
    assert!(history::apply(&mut single, HistoryCommand::Delete { position: 0 }).is_err());
    assert_eq!(single, snapshot, "при ошибке Part не меняется");

    // Add: новый id, next_feature_id растёт, id не переиспользуется.
    let kind = FeatureKind::Box {
        size: [5.0, 5.0, 5.0],
        at: [0.0, 0.0, 4.0],
        mode: Mode::Add,
    };
    let change = history::apply(&mut part, HistoryCommand::Add { kind, at: 4 }).expect("add");
    assert_eq!(part.features[4].id, 5);
    assert_eq!(part.next_feature_id, 6);
    assert_eq!(change.focus_id, Some(5));

    // Rename (пустое имя сбрасывает) и SetEnabled.
    history::apply(
        &mut part,
        HistoryCommand::Rename {
            position: 0,
            name: Some("base".to_string()),
        },
    )
    .expect("rename");
    assert_eq!(part.features[0].name.as_deref(), Some("base"));
    // Duplicate: новый id, имя с суффиксом «(копия)».
    let change = history::apply(&mut part, HistoryCommand::Duplicate { position: 0 }).expect("dup");
    let dup = change.focus_id.expect("focus id");
    let dup_feature = part.feature_by_id(dup).expect("дубликат");
    assert_eq!(dup_feature.name.as_deref(), Some("base (копия)"));
    assert_eq!(part.features[1].id, dup);
    // Удаляем дубликат, чтобы не мешал дальнейшим проверкам.
    history::apply(&mut part, HistoryCommand::Delete { position: 1 }).expect("delete dup");

    history::apply(
        &mut part,
        HistoryCommand::Rename {
            position: 0,
            name: None,
        },
    )
    .expect("rename clear");
    assert_eq!(part.features[0].name, None);

    let change = history::apply(
        &mut part,
        HistoryCommand::SetEnabled {
            position: 2,
            enabled: false,
        },
    )
    .expect("disable");
    assert!(!part.features[2].enabled);
    // Подавленная фича не даёт ошибок и не строится.
    assert!(change.report.failed_at.is_none());

    // Add в позицию маркера при активном rollback сдвигает маркер.
    let mut p = Part::from_json(V1_BRACKET).expect("parse");
    history::apply(&mut p, HistoryCommand::SetRollback { built: 2 }).expect("rollback");
    let kind = FeatureKind::Box {
        size: [4.0, 4.0, 4.0],
        at: [0.0, 0.0, 8.0],
        mode: Mode::Add,
    };
    history::apply(&mut p, HistoryCommand::Add { kind, at: 2 }).expect("add at marker");
    assert_eq!(p.rollback, Some(3), "маркер сдвинулся за новой фичей");
    assert_eq!(p.features[2].id, 5);
    assert_eq!(p.features.len(), 5);

    // Delete уменьшает маркер и выбирает соседа.
    let change = history::apply(&mut p, HistoryCommand::Delete { position: 2 }).expect("delete");
    assert_eq!(p.rollback, Some(2));
    assert!(change.focus_id.is_some());

    // SetRollback == len снимает маркер.
    let len = p.features.len();
    history::apply(&mut p, HistoryCommand::SetRollback { built: len }).expect("end");
    assert_eq!(p.rollback, None);
}

#[test]
fn metadata_history_commands_reuse_previous_report() {
    let json = r#"{
      "schema_version": 2,
      "name": "meta",
      "units": "mm",
      "next_feature_id": 4,
      "features": [
        {"id": 1, "name": "plate", "type": "box", "size": [20, 20, 10], "at": [0, 0, 5], "mode": "add"},
        {"id": 2, "name": "bad", "type": "fillet_all", "radius": 100.0},
        {"id": 3, "name": "tail", "type": "box", "size": [5, 5, 5], "at": [0, 0, 12], "mode": "add"}
      ]
    }"#;
    let mut part = Part::from_json(json).expect("parse");
    let mut previous = Some(part.evaluate_report());
    let change = history::apply_with_previous(
        &mut part,
        HistoryCommand::Rename {
            position: 1,
            name: Some("плохой".to_string()),
        },
        &mut previous,
    )
    .expect("rename");
    assert!(!change.geometry_changed);
    assert!(previous.is_none(), "старый отчёт передан в Change");
    assert_eq!(change.report.failed_at, Some(1));
    match &change.report.statuses[1] {
        FeatureStatus::Error { message } => assert!(message.contains("плохой"), "{message}"),
        other => panic!("ожидалась ошибка, получено {other:?}"),
    }

    // Подавление заблокированной фичи не меняет геометрию.
    let mut previous = Some(change.report);
    let change = history::apply_with_previous(
        &mut part,
        HistoryCommand::SetEnabled {
            position: 2,
            enabled: false,
        },
        &mut previous,
    )
    .expect("disable blocked");
    assert!(!change.geometry_changed);
    assert!(matches!(change.report.statuses[2], FeatureStatus::Disabled));

    // Подавление активной фичи меняет тело — отчёт пересчитывается.
    let mut previous = Some(change.report);
    let change = history::apply_with_previous(
        &mut part,
        HistoryCommand::SetEnabled {
            position: 0,
            enabled: false,
        },
        &mut previous,
    )
    .expect("disable active");
    assert!(change.geometry_changed);
    assert!(previous.is_none());
}

// ------------------------------------------------------------------ CLI ----

fn run(args: &[&str]) -> std::process::Output {
    Command::new(BIN).args(args).output().expect("запустить qc")
}

fn assert_exit(output: &std::process::Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn json_out(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout должен быть ровно одним JSON-объектом")
}

fn as_arg(path: &Path) -> &str {
    path.to_str().expect("utf-8 путь")
}

#[test]
fn cli_timeline_feature_and_rollback() {
    let dir = temp_dir("cli");
    let part = dir.join("bracket.json");
    fs::write(&part, V1_BRACKET).expect("записать part.json");
    let p = as_arg(&part);

    // timeline --json на v1: id/имена/статусы.
    let out = run(&["timeline", p, "--json"]);
    assert_exit(&out, 0);
    let v = json_out(&out);
    assert_eq!(v["schema_version"].as_u64(), Some(2));
    assert_eq!(v["built"].as_u64(), Some(4));
    assert_eq!(v["features"][0]["id"].as_u64(), Some(1));
    assert_eq!(v["features"][0]["name"].as_str(), Some("plate"));
    assert_eq!(v["features"][0]["status"].as_str(), Some("ok"));

    // feature add: box в конец (id=5), пересекается с основанием.
    let out = run(&[
        "feature",
        "add",
        p,
        "--type",
        "box",
        "--name",
        "top",
        "--param",
        "size_x=10",
        "--param",
        "size_y=10",
        "--param",
        "size_z=5",
        "--param",
        "at_z=4",
        "--json",
    ]);
    assert_exit(&out, 0);
    let v = json_out(&out);
    assert_eq!(v["id"].as_u64(), Some(5));
    assert_eq!(v["features"].as_array().unwrap().len(), 5);

    // feature disable по индексу 5 (1-based) — подавлена, файл изменён.
    let out = run(&["feature", "disable", p, "--index", "5"]);
    assert_exit(&out, 0);
    let v: Value = serde_json::from_str(&fs::read_to_string(&part).unwrap()).unwrap();
    assert_eq!(v["features"][4]["enabled"], Value::Bool(false));

    // feature add: cut-цилиндр в конец (id=6).
    let out = run(&[
        "feature",
        "add",
        p,
        "--type",
        "cylinder",
        "--mode",
        "cut",
        "--name",
        "hole",
        "--param",
        "radius=3",
        "--param",
        "height=20",
        "--param",
        "at_z=-1",
    ]);
    assert_exit(&out, 0);
    let v: Value = serde_json::from_str(&fs::read_to_string(&part).unwrap()).unwrap();
    assert_eq!(v["features"][5]["id"].as_u64(), Some(6));

    // feature move: id=6 на позицию 3.
    let out = run(&["feature", "move", p, "--id", "6", "--to-index", "3"]);
    assert_exit(&out, 0);
    let v: Value = serde_json::from_str(&fs::read_to_string(&part).unwrap()).unwrap();
    let ids: Vec<u64> = v["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids[2], 6, "id=6 переставлен на позицию 3: {ids:?}");

    // rollback 2: строятся только первые 2, хвост after_rollback.
    let out = run(&["rollback", p, "2", "--json"]);
    assert_exit(&out, 0);
    let v = json_out(&out);
    assert_eq!(v["rollback"].as_u64(), Some(2));
    assert_eq!(v["built"].as_u64(), Some(2));
    assert_eq!(v["features"][2]["status"].as_str(), Some("after_rollback"));

    // feature add после rollback 2 вставляет в маркер (позиция 2) и строит её.
    let out = run(&[
        "feature", "add", p, "--type", "box", "--name", "mid", "--param", "size_x=4", "--param",
        "size_y=4", "--param", "size_z=4", "--param", "at_z=8", "--json",
    ]);
    assert_exit(&out, 0);
    let v = json_out(&out);
    let new_id = v["id"].as_u64().expect("новый id");
    assert_eq!(v["rollback"].as_u64(), Some(3), "маркер сдвинулся");
    assert_eq!(v["features"][2]["id"].as_u64(), Some(new_id));
    assert_eq!(v["features"][2]["status"].as_str(), Some("ok"));

    // rollback --end снимает маркер.
    let out = run(&["rollback", p, "--end"]);
    assert_exit(&out, 0);
    let v: Value = serde_json::from_str(&fs::read_to_string(&part).unwrap()).unwrap();
    assert!(v.get("rollback").is_none() || v["rollback"].is_null());

    // build после rollback экспортирует только префикс (файл пишется).
    let out = run(&["rollback", p, "1"]);
    assert_exit(&out, 0);
    let stp = dir.join("out.stp");
    let out = run(&["build", p, "-o", as_arg(&stp)]);
    assert_exit(&out, 0);
    assert!(stp.is_file());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_remove_last_is_rejected_without_touching_file() {
    let dir = temp_dir("last");
    let part = dir.join("one.json");
    fs::write(
        &part,
        r#"{"schema_version":1,"name":"one","units":"mm","features":[
            {"type":"box","size":[10,10,10],"mode":"add"}]}"#,
    )
    .expect("write");
    let before = fs::read(&part).expect("read before");
    let out = run(&["feature", "remove", as_arg(&part), "--index", "1"]);
    assert_exit(&out, 2);
    let after = fs::read(&part).expect("read after");
    assert_eq!(before, after, "файл не должен меняться при ошибке");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_timeline_reports_geometry_error_with_exit_3() {
    let dir = temp_dir("ge");
    let part = dir.join("err.json");
    fs::write(
        &part,
        r#"{"schema_version":2,"name":"err","units":"mm","features":[
            {"id":1,"type":"box","size":[20,20,10],"mode":"add"},
            {"id":2,"type":"fillet_all","radius":100.0}]}"#,
    )
    .expect("write");
    let out = run(&["timeline", as_arg(&part), "--json"]);
    assert_exit(&out, 3);
    let v = json_out(&out);
    assert_eq!(v["ok"], Value::Bool(false));
    assert_eq!(v["features"][1]["status"].as_str(), Some("error"));
    assert_eq!(v["geometry"]["valid"], Value::Bool(true), "тело-префикс");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_through_all_cut_rebuild_and_atomic_failure() {
    let dir = temp_dir("adaptive");
    let file = dir.join("block.json");
    let p = as_arg(&file);
    fs::write(&file,r#"{"schema_version":1,"name":"preview","units":"mm","features":[{"type":"box","size":[40,30,10]}]}"#).unwrap();
    let spec =
        r#"{"type":"through_all_cut","profile":{"type":"circle","radius":2},"direction":"both"}"#;
    let add = run(&["feature", "add", p, "--feature-json", spec]);
    assert_exit(&add, 0);
    let edit = run(&["feature", "edit", p, "--index", "1", "--param", "size_z=25"]);
    assert_exit(&edit, 0);
    let part = Part::from_file(&file).unwrap();
    let volume = part.evaluate().unwrap().volume();
    assert!((volume - 25. * (1200. - 4. * std::f64::consts::PI)).abs() < 1e-5);
    let before = fs::read(&file).unwrap();
    for args in [
        vec!["feature", "edit", p, "--index", "2", "--param", "at_x=100"],
        vec!["feature", "edit", p, "--index", "2", "--mode", "add"],
    ] {
        let bad = run(&args);
        assert!(!bad.status.success(), "{args:?}");
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_through_all_numeric_edit_preserves_unedited_formula_fields() {
    use serde_json::json;
    let dir = temp_dir("adaptive-formula");
    let file = dir.join("stock.json");
    let p = as_arg(&file);
    let fixture = json!({"schema_version":2,"name":"Stock","units":"mm","parameters":{"r":2,"offset":1},
        "features":[{"id":1,"type":"box","size":[40,30,10]},{"id":2,"type":"through_all_cut","direction":"both",
        "profile":{"type":"circle","radius":"r"},"at":["offset","offset","offset"]}]});
    fs::write(&file, fixture.to_string()).unwrap();
    // Even if the entered number equals the current expression value, that
    // component becomes literal; the other two and profile radius stay live.
    let edit = run(&[
        "feature", "edit", p, "--index", "2", "--param", "at.x=1", "--name", "Mount",
    ]);
    assert_exit(&edit, 0);
    let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let cut = &saved["features"][1];
    assert_eq!(cut["profile"]["radius"], "r");
    assert_eq!(cut["at"], json!([1.0, "offset", "offset"]));
    assert_eq!(cut["name"], "Mount");
    let result = run(&["params", "set", p, "r=4"]);
    assert_exit(&result, 0);
    let part = Part::from_file(&file).unwrap();
    assert!(
        (part.evaluate().unwrap().volume() - (12000. - 160. * std::f64::consts::PI)).abs() < 1e-5
    );
    fs::remove_dir_all(dir).unwrap();
}

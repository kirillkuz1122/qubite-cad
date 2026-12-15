use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use qubite_cad::document::{
    AssemblyEdit, AssemblyEditResult, AssemblySession, ComponentId, Document, InstanceId, Pose,
};
use serde_json::{Value, json};

const SHELF: &str = include_str!("../examples/documents/wall-shelf.qcad.json");

fn scratch() -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("qc-assembly-{}-{now}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

fn insert(component: u32) -> AssemblyEdit {
    AssemblyEdit::Insert {
        parent: ComponentId(1),
        component: ComponentId(component),
        name: "Extra placement".into(),
        pose: Pose::IDENTITY,
    }
}

#[test]
fn native_batch_has_independent_history_and_stable_allocator() {
    let mut session = AssemblySession::new(Document::from_json(SHELF).unwrap()).unwrap();
    let edits = session.apply_batch(vec![insert(2), insert(3)]).unwrap();
    assert_eq!(
        edits,
        [
            AssemblyEditResult::Insert {
                instance: InstanceId(4)
            },
            AssemblyEditResult::Insert {
                instance: InstanceId(5)
            },
        ]
    );
    session
        .apply_batch(vec![
            AssemblyEdit::Undo {},
            AssemblyEdit::Undo {},
            AssemblyEdit::Redo {},
        ])
        .unwrap();
    let mut occurrence = session.document().occurrences().unwrap();
    assert_eq!(occurrence.pop().unwrap().path, [InstanceId(4)]);
    assert_eq!(occurrence.len(), 3);
    let unchanged = session.document().to_json().unwrap();
    let failed = session
        .apply_batch(vec![
            insert(2),
            AssemblyEdit::SetPose {
                parent: ComponentId(1),
                instance: InstanceId(4),
                pose: Pose {
                    translation_mm: [0.0; 3],
                    rotation_xyzw: [0.0; 4],
                },
            },
        ])
        .unwrap_err();
    assert!(failed.to_string().contains("unit quaternion"));
    assert_eq!(session.document().to_json().unwrap(), unchanged);
    assert_eq!(
        session.apply_batch(vec![AssemblyEdit::Redo {}]).unwrap(),
        [AssemblyEditResult::Redo {
            instance: InstanceId(5)
        }]
    );
    session.apply_batch(vec![AssemblyEdit::Undo {}]).unwrap();
    assert_eq!(
        session.apply_batch(vec![insert(3)]).unwrap(),
        [AssemblyEditResult::Insert {
            instance: InstanceId(6)
        }]
    );
    assert!(session.apply_batch(vec![AssemblyEdit::Redo {}]).is_err());
    session.apply_batch(vec![AssemblyEdit::Undo {}]).unwrap();
    let mut reopened = AssemblySession::new(
        Document::from_json(&session.into_document().to_json().unwrap()).unwrap(),
    )
    .unwrap();
    assert!(reopened.apply_batch(vec![AssemblyEdit::Undo {}]).is_err());
    assert_eq!(
        reopened.apply_batch(vec![insert(3)]).unwrap(),
        [AssemblyEditResult::Insert {
            instance: InstanceId(7)
        }]
    );
}

#[test]
fn cli_authors_two_occurrences_and_reopens_real_transformed_body() {
    let dir = scratch();
    let source = dir.join("shelf.qcad.json");
    let out = dir.join("edited.qcad.json");
    let absent = dir.join("must-not-exist.qcad.json");
    fs::write(&source, SHELF).unwrap();
    let edits = json!([
        {"op":"insert","parent":1,"component":2,"name":"Extra shelf"},
        {"op":"insert","parent":1,"component":3,"name":"Extra support"},
        {"op":"set_pose","parent":1,"instance":4, "pose":{"translation_mm":[90,15,4],"rotation_xyzw":[0,0,std::f64::consts::FRAC_1_SQRT_2,std::f64::consts::FRAC_1_SQRT_2]}},
        {"op":"undo"}, {"op":"redo"}
    ]).to_string();
    let run = |edits: Option<(&str, &std::path::Path)>, path: &std::path::Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_qubite-cad"));
        cmd.args(["--json", "assembly"]).arg(path);
        if let Some((edits, out)) = edits {
            cmd.args(["--edits", edits, "--out"]).arg(out);
        }
        cmd.output().unwrap()
    };
    let published = run(Some((&edits, &out)), &source);
    assert!(
        published.status.success(),
        "{}",
        String::from_utf8_lossy(&published.stderr)
    );
    let printed: Value = serde_json::from_slice(&published.stdout).unwrap();
    assert_eq!(printed["edits"][0]["instance"], 4);
    assert_eq!(printed["edits"][1]["instance"], 5);
    let reopened = run(None, &out);
    assert!(reopened.status.success());
    let reopened: Value = serde_json::from_slice(&reopened.stdout).unwrap();
    assert_eq!(reopened["assembly"], printed["assembly"]);
    let doc = Document::from_file(&out).unwrap();
    let bodies = doc.build_bodies().unwrap();
    assert_eq!(bodies.len(), 5);
    let extra = &bodies[3];
    assert_eq!(extra.occurrence.path, [InstanceId(4)]);
    assert_eq!(
        extra.occurrence.world_pose.translation_mm,
        [90.0, 15.0, 4.0]
    );
    let [min, max] = extra.solid.bounding_box();
    for (actual, expected) in [
        (max.x - min.x, 60.),
        (max.y - min.y, 160.),
        (max.z - min.z, 6.),
        (extra.solid.volume(), 57_600.),
    ] {
        assert!(
            (actual - expected).abs() < 0.001,
            "actual {actual}, expected {expected}"
        );
    }
    let old_output = fs::read(&out).unwrap();
    assert!(!run(Some((&edits, &out)), &source).status.success());
    assert_eq!(fs::read(&out).unwrap(), old_output);
    let bad = r#"[{"op":"insert","parent":1,"component":2,"name":"discard"},{"op":"insert","parent":1,"component":999,"name":"invalid"}]"#;
    let rejected = run(Some((bad, &absent)), &source);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(!absent.exists());
    assert_eq!(fs::read_to_string(&source).unwrap(), SHELF);
    fs::remove_dir_all(dir).unwrap();
}

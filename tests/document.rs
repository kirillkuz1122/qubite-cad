use std::collections::BTreeMap;
use std::f64::consts::FRAC_1_SQRT_2;
use std::path::PathBuf;

use qubite_cad::document::{ComponentKind, Document, DocumentError, LengthUnit, Pose};
use qubite_cad::expr::ParamValue;
use qubite_cad::part::{FeatureKind, Part};
use serde_json::{Value, json};

const BLOCK: &str = r#"{
    "schema_version":2, "name":"Bracket blank", "units":"mm",
    "parameters":{"width":10,"height":"width/2"},
    "features":[{"id":42,"type":"box","size":["width",4,"height"]}]
}"#;

fn part() -> Part {
    Part::from_json(BLOCK).unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("document-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn approx(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} ≠ {b}");
}

#[test]
fn nested_instances_keep_stable_paths_and_use_one_parametric_definition() {
    let mut doc = Document::new_assembly("Wall shelf assembly").unwrap();
    let bracket = doc.add_part("Bracket", part()).unwrap();
    let sub = doc.add_assembly("Mount group").unwrap();
    let first = doc
        .add_instance(
            doc.root(),
            sub,
            "Left mount",
            Pose {
                translation_mm: [100.0, 0.0, 0.0],
                rotation_xyzw: [0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2],
            },
        )
        .unwrap();
    let second = doc
        .add_instance(
            doc.root(),
            sub,
            "Right mount",
            Pose::from_translation([50.0, 0.0, 0.0]),
        )
        .unwrap();
    let inside = doc
        .add_instance(
            sub,
            bracket,
            "Bracket",
            Pose::from_translation([10.0, 0.0, 0.0]),
        )
        .unwrap();
    doc.set_parameters(BTreeMap::from([
        ("spacing".into(), ParamValue::Number(24.0)),
        ("w".into(), ParamValue::Text("spacing/2".into())),
    ]))
    .unwrap();
    doc.bind_parameter(bracket, "width", "w").unwrap();

    let built = doc.build_bodies().unwrap();
    assert_eq!(doc.units(), LengthUnit::Millimeter);
    assert_eq!(built.len(), 2);
    assert_eq!(built[0].occurrence.path, vec![first, inside]);
    assert_eq!(built[1].occurrence.path, vec![second, inside]);
    assert_eq!(built[0].occurrence.component, bracket);
    for placed in &built {
        approx(placed.solid.volume(), 12.0 * 4.0 * 6.0);
    }
    let [min, max] = built[0].solid.bounding_box();
    approx((max.x + min.x) / 2.0, 100.0);
    approx((max.y + min.y) / 2.0, 10.0);
    approx(max.x - min.x, 4.0);
    approx(max.y - min.y, 12.0);

    let source = doc.to_json().unwrap();
    let reread = Document::from_json(&source).unwrap();
    assert_eq!(source, reread.to_json().unwrap());
    assert_eq!(doc.occurrences().unwrap(), reread.occurrences().unwrap());
    let value: Value = serde_json::from_str(&source).unwrap();
    let original = &value["components"][1]["body"]["part"];
    assert_eq!(original["parameters"]["width"], 10.0);
    assert_eq!(original["features"][0]["id"], 42);
    assert_eq!(original["features"][0]["size"][0], "width");
}

#[test]
fn editing_pose_and_definition_keeps_occurrence_identity() {
    let mut doc = Document::new_assembly("Project").unwrap();
    let bracket = doc.add_part("Bracket", part()).unwrap();
    let id = doc
        .add_instance(doc.root(), bracket, "Use", Pose::IDENTITY)
        .unwrap();
    doc.set_instance_pose(doc.root(), id, Pose::from_translation([5.0, 6.0, 7.0]))
        .unwrap();
    let mut edited = part();
    edited
        .set_parameters(BTreeMap::from([
            ("width".into(), ParamValue::Number(8.0)),
            ("height".into(), ParamValue::Text("width/2".into())),
        ]))
        .unwrap();
    doc.replace_part(bracket, edited).unwrap();
    let built = doc.build_bodies().unwrap();
    assert_eq!(built[0].occurrence.path, vec![id]);
    assert_eq!(
        built[0].occurrence.world_pose.translation_mm,
        [5.0, 6.0, 7.0]
    );
    approx(built[0].solid.volume(), 128.0);

    assert!(matches!(
        doc.remove_component(bracket),
        Err(DocumentError::ComponentInUse(_))
    ));
    doc.remove_instance(doc.root(), id).unwrap();
    doc.remove_component(bracket).unwrap();
    let mut doc = Document::from_json(&doc.to_json().unwrap()).unwrap();
    let next = doc.add_part("Replacement", part()).unwrap();
    let inst = doc
        .add_instance(doc.root(), next, "Replacement use", Pose::IDENTITY)
        .unwrap();
    assert!(next.0 > bracket.0);
    assert!(inst.0 > id.0);
}

#[test]
fn rejects_bad_references_cycles_counters_and_poses() {
    let mut doc = Document::new_assembly("Project").unwrap();
    let sub = doc.add_assembly("Level 2").unwrap();
    let bracket = doc.add_part("Bracket", part()).unwrap();
    doc.add_instance(doc.root(), sub, "Group", Pose::IDENTITY)
        .unwrap();
    doc.add_instance(sub, bracket, "Part", Pose::IDENTITY)
        .unwrap();
    let good = doc.to_json().unwrap();
    assert!(matches!(
        doc.add_instance(sub, doc.root(), "Cycle", Pose::IDENTITY),
        Err(DocumentError::Cycle)
    ));
    assert!(matches!(
        doc.add_instance(bracket, sub, "Part parent", Pose::IDENTITY),
        Err(DocumentError::NotAssembly(_))
    ));
    assert!(matches!(
        doc.add_instance(
            sub,
            bracket,
            "Bad pose",
            Pose {
                translation_mm: [0.0; 3],
                rotation_xyzw: [0.0; 4],
            }
        ),
        Err(DocumentError::InvalidPose)
    ));
    assert_eq!(doc.to_json().unwrap(), good);

    let value: Value = serde_json::from_str(&good).unwrap();
    let mut v = value.clone();
    v["next_instance_id"] = json!(1);
    assert!(
        Document::from_json(&v.to_string())
            .unwrap_err()
            .to_string()
            .contains("next_instance_id")
    );
    let mut v = value.clone();
    v["components"][1]["body"]["instances"][0]["component"] = json!(999);
    assert!(matches!(
        Document::from_json(&v.to_string()),
        Err(DocumentError::UnknownComponent(_))
    ));
    let mut v = value.clone();
    v["components"][1]["body"]["instances"][0]["component"] = json!(1);
    assert!(matches!(
        Document::from_json(&v.to_string()),
        Err(DocumentError::Cycle)
    ));
    let mut v = value.clone();
    v["components"][1]["body"]["instances"][0]["id"] =
        v["components"][0]["body"]["instances"][0]["id"].clone();
    assert!(
        Document::from_json(&v.to_string())
            .unwrap_err()
            .to_string()
            .contains("instance.id")
    );
    let mut v = value.clone();
    v["schema_version"] = json!(999);
    assert!(matches!(
        Document::from_json(&v.to_string()),
        Err(DocumentError::Version(999))
    ));
    let mut v = value;
    v["units"] = json!("in");
    assert!(Document::from_json(&v.to_string()).is_err());
}

#[test]
fn invalid_global_parameter_edit_is_transactional() {
    let mut doc = Document::new_assembly("Table").unwrap();
    let id = doc.add_part("Bracket", part()).unwrap();
    doc.add_instance(doc.root(), id, "Part instance", Pose::IDENTITY)
        .unwrap();
    doc.set_parameters(BTreeMap::from([(
        "overall".into(),
        ParamValue::Number(15.0),
    )]))
    .unwrap();
    doc.bind_parameter(id, "width", "overall").unwrap();
    let before = doc.to_json().unwrap();
    assert!(doc.set_parameters(BTreeMap::new()).is_err());
    assert!(
        doc.set_parameters(BTreeMap::from([(
            "overall".into(),
            ParamValue::Text("overall+1".into())
        ),]))
            .is_err()
    );
    assert!(
        doc.set_parameters_checked(BTreeMap::from([(
            "overall".into(),
            ParamValue::Number(-2.0)
        )]))
        .is_err()
    );
    assert!(doc.bind_parameter(id, "typo", "overall").is_err());
    assert_eq!(doc.to_json().unwrap(), before);
}

#[test]
fn legacy_import_never_overwrites_and_save_as_preserves_relative_step() {
    let root = scratch("migration");
    let source_dir = root.join("source");
    let dest_dir = root.join("project");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&dest_dir).unwrap();
    let step = source_dir.join("body.step");
    qubite_cad::io::export_step(&part().evaluate().unwrap(), &step).unwrap();
    let original = source_dir.join("part.json");
    let legacy = json!({
        "schema_version":2, "name":"Linked asset", "units":"mm",
        "parameters":{"scale_factor":1},
        "features":[{"id":77,"type":"step","path":"body.step","scale":"scale_factor"}]
    })
    .to_string();
    std::fs::write(&original, &legacy).unwrap();
    let doc = Document::from_file(&original).unwrap();
    let old = doc.build_bodies().unwrap();
    assert!(doc.save_new(&original).is_err(), "must not clobber");
    assert_eq!(std::fs::read_to_string(&original).unwrap(), legacy);
    let new_file = dest_dir.join("mount.qcad.json");
    doc.save_new(&new_file).unwrap();
    let mut project = Document::from_file(&new_file).unwrap();
    let copied = project.build_bodies().unwrap();
    approx(old[0].solid.volume(), copied[0].solid.volume());
    let baked = project.to_json().unwrap();
    assert!(baked.contains("../source/body.step"));
    assert!(baked.contains("scale_factor"));
    let ComponentKind::Part { part, .. } = &project.component(project.root()).unwrap().body else {
        panic!("part migration changed root type");
    };
    assert_eq!(part.features[0].id, 77);
    assert!(matches!(part.features[0].kind, FeatureKind::Step { .. }));

    project
        .set_parameters(BTreeMap::from([("ratio".into(), ParamValue::Number(2.0))]))
        .unwrap();
    project
        .bind_parameter(project.root(), "scale_factor", "ratio")
        .unwrap();
    approx(
        project.build_bodies().unwrap()[0].solid.volume(),
        old[0].solid.volume() * 8.0,
    );
    assert_eq!(std::fs::read_dir(&dest_dir).unwrap().count(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn metadata_load_does_not_open_external_assets() {
    let source = r#"{"schema_version":2,"name":"Fixture","features":[
        {"id":5,"type":"step","path":"not-a-real-asset.step"}
    ]}"#;
    let doc = Document::from_json(source).unwrap();
    assert_eq!(doc.occurrences().unwrap().len(), 1);
    assert!(matches!(
        doc.build_bodies(),
        Err(DocumentError::Part { .. })
    ));
}

#[test]
fn expansion_is_bounded_even_for_assemblies_with_no_leaf_parts() {
    let mut doc = Document::new_assembly("Deep group").unwrap();
    let mut parent = doc.root();
    for n in 0..15 {
        let sub = doc.add_assembly(format!("Level {n}")).unwrap();
        doc.add_instance(parent, sub, "A", Pose::IDENTITY).unwrap();
        doc.add_instance(parent, sub, "B", Pose::IDENTITY).unwrap();
        parent = sub;
    }
    let doc = Document::from_json(&doc.to_json().unwrap()).unwrap();
    assert!(matches!(
        doc.occurrences(),
        Err(DocumentError::Limit("expanded placements", _))
    ));
}

#[test]
fn legacy_v1_remains_readable_and_is_only_migrated_in_new_output() {
    let v1 = r#"{"schema_version":1,"name":"Old cube","features":[
        {"type":"box","size":[3,4,5]}
    ]}"#;
    let doc = Document::from_json(v1).unwrap();
    let encoded = doc.to_json().unwrap();
    assert_eq!(
        encoded,
        Document::from_json(&encoded).unwrap().to_json().unwrap()
    );
    let json: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(json["components"][0]["body"]["part"]["schema_version"], 2);
    assert_eq!(
        json["components"][0]["body"]["part"]["features"][0]["id"],
        1
    );
    approx(doc.build_bodies().unwrap()[0].solid.volume(), 60.0);
}

#[test]
fn concurrent_save_new_publishes_one_complete_document() {
    let root = scratch("race");
    let path = root.join("shared.qcad.json");
    let gate = std::sync::Barrier::new(2);
    let status = std::thread::scope(|scope| {
        let run = |name| {
            let doc = Document::new_assembly(name).unwrap();
            gate.wait();
            doc.save_new(&path)
        };
        let a = scope.spawn(move || run("One"));
        let b = scope.spawn(move || run("Two"));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(status.iter().filter(|r| r.is_ok()).count(), 1);
    let rejected = status.into_iter().find_map(Result::err).unwrap();
    assert!(
        matches!(rejected, DocumentError::Io { source, .. } if source.kind() == std::io::ErrorKind::AlreadyExists)
    );
    let winner = Document::from_file(&path).unwrap();
    assert!(matches!(winner.name(), "One" | "Two"));
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn disk_import_rejects_bad_metadata_before_loading_linked_geometry() {
    let dir = scratch("malformed-linked");
    let path = dir.join("shelf.qcad.json");
    let legacy = r#"{"schema_version":2,"name":"Deferred STEP","features":[
        {"id":5,"type":"step","path":"missing-fixture.step"}
    ]}"#;
    let valid = Document::from_json(legacy).unwrap().to_json().unwrap();
    let mut broken: Value = serde_json::from_str(&valid).unwrap();
    broken["root"] = json!(999);
    std::fs::write(&path, broken.to_string()).unwrap();
    assert!(matches!(
        Document::from_file(&path),
        Err(DocumentError::UnknownComponent(id)) if id.0 == 999
    ));

    std::fs::write(&path, valid).unwrap();
    let doc = Document::from_file(&path).unwrap();
    let occurrence = doc.occurrences().unwrap();
    assert_eq!(occurrence.len(), 1);
    assert!(matches!(
        doc.build_bodies(),
        Err(DocumentError::Part { id, .. }) if id == occurrence[0].component
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn oversized_project_file_is_rejected_before_decode_or_asset_resolution() {
    use qubite_cad::document::MAX_DOCUMENT_BYTES;
    use std::io::Write;

    let dir = scratch("over-limit");
    let path = dir.join("oversized.qcad.json");
    let legacy = r#"{"schema_version":2,"name":"Fixture","features":[
        {"id":5,"type":"step","path":"missing-fixture.step"}
    ]}"#;
    let complete = Document::from_json(legacy).unwrap().to_json().unwrap();
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(complete.as_bytes()).unwrap();
    // Extend sparsely; trailing bytes cannot be parsed as JSON if not capped.
    file.set_len(MAX_DOCUMENT_BYTES as u64 + 1).unwrap();
    drop(file);
    assert!(matches!(
        Document::from_file(&path),
        Err(DocumentError::Limit("document bytes", limit)) if limit == MAX_DOCUMENT_BYTES
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

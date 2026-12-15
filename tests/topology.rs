use qubite_cad::boolean::difference;
use qubite_cad::cadrum::DVec3;
use qubite_cad::part::{ParamValue, Part};
use qubite_cad::topology::{StalePick, TopologySnapshot};
use qubite_cad::{EvalCache, Solid};

fn block() -> Solid {
    Solid::cube(DVec3::ZERO, DVec3::splat(10.0))
}

#[test]
fn current_pick_resolves_exactly_and_can_drive_an_occt_preview() {
    let snap = TopologySnapshot::new(block());
    let (pick, selected) = snap
        .edges()
        .find(|(_, edge)| {
            edge.start_point().z == 10.0
                && edge.end_point().z == 10.0
                && edge.start_point().x == 0.0
                && edge.end_point().x == 0.0
        })
        .unwrap();
    let edge = snap.resolve_edge(&pick).unwrap();
    assert!(std::ptr::eq(edge, selected));
    let preview = snap.solid().fillet_edges(1.0, [edge]).unwrap();
    assert!(preview.volume() < snap.solid().volume());

    let (face_pick, face) = snap
        .faces()
        .find(|(_, face)| face.center().z == 10.0)
        .unwrap();
    assert!(std::ptr::eq(snap.resolve_face(&face_pick).unwrap(), face));
    assert!(snap.resolve_edge(&pick.clone()).is_ok());
}

#[test]
fn identical_rebuild_and_cache_hit_do_not_reuse_picks() {
    let source = r#"{
        "schema_version":2, "name":"Bracket", "units":"mm",
        "parameters":{"span":10},
        "features":[{"id":1,"type":"box","size":["span",10,10]}]
    }"#;
    let mut part = Part::from_json(source).unwrap();
    let mut cache = EvalCache::new();
    let mut snap = TopologySnapshot::new(cache.evaluate(&part).unwrap());
    let (original_face, _) = snap.faces().next().unwrap();
    let (original_edge, _) = snap.edges().next().unwrap();

    let rebuilt = TopologySnapshot::new(part.evaluate().unwrap());
    assert!((snap.solid().volume() - rebuilt.solid().volume()).abs() < 1e-8);
    assert!(matches!(
        rebuilt.resolve_face(&original_face),
        Err(StalePick)
    ));
    assert!(matches!(
        rebuilt.resolve_edge(&original_edge),
        Err(StalePick)
    ));

    let cached = cache.evaluate(&part).unwrap();
    assert_eq!(snap.solid().id(), cached.id());
    let other_owner = TopologySnapshot::new(cached.shallow());
    assert_eq!(snap.solid().id(), other_owner.solid().id());
    assert!(matches!(
        other_owner.resolve_face(&original_face),
        Err(StalePick)
    ));
    assert!(matches!(
        other_owner.resolve_edge(&original_edge),
        Err(StalePick)
    ));
    snap.replace(cached);
    assert!(matches!(snap.resolve_face(&original_face), Err(StalePick)));
    assert!(matches!(snap.resolve_edge(&original_edge), Err(StalePick)));

    let (pre_edit_pick, _) = snap.faces().next().unwrap();
    part.set_parameters([("span".into(), ParamValue::Number(12.0))].into())
        .unwrap();
    snap.replace(cache.evaluate(&part).unwrap());
    assert!(matches!(snap.resolve_face(&pre_edit_pick), Err(StalePick)));
    assert!((snap.solid().volume() - 1200.0).abs() < 1e-8);
}

#[test]
fn rigidly_moved_instance_shares_kernel_ids_but_not_pick_scope() {
    let original = TopologySnapshot::new(block());
    let moved = TopologySnapshot::new(original.solid().shallow().translate(DVec3::X * 50.0));
    assert_eq!(original.solid().id(), moved.solid().id());
    let (origin_face, face) = original.faces().next().unwrap();
    let (_, translated) = moved
        .faces()
        .find(|(_, other)| face.id() == other.id())
        .unwrap();
    assert!((translated.center() - face.center() - DVec3::X * 50.0).length() < 1e-8);
    assert!(matches!(moved.resolve_face(&origin_face), Err(StalePick)));

    let (origin_edge, edge) = original.edges().next().unwrap();
    let (_, translated) = moved
        .edges()
        .find(|(_, other)| edge.id() == other.id())
        .unwrap();
    assert!((translated.start_point() - edge.start_point() - DVec3::X * 50.0).length() < 1e-8);
    assert!(matches!(moved.resolve_edge(&origin_edge), Err(StalePick)));
}

#[test]
fn a_real_face_split_never_chooses_one_child_silently() {
    let mut snap = TopologySnapshot::new(block());
    let (top, face) = snap
        .faces()
        .find(|(_, face)| face.center().z == 10.0)
        .unwrap();
    let original = face.id();
    let cutter = Solid::cube(DVec3::new(4.0, -1.0, 4.0), DVec3::new(6.0, 11.0, 12.0));
    let grooved = difference(snap.solid(), &cutter, 1e-6).unwrap();

    let top_children: Vec<_> = grooved
        .iter_face()
        .filter(|f| (f.center().z - 10.0).abs() < 1e-8)
        .map(|f| f.id())
        .collect();
    assert_eq!(top_children.len(), 2);
    assert!(top_children.iter().all(|child| {
        grooved
            .iter_history()
            .any(|[destination, source]| destination == *child && source == original)
    }));
    snap.replace(grooved);
    assert!(matches!(snap.resolve_face(&top), Err(StalePick)));
    assert_eq!(
        snap.faces()
            .filter(|(_, f)| (f.center().z - 10.0).abs() < 1e-8)
            .count(),
        2
    );
}

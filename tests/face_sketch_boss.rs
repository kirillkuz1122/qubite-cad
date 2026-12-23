//! Geometry and ownership contract for the first supported face-attached sketch.
use qubite_cad::{
    cache::EvalCache,
    part::{FeatureKind, Part, Profile},
};
use serde_json::{Value, json};
use std::f64::consts::PI;

fn base() -> Value {
    let mut p: Value =
        serde_json::from_str(include_str!("fixtures/located-rectangular-extrusion.json")).unwrap();
    let f = &mut p["features"][0];
    f["id"] = json!(17);
    f["height"] = json!(8);
    f["at"] = json!([7, -9, 11]);
    let points = f["profile"]["sketch"]["points"].as_array_mut().unwrap();
    for (p, xy) in points.iter_mut().zip([[0, 0], [60, 0], [60, 42], [0, 42]]) {
        p["xy"] = json!(xy);
    }
    p
}
fn circ(u: f64, v: f64, r: f64) -> Value {
    json!({"type":"sketch_v1","sketch":{"points":[{"id":1,"xy":[u,v]}],
      "outer":{"id":1,"curves":[{"type":"circle","id":1,"center":1,"radius":r}]}}})
}
fn with_boss(side: &str) -> Value {
    let mut p = base();
    p["features"].as_array_mut().unwrap().push(json!({
        "id":29, "type":"face_sketch_boss", "support":{"source_feature_id":17,"side":side},
        "height":3, "profile":circ(14.,4.,2.)
    }));
    p
}
fn parse(p: &Value) -> Part {
    Part::from_json(&p.to_string()).unwrap()
}

#[test]
fn outward_cylinder_tracks_source_width_and_translation_without_baking_frame() {
    let mut p = parse(&with_boss("x_max"));
    let mut cache = EvalCache::new();
    for (x, w, t) in [(7., 60., 8.), (12., 72., 11.)] {
        let f = &mut p.features[0];
        let FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            at,
            height,
            ..
        } = &mut f.kind
        else {
            panic!()
        };
        *at = [x, -9., 11.];
        *height = t;
        sketch.points[1].xy[0] = w;
        sketch.points[2].xy[0] = w;
        let s = cache.evaluate(&p).unwrap();
        assert!((s.volume() - w * 42. * t - 12. * PI).abs() < 1e-6);
        let [lo, hi] = s.bounding_box();
        assert!(
            (lo.x - x).abs() < 1e-5 && (hi.x - (x + w + 3.)).abs() < 1e-5,
            "{lo:?} {hi:?}"
        );
        let wire = p.to_value().unwrap();
        assert_eq!(
            wire["features"][1]["support"],
            json!({"source_feature_id":17,"side":"x_max"})
        );
        assert!(
            wire["features"][1]["profile"]["sketch"]
                .get("plane")
                .is_none()
        );
        let again = parse(&wire).evaluate().unwrap();
        assert!((again.volume() - s.volume()).abs() < 1e-8);
    }
    let saved = p.clone();
    p.features[0].id = 22;
    assert!(p.evaluate().is_err());
    assert!(
        cache.evaluate(&p).is_err(),
        "cached identical shape but different host id"
    );
    p = saved;
    p.features[0].enabled = false;
    assert!(cache.evaluate(&p).is_err());
    p.features[1].enabled = false;
    assert!(p.evaluate().is_err(), "no active bodies");
}

#[test]
fn add_follows_only_the_active_supported_prefix() {
    let p = with_boss("x_max");
    let later = json!({"id":33,"type":"box","size":[4,4,4],"at":[7,-9,11],"mode":"add"});
    let mut later_ok = p.clone();
    later_ok["features"]
        .as_array_mut()
        .unwrap()
        .push(later.clone());
    assert!(
        parse(&later_ok).evaluate().is_ok(),
        "an operation later must not invalidate an earlier attachment"
    );
    let mut earlier = p.clone();
    earlier["features"]
        .as_array_mut()
        .unwrap()
        .insert(1, later.clone());
    assert!(
        parse(&earlier).evaluate().is_err(),
        "even a coplanar apparent match is not a verified source"
    );
    earlier["features"][1]["enabled"] = json!(false);
    assert!(
        parse(&earlier).evaluate().is_ok(),
        "suppressed earlier step does not shape the host"
    );
    earlier["features"][1]["enabled"] = json!(true);
    earlier["rollback"] = json!(2);
    assert!(parse(&earlier).evaluate().is_ok());
    earlier["rollback"] = json!(3);
    assert!(parse(&earlier).evaluate().is_err());
    let mut changed = p.clone();
    changed["features"][0] = json!({"id":17,"type":"box","size":[60,42,8],"at":[37,12,15]});
    assert!(
        parse(&changed).evaluate().is_err(),
        "a lookalike is not the supported design feature"
    );
    let mut reordered = p;
    reordered["features"].as_array_mut().unwrap().swap(0, 1);
    assert!(parse(&reordered).evaluate().is_err());
}

#[test]
fn on_selected_face_only_including_curved_bulges() {
    let mut p = with_boss("x_max");
    for (u, v, r) in [
        (0., 4., 1.),
        (42., 4., 2.),
        (7., 7., 1.),
        (7., 7., 1.001),
        (14., 4., 5.),
        (50., 4., 2.),
    ] {
        p["features"][1]["profile"] = circ(u, v, r);
        assert!(parse(&p).evaluate().is_err(), "u={u},v={v},r={r}");
    }
    // Surface-valid ring: analytic hole stays hollow through the boss only.
    let mut profile = circ(14., 4., 2.);
    profile["sketch"]["holes"] =
        json!([{"id":2,"curves":[{"type":"circle","id":2,"center":1,"radius":1}]}]);
    p["features"][1]["profile"] = profile;
    assert!((parse(&p).evaluate().unwrap().volume() - 60. * 42. * 8. - 9. * PI).abs() < 1e-6);
}

#[test]
fn wrong_or_ambiguous_storage_fails_closed_even_when_suppressed() {
    let mut p = with_boss("x_max");
    p["features"][1]["enabled"] = json!(false);
    for (k, v) in [
        ("mode", json!("add")),
        ("at", json!([0, 0, 0])),
        ("on_plane", json!("yz")),
        ("support", json!([17, "x_max"])),
        ("support", json!({"source_feature_id":0,"side":"x_max"})),
        (
            "support",
            json!({"source_feature_id":17,"side":"x_min","face_index":0}),
        ),
        ("support", json!({"source_feature_id":17,"side":"nearest"})),
        ("profile", json!({"type":"circle","radius":2})),
        ("height", json!(0)),
    ] {
        let mut bad = p.clone();
        bad["features"][1][k] = v;
        assert!(Part::from_json(&bad.to_string()).is_err(), "accepted {k}");
    }
    for k in ["plane", "ignored_world_frame"] {
        let mut bad = p.clone();
        bad["features"][1]["profile"]["sketch"][k] = Value::Null;
        assert!(
            Part::from_json(&bad.to_string()).is_err(),
            "accepted local sketch {k}"
        );
    }
    let mut bad = p.clone();
    bad["features"][1]["profile"]["origin"] = json!([0, 0, 0]);
    assert!(Part::from_json(&bad.to_string()).is_err());
    p["schema_version"] = json!(1);
    assert!(
        Part::from_json(&p.to_string()).is_err(),
        "legacy positional ID repair cannot create a valid binding"
    );
}

#[test]
fn six_world_orientations_survive_exact_step_roundtrip_without_mirroring() {
    use cadrum::{DVec3, Solid, Step};
    // Asymmetric UV triangle on a translated 40x32x24 stock. These are
    // measured world-space cap vertices, not another call to the frame code.
    let positions = [
        ("x_max", [[54, -22, 6], [54, -16, 7], [54, -21, 11]]),
        ("x_min", [[0, 8, 6], [0, 2, 7], [0, 7, 11]]),
        ("y_max", [[46, 16, 6], [40, 16, 7], [45, 16, 11]]),
        ("y_min", [[8, -30, 6], [14, -30, 7], [9, -30, 11]]),
        ("z_max", [[8, -22, 36], [14, -21, 36], [9, -17, 36]]),
        ("z_min", [[8, 8, -2], [14, 7, -2], [9, 3, -2]]),
    ];
    for (side, expected) in positions {
        let mut p = with_boss(side);
        let stock = &mut p["features"][0];
        stock["at"] = json!([7, -23, 5]);
        stock["height"] = json!(24);
        for (pt, xy) in stock["profile"]["sketch"]["points"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip([[0, 0], [40, 0], [40, 32], [0, 32]])
        {
            pt["xy"] = json!(xy);
        }
        let boss = &mut p["features"][1];
        boss["height"] = json!(7);
        boss["profile"] = json!({"type":"sketch_v1","sketch":{
            "points":[{"id":1,"xy":[1,1]},{"id":2,"xy":[7,2]},{"id":3,"xy":[2,6]}],
            "outer":{"id":1,"curves":[{"id":1,"type":"line","start":1,"end":2},{"id":2,"type":"line","start":2,"end":3},{"id":3,"type":"line","start":3,"end":1}]}
        }});
        let solid = parse(&p).evaluate().unwrap();
        let mut step = Vec::new();
        Solid::write_step(&[solid], &mut step, Step::default()).unwrap();
        let bodies = Solid::read_step(&mut step.as_slice(), Step::default()).unwrap();
        assert_eq!(bodies.len(), 1, "{side}");
        let body = &bodies[0];
        assert!((body.volume() - 30_821.5).abs() < 1e-5, "{side}");
        let caps: Vec<_> = body
            .iter_face()
            .filter(|f| f.iter_edge().count() == 3 && (f.area() - 14.5).abs() < 1e-7)
            .collect();
        assert_eq!(caps.len(), 1, "{side}");
        let corners: Vec<_> = caps[0]
            .iter_edge()
            .flat_map(|e| [e.start_point(), e.end_point()])
            .collect();
        for p in expected {
            let p = DVec3::from_array(p.map(f64::from));
            assert!(
                corners.iter().any(|q| p.distance(*q) < 1e-5),
                "{side} missing {p:?}: {corners:?}"
            );
        }
    }
}

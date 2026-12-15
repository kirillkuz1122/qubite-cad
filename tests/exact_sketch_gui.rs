#![cfg(feature = "gui")]

use qubite_cad::gui::QcApp;
use qubite_cad::part::{FeatureKind, Profile};

#[test]
fn desktop_load_and_named_dimension_edit_keep_exact_wire() {
    let mut app = QcApp::new(None);
    app.load_part_str(include_str!(
        "../examples/parts/controller-cover-exact.json"
    ))
    .unwrap();
    let prior = app.volume().unwrap();
    app.set_parameter("case_w", "90").unwrap();
    let next = app.volume().unwrap();
    assert!((next - prior - 10.0 * 48.0 * 3.0).abs() <= 1e-6);
    app.select_feature(Some(0)).unwrap();
    app.ui_pass();
    let part = app.part().unwrap();
    assert!(matches!(
        part.features[0].kind,
        FeatureKind::Extrude {
            profile: Profile::SketchV1 { .. },
            ..
        }
    ));
    assert!(app.undo());
    assert!((app.volume().unwrap() - prior).abs() < 1e-6);
}

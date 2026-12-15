#![cfg(feature = "gui")]

use qubite_cad::{
    gui::QcApp,
    part::{Axis, FeatureKind},
};

#[test]
fn desktop_pattern_command_creates_an_editable_feature_and_undoes_it() {
    let source = r#"{"schema_version":2,"name":"Flange","units":"mm","features":[
      {"id":10,"type":"cylinder","radius":24,"height":5},
      {"id":20,"type":"hole","radius":2.2,"at":[16,0,5]}
    ]}"#;
    let mut app = QcApp::new(None);
    app.load_part_str(source).unwrap();
    let original = app.volume().unwrap();
    app.select_feature(Some(1)).unwrap();
    app.add_selected_circular_pattern().unwrap();
    let part = app.part().unwrap();
    assert_eq!(part.features.len(), 3);
    assert!(matches!(
        part.features[2].kind,
        FeatureKind::CircularPattern {
            source_id: 20,
            count: 4,
            axis: Axis::Z,
            ..
        }
    ));
    let removed = original - app.volume().unwrap();
    assert!((removed - 3.0 * std::f64::consts::PI * 2.2_f64.powi(2) * 5.0).abs() < 1e-5);
    assert!(app.undo());
    assert_eq!(app.part().unwrap().features.len(), 2);
    assert!((app.volume().unwrap() - original).abs() < 1e-5);
}

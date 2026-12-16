//! Blank workbench → freehand outline → editable mounting bores → print.
use super::*;

impl WorkbenchTest {
    fn rough_l(&mut self, shots: Option<&Path>) {
        self.click_text("Создать эскиз");
        for point in [
            [0.2, -0.2],
            [39.8, 0.4],
            [39.7, 9.8],
            [20.2, 10.3],
            [19.8, 28.1],
            [0.2, 27.7],
        ] {
            self.click_sketch(point);
        }
        let pointer = self
            .app
            .sketch
            .as_ref()
            .unwrap()
            .to_screen(self.sketch_canvas(), [-0.3, 0.2]);
        self.pass(vec![Event::PointerMoved(pointer)]);
        self.shot(shots, "01-close-hint");
        self.click(pointer);
        let editor = self.app.sketch().unwrap();
        assert_eq!(
            editor.entities.len(),
            6,
            "one click per corner; drawn: {:?}, pending: {:?}",
            editor.entities,
            editor.pending
        );
        assert!(editor.pending.is_empty());
        assert!(self.contains("Цепочка замкнута · D размеры · E в 3D"));
        self.shot(shots, "02-closed");
        self.key(Key::D, Modifiers::NONE);
        assert!(self.contains("Степеней свободы: 4"));
    }
}

fn plate_volume(width: f64, d1: f64, d2: f64) -> f64 {
    let bores = std::f64::consts::PI * (d1 * d1 + d2 * d2) / 4.;
    (width * 14. + (42. - 14.) * 16. - bores) * 5.
}

fn assert_plate(part: &Part, width: f64, d1: f64, d2: f64) {
    let sketch = exact(part);
    assert_eq!(sketch.outer.curves.len(), 6);
    assert_eq!(sketch.holes.len(), 2);
    let state = sketch.constraint_state(&[]).unwrap();
    assert_eq!(state.degrees_of_freedom, 0);
    assert_eq!(state.locked_curves.len(), 8);
    for (hole, (xy, d)) in sketch
        .holes
        .iter()
        .zip([([width - 9., 7.], d1), ([8., 33.], d2)])
    {
        let [Curve::Circle { center, radius, .. }] = hole.curves.as_slice() else {
            panic!("one round through bore")
        };
        let point = sketch.points.iter().find(|p| p.id == *center).unwrap();
        assert_eq!((point.xy, 2. * radius), (xy, d));
    }
    assert!((part.evaluate().unwrap().volume() - plate_volume(width, d1, d2)).abs() < 1.0e-6);
}

impl WorkbenchTest {
    fn type_path(&mut self, before: &str, path: &Path) {
        self.click_text(before);
        self.key(Key::A, Modifiers::COMMAND);
        self.pass(vec![Event::Text(path.display().to_string())]);
        self.idle();
    }

    fn print_plate(&mut self, path: &Path, width: f64, d1: f64, d2: f64) {
        self.click_text("3D-печать");
        self.click_text("3MF");
        assert_eq!(self.app.dialog, Dialog::Export3mf);
        self.type_path(&self.app.threemf_path.clone(), path);
        self.click_text("Экспортировать");
        let bytes = fs::read(path).unwrap();
        assert_print_mesh(&bytes, width, d1, d2);
        self.click_text("Модель");
    }

    fn print_l_plate(&mut self, dir: &Path, shots: Option<&Path>) {
        self.app.set_recent_path(dir.join("recent.json"));
        self.rough_l(shots);
        self.place_dimension([20., 0.], [22., -15.], "60");
        self.place_dimension([0., 14.], [-16., 14.], "42");
        self.place_dimension([60., 5.], [74., 5.], "14");
        self.place_dimension([10., 42.], [10., 54.], "16");
        assert!(self.contains(LOCKED));
        self.key(Key::C, Modifiers::NONE);
        for point in [[49., 8.], [52., 8.], [9., 32.], [12., 32.]] {
            self.click_sketch(point);
        }
        assert_eq!(self.app.sketch().unwrap().counts(), (6, 2, 0));
        self.click_text("Размер");
        assert!(self.contains("Степеней свободы: 6"));
        self.click_sketch([60., 0.]);
        self.place_dimension([49., 8.], [54., -7.], "9");
        self.click_sketch([60., 0.]);
        self.place_dimension([51., 8.], [67., 5.], "7");
        self.place_dimension([54., 7.], [36., 21.], "5");
        assert!(self.contains("Степеней свободы: 3"));
        self.click_sketch([0., 42.]);
        self.place_dimension([9., 32.], [4., 48.], "8");
        self.click_sketch([0., 42.]);
        self.place_dimension([8., 32.], [-7., 37.], "9");
        self.place_dimension([11., 33.], [25., 32.], "4,5");
        assert!(self.contains(LOCKED));
        self.key(Key::F, Modifiers::NONE);
        self.shot(shots, "03-locked");
        self.key(Key::E, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить");
        assert_plate(self.app.part().unwrap(), 60., 5., 4.5);
        let path = dir.join("l-plate.json");
        self.key(Key::S, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::SaveAs);
        self.type_path(&self.app.save_as_path.clone(), &path);
        self.click_text("Сохранить");
        assert_plate(&Part::from_file(&path).unwrap(), 60., 5., 4.5);
        self.shot(shots, "04-solid");
        self.print_plate(&dir.join("l-plate-60.3mf"), 60., 5., 4.5);

        // New QcApp, open through the real dialog; no direct model injection.
        self.app = QcApp::new(None);
        self.app.set_recent_path(dir.join("restarted.json"));
        self.idle();
        self.key(Key::O, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::Open);
        self.type_path(&self.app.path_input.clone(), &path);
        self.click_text("Открыть");
        self.click_text("01 Выдавить");
        self.click_text("Редактировать эскиз");
        assert!(self.app.editing_saved_sketch());
        self.shot(shots, "05-reopened");
        for (label, value) in [("60 мм", "72"), ("Ø 5 мм", "5.5"), ("Ø 4.5 мм", "4")] {
            self.edit_by_label(label);
            self.submit_mm(value);
            assert!(self.contains(LOCKED));
        }
        self.key(Key::F, Modifiers::NONE);
        self.shot(shots, "06-rebuilt");
        self.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(self));
        self.click_text("Применить размеры");
        self.key(Key::S, Modifiers::COMMAND);
        assert_plate(&Part::from_file(&path).unwrap(), 72., 5.5, 4.);
        self.print_plate(&dir.join("l-plate-72.3mf"), 72., 5.5, 4.);
        self.shot(shots, "07-final");
    }
}

#[test]
fn workbench_print_l_plate_from_one_click_per_corner() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1280, 720, None).print_l_plate(&dir.0, None);
}

#[test]
#[ignore = "explicit native egui/WGPU proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_print_l_plate_visual_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").unwrap()).join("l-plate");
    fs::create_dir_all(&dir).unwrap();
    let fixture = GuardFixture::new();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).print_l_plate(&fixture.0, Some(&dir));
    for name in ["l-plate.json", "l-plate-60.3mf", "l-plate-72.3mf"] {
        fs::copy(fixture.path(name), dir.join(name)).unwrap();
    }
}

// The native writer uses stored (uncompressed) ZIP entries. Check the
// coordinates and indices that actually left the export dialog, not a
// fresh tessellation of the in-memory shape.
fn read_print_mesh(bytes: &[u8]) -> (Vec<[f64; 3]>, Vec<u32>) {
    fn triple<T: std::str::FromStr>(tag: &str, names: [&str; 3]) -> [T; 3] {
        let tag = tag.split_once('>').unwrap().0;
        names.map(|name| {
            let (_, value) = tag.split_once(&format!("{name}=\"")).unwrap();
            value.split_once('"').unwrap().0.parse().ok().unwrap()
        })
    }
    assert!(bytes.starts_with(b"PK\x03\x04"));
    let zip = String::from_utf8_lossy(bytes);
    assert!(zip.contains("3D/3dmodel.model"));
    let xml = zip
        .split_once("<model ")
        .unwrap()
        .1
        .split_once("</model>")
        .unwrap()
        .0;
    assert!(xml.contains("unit=\"millimeter\""));
    assert_eq!(xml.matches("<item ").count(), 1);
    assert_eq!(xml.matches("<object ").count(), 1);
    let vertices: Vec<_> = xml
        .split("<vertex ")
        .skip(1)
        .map(|tag| triple::<f64>(tag, ["x", "y", "z"]))
        .collect();
    let indices: Vec<_> = xml
        .split("<triangle ")
        .skip(1)
        .flat_map(|tag| triple::<u32>(tag, ["v1", "v2", "v3"]))
        .collect();
    assert!(vertices.iter().flatten().all(|v| v.is_finite()));
    (vertices, indices)
}

fn assert_print_mesh(bytes: &[u8], width: f64, d1: f64, d2: f64) {
    let (vertices, indices) = read_print_mesh(bytes);
    for (axis, span) in [width, 42., 5.].into_iter().enumerate() {
        let coords = vertices.iter().map(|v| v[axis]);
        assert_eq!(coords.clone().fold(f64::INFINITY, f64::min), 0.);
        assert_eq!(coords.fold(f64::NEG_INFINITY, f64::max), span);
    }
    let report = crate::check::check_mesh(&vertices, &indices, Some(plate_volume(width, d1, d2)));
    assert!(report.ok, "{report:?}");
    assert!(report.volume_error_percent.unwrap() < 0.1);
    assert_eq!(report.welded_vertices, report.vertices);
    // One body with two through bores: V - E + F = -2.
    assert_eq!(report.vertices + report.triangles + 2, report.edges);
    for (cx, cy, d) in [(width - 9., 7., d1), (8., 33., d2)] {
        for z in [0., 5.] {
            let rim = vertices
                .iter()
                .filter(|[x, y, h]| *h == z && ((x - cx).hypot(y - cy) - d / 2.).abs() < 1e-5);
            assert!(rim.count() >= 12, "missing bore rim at ({cx}, {cy}, {z})");
        }
    }
}

#[test]
fn workbench_line_chain_escape_switch_and_undo_have_no_hidden_segment() {
    let mut test = WorkbenchTest::new(1120, 760, None);
    test.click_text("Создать эскиз");
    for p in [[0., 0.], [28., 0.], [28., 14.]] {
        test.click_sketch(p);
    }
    let before = test.app.sketch().unwrap().entities.clone();
    assert_eq!(before.len(), 2);
    test.key(Key::D, Modifiers::NONE); // an open outline is not a dimensionable profile
    assert_eq!(test.app.sketch().unwrap().tool, SketchTool::Line);
    assert_eq!(test.app.sketch().unwrap().entities, before);
    assert!(test.app.sketch.as_ref().unwrap().message.is_some());
    test.click_sketch([0., 14.]);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 3);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.sketch().unwrap().entities, before);
    test.click_sketch([28., 14.]); // re-picking the tail must not clear redo
    test.key(Key::Y, Modifiers::COMMAND);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 3);
    test.key(Key::Escape, Modifiers::NONE);
    assert_eq!(test.app.sketch().unwrap().tool, SketchTool::Line);
    test.click_sketch([-20., 14.]);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 3);
    assert_eq!(test.app.sketch().unwrap().pending, [[-20., 14.]]);
    test.click_sketch([-20., 0.]);
    test.click_sketch([-10., 0.]);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 5);

    // Unchecking mid-run must not bridge to the next independent pair.
    test.click_text("Цепочка отрезков");
    for point in [[-16., -12.], [-4., -12.], [18., -12.], [6., -12.]] {
        test.click_sketch(point);
    }
    let editor = test.app.sketch().unwrap();
    assert_eq!(editor.entities.len(), 7);
    assert_eq!(
        editor.entities[6],
        SketchEntity::Line {
            p0: [18., -12.],
            p1: [6., -12.]
        }
    );
    assert!(editor.pending.is_empty());
    test.click_text("Цепочка отрезков");
    for point in [[-20., 24.], [0., 24.], [0., 38.]] {
        test.click_sketch(point);
    }
    assert_eq!(test.app.sketch().unwrap().entities.len(), 9);
    test.key(Key::C, Modifiers::NONE);
    test.key(Key::L, Modifiers::NONE);
    test.click_sketch([15., 38.]);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 9);
    assert_eq!(test.app.sketch().unwrap().pending.len(), 1);
}

#[test]
fn workbench_line_chain_near_origin_close_is_idempotent_and_drives_dimensions() {
    let mut test = WorkbenchTest::new(1200, 800, None);
    test.click_text("Создать эскиз");
    test.key(Key::P, Modifiers::NONE);
    test.set_numeric_text("qc-sketch-numeric-first", "1");
    test.set_numeric_text("qc-sketch-numeric-second", "1");
    test.click_text("Поставить точку");
    test.click_sketch([1., 1.]); // no tiny edge to the nearby origin
    assert_eq!(test.app.sketch().unwrap().pending, [[1., 1.]]);
    test.set_numeric_text("qc-sketch-numeric-first", "29");
    test.click_text("Поставить точку");
    test.set_numeric_text("qc-sketch-numeric-second", "1000001");
    test.click_text("Поставить точку");
    assert_eq!(test.app.sketch().unwrap().entities.len(), 1);
    assert!(test.app.sketch.as_ref().unwrap().message.is_some());
    test.set_numeric_text("qc-sketch-numeric-second", "19");
    test.click_text("Поставить точку");
    test.click_text("Точный ввод  P");
    for p in [[1., 19.], [0.25, 0.25], [0.25, 0.25]] {
        test.click_sketch(p);
    }
    let initial = test.app.sketch().unwrap().entities.clone();
    assert_eq!(initial.len(), 4);
    assert_eq!(
        initial[3],
        SketchEntity::Line {
            p0: [1., 19.],
            p1: [1., 1.]
        }
    );
    assert!(test.app.sketch().unwrap().pending.is_empty());
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 3);
    test.click_sketch([0.25, 0.25]); // undo reopens the chain at the previous corner
    assert_eq!(test.app.sketch().unwrap().entities, initial);
    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 4"));
    test.place_dimension([15., 1.], [15., -10.], "34");
    // The rectangle is floating, so the solver may move either end.
    let SketchEntity::Line { p0, p1 } = test.app.sketch().unwrap().entities[1] else {
        panic!()
    };
    test.place_dimension([p0[0], (p0[1] + p1[1]) / 2.], [p0[0] + 14., 10.], "21");
    assert!(test.contains("Степеней свободы: 2"));
    assert!(!test.contains(LOCKED));
    let driven = test.app.sketch().unwrap().entities.clone();
    test.key(Key::L, Modifiers::NONE);
    test.key(Key::D, Modifiers::NONE);
    assert_eq!(test.app.sketch().unwrap().entities, driven);
    assert!(test.contains("34 мм") && test.contains("21 мм"));
}

#[test]
fn workbench_line_chain_cannot_follow_unrelated_geometry_back_through_history() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.click_text("Создать эскиз");
    for p in [[0., 0.], [20., 0.], [20., 15.]] {
        test.click_sketch(p);
    }
    let original = test.app.sketch().unwrap().entities.clone();
    assert_eq!(original.len(), 2);
    // Remove BC in the inspector while Line is still selected.
    test.click_text("Элементы контура");
    for _ in 0..5 {
        test.idle();
    }
    test.click_text("Удалить");
    assert_eq!(test.app.sketch().unwrap().entities, original[..1]);
    assert_eq!(test.app.sketch().unwrap().tool, SketchTool::Line);
    test.click_sketch([-24., 10.]);
    test.click_sketch([-9., 10.]);
    let newer = test.app.sketch().unwrap().entities.clone();
    assert_eq!(newer.len(), 2);
    assert_eq!(
        newer[1],
        SketchEntity::Line {
            p0: [-24., 10.],
            p1: [-9., 10.]
        }
    );

    // Immediately redoing the first edge resumes the *same* chain.
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.sketch().unwrap().entities, original[..1]);
    test.key(Key::Y, Modifiers::COMMAND);
    test.click_sketch([-9., 24.]);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 3);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.sketch().unwrap().entities, newer);

    // Step past its birth. Restored BC occupies the same index as XY
    // but cannot become the live endpoint of that unrelated chain.
    test.key(Key::Z, Modifiers::COMMAND);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.sketch().unwrap().entities, original);
    test.click_sketch([34., 24.]);
    assert_eq!(test.app.sketch().unwrap().entities, original);
    assert_eq!(test.app.sketch().unwrap().pending, [[34., 24.]]);
}

#[test]
fn workbench_line_chain_uses_the_profile_join_tolerance_for_numeric_points() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.click_text("Создать эскиз");
    test.key(Key::P, Modifiers::NONE);
    for (x, y, count) in [
        ("0", "0", 0),
        ("20", "0", 1),
        ("20", "0.0000005", 1), // still the same endpoint, not a new zero edge
        ("20", "20", 2),
        ("0", "20", 3),
        ("0", "0.0000005", 4), // the exact sketch interns this at the first point
    ] {
        test.set_numeric_text("qc-sketch-numeric-first", x);
        test.set_numeric_text("qc-sketch-numeric-second", y);
        test.click_text("Поставить точку");
        assert_eq!(test.app.sketch().unwrap().entities.len(), count);
    }
    assert!(test.contains("Цепочка замкнута · D размеры · E в 3D"));
    test.click_text("Точный ввод  P");
    assert_eq!(
        test.app.sketch().unwrap().entities[3],
        SketchEntity::Line {
            p0: [0., 20.],
            p1: [0., 0.]
        }
    );
    test.click_sketch([36., 8.]);
    assert_eq!(test.app.sketch().unwrap().pending, [[36., 8.]]);
    test.key(Key::Escape, Modifiers::NONE);
    test.key(Key::D, Modifiers::NONE);
    assert!(test.contains("Степеней свободы: 2"));
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    assert!((test.app.volume().unwrap() - 2000.).abs() < 1e-6);
}

#[test]
fn workbench_line_chain_can_restart_near_an_existing_endpoint_without_a_bridge() {
    let mut test = WorkbenchTest::new(1280, 720, None);
    test.click_text("Создать эскиз");
    test.click_sketch([0., 0.]);
    test.click_sketch([-24., 0.]);
    test.key(Key::Escape, Modifiers::NONE);
    test.key(Key::P, Modifiers::NONE);
    test.set_numeric_text("qc-sketch-numeric-first", "1");
    test.set_numeric_text("qc-sketch-numeric-second", "1");
    test.click_text("Поставить точку");
    test.click_text("Точный ввод  P");
    test.click_sketch([1., 1.]); // closer than the previous chain's (0, 0)
    assert_eq!(test.app.sketch().unwrap().pending, [[1., 1.]]);
    for p in [[29., 1.], [29., 19.], [29., 1.]] {
        test.click_sketch(p);
    }
    assert_eq!(test.app.sketch().unwrap().entities.len(), 3); // no C→B over B→C
    assert!(test.app.sketch.as_ref().unwrap().message.is_some());
    test.click_sketch([1., 19.]);
    test.click_sketch([1., 1.]);
    assert!(test.app.sketch.as_ref().unwrap().message.is_none());
    assert_eq!(test.app.sketch().unwrap().entities.len(), 5);
    assert!(test.app.sketch().unwrap().pending.is_empty());
}

#[test]
fn workbench_line_chain_rejects_backtracking_and_does_not_bridge_after_closing() {
    let mut test = WorkbenchTest::new(1200, 800, None);
    test.click_text("Создать эскиз");
    for p in [[0., 0.], [0.2, -0.1], [20., 0.], [0., 0.]] {
        test.click_sketch(p);
    }
    assert_eq!(test.app.sketch().unwrap().entities.len(), 1);
    assert!(test.app.sketch.as_ref().unwrap().message.is_some());
    for p in [[20., 16.], [0., 16.], [0.2, 0.1], [-0.2, 0.1]] {
        test.click_sketch(p);
    }
    assert!(test.app.sketch.as_ref().unwrap().message.is_none());
    let editor = test.app.sketch().unwrap();
    assert_eq!(editor.entities.len(), 4);
    assert!(editor.pending.is_empty());
    test.click_sketch([-14., -10.]);
    assert_eq!(test.app.sketch().unwrap().entities.len(), 4);
    assert_eq!(test.app.sketch().unwrap().pending, [[-14., -10.]]);
    test.key(Key::Escape, Modifiers::NONE);
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить");
    assert!((test.app.volume().unwrap() - 1600.).abs() < 1e-6);
}

#[path = "angle_mount.rs"]
mod angle_mount;

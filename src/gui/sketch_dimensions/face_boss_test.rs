//! Face support is acquired from the actual presented native viewport, not
//! injected from a file, triangle number, or picked world coordinate.
use super::*;
use crate::part::{FaceSupport, PrismSide};
use cadrum::{DVec3, SurfaceKind};

fn check_solid(body: &Solid, width: f64, shift: DVec3, diameter: f64) {
    let v = width * 42. * 8. + PI * diameter * diameter * 3. / 4.;
    assert!((body.volume() - v).abs() < 1e-5);
    let [lo, hi] = body.bounding_box();
    assert!(lo.distance(shift) < 1e-5, "{lo:?} vs {shift:?}");
    assert!(hi.distance(shift + DVec3::new(width + 3., 42., 8.)) < 1e-5);
    let foot = shift + DVec3::new(width, 14., 4.);
    let mut cylinders = 0;
    for face in body.iter_face() {
        let surface = face.surface().unwrap();
        let SurfaceKind::Cylinder { radius } = surface.kind else {
            assert!(matches!(surface.kind, SurfaceKind::Plane));
            continue;
        };
        cylinders += 1;
        assert!((radius * 2. - diameter).abs() < 1e-6);
        assert!(surface.axis_z.cross(DVec3::X).length() < 1e-6);
        assert!((surface.origin - foot).cross(DVec3::X).length() < 1e-6);
        assert!((face.area() - PI * diameter * 3.).abs() < 1e-5);
        for x in [foot.x, foot.x + 3.] {
            assert!(face.iter_edge().any(
                |e| (e.start_point().x - x).abs() < 1e-6 && (e.end_point().x - x).abs() < 1e-6
            ));
        }
        let p = foot + DVec3::X * 1.5 + DVec3::Y * radius;
        let (actual, normal) = face.project(p);
        assert!(p.distance(actual) < 1e-5 && normal.dot(DVec3::Y) > 0.99999);
    }
    assert_eq!(cylinders, 1);
}

fn check_part(part: &Part, width: f64, shift: DVec3, diameter: f64) {
    assert_eq!(part.features.len(), 2);
    let FeatureKind::FaceSketchBoss(boss) = &part.features[1].kind else {
        panic!("no face-supported boss")
    };
    assert_eq!(
        boss.support,
        FaceSupport {
            source_feature_id: part.features[0].id,
            side: PrismSide::XMax
        }
    );
    assert_eq!(boss.height, 3.);
    let Profile::SketchV1 { sketch } = &boss.profile else {
        panic!("expected analytic sketch")
    };
    assert!(sketch.plane.is_none());
    assert_eq!(sketch.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
    check_solid(&part.evaluate().unwrap(), width, shift, diameter);
}

fn check_mesh(path: &Path, width: f64, shift: DVec3, diameter: f64) {
    let (vertices, indices) = read_print_mesh(&fs::read(path).unwrap());
    let expected_volume = width * 42. * 8. + PI * diameter * diameter * 3. / 4.;
    let report = crate::check::check_mesh(&vertices, &indices, Some(expected_volume));
    assert!(
        report.ok && report.volume_error_percent.unwrap() < 0.1,
        "{report:?}"
    );
    assert_eq!(report.vertices + report.triangles, report.edges + 2);
    let foot = shift + DVec3::new(width, 14., 4.);
    for x in [foot.x, foot.x + 3.] {
        let mut octants = [false; 8];
        for v in &vertices {
            let (y, z) = (v[1] - foot.y, v[2] - foot.z);
            if (v[0] - x).abs() < 1e-5 && (y.hypot(z) - diameter / 2.).abs() < 1e-5 {
                octants[(z.atan2(y).rem_euclid(2. * PI) * 4. / PI) as usize % 8] = true;
            }
        }
        assert!(
            octants.iter().all(|filled| *filled),
            "incomplete boss rim at {x}"
        );
    }
}

impl WorkbenchTest {
    fn face_boss_right_pick(&mut self, shots: &Path) {
        self.app.set_view(ViewPreset::Right);
        self.angle_frame(Some(shots), "01-stock-right");
        let texture = self.app.texture.as_ref().unwrap().id();
        let rect = self
            .full
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Mesh(m) if m.texture_id == texture => Some(m.calc_bounds()),
                _ => None,
            })
            .expect("actual viewport image");
        let (w, h) = self.app.view_size;
        let p = self
            .app
            .camera
            .view_proj(w as f32 / h as f32)
            .project_point3(glam::vec3(60., 14., 4.));
        let at = rect.center() + egui::vec2(p.x * rect.width() * 0.5, -p.y * rect.height() * 0.5);
        assert!(rect.contains(at));
        self.click(at);
        let picked = self
            .app
            .fresh_sketch_face()
            .expect("right-side located pick");
        assert_eq!(picked.support.side, PrismSide::XMax);
        assert_eq!(picked.outline, [[0., 0.], [42., 0.], [42., 8.], [0., 8.]]);
        self.shot(Some(shots), "02-selected-right-face");
        self.click_text("Эскиз на грани");
        assert!(self.contains("Опорная грань") && self.contains("Контур опорной грани"));
    }

    fn print_face_boss(
        &mut self,
        directory: &Path,
        name: &str,
        width: f64,
        shift: DVec3,
        diameter: f64,
    ) {
        let path = directory.join(name);
        self.click_text("3D-печать");
        self.click_text("3MF");
        self.type_path(&self.app.threemf_path.clone(), &path);
        self.click_text("Экспортировать");
        check_mesh(&path, width, shift, diameter);
        self.click_text("Модель");
    }
}

#[test]
#[ignore = "explicit native egui/WGPU acceptance with a real presented viewport"]
fn workbench_face_boss_native_pick_reopen_resize_translate_export() {
    let dir = GuardFixture::new();
    let proof_dir = std::env::var_os("QUBITE_CAD_TEST_SCREENSHOTS")
        .map_or_else(|| dir.0.clone(), |d| PathBuf::from(d).join("face-boss"));
    fs::create_dir_all(&proof_dir).unwrap();
    let mut test = WorkbenchTest::new(1480, 960, Some(Proof::new()));
    test.app.set_recent_path(dir.path("recent.json"));
    test.begin_plate();
    test.place_dimension([18., 0.], [18., -13.], "60");
    test.place_dimension([60., 11.], [73., 11.], "42");
    test.key(Key::E, Modifiers::NONE);
    test.set_numeric_text("qc-feature-extrude-height", "8");
    test.click_text("Применить");
    assert!((test.app.volume().unwrap() - 20160.).abs() < 1e-6);
    test.face_boss_right_pick(&proof_dir);
    test.key(Key::C, Modifiers::NONE);
    test.click_sketch([14., 4.]);
    test.click_sketch([16., 4.]);
    test.key(Key::D, Modifiers::NONE);
    test.place_dimension([16., 4.], [21., 8.], "4");
    test.click_text("Закрепить точку");
    test.click_sketch([14., 4.]);
    assert!(test.contains(LOCKED));
    test.shot(Some(&proof_dir), "03-attached-uv-sketch");
    test.key(Key::E, Modifiers::NONE);
    assert!(is_preview(&test), "{:?}", test.app.status());
    assert!(!test.contains("Вырез по габариту") && !test.contains("Сквозь всё"));
    test.set_numeric_text("qc-face-boss-height", "3");
    test.click_text("Применить");
    check_part(test.app.part().unwrap(), 60., DVec3::ZERO, 4.);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.part().unwrap().features.len(), 1);
    test.key(Key::Y, Modifiers::COMMAND);
    check_part(test.app.part().unwrap(), 60., DVec3::ZERO, 4.);

    let path = dir.path("boss.json");
    test.key(Key::S, Modifiers::COMMAND);
    test.type_path(&test.app.save_as_path.clone(), &path);
    test.click_text("Сохранить");
    check_part(&Part::from_file(&path).unwrap(), 60., DVec3::ZERO, 4.);
    fs::copy(&path, proof_dir.join("baseline.json")).unwrap();
    test.print_face_boss(&proof_dir, "baseline.3mf", 60., DVec3::ZERO, 4.);
    test.app = QcApp::new(None);
    test.app.set_recent_path(dir.path("reopened-recent.json"));
    test.idle();
    test.key(Key::O, Modifiers::COMMAND);
    test.type_path(&test.app.path_input.clone(), &path);
    test.click_text("Открыть");
    check_part(test.app.part().unwrap(), 60., DVec3::ZERO, 4.);
    for (step, label, value, diameter) in [
        ("01 Выдавить", "60 мм", "72", 4.),
        ("02 Выступ на грани", "Ø 4 мм", "5", 5.),
    ] {
        test.click_text(step);
        test.click_text("Редактировать эскиз");
        assert!(test.app.editing_saved_sketch(), "{:?}", test.app.status());
        test.edit_by_label(label);
        test.submit_mm(value);
        test.key(Key::Enter, Modifiers::NONE);
        assert!(is_preview(&test), "{:?}", test.app.status());
        test.click_text("Применить размеры");
        check_part(test.app.part().unwrap(), 72., DVec3::ZERO, diameter);
    }
    test.click_text("01 Выдавить");
    test.set_stock_number("Положение X, мм", "9");
    test.set_stock_number("Положение Y, мм", "5");
    test.set_stock_number("Положение Z, мм", "2");
    test.click_text("Применить");
    let shift = DVec3::new(9., 5., 2.);
    check_part(test.app.part().unwrap(), 72., shift, 5.);
    test.key(Key::Z, Modifiers::COMMAND);
    check_part(test.app.part().unwrap(), 72., DVec3::ZERO, 5.);
    test.key(Key::Y, Modifiers::COMMAND);
    check_part(test.app.part().unwrap(), 72., shift, 5.);
    test.key(Key::S, Modifiers::COMMAND);
    check_part(&Part::from_file(&path).unwrap(), 72., shift, 5.);
    fs::copy(&path, proof_dir.join("edited.json")).unwrap();
    test.key(Key::F, Modifiers::NONE);
    test.angle_frame(Some(&proof_dir), "04-resized-translated");
    test.print_face_boss(&proof_dir, "edited.3mf", 72., shift, 5.);
    test.key(Key::S, Modifiers::NONE);
    test.pass(vec![Event::Text("export.step".into())]);
    test.key(Key::Enter, Modifiers::NONE);
    assert_eq!(test.app.dialog, Dialog::ExportStep);
    test.click_text("Экспортировать");
    let step = dir.path("boss.step");
    let bodies = crate::io::read_step(&mut fs::File::open(&step).unwrap()).unwrap();
    assert_eq!(bodies.len(), 1);
    check_solid(&bodies[0], 72., shift, 5.);
    fs::copy(step, proof_dir.join("edited.step")).unwrap();
}

#[test]
fn workbench_face_boss_rejects_broken_support_without_mutation_and_obeys_rollback() {
    let mut app = QcApp::new(None);
    app.load_part_str(include_str!(
        "../../../examples/parts/face-mounted-boss.json"
    ))
    .unwrap();
    let before = app.part().unwrap().to_json().unwrap();
    let undo = app.undo_count();
    for change in [
        HistoryCommand::SetEnabled {
            position: 0,
            enabled: false,
        },
        HistoryCommand::Delete { position: 0 },
        HistoryCommand::Move { from: 0, to: 1 },
        HistoryCommand::Duplicate { position: 0 },
    ] {
        assert!(app.apply_history(change).is_err());
        assert_eq!(app.part().unwrap().to_json().unwrap(), before);
        assert_eq!(app.undo_count(), undo);
        assert!(app.last_report.is_some() && app.failed_at.is_none());
    }
    assert!(app.set_feature_mode(1, Mode::Cut).is_err());
    assert!(
        app.set_parameter("T", "6").is_err(),
        "boss touches top edge"
    );
    assert_eq!(app.undo_count(), undo);
    assert_eq!(app.part().unwrap().to_json().unwrap(), before);
    app.apply_history(HistoryCommand::SetRollback { built: 1 })
        .unwrap();
    app.set_parameter("T", "6").unwrap(); // only the source is active
    let hidden = app.part().unwrap().to_json().unwrap();
    let undo = app.undo_count();
    assert!(
        app.apply_history(HistoryCommand::SetRollback { built: 2 })
            .is_err()
    );
    assert_eq!(app.part().unwrap().to_json().unwrap(), hidden);
    assert_eq!(app.undo_count(), undo);
    app.set_parameter("T", "9").unwrap();
    app.apply_history(HistoryCommand::SetRollback { built: 2 })
        .unwrap();
    assert_eq!(app.part().unwrap().built_count(), 2);
}

#[test]
fn workbench_face_boss_inspector_keeps_driving_formulas_on_both_features() {
    let mut test = WorkbenchTest::new(1366, 840, None);
    let app = &mut test.app;
    app.load_part_str(include_str!(
        "../../../examples/parts/face-mounted-boss.json"
    ))
    .unwrap();
    app.select_feature(Some(0)).unwrap();
    test.idle();
    test.set_stock_number("Положение X, мм", "7");
    test.click_text("Применить");
    test.app.select_feature(Some(1)).unwrap();
    test.idle();
    test.set_numeric_text("qc-face-boss-height", "H+1");
    test.click_text("Применить");
    let app = &mut test.app;
    app.set_parameter("W", "72").unwrap();
    app.set_parameter("R", "2.5").unwrap();
    let part = app.part().unwrap();
    let (_, hi) = app.stats.unwrap().bbox;
    assert!((hi[0] - 83.).abs() < 1e-4);
    let doc: serde_json::Value = serde_json::from_str(&part.to_json().unwrap()).unwrap();
    assert_eq!(
        doc["features"][0]["profile"]["sketch"]["points"][1]["xy"][0],
        "W"
    );
    assert_eq!(
        doc["features"][1]["profile"]["sketch"]["outer"]["curves"][0]["radius"],
        "R"
    );
    assert_eq!(doc["features"][1]["height"], "H+1");
    assert!((app.volume().unwrap() - (72. * 42. * 8. + PI * 2.5 * 2.5 * 4.)).abs() < 1e-5);
}

#[test]
fn workbench_face_boss_failed_inspection_cannot_overwrite_model_or_recovery() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.app.set_recent_path(dir.path("recent.json"));
    let good = include_bytes!("../../../examples/parts/face-mounted-boss.json");
    let mut bad: serde_json::Value = serde_json::from_slice(good).unwrap();
    bad["features"][1]["support"]["source_feature_id"] = 999.into();
    let bound = dir.path("model.json");
    fs::write(&bound, serde_json::to_vec(&bad).unwrap()).unwrap();
    test.app.load_part(&bound).unwrap();
    assert_eq!(test.app.failed_at, Some(1));
    assert!(
        test.app.solid().is_some(),
        "partial stock can still be inspected"
    );
    let before = test.app.part().unwrap().to_json().unwrap();
    // Another writer restored the last good revision before Ctrl+S. The
    // broken draft and its canonicalized serialization must not replace it.
    fs::write(&bound, good).unwrap();
    let recovery = autosave_path_for(&bound);
    fs::write(&recovery, good).unwrap();
    test.idle();
    test.key(Key::S, Modifiers::COMMAND);
    assert!(
        matches!(test.app.status, Status::Error(_)),
        "{:?}",
        test.app.status
    );
    assert_eq!(fs::read(&bound).unwrap(), good);
    assert_eq!(fs::read(&recovery).unwrap(), good);

    let other = dir.path("working-copy.json");
    fs::write(&other, good).unwrap();
    test.app.open_save_as();
    test.app.save_as_path = other.display().to_string();
    test.idle();
    test.click_text("Сохранить");
    if test.app.dialog == Dialog::OverwriteSaveAs {
        test.click_text("Заменить");
    }
    assert!(test.app.save_as_error.is_some());
    assert_eq!(fs::read(&other).unwrap(), good);
    let absent = dir.path("absent").join("new.json");
    test.app.save_as_path = absent.display().to_string();
    test.click_text("Сохранить");
    assert!(!absent.parent().unwrap().exists());
    assert_eq!(test.app.part_path.as_deref(), Some(bound.as_path()));
    assert_eq!(test.app.part().unwrap().to_json().unwrap(), before);
    test.key(Key::Escape, Modifiers::NONE);

    assert!(write_autosave(test.app.part().unwrap(), &recovery).is_err());
    test.app.mark_changed(); // e.g. a draft restored from an old autosave
    test.app.last_autosave_time = -AUTOSAVE_INTERVAL_SECS - 1.;
    let generation = test.app.autosaved_seq;
    test.app.poll_autosave();
    assert_eq!(test.app.autosaved_seq, generation);
    assert!(test.app.has_unsaved_changes());
    assert_eq!(fs::read(&recovery).unwrap(), good);
    // Inactive history is editable. Deliberately rolling back to the
    // good stock is a valid state and is allowed to save and reopen.
    test.app
        .apply_history(HistoryCommand::SetRollback { built: 1 })
        .unwrap();
    test.app.save_part(&bound).unwrap();
    let part = Part::from_file(&bound).unwrap();
    assert_eq!(part.rollback, Some(1));
    assert!((part.evaluate().unwrap().volume() - 20160.).abs() < 1e-6);
    write_autosave(&part, &recovery).unwrap();
    assert_eq!(Part::from_file(&recovery).unwrap().rollback, Some(1));
}

#[test]
fn workbench_face_boss_save_does_not_evaluate_missing_step_after_marker() {
    let dir = GuardFixture::new();
    let mut doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../examples/parts/face-mounted-boss.json"
    ))
    .unwrap();
    doc["features"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": 31, "type":"step", "path":dir.path("absent.step"), "mode":"add"
        }));
    doc["rollback"] = 2.into();
    let mut app = QcApp::new(None);
    app.set_recent_path(dir.path("recent.json"));
    app.load_part_str(&doc.to_string()).unwrap();
    let initial = app.volume().unwrap();
    assert!((initial - (20160. + PI * 12.)).abs() < 1e-5);
    let path = dir.path("active-boss.json");
    app.save_part(&path).unwrap();
    let part = Part::from_file(&path).unwrap();
    assert_eq!(part.rollback, Some(2));
    assert!((part.evaluate().unwrap().volume() - initial).abs() < 1e-5);
    let recovery = autosave_path_for(&path);
    write_autosave(&part, &recovery).unwrap();
    let mut restored = Part::from_file(&recovery).unwrap();
    assert_eq!(restored.rollback, Some(2));
    restored.rollback = None;
    assert_eq!(restored.evaluate_report().failed_at, Some(2));
}

/// Overlapping STEP pads differ in volume; accidentally loading the same name
/// from the recovery directory still builds a valid, but different, solid.
fn linked_boss_fixture(dir: &GuardFixture) -> (PathBuf, PathBuf, f64) {
    let source = dir.path("original");
    let recovery = dir.path("recovery");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&recovery).unwrap();
    for (folder, width) in [(&source, 4.), (&recovery, 2.)] {
        let pad = crate::kernel::make_box([width, 4., 4.], [38., 22., 9.]).unwrap();
        crate::io::export_step(&pad, &folder.join("pad.step")).unwrap();
    }
    let mut doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../examples/parts/face-mounted-boss.json"
    ))
    .unwrap();
    for (id, name, enabled) in [
        (31, "pad.step", true),
        (32, "disabled.step", false),
        (33, "later.step", true),
    ] {
        doc["features"].as_array_mut().unwrap().push(serde_json::json!({
            "id":id, "type":"step", "path":name, "at":["DX",0,0], "mode":"add", "enabled":enabled
        }));
    }
    doc["parameters"]["DX"] = 0.into();
    doc["rollback"] = 4.into();
    let model = source.join("model.json");
    fs::write(&model, serde_json::to_vec(&doc).unwrap()).unwrap();
    // Only 3 mm of the 4 mm high pad projects beyond the plate.
    let expected = 20160. + PI * 12. + 4. * 4. * 3.;
    assert!((file_volume(&model) - expected).abs() < 1e-5);
    (model, recovery, expected)
}

#[test]
fn workbench_face_boss_cross_directory_autosave_keeps_the_actual_step_assets() {
    let dir = GuardFixture::new();
    let (model, recovery, expected) = linked_boss_fixture(&dir);
    let source = model.parent().unwrap();
    let part = Part::from_file(&model).unwrap();
    let bound = recovery.join("known.json");
    for slot in [bound.clone(), dir.path("new/nested/cache.json")] {
        write_autosave(&part, &slot).unwrap();
        let recovered = load_autosave(&slot).unwrap();
        assert!(
            (recovered.evaluate().unwrap().volume() - expected).abs() < 1e-5,
            "recovery silently selected the decoy pad"
        );
        let text: serde_json::Value = serde_json::from_slice(&fs::read(&slot).unwrap()).unwrap();
        for (f, name) in text["features"].as_array().unwrap()[2..].iter().zip([
            "pad.step",
            "disabled.step",
            "later.step",
        ]) {
            let path = Path::new(f["path"].as_str().unwrap());
            assert!(path.is_relative());
            let reference = slot.parent().unwrap().join(path);
            assert_eq!(
                fs::canonicalize(reference.parent().unwrap()).unwrap(),
                source
            );
            assert_eq!(reference.file_name().unwrap(), name);
            assert_eq!(f["at"][0], "DX");
        }
    }

    let mut app = QcApp::new(None);
    app.set_recent_path(dir.path("recent.json"));
    app.load_part(&bound).unwrap();
    let slot = autosave_path_for(&bound);
    write_autosave(app.part().unwrap(), &slot).unwrap();
    let good = fs::read(&slot).unwrap();
    fs::rename(source.join("pad.step"), source.join("removed.step")).unwrap();
    app.mark_changed();
    app.last_autosave_time = -AUTOSAVE_INTERVAL_SECS - 1.;
    app.poll_autosave();
    assert!(matches!(app.status, Status::Error(_)), "{:?}", app.status);
    assert_eq!(
        fs::read(&slot).unwrap(),
        good,
        "warm cache hid missing STEP"
    );
    let last_good = fs::read(&bound).unwrap();
    assert!(write_autosave(&part, &bound).is_err());
    assert_eq!(fs::read(&bound).unwrap(), last_good);
    let absent = dir.path("still-absent/bad.json");
    assert!(write_autosave(&part, &absent).is_err());
    assert!(!absent.parent().unwrap().exists());
}

#[test]
fn workbench_face_boss_save_as_reopens_relative_step_in_new_nested_directory() {
    let dir = GuardFixture::new();
    let (model, _, expected) = linked_boss_fixture(&dir);
    let mut test = WorkbenchTest::new(1366, 840, None);
    test.app.set_recent_path(dir.path("recent.json"));
    test.app.load_part(&model).unwrap();
    let copy = dir.path("save-as/new/deep/model.json");
    test.app.open_save_as();
    test.app.save_as_path = copy.display().to_string();
    test.idle();
    test.click_text("Сохранить");
    assert_eq!(
        test.app.part_path.as_deref(),
        Some(copy.as_path()),
        "{:?}",
        test.app.save_as_error
    );
    assert!((file_volume(&copy) - expected).abs() < 1e-5);
}

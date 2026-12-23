//! Orthogonal side bores via the ordinary sketch + extrusion inspector.
use super::*;
use std::f64::consts::PI;

impl WorkbenchTest {
    fn angle_stock(&mut self, shots: Option<&Path>) {
        self.rough_l(shots);
        self.place_dimension([20., 0.], [22., -15.], "60");
        self.place_dimension([0., 14.], [-16., 14.], "42");
        self.place_dimension([60., 5.], [74., 5.], "5");
        self.place_dimension([10., 42.], [10., 54.], "5");
        assert!(self.contains(LOCKED));
        self.key(Key::F, Modifiers::NONE);
        self.shot(shots, "03-stock-dimensions");
        self.key(Key::E, Modifiers::NONE);
        self.set_numeric_text("qc-feature-extrude-height", "30");
        self.click_text("Применить");
        assert_eq!(self.app.part().unwrap().features.len(), 1);
        assert!((self.app.volume().unwrap() - 14550.).abs() < 1e-6);
    }

    fn side_circle(&mut self, plane: &str, u: f64, diameter: &str, shots: Option<&Path>) {
        self.click_text("Эскиз");
        self.click_text("XY");
        self.click_text(plane);
        assert!(self.contains("Силуэт детали"));
        self.key(Key::C, Modifiers::NONE);
        self.click_sketch([u, 15.]);
        self.click_sketch([u + 4., 15.]);
        self.key(Key::D, Modifiers::NONE);
        self.place_dimension([u + 4., 15.], [u + 14., 24.], diameter);
        assert!(self.contains("Степеней свободы: 2"));
        assert!(!self.contains(LOCKED));
        self.click_text("Закрепить точку");
        self.click_sketch([u, 15.]);
        assert!(self.contains(LOCKED));
        self.shot(shots, &format!("side-{plane}"));
        self.key(Key::E, Modifiers::NONE);
        assert!(self.app.operation.is_some());
    }
}

#[test]
fn workbench_side_cut_cannot_commit_an_empty_negative_y_extrusion() {
    let mut test = WorkbenchTest::new(1280, 720, None);
    test.angle_stock(None);
    let before = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    test.click_text("Отверстие");
    test.click_text("Применить");
    assert!(!is_preview(&test));
    assert_eq!(
        test.app.part().unwrap(),
        &before,
        "default hole in empty space must not enter the history"
    );
    test.key(Key::Escape, Modifiers::NONE);
    test.side_circle("XZ", 45., "6", None);
    test.click_text("Добавить");
    test.click_text("Вычесть");
    test.click_text("Предпросмотр");
    test.click_text("Применить");
    assert_eq!(
        test.app.part().unwrap().features.len(),
        1,
        "wrong-side extrusion changed history, volume {:?}",
        test.app.volume()
    );
    assert!(!is_preview(&test));
    assert_eq!(test.app.part().unwrap(), &before);
    assert_eq!(test.app.undo_count(), undo);
    test.click_text("Вырез по габариту");
    assert!(is_preview(&test));
    test.key(Key::Escape, Modifiers::NONE);
    assert!(test.app.is_sketch_mode());
    assert_eq!(test.app.part().unwrap(), &before);
    assert_eq!(test.app.undo_count(), undo);
}

fn angle_volume(width: f64, d1: f64, d2: f64) -> f64 {
    (width + 42. - 5.) * 5. * 30. - 5. * PI / 4. * (d1 * d1 + d2 * d2)
}

fn check_angle_solid(body: &Solid, width: f64, d1: f64, d2: f64) {
    use cadrum::{DVec3, SurfaceKind};
    let [lo, hi] = body.bounding_box();
    assert!(lo.abs().max_element() < 1e-5);
    assert!((hi - DVec3::new(width, 42., 30.)).abs().max_element() < 1e-5);
    let expected = angle_volume(width, d1, d2);
    assert!(
        (body.volume() - expected).abs() < 1e-5,
        "{} vs {expected}",
        body.volume()
    );
    let mut axes = Vec::new();
    for f in body.iter_face() {
        let s = f.surface().unwrap();
        let SurfaceKind::Cylinder { radius } = s.kind else {
            assert!(matches!(s.kind, SurfaceKind::Plane));
            continue;
        };
        let (axis, center, d) = if s.axis_z.x.abs() > 0.999999 {
            (DVec3::X, DVec3::new(0., 30., 15.), d2)
        } else {
            (DVec3::Y, DVec3::new(45., 0., 15.), d1)
        };
        assert!((s.origin - center).cross(axis).length() < 1e-6);
        assert!((radius * 2. - d).abs() < 1e-6);
        assert!(s.axis_z.cross(axis).length() < 1e-6);
        assert!((f.area() - 5. * d * PI).abs() < 1e-5);
        for t in [0., 5.] {
            assert!(
                f.iter_edge().any(|e| {
                    (e.start_point().dot(axis) - t).abs() < 1e-6
                        && (e.end_point().dot(axis) - t).abs() < 1e-6
                }),
                "missing rim on face {t}"
            );
        }
        for k in 0..8 {
            let theta = k as f64 * PI / 4.;
            let radial = DVec3::Z * theta.cos() + axis.cross(DVec3::Z) * theta.sin();
            let wall = center + axis * 2.5 + radial * radius;
            let (point, normal) = f.project(wall);
            assert!(wall.distance(point) < 1e-5 && normal.dot(radial) < -0.99999);
        }
        axes.push(s.axis_z);
    }
    assert_eq!(axes.len(), 2);
    assert!(axes[0].dot(axes[1]).abs() < 1e-6);
}

fn check_angle_part(part: &Part, width: f64, d1: f64, d2: f64) {
    assert_eq!(
        part.features.iter().map(|f| f.id).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    let l = exact(part);
    assert_eq!(l.outer.curves.len(), 6);
    assert!(l.holes.is_empty());
    assert_eq!(l.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
    for (f, (normal, u, d)) in part.features[1..]
        .iter()
        .zip([([0., -1., 0.], 45., d1), ([1., 0., 0.], 30., d2)])
    {
        let FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            mode: Mode::Cut,
            symmetric: false,
            on_plane: None,
            at,
            height,
        } = &f.kind
        else {
            panic!("expected analytic subtraction")
        };
        assert_eq!(sketch.plane.unwrap().normal, normal);
        assert!(at.iter().all(|x| x.is_finite()) && height.is_finite());
        let [Curve::Circle { center, radius, .. }] = sketch.outer.curves.as_slice() else {
            panic!("expected a single circle")
        };
        assert_eq!(
            (
                sketch.points.iter().find(|p| p.id == *center).unwrap().xy,
                radius * 2.
            ),
            ([u, 15.], d)
        );
        assert_eq!(sketch.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
    }
    check_angle_solid(&part.evaluate().unwrap(), width, d1, d2);
}

fn check_angle_mesh(path: &Path, width: f64, d1: f64, d2: f64) {
    let (vertices, indices) = read_print_mesh(&fs::read(path).unwrap());
    for (axis, span) in [width, 42., 30.].into_iter().enumerate() {
        let coords = vertices.iter().map(|v| v[axis]);
        assert!(coords.clone().fold(f64::INFINITY, f64::min).abs() < 1e-6);
        assert!((coords.fold(f64::NEG_INFINITY, f64::max) - span).abs() < 1e-6);
    }
    let report = crate::check::check_mesh(&vertices, &indices, Some(angle_volume(width, d1, d2)));
    assert!(report.ok, "{report:?}");
    assert!(report.volume_error_percent.unwrap() < 0.1);
    assert_eq!(report.welded_vertices, report.vertices);
    assert_eq!(report.vertices + report.triangles + 2, report.edges);
    for (axis, u, d) in [(1, 45., d1), (0, 30., d2)] {
        for face in [0., 5.] {
            let mut octants = [0; 8];
            for v in &vertices {
                let du = v[1 - axis] - u;
                let dz = v[2] - 15.;
                if (v[axis] - face).abs() < 1e-6 && (du.hypot(dz) - d / 2.).abs() < 1e-5 {
                    let angle = dz.atan2(du).rem_euclid(2. * PI);
                    octants[(angle * 4. / PI) as usize % 8] += 1;
                }
            }
            assert!(
                octants.iter().all(|n| *n >= 1),
                "incomplete rim on {axis}={face}: {octants:?}"
            );
        }
    }
}

impl WorkbenchTest {
    // The test renderer throttles readback. Do not capture a stale 3D image
    // with new parameter fields while the requested repaint is still pending.
    fn angle_frame(&mut self, dir: Option<&Path>, name: &str) {
        if dir.is_none() {
            return;
        }
        if self.app.dirty
            && let Some(last) = self.app.last_render_at
        {
            std::thread::sleep(MIN_RENDER_INTERVAL.saturating_sub(last.elapsed()));
        }
        self.idle();
        assert!(!self.app.dirty);
        assert_eq!(self.app.frame_camera, Some(self.app.camera));
        self.shot(dir, name);
    }

    fn angle_pair(&mut self, dir: &Path, shots: Option<&Path>) -> PathBuf {
        self.app.set_recent_path(dir.join("recent.json"));
        self.angle_stock(shots);
        self.key(Key::F, Modifiers::NONE);
        self.angle_frame(shots, "04-blank-angle");
        self.side_circle("XZ", 45., "6", shots);
        self.click_text("Вырез по габариту");
        assert!(is_preview(self));
        assert_eq!(self.app.part().unwrap().features.len(), 1);
        self.angle_frame(shots, "05-xz-preview");
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - (14550. - 5. * PI * 9.)).abs() < 1e-6);
        self.side_circle("YZ", 30., "5", shots);
        self.click_text("Вырез по габариту");
        assert!(is_preview(self));
        self.click_text("Применить");
        check_angle_part(self.app.part().unwrap(), 60., 6., 5.);
        self.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(self.app.part().unwrap().features.len(), 2);
        self.key(Key::Y, Modifiers::COMMAND);
        check_angle_part(self.app.part().unwrap(), 60., 6., 5.);
        self.angle_frame(shots, "06-two-bores");
        let path = dir.join("angle.json");
        self.key(Key::S, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::SaveAs);
        self.type_path(&self.app.save_as_path.clone(), &path);
        self.click_text("Сохранить");
        check_angle_part(&Part::from_file(&path).unwrap(), 60., 6., 5.);
        path
    }
    fn print_angle(&mut self, path: &Path, width: f64, d1: f64, d2: f64) {
        self.click_text("3D-печать");
        self.click_text("3MF");
        assert_eq!(self.app.dialog, Dialog::Export3mf);
        self.type_path(&self.app.threemf_path.clone(), path);
        self.click_text("Экспортировать");
        check_angle_mesh(path, width, d1, d2);
        self.click_text("Модель");
    }

    // Use the actual painted viewport rectangle; no synthetic mesh or camera.
    fn inspect_angle_faces(&mut self, shots: Option<&Path>) {
        assert_eq!(self.app.frame_camera, Some(self.app.camera));
        let id = self.app.texture.as_ref().expect("WGPU viewport image").id();
        let view = self
            .full
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Mesh(m) if m.texture_id == id => Some(m.calc_bounds()),
                _ => None,
            })
            .expect("presented 3D frame");
        let (w, h) = self.app.view_size;
        let camera = self.app.camera;
        let original = self.app.part().unwrap().clone();
        for (target, area, name) in [
            (
                [35., 5., 13.],
                (72. - 5.) * 30. - PI * 3.25 * 3.25,
                "09-inspect-xz",
            ),
            (
                [5., 20., 13.],
                (42. - 5.) * 30. - PI * 2.25 * 2.25,
                "10-inspect-yz",
            ),
        ] {
            let p = camera
                .view_proj(w as f32 / h as f32)
                .project_point3(glam::Vec3::from_array(target));
            let point =
                view.center() + egui::vec2(p.x * view.width() / 2., -p.y * view.height() / 2.);
            assert!(view.contains(point));
            self.click(point);
            let actual = self.app.studio.picked_point.expect("finite face pick");
            assert!(
                actual
                    .into_iter()
                    .zip(target)
                    .all(|(a, b)| (a - b).abs() < 0.01),
                "{actual:?} vs {target:?}"
            );
            // A projected point is not a stable face link. Some OCCT
            // tessellations deliberately withhold ambiguous surface IDs.
            let details = self.app.fresh_face_details();
            eprintln!(
                "{name} hit={actual:?}, area_mm2={:?}, fresh_frame={:?}",
                details.as_ref().map(|face| face.area),
                self.app.face_probe.as_ref().map(|probe| probe.presented)
            );
            if let Some(face) = details {
                assert_eq!(face.kind, "Плоскость");
                assert!((face.area - area).abs() < 1e-5, "{} vs {area}", face.area);
            }
            self.shot(shots, name);
        }
        let mut p = view.center();
        self.pass(vec![Event::PointerMoved(p)]);
        self.pass(vec![vertex_button(p, PointerButton::Secondary, true)]);
        for _ in 0..4 {
            p += egui::vec2(10., -4.);
            self.pass(vec![Event::PointerMoved(p)]);
        }
        self.pass(vec![vertex_button(p, PointerButton::Secondary, false)]);
        self.idle();
        assert_ne!(camera.eye, self.app.camera.eye);
        assert!(
            self.app.fresh_face_details().is_none(),
            "orbit invalidates prior face"
        );
        assert_eq!(self.app.part().unwrap(), &original);
        self.angle_frame(shots, "11-orbit");
    }

    fn angle_workflow(&mut self, dir: &Path, shots: Option<&Path>) {
        let path = self.angle_pair(dir, shots);
        self.print_angle(&dir.join("angle-60.3mf"), 60., 6., 5.);
        fs::copy(&path, dir.join("angle-60.json")).unwrap();
        self.app = QcApp::new(None);
        self.app.set_recent_path(dir.join("reopened.json"));
        self.idle();
        self.key(Key::O, Modifiers::COMMAND);
        assert_eq!(self.app.dialog, Dialog::Open);
        self.type_path(&self.app.path_input.clone(), &path);
        self.click_text("Открыть");
        check_angle_part(self.app.part().unwrap(), 60., 6., 5.);
        for (step, label, value, w, d1, d2) in [
            ("01 Выдавить", "60 мм", "72", 72., 6., 5.),
            ("02 Вырез XZ", "Ø 6 мм", "6,5", 72., 6.5, 5.),
            ("03 Вырез YZ", "Ø 5 мм", "4,5", 72., 6.5, 4.5),
        ] {
            self.click_text(step);
            self.click_text("Редактировать эскиз");
            assert!(self.app.editing_saved_sketch());
            self.edit_by_label(label);
            self.submit_mm(value);
            if step == "02 Вырез XZ" {
                self.shot(shots, "07-edit-xz");
            }
            self.key(Key::Enter, Modifiers::NONE);
            assert!(is_preview(self), "{step} preview failed");
            self.click_text("Применить размеры");
            check_angle_part(self.app.part().unwrap(), w, d1, d2);
        }
        self.key(Key::S, Modifiers::COMMAND);
        check_angle_part(&Part::from_file(&path).unwrap(), 72., 6.5, 4.5);
        self.print_angle(&dir.join("angle-72.3mf"), 72., 6.5, 4.5);
        self.key(Key::S, Modifiers::NONE);
        self.pass(vec![Event::Text("export.step".into())]);
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(self.app.dialog, Dialog::ExportStep);
        self.click_text("Экспортировать");
        let bodies =
            crate::io::read_step(&mut fs::File::open(dir.join("angle.step")).unwrap()).unwrap();
        assert_eq!(bodies.len(), 1);
        check_angle_solid(&bodies[0], 72., 6.5, 4.5);
        if shots.is_some() {
            self.key(Key::F, Modifiers::NONE);
            self.angle_frame(shots, "08-final");
            self.inspect_angle_faces(shots);
        }
    }
}

#[test]
fn workbench_side_cut_angle_mount_print_reopen_edit() {
    let dir = GuardFixture::new();
    WorkbenchTest::new(1280, 720, None).angle_workflow(&dir.0, None);
}

#[test]
#[ignore = "explicit native egui/WGPU proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_side_cut_angle_mount_visual_proof() {
    let dir = PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").unwrap()).join("angle");
    fs::create_dir_all(&dir).unwrap();
    let fixture = GuardFixture::new();
    WorkbenchTest::new(1366, 840, Some(Proof::new())).angle_workflow(&fixture.0, Some(&dir));
    for name in [
        "angle-60.json",
        "angle-60.3mf",
        "angle.json",
        "angle-72.3mf",
        "angle.step",
    ] {
        fs::copy(fixture.path(name), dir.join(name)).unwrap();
    }
}

#[test]
fn workbench_side_cut_hidden_bore_cannot_silently_miss_after_a_leg_edit() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1280, 720, None);
    let path = test.angle_pair(&dir.0, None);
    let disk = fs::read(&path).unwrap();
    test.rollback_after_first("01 Выдавить");
    let original = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    test.click_text("01 Выдавить");
    test.click_text("Редактировать эскиз");
    test.edit_by_label("60 мм");
    test.submit_mm("32");
    test.key(Key::Enter, Modifiers::NONE);
    assert!(test.app.operation.is_some());
    assert!(!is_preview(&test));
    assert!(!test.contains("Применить размеры"));
    assert_eq!(test.app.part().unwrap(), &original);
    assert_eq!(test.app.undo_count(), undo);
    assert_eq!(fs::read(&path).unwrap(), disk);
    test.click_text("Назад к эскизу");
    test.edit_by_label("32 мм");
    test.submit_mm("72");
    test.key(Key::Enter, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить размеры");
    assert_eq!(test.app.part().unwrap().rollback, Some(1));
    test.click_text("Построить всё");
    check_angle_part(test.app.part().unwrap(), 72., 6., 5.);
}

#[test]
fn workbench_side_cut_inspector_protects_downstream_holes_but_allows_explicit_pockets() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1280, 720, None);
    let path = test.angle_pair(&dir.0, None);
    let disk = fs::read(&path).unwrap();
    let original = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    // The ordinary history inspector does not go through the saved-D preview.
    test.click_text("01 Выдавить");
    test.set_numeric_text("qc-feature-extrude-height", "8");
    test.click_text("Применить");
    assert!(matches!(test.app.status(),Status::Error(msg) if msg.contains("не снимает материал")));
    assert_eq!(test.app.part().unwrap(), &original);
    assert_eq!(test.app.undo_count(), undo);
    assert_eq!(fs::read(&path).unwrap(), disk);

    test.click_text("Сбросить поля");
    test.click_text("02 Вырез XZ");
    // From y=43, 42 mm leaves a 1 mm floor by explicit request.
    test.set_numeric_text("qc-feature-extrude-height", "42");
    test.click_text("Применить");
    let blind = angle_volume(60., 6., 5.) + PI * 9.;
    assert!((test.app.volume().unwrap() - blind).abs() < 1e-6);
    assert_eq!(test.app.undo_count(), undo + 1);
    test.key(Key::Z, Modifiers::COMMAND);
    check_angle_part(test.app.part().unwrap(), 60., 6., 5.);
}

#[test]
fn workbench_side_cut_fixed_depth_does_not_silently_become_blind() {
    let mut test = WorkbenchTest::new(1280, 720, None);
    test.angle_stock(None);
    // Along X through the *long* leg. A 62 mm cutter can no longer span
    // this bore after width grows from 60 to 72, unlike the short one above.
    test.side_circle("YZ", 3., "3", None);
    test.click_text("Вырез по габариту");
    assert!(is_preview(&test));
    test.click_text("Применить");
    let original = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    assert!((test.app.volume().unwrap() - (14550. - PI * 1.5 * 1.5 * 60.)).abs() < 1e-6);
    test.click_text("01 Выдавить");
    test.click_text("Редактировать эскиз");
    test.edit_by_label("60 мм");
    test.submit_mm("72");
    test.key(Key::Enter, Modifiers::NONE);
    assert!(test.app.operation.is_some());
    assert!(!is_preview(&test));
    assert!(!test.contains("Применить размеры"));
    assert_eq!(test.app.part().unwrap(), &original);
    assert_eq!(test.app.undo_count(), undo);
}

impl WorkbenchTest {
    fn open_stock_menu(&mut self, label: &str) {
        let at = self
            .full
            .shapes
            .iter()
            .find_map(|clip| match &clip.shape {
                Shape::Text(t)
                    if t.galley.text() == label && t.pos.y > self.height as f32 * 0.75 =>
                {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("visible stock feature on timeline");
        self.pass(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.pass(vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.idle();
    }
    fn rollback_after_first(&mut self, label: &str) {
        self.open_stock_menu(label);
        self.click_text("Откатить до этого шага");
        assert_eq!(self.app.part().unwrap().rollback, Some(1));
    }
    fn set_stock_number(&mut self, label: &str, value: &str) {
        // The right-hand cell in the labelled row of the inspector.
        let row = self.text_point(label).expect("visible stock parameter");
        let input = self
            .full
            .shapes
            .iter()
            .find_map(|clip| {
                let Shape::Text(text) = &clip.shape else {
                    return None;
                };
                let at = text.pos + text.galley.size() * 0.5;
                (at.x > row.x + 20. && (at.y - row.y).abs() < 4. && clip.clip_rect.contains(at))
                    .then_some(at)
            })
            .expect("visible value in the inspector row");
        self.click(input);
        self.key(Key::A, Modifiers::COMMAND);
        self.pass(vec![Event::Text(value.into())]);
        self.idle();
    }
    fn add_stock_box(&mut self, y: &str) {
        self.click_text("Блок");
        self.set_stock_number("Ширина X, мм", "60");
        self.set_stock_number("Высота Z, мм", "30");
        self.set_stock_number("Положение X, мм", "30");
        self.set_stock_number("Положение Y, мм", y);
        self.set_stock_number("Положение Z, мм", "15");
        self.click_text("Применить");
    }
    fn box_with_bore(&mut self) {
        self.add_stock_box("15");
        assert!((self.app.volume().unwrap() - 54000.).abs() < 1e-6);
        self.side_circle("YZ", 15., "6", None);
        self.click_text("Вырез по габариту");
        assert!(is_preview(self));
        self.click_text("Применить");
        assert!((self.app.volume().unwrap() - (54000. - PI * 9. * 60.)).abs() < 1e-6);
    }
}

#[test]
fn workbench_side_cut_rejects_floor_on_box_width_edit() {
    let mut test = WorkbenchTest::new(1280, 720, None);
    test.box_with_bore();
    let original = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    test.click_text("01 Параллелепипед");
    test.set_stock_number("Ширина X, мм", "72");
    test.click_text("Применить");
    assert!(
        matches!(test.app.status(),Status::Error(msg) if msg.contains("Длины выреза")),
        "unexpected result: {:?}",
        test.app.status()
    );
    assert_eq!(test.app.part().unwrap(), &original);
    assert_eq!(test.app.undo_count(), undo);
    test.set_stock_number("Ширина X, мм", "55");
    test.click_text("Применить");
    assert!((test.app.volume().unwrap() - 55. * (900. - PI * 9.)).abs() < 1e-6);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.part().unwrap(), &original);
}

#[test]
fn workbench_side_cut_rejects_floor_on_box_insertion_before_hidden_bore() {
    let mut test = WorkbenchTest::new(1280, 720, None);
    test.box_with_bore();
    test.rollback_after_first("01 Параллелепипед");
    let original = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    test.click_text("Блок");
    test.set_stock_number("Положение X, мм", "80");
    test.set_stock_number("Положение Y, мм", "15");
    test.set_stock_number("Положение Z, мм", "15");
    test.set_stock_number("Высота Z, мм", "30");
    test.click_text("Предпросмотр");
    assert!(!is_preview(&test));
    test.click_text("Применить");
    assert_eq!(test.app.part().unwrap(), &original);
    assert_eq!(test.app.undo_count(), undo);
    // Material below the cutter may extend without an arbitrary bbox veto.
    test.set_stock_number("Высота Z, мм", "6");
    test.set_stock_number("Положение Z, мм", "3");
    test.click_text("Предпросмотр");
    assert!(is_preview(&test));
    test.click_text("Применить");
    assert_eq!(test.app.part().unwrap().rollback, Some(2));
    test.click_text("Построить всё");
    assert!((test.app.volume().unwrap() - (54000. + 40. * 30. * 6. - PI * 9. * 60.)).abs() < 1e-6);
}

#[test]
fn workbench_side_cut_rejects_floor_on_lateral_move_not_depth_change() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1280, 720, None);
    test.angle_pair(&dir.0, None);
    test.click_text("01 Выдавить");
    test.click_text("Редактировать эскиз");
    test.edit_by_label("60 мм");
    test.submit_mm("72");
    test.key(Key::Enter, Modifiers::NONE);
    test.click_text("Применить размеры");
    test.click_text("03 Вырез YZ");
    test.click_text("Редактировать эскиз");
    test.edit_by_label("Ø 5 мм");
    test.submit_mm("4,5");
    test.key(Key::Enter, Modifiers::NONE);
    test.click_text("Применить размеры");
    let original = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    test.click_text("03 Вырез YZ");
    // A lateral move onto the long leg does not explicitly request a floor.
    test.set_stock_number("Положение Y, мм", "-27.5");
    test.click_text("Применить");
    assert!(
        matches!(test.app.status(), Status::Error(msg) if msg.contains("Длины выреза")),
        "unexpected result: {:?}",
        test.app.status()
    );
    assert_eq!(test.app.part().unwrap(), &original);
    assert_eq!(test.app.undo_count(), undo);
    // Give the relocated cutter enough travel. Move it 7 mm up so that
    // the two perpendicular tunnels stay disjoint for this volume check.
    test.set_stock_number("Положение Z, мм", "7");
    test.set_numeric_text("qc-feature-extrude-height", "74");
    test.click_text("Применить");
    let expected = (72. + 42. - 5.) * 5. * 30. - PI * (9. * 5. + 2.25 * 2.25 * 72.);
    assert!((test.app.volume().unwrap() - expected).abs() < 1e-6);
}

#[test]
fn workbench_side_cut_rejects_lost_bore_after_formula_rebuild() {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1280, 720, None);
    test.angle_pair(&dir.0, None);
    test.click_text("Параметры проекта");
    test.click_text("имя");
    test.pass(vec![Event::Text("H".into())]);
    test.click_text("число или выражение");
    test.pass(vec![Event::Text("30".into())]);
    test.click_text("Добавить");
    test.click_text("Закрыть");
    test.click_text("01 Выдавить");
    test.set_numeric_text("qc-feature-extrude-height", "H");
    test.click_text("Применить");
    assert!(
        test.app
            .part()
            .unwrap()
            .feature_expression_source(1)
            .is_some()
    );
    let original = test.app.part().unwrap().clone();
    let undo = test.app.undo_count();
    test.click_text("Параметры проекта");
    let set_h = |test: &mut WorkbenchTest, value: &str| {
        let column = test.text_point("Выражение / число").unwrap().x;
        let row = test.text_point("H").unwrap().y;
        test.click(egui::pos2(column, row));
        test.key(Key::A, Modifiers::COMMAND);
        test.pass(vec![Event::Text(value.into())]);
        test.key(Key::Enter, Modifiers::NONE);
    };
    set_h(&mut test, "8");
    assert!(
        test.app
            .params_editor
            .error
            .as_deref()
            .is_some_and(|error| error.contains("не снимает материал"))
    );
    assert_eq!(test.app.part().unwrap(), &original);
    assert_eq!(test.app.undo_count(), undo);
    set_h(&mut test, "35");
    assert!(test.app.params_editor.error.is_none());
    test.click_text("Закрыть");
    assert!((test.app.volume().unwrap() - (angle_volume(60., 6., 5.) + 5. * 485.)).abs() < 1e-6);
    assert_eq!(test.app.undo_count(), undo + 1);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.part().unwrap(), &original);
}

#[test]
fn workbench_side_cut_suppressed_source_still_drives_pattern_stock() {
    for patterned in [false, true] {
        let mut test = WorkbenchTest::new(1280, 720, None);
        test.add_stock_box(if patterned { "-15" } else { "15" });
        test.add_stock_box(if patterned { "-45" } else { "-15" });
        if patterned {
            // The copy occupies y=0…30. Only the source at y=−45 is suppressed.
            test.click_text("02 Параллелепипед");
            test.click_text("Линейный");
            test.set_stock_number("Шаг X, мм", "0");
            test.set_stock_number("Шаг Y, мм", "60");
            test.click_text("Применить");
            assert!((test.app.volume().unwrap() - 3. * 54000.).abs() < 1e-6);
        }
        test.open_stock_menu("02 Параллелепипед");
        test.click_text("Подавить");
        assert!(!test.app.part().unwrap().features[1].enabled);
        test.side_circle("YZ", 15., "6", None);
        test.click_text("Вырез по габариту");
        test.click_text("Применить");
        let original = test.app.part().unwrap().clone();
        let undo = test.app.undo_count();
        let volume = test.app.volume().unwrap();
        let stock = if patterned { 108000. } else { 54000. };
        assert!((volume - (stock - PI * 9. * 60.)).abs() < 1e-6);
        test.click_text("02 Параллелепипед ○");
        test.set_stock_number("Ширина X, мм", "72");
        test.click_text("Применить");
        if patterned {
            assert!(
                matches!(test.app.status(),Status::Error(msg) if msg.contains("Длины выреза")),
                "unexpected result: {:?}",
                test.app.status()
            );
            assert_eq!(test.app.part().unwrap(), &original);
            assert_eq!(test.app.undo_count(), undo);
            test.set_stock_number("Ширина X, мм", "55");
            test.click_text("Применить");
            assert!((test.app.volume().unwrap() - (54000. + 55. * (900. - PI * 9.))).abs() < 1e-6);
        } else {
            // An unused suppressed feature is still editable, with no effect on stock.
            assert!((test.app.volume().unwrap() - volume).abs() < 1e-6);
        }
        assert_eq!(test.app.undo_count(), undo + 1);
        test.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(test.app.part().unwrap(), &original);
    }
}

#[test]
fn workbench_through_all_rebuild_save_edit_and_export() {
    adaptive_flow(None);
}
#[test]
#[ignore = "explicit offscreen native WGPU proof; set QUBITE_CAD_TEST_SCREENSHOTS"]
fn workbench_through_all_wgpu_proof() {
    let dir =
        PathBuf::from(std::env::var("QUBITE_CAD_TEST_SCREENSHOTS").unwrap()).join("through-all");
    fs::create_dir_all(&dir).unwrap();
    adaptive_flow(Some(&dir));
}
fn adaptive_flow(shots: Option<&Path>) {
    let dir = GuardFixture::new();
    let mut test = WorkbenchTest::new(1280, 720, shots.map(|_| Proof::new()));
    test.app.set_recent_path(dir.path("recent.json"));
    test.add_stock_box("15");
    test.side_circle("YZ", 15., "6", None);
    test.click_text("Вырез по габариту"); // the automatic finite start must not leak into the adaptive plane
    test.click_text("Сквозь всё");
    assert!(is_preview(&test));
    test.angle_frame(shots, "01-adaptive-preview");
    test.click_text("В обе стороны");
    test.click_text("Против нормали");
    test.click_text("Предпросмотр");
    assert!(!is_preview(&test));
    assert_eq!(test.app.part().unwrap().features.len(), 1);
    test.click_text("Против нормали");
    test.click_text("В обе стороны");
    test.click_text("Предпросмотр");
    assert!(is_preview(&test));
    test.click_text("Применить");
    let original = test.app.part().unwrap().clone();
    assert!(matches!(
        original.features[1].kind,
        FeatureKind::ThroughAllCut(_)
    ));
    assert!((test.app.volume().unwrap() - 60. * (900. - 9. * PI)).abs() < 1e-6);
    test.click_text("01 Параллелепипед");
    test.set_stock_number("Ширина X, мм", "72");
    test.click_text("Применить");
    assert!((test.app.volume().unwrap() - 72. * (900. - 9. * PI)).abs() < 1e-6);
    test.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(test.app.part().unwrap(), &original);
    test.key(Key::Y, Modifiers::COMMAND);
    test.key(Key::S, Modifiers::COMMAND);
    let path = dir.path("mount.json");
    test.type_path(&test.app.save_as_path.clone(), &path);
    test.click_text("Сохранить");
    test.app = QcApp::new(None);
    test.app.set_recent_path(dir.path("reopened.json"));
    test.idle();
    test.key(Key::O, Modifiers::COMMAND);
    test.type_path(&test.app.path_input.clone(), &path);
    test.click_text("Открыть");
    test.click_text("02 Сквозь всё");
    test.click_text("Редактировать эскиз");
    test.edit_by_label("Ø 6 мм");
    test.submit_mm("8");
    test.key(Key::Enter, Modifiers::NONE);
    assert!(is_preview(&test));
    test.click_text("Применить размеры");
    test.key(Key::F, Modifiers::NONE);
    test.angle_frame(shots, "02-adaptive-edited");
    let expected = 72. * (900. - 16. * PI);
    assert!((test.app.volume().unwrap() - expected).abs() < 1e-6);
    test.key(Key::S, Modifiers::COMMAND);
    let disk = Part::from_file(&path).unwrap();
    let sketch = disk.features[1].kind.exact_profile().unwrap().0;
    assert_eq!(sketch.constraint_state(&[]).unwrap().degrees_of_freedom, 0);
    assert!((disk.evaluate().unwrap().volume() - expected).abs() < 1e-6);
    test.key(Key::S, Modifiers::NONE);
    test.pass(vec![Event::Text("export.step".into())]);
    test.key(Key::Enter, Modifiers::NONE);
    test.click_text("Экспортировать");
    let solids =
        crate::io::read_step(&mut fs::File::open(dir.path("mount.step")).unwrap()).unwrap();
    assert_eq!(solids.len(), 1);
    assert!((solids[0].volume() - expected).abs() < 1e-5);
    let cylinder = solids[0]
        .iter_face()
        .find(|f| {
            matches!(
                f.surface().unwrap().kind,
                cadrum::SurfaceKind::Cylinder { .. }
            )
        })
        .unwrap();
    assert!((cylinder.area() - 2. * PI * 4. * 72.).abs() < 1e-4);
    test.click_text("3D-печать");
    test.click_text("3MF");
    test.type_path(&test.app.threemf_path.clone(), &dir.path("mount.3mf"));
    test.click_text("Экспортировать");
    let (vs, fs) = read_print_mesh(&std::fs::read(dir.path("mount.3mf")).unwrap());
    let report = crate::check::check_mesh(&vs, &fs, Some(expected));
    assert!(
        report.ok && report.volume_error_percent.unwrap() < 0.1,
        "{report:?}"
    );
    assert_eq!(
        report.vertices + report.triangles,
        report.edges,
        "through bore mesh must be genus one"
    );
    for x in [-6., 66.] {
        let mut octants = [false; 8];
        for v in &vs {
            let (y, z) = (v[1] - 15., v[2] - 15.);
            if (v[0] - x).abs() < 1e-5 && (y.hypot(z) - 4.).abs() < 1e-5 {
                octants[(z.atan2(y).rem_euclid(2. * PI) * 4. / PI) as usize % 8] = true;
            }
        }
        assert!(
            octants.into_iter().all(|hit| hit),
            "missing printable rim at x={x}"
        );
    }
    if let Some(out) = std::env::var_os("QUBITE_THROUGH_ALL_PROOF") {
        let out = PathBuf::from(out);
        fs::create_dir_all(&out).unwrap();
        for file in ["mount.json", "mount.step", "mount.3mf"] {
            fs::copy(dir.path(file), out.join(file)).unwrap();
        }
    }
}

#[test]
fn workbench_through_all_inspector_preserves_profile_formula() {
    let dir = GuardFixture::new();
    let path = dir.path("formula.json");
    fs::write(&path,r#"{"schema_version":2,"name":"Stock","units":"mm","parameters":{"r":2},"features":[
        {"type":"box","id":1,"size":[40,30,10]},
        {"type":"through_all_cut","id":2,"direction":"both","profile":{"type":"circle","radius":"r"}}]}"#).unwrap();
    let mut t = WorkbenchTest::new(1280, 720, None);
    t.app.set_recent_path(dir.path("recent.json"));
    t.key(Key::O, Modifiers::COMMAND);
    t.type_path(&t.app.path_input.clone(), &path);
    t.click_text("Открыть");
    t.click_text("02 Сквозь всё #2");
    t.click_text("В обе стороны");
    t.click_text("По нормали");
    t.click_text("Применить");
    t.key(Key::S, Modifiers::COMMAND);
    let mut p = Part::from_file(&path).unwrap();
    assert_eq!(
        p.to_value().unwrap()["features"][1]["profile"]["radius"],
        "r"
    );
    let mut parameters = p.parameters.clone();
    parameters.insert("r".into(), ParamValue::Number(4.));
    p.set_parameters(parameters).unwrap();
    assert!((p.evaluate().unwrap().volume() - (12000. - 5. * 16. * PI)).abs() < 1e-6);
}

#[path = "face_boss_test.rs"]
mod face_boss;

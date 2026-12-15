//! Интеграционные тесты offscreen-рендера (feature `viewport`).
//!
//! Сетка из `cadrum::Solid` проверяется всегда; тесты, которым нужен wgpu,
//! пропускаются на машине без адаптера (CI без Vulkan/GL): печатают
//! `skip: no adapter` и возвращаются с `Ok`, а не падают.
#![cfg(feature = "viewport")]

use std::path::PathBuf;

use cadrum::Solid;

use qubite_cad::error::CadError;
use qubite_cad::kernel::make_box;
use qubite_cad::viewport::{Camera, MeshData, OffscreenRenderer};

/// Куб `size`×`size`×`size` с центром в начале координат.
fn cube(size: f64) -> Solid {
    make_box([size; 3], [0.0; 3]).expect("куб должен строиться")
}

/// Габаритный ящик тела в `f32` — то, что ждёт [`Camera::fit`].
fn bounds(solid: &Solid) -> ([f32; 3], [f32; 3]) {
    let [min, max] = solid.bounding_box();
    (
        [min.x as f32, min.y as f32, min.z as f32],
        [max.x as f32, max.y as f32, max.z as f32],
    )
}

/// Камера, вписывающая тело в кадр.
fn fitted_camera(solid: &Solid) -> Camera {
    let mut camera = Camera::new();
    camera.fit(bounds(solid));
    camera
}

/// Рендерер или `None`, если wgpu не нашёл ни одного адаптера.
fn renderer(width: u32, height: u32) -> Option<OffscreenRenderer> {
    match OffscreenRenderer::new(width, height) {
        Ok(renderer) => {
            println!(
                "adapter: {}, MSAA {}×",
                renderer.adapter_info(),
                renderer.sample_count()
            );
            Some(renderer)
        }
        Err(err) if err.to_string().contains("no adapter") => {
            println!("skip: no adapter ({err})");
            None
        }
        Err(err) => panic!("OffscreenRenderer::new({width}, {height}): {err}"),
    }
}

/// Пиксель RGBA из кадра `width`×`height`.
fn pixel(frame: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * width + x) * 4) as usize;
    [
        frame[offset],
        frame[offset + 1],
        frame[offset + 2],
        frame[offset + 3],
    ]
}

/// Расстояние от `eye` до `target`.
fn distance(camera: &Camera) -> f32 {
    let [dx, dy, dz] = [
        camera.eye[0] - camera.target[0],
        camera.eye[1] - camera.target[1],
        camera.eye[2] - camera.target[2],
    ];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[test]
fn mesh_from_cube_has_triangles() {
    let solid = cube(10.0);
    let mesh = MeshData::from_solid(&solid, 0.1).expect("тесселяция куба");

    assert!(
        mesh.vertex_count() >= 8,
        "у куба минимум 8 вершин, получено {}",
        mesh.vertex_count()
    );
    assert!(
        mesh.triangle_count() >= 12,
        "у куба минимум 12 треугольников, получено {}",
        mesh.triangle_count()
    );
    assert_eq!(mesh.indices.len() % 3, 0, "индексы должны идти тройками");
    assert_eq!(
        mesh.normals.len(),
        mesh.positions.len(),
        "нормаль на каждую вершину"
    );
    assert!(!mesh.is_empty());
    assert!(
        mesh.positions
            .iter()
            .all(|p| p.iter().all(|c| c.is_finite())),
        "в позициях есть NaN/∞"
    );
    assert!(
        mesh.normals.iter().all(|n| n.iter().all(|c| c.is_finite())),
        "в нормалях есть NaN/∞"
    );
    assert!(
        mesh.indices
            .iter()
            .all(|&i| (i as usize) < mesh.positions.len()),
        "индекс выходит за пределы массива вершин"
    );

    // Куб 10×10×10: габарит сетки ≈ 10 по каждой оси.
    let mins = [0, 1, 2].map(|axis| {
        mesh.positions
            .iter()
            .map(|p| p[axis])
            .fold(f32::INFINITY, f32::min)
    });
    let maxs = [0, 1, 2].map(|axis| {
        mesh.positions
            .iter()
            .map(|p| p[axis])
            .fold(f32::NEG_INFINITY, f32::max)
    });
    for (axis, (min, max)) in mins.iter().zip(maxs.iter()).enumerate() {
        assert!(
            (max - min - 10.0).abs() < 0.1,
            "ось {axis}: габарит {min}..{max}, ожидалось 10"
        );
    }
}

#[test]
fn mesh_rejects_invalid_tolerance() {
    let solid = cube(1.0);
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        match MeshData::from_solid(&solid, bad) {
            Err(CadError::InvalidParameter(_)) => {}
            other => panic!("tolerance {bad}: ожидалась InvalidParameter, получено {other:?}"),
        }
    }
}

#[test]
fn render_cube_is_not_monochrome() {
    let (width, height) = (320, 240);
    let Some(mut renderer) = renderer(width, height) else {
        return;
    };

    let solid = cube(10.0);
    let mesh = MeshData::from_solid(&solid, 0.1).expect("тесселяция куба");
    let camera = fitted_camera(&solid);
    let frame = renderer.render(&mesh, &camera).expect("кадр куба");

    assert_eq!(
        frame.len(),
        (width * height * 4) as usize,
        "RGBA8: по 4 байта на пиксель"
    );

    let min = *frame.iter().min().expect("кадр непустой");
    let max = *frame.iter().max().expect("кадр непустой");
    assert_ne!(min, max, "кадр однотонный: все байты равны {min}");

    // Куб вписан в кадр: центр не должен совпасть с фоном в углу.
    let centre = pixel(&frame, width, width / 2, height / 2);
    let corner = pixel(&frame, width, 1, 1);
    assert_ne!(
        centre, corner,
        "в центре кадра тот же фон, что и в углу: куб не нарисован"
    );
}

#[test]
fn different_cameras_produce_different_frames() {
    let (width, height) = (240, 180);
    let Some(mut renderer) = renderer(width, height) else {
        return;
    };

    let solid = cube(10.0);
    let mesh = MeshData::from_solid(&solid, 0.1).expect("тесселяция куба");
    let camera = fitted_camera(&solid);

    let front = renderer.render(&mesh, &camera).expect("кадр 1");

    let mut orbited = camera;
    orbited.orbit(0.9, 0.35);
    let side = renderer.render(&mesh, &orbited).expect("кадр 2");

    assert_eq!(front.len(), side.len());
    assert_ne!(front, side, "поворот камеры не изменил картинку");
}

#[test]
fn camera_orbit_and_zoom_move_eye() {
    let mut camera = Camera::new();
    let start = camera.eye;
    let target = camera.target;
    let radius = distance(&camera);

    camera.orbit(0.4, 0.2);
    assert_ne!(camera.eye, start, "orbit не сдвинул eye");
    assert_eq!(camera.target, target, "orbit не должен двигать target");
    assert!(
        (distance(&camera) - radius).abs() < 1e-4,
        "orbit изменил дистанцию: {} вместо {radius}",
        distance(&camera)
    );

    let before_zoom = camera.eye;
    camera.zoom(2.0);
    assert_ne!(camera.eye, before_zoom, "zoom не сдвинул eye");
    assert!(
        (distance(&camera) - radius * 2.0).abs() < 1e-3,
        "zoom 2× должен удвоить дистанцию, получено {}",
        distance(&camera)
    );

    // Мусорные аргументы не должны ломать камеру.
    camera.zoom(-1.0);
    camera.zoom(f32::NAN);
    camera.orbit(f32::NAN, f32::INFINITY);
    assert!(
        camera.eye.iter().all(|c| c.is_finite()),
        "камера перестала быть конечной: {:?}",
        camera.eye
    );

    // fit по кубу ставит target в центр и держит камеру снаружи.
    let solid = cube(10.0);
    camera.fit(bounds(&solid));
    assert_eq!(
        camera.target,
        [0.0, 0.0, 0.0],
        "fit должен центрировать куб"
    );
    assert!(camera.near > 0.0 && camera.far > camera.near);
    assert!(
        distance(&camera) > 8.0,
        "камера внутри куба: дистанция {}",
        distance(&camera)
    );
}

#[test]
fn save_png_creates_file() {
    let (width, height) = (160, 120);
    let Some(mut renderer) = renderer(width, height) else {
        return;
    };

    let solid = cube(10.0);
    let mesh = MeshData::from_solid(&solid, 0.1).expect("тесселяция куба");
    let camera = fitted_camera(&solid);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("viewport/cube.png");

    renderer
        .save_png(&mesh, &camera, &path)
        .expect("save_png должен записать файл");

    let metadata = std::fs::metadata(&path).expect("файл PNG существует");
    assert!(
        metadata.len() > 100,
        "PNG подозрительно мал: {} байт",
        metadata.len()
    );

    let bytes = std::fs::read(&path).expect("чтение PNG");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "нет сигнатуры PNG");
    // Ширина/высота лежат в IHDR: 16..20 и 20..24 байт после сигнатуры.
    let png_width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let png_height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    assert_eq!((png_width, png_height), (width, height));

    std::fs::remove_file(&path).ok();
}

#[test]
fn repeated_odd_width_frames_keep_exact_pixels_and_owned_results() {
    // Width 321 forces row padding in GPU readback.
    let Some(mut renderer) = renderer(321, 177) else {
        return;
    };
    let solid = cube(10.0);
    let mesh = MeshData::from_solid(&solid, 0.1).expect("mesh");
    let mut camera = fitted_camera(&solid);
    let first = renderer.render(&mesh, &camera).expect("first frame");
    let original = first.clone();
    assert_eq!(first.len(), 321 * 177 * 4);
    let again = renderer.render(&mesh, &camera).expect("same frame");
    assert_eq!(first, again, "readback reuse must not alter pixels");
    camera.orbit(0.7, 0.4);
    let moved = renderer.render(&mesh, &camera).expect("camera moved");
    assert_ne!(again, moved, "readback must not return a stale frame");
    assert_eq!(first, original, "returned frames must remain owned");
}

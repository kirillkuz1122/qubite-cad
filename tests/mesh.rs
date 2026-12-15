//! Тесты качества сетки: замкнутость, манифолд и сходимость объёма после
//! тесселяции примеров, плюс синтетические проверки [`normalize_mesh`].

use qubite_cad::check::check_mesh;
use qubite_cad::io::{TriMesh, normalize_mesh, tessellate_mesh};
use qubite_cad::part::Part;

const TOLERANCE: f64 = 0.02;

fn evaluate(json: &str) -> cadrum::Solid {
    let part = Part::from_json(json).expect("part JSON должен разбираться");
    part.evaluate().expect("деталь должна строиться")
}

/// Единичный куб [0,1]^3: 8 вершин, 12 треугольников наружу.
fn unit_cube() -> (Vec<[f64; 3]>, Vec<u32>) {
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 1.0],
        [1.0, 1.0, 1.0],
        [0.0, 1.0, 1.0],
    ];
    let indices: Vec<u32> = [
        [1, 0, 3],
        [1, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ]
    .into_iter()
    .flatten()
    .collect();
    (positions, indices)
}

#[test]
fn examples_are_closed_manifold_with_accurate_volume() {
    let examples: [(&str, &str); 16] = [
        ("bracket", include_str!("../examples/parts/bracket.json")),
        ("coil", include_str!("../examples/parts/coil.json")),
        ("cube", include_str!("../examples/parts/cube.json")),
        ("flange", include_str!("../examples/parts/flange.json")),
        (
            "flange_rounded",
            include_str!("../examples/parts/flange_rounded.json"),
        ),
        ("l_beam", include_str!("../examples/parts/l_beam.json")),
        ("loft", include_str!("../examples/parts/loft.json")),
        (
            "plate_hole",
            include_str!("../examples/parts/plate_hole.json"),
        ),
        (
            "rib_bracket",
            include_str!("../examples/parts/rib_bracket.json"),
        ),
        (
            "rounded_block",
            include_str!("../examples/parts/rounded_block.json"),
        ),
        (
            "rounded_plate",
            include_str!("../examples/parts/rounded_plate.json"),
        ),
        (
            "scale_double",
            include_str!("../examples/parts/scale_double.json"),
        ),
        (
            "split_half",
            include_str!("../examples/parts/split_half.json"),
        ),
        ("sweep_u", include_str!("../examples/parts/sweep_u.json")),
        (
            "text_plate",
            include_str!("../examples/parts/text_plate.json"),
        ),
        (
            "thread_m10",
            include_str!("../examples/parts/thread_m10.json"),
        ),
    ];

    for (name, json) in examples {
        let solid = evaluate(json);
        let mesh = tessellate_mesh(&solid, TOLERANCE).unwrap_or_else(|err| {
            panic!("{name}: тесселяция не удалась: {err:?}");
        });
        assert!(
            mesh.triangle_count() > 0,
            "{name}: сетка пустая после нормализации"
        );
        let report = check_mesh(&mesh.positions, &mesh.indices, Some(solid.volume()));
        assert!(
            report.ok,
            "{name}: сетка не прошла проверку: {report:?} (проблемы: {:?})",
            report.problems()
        );
        assert_eq!(report.open_edges, 0, "{name}: открытые рёбра");
        assert_eq!(report.non_manifold_edges, 0, "{name}: неманифолдные рёбра");
        assert_eq!(report.degenerate_triangles, 0, "{name}: вырожденные");
        assert_eq!(report.winding, "outward", "{name}: обход не наружу");
        let error = report.volume_error_percent.unwrap_or(f64::INFINITY);
        assert!(
            error < 0.5,
            "{name}: объём сетки расходится с B-rep на {error:.3}% (> 0.5%)"
        );
    }
}

#[test]
fn coil_mesh_is_detailed_but_bounded() {
    let solid = evaluate(include_str!("../examples/parts/coil.json"));
    let mesh = tessellate_mesh(&solid, TOLERANCE).expect("тесселяция coil");
    let triangles = mesh.triangle_count();
    assert!(
        (10_000..=100_000).contains(&triangles),
        "coil: неожиданное число треугольников {triangles}"
    );
}

#[test]
fn normalize_mesh_welds_dedupes_and_drops_degenerate() {
    let (positions, indices) = unit_cube();
    // Разворачиваем вершины: у каждого треугольника свои копии координат.
    let unwelded_positions: Vec<[f64; 3]> = indices
        .iter()
        .map(|&index| positions[index as usize])
        .collect();
    let mut unwelded_indices: Vec<u32> = (0..unwelded_positions.len() as u32).collect();
    // Дубликат первого треугольника (тот же обход) и с противоположным.
    unwelded_indices.extend_from_slice(&[0, 1, 2]);
    unwelded_indices.extend_from_slice(&[2, 1, 0]);
    // Вырожденный треугольник: две вершины совпадают по координатам.
    unwelded_indices.extend_from_slice(&[0, 1, 3]);

    let mesh = normalize_mesh(&unwelded_positions, &unwelded_indices);
    assert_eq!(mesh.triangle_count(), 12, "должно остаться 12 граней куба");
    assert_eq!(
        mesh.positions.len(),
        8,
        "вершины должны свариться в 8 углов"
    );
    let report = check_mesh(&mesh.positions, &mesh.indices, Some(1.0));
    assert!(
        report.ok,
        "нормализованный куб должен быть манифолдом: {report:?}"
    );
    assert_eq!(report.degenerate_triangles, 0);
    assert!((report.mesh_volume_mm3 - 1.0).abs() < 1e-9);
}

#[test]
fn normalize_mesh_fixes_inconsistent_winding() {
    let (positions, mut indices) = unit_cube();
    // Ломаем ориентацию одного треугольника.
    indices.swap(0, 1);
    let mesh = normalize_mesh(&positions, &indices);
    let report = check_mesh(&mesh.positions, &mesh.indices, Some(1.0));
    assert!(
        report.ok,
        "обход должен согласоваться, а сетка — остаться замкнутой: {report:?}"
    );
    assert!(report.mesh_volume_mm3 > 0.99);
}

#[test]
fn normalize_mesh_flips_inverted_closed_mesh() {
    let (positions, indices) = unit_cube();
    let mut inverted = Vec::with_capacity(indices.len());
    for tri in indices.as_chunks::<3>().0 {
        inverted.extend_from_slice(&[tri[0], tri[2], tri[1]]);
    }
    let mesh = normalize_mesh(&positions, &inverted);
    let report = check_mesh(&mesh.positions, &mesh.indices, Some(1.0));
    assert!(
        report.ok,
        "вывернутая сетка должна развернуться: {report:?}"
    );
    assert_eq!(report.winding, "outward");
    assert!((report.mesh_volume_mm3 - 1.0).abs() < 1e-9);
}

#[test]
fn normalize_mesh_does_not_hide_holes() {
    let (positions, mut indices) = unit_cube();
    indices.truncate(indices.len() - 3);
    let mesh = normalize_mesh(&positions, &indices);
    let report = check_mesh(&mesh.positions, &mesh.indices, Some(1.0));
    assert!(!report.ok, "сетка с дырой не должна считаться манифолдом");
    assert_eq!(report.open_edges, 3, "дыра должна дать 3 открытых ребра");
    assert!(!report.problems().is_empty());

    let empty = normalize_mesh(&[], &[]);
    assert_eq!(empty, TriMesh::default());
}

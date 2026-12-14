//! Проверка сетки перед печатью: манифолд, габариты, треугольники, объём.
//!
//! Ядро — [`check_mesh`]: принимает треугольную сетку (не зависит от B-rep),
//! сваривает вершины по квантованным координатам и проверяет, что каждое
//! неориентированное ребро принадлежит ровно двум треугольникам (без дыр и
//! non-manifold), обходы противоположны, нет вырожденных треугольников и
//! знаковый объём сетки сходится с объёмом тела.

use std::collections::HashMap;

/// Отчёт по сетке: манифолд, объём, замости осторожно.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct MeshCheck {
    /// Прошла ли сетка все проверки манифолда.
    pub ok: bool,
    /// Число треугольников.
    pub triangles: usize,
    /// Число вершин до сварки (как в сетке).
    pub vertices: usize,
    /// Вершин после сварки по координатам (квантование 1e-5 мм).
    pub welded_vertices: usize,
    /// Неориентированных рёбер (3 × треугольники после сварки).
    pub edges: usize,
    /// Рёбер, принадлежащих ровно одному треугольнику (дыры/края).
    pub open_edges: usize,
    /// Рёбер, принадлежащих более чем двум треугольникам или с согласованным
    /// направлением двух обходов (перекрученная ориентация).
    pub non_manifold_edges: usize,
    /// Вырожденных треугольников (площадь < 1e-12 мм²).
    pub degenerate_triangles: usize,
    /// `"outward"`, `"inward"` или `"degenerate"` — по знаку объёма.
    pub winding: String,
    /// Знаковый объём сетки, мм³ (положителен при `"outward"`).
    pub mesh_volume_mm3: f64,
    /// Объём точного B-rep, если передан.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brep_volume_mm3: Option<f64>,
    /// Расхождение объёма сетки и B-rep, % (нет — если B-rep не передан).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_error_percent: Option<f64>,
}

impl MeshCheck {
    /// Причина провала для человекочитаемого вывода (пустая — если `ok`).
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.triangles == 0 {
            problems.push("сетка пустая: нет треугольников".to_string());
        }
        if self.open_edges > 0 {
            problems.push(format!(
                "сетка не замкнута: {} открытых рёбер (дыры или края)",
                self.open_edges
            ));
        }
        if self.non_manifold_edges > 0 {
            problems.push(format!(
                "сетка не манифолд: {} рёбер c больше чем двумя треугольниками",
                self.non_manifold_edges
            ));
        }
        if self.degenerate_triangles > 0 {
            problems.push(format!(
                "сетка содержит {} вырожденных треугольников",
                self.degenerate_triangles
            ));
        }
        if self.winding != "outward" {
            problems.push(format!(
                "ориентация сетки не наружу: {} (объём {:.3} мм³)",
                self.winding, self.mesh_volume_mm3
            ));
        }
        if let Some(error) = self.volume_error_percent
            && error >= 1.0
        {
            problems.push(format!(
                "объём сетки расходится с B-rep на {error:.2} % (> 1 %)"
            ));
        }
        problems
    }
}

/// Проверяет треугольную сетку на манифолд и считает объём.
///
/// Вершины свариваются по координатам с квантованием `1e-5` мм; затем каждое
/// неориентированное ребро `(min, max)` должно встретиться ровно в двух
/// треугольниках, причём направления двух обходов должны быть противоположны.
#[allow(clippy::too_many_arguments)]
pub fn check_mesh(positions: &[[f64; 3]], indices: &[u32], brep_volume: Option<f64>) -> MeshCheck {
    let triangles = indices.len() / 3;
    let vertices = positions.len();
    let mut report = MeshCheck {
        triangles,
        vertices,
        brep_volume_mm3: brep_volume,
        ..MeshCheck::default()
    };

    if triangles == 0 {
        report.winding = "degenerate".to_string();
        return report;
    }

    // Сварка по квантованным координатам: уникальная вершина → её индекс.
    let scale = 1e5; // 1e-5 мм
    let mut weld: HashMap<(i64, i64, i64), u32> = HashMap::new();
    let mut remap = vec![0u32; vertices];
    for (i, p) in positions.iter().enumerate() {
        let key = (
            (p[0] * scale).round() as i64,
            (p[1] * scale).round() as i64,
            (p[2] * scale).round() as i64,
        );
        let id = if let Some(&id) = weld.get(&key) {
            id
        } else {
            let id = weld.len() as u32;
            weld.insert(key, id);
            id
        };
        remap[i] = id;
    }
    report.welded_vertices = weld.len();

    // Рёбра: (min,max) → (число обходов, сумма направлений ±1).
    let mut edges: HashMap<(u32, u32), (u32, i32)> = HashMap::new();
    let mut signed_volume = 0.0;
    let mut invalid_index = false;

    for triangle in indices.as_chunks::<3>().0 {
        if triangle.iter().any(|&index| index as usize >= vertices) {
            invalid_index = true;
            report.degenerate_triangles += 1;
            continue;
        }
        let i0 = remap[triangle[0] as usize];
        let i1 = remap[triangle[1] as usize];
        let i2 = remap[triangle[2] as usize];
        let p0 = positions[triangle[0] as usize];
        let p1 = positions[triangle[1] as usize];
        let p2 = positions[triangle[2] as usize];

        // Площадь (удвоенный кросс) для вырожденных и объём.
        let a = cross(p1, p2, p0);
        let area2 = a[0] * a[0] + a[1] * a[1] + a[2] * a[2];
        if area2 < 2e-24 {
            report.degenerate_triangles += 1;
        }
        signed_volume += triple(p0, p1, p2) / 6.0;

        for (a, b) in [(i0, i1), (i1, i2), (i2, i0)] {
            let key = if a < b { (a, b) } else { (b, a) };
            let dir = if a < b { 1 } else { -1 };
            let entry = edges.entry(key).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += dir;
        }
    }

    report.mesh_volume_mm3 = signed_volume;
    report.winding = if signed_volume > 1e-12 {
        "outward".to_string()
    } else if signed_volume < -1e-12 {
        "inward".to_string()
    } else {
        "degenerate".to_string()
    };

    report.edges = edges.len();
    for &(count, dir_sum) in edges.values() {
        if count == 1 {
            report.open_edges += 1;
        } else if count > 2 || (count == 2 && dir_sum != 0) {
            report.non_manifold_edges += 1;
        }
    }

    if let Some(brep) = brep_volume
        && brep.abs() > 1e-12
    {
        report.volume_error_percent = Some((signed_volume - brep).abs() / brep.abs() * 100.0);
    }

    report.ok = !invalid_index
        && report.triangles > 0
        && report.open_edges == 0
        && report.non_manifold_edges == 0
        && report.degenerate_triangles == 0
        && report.winding == "outward"
        && report.volume_error_percent.is_none_or(|e| e < 1.0);
    report
}

/// Кросс-произведение `(v1 - v0) × (v2 - v0)`.
fn cross(v1: [f64; 3], v2: [f64; 3], v0: [f64; 3]) -> [f64; 3] {
    let a = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
    let b = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Смешанное произведение `v0 · (v1 × v2)`.
fn triple(v0: [f64; 3], v1: [f64; 3], v2: [f64; 3]) -> f64 {
    v0[0] * (v1[1] * v2[2] - v1[2] * v2[1]) - v0[1] * (v1[0] * v2[2] - v1[2] * v2[0])
        + v0[2] * (v1[0] * v2[1] - v1[1] * v2[0])
}

/// Габариты сетки: `(min, max)` по X/Y/Z. Для пустого списка — нули.
pub fn mesh_bounds(positions: &[[f64; 3]]) -> ([f64; 3], [f64; 3]) {
    let Some(first) = positions.first() else {
        return ([0.0; 3], [0.0; 3]);
    };
    let mut min = *first;
    let mut max = *first;
    for v in positions.iter().skip(1) {
        for axis in 0..3 {
            min[axis] = min[axis].min(v[axis]);
            max[axis] = max[axis].max(v[axis]);
        }
    }
    (min, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_cube_mesh() -> (Vec<[f64; 3]>, Vec<u32>) {
        // Восемь вершин куба [0,1]^3; двенадцать треугольников наружу.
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
            // bottom (-Z): наружу вниз
            [1, 0, 3],
            [1, 3, 2],
            // top (+Z)
            [4, 5, 6],
            [4, 6, 7],
            // front (-Y)
            [0, 1, 5],
            [0, 5, 4],
            // right (+X)
            [1, 2, 6],
            [1, 6, 5],
            // back (+Y)
            [2, 3, 7],
            [2, 7, 6],
            // left (-X)
            [3, 0, 4],
            [3, 4, 7],
        ]
        .into_iter()
        .flatten()
        .collect();
        (positions, indices)
    }

    fn drop_last_triangle(mut indices: Vec<u32>) -> Vec<u32> {
        let n = indices.len();
        indices.truncate(n - 3);
        indices
    }

    #[test]
    fn closed_cube_is_ok() {
        let (p, i) = unit_cube_mesh();
        let report = check_mesh(&p, &i, Some(1.0));
        assert!(report.ok, "закрытый куб должен быть манифолдом: {report:?}");
        assert_eq!(report.open_edges, 0);
        assert_eq!(report.non_manifold_edges, 0);
        assert_eq!(report.degenerate_triangles, 0);
        assert_eq!(report.winding, "outward");
        assert!((report.mesh_volume_mm3 - 1.0).abs() < 1e-9);
        assert!(report.volume_error_percent.unwrap() < 1e-9);
        assert_eq!(report.welded_vertices, 8);
    }

    #[test]
    fn cube_with_hole_is_fail() {
        let (p, i) = unit_cube_mesh();
        let i = drop_last_triangle(i);
        let report = check_mesh(&p, &i, Some(1.0));
        assert!(!report.ok);
        assert_eq!(
            report.open_edges, 3,
            "дыра должна оставить 3 открытых ребра"
        );
        assert!(!report.problems().is_empty());
    }

    #[test]
    fn empty_mesh_is_fail() {
        let report = check_mesh(&[], &[], None);
        assert!(!report.ok);
        assert_eq!(report.triangles, 0);
        assert_eq!(report.winding, "degenerate");
        assert_eq!(mesh_bounds(&[]), ([0.0; 3], [0.0; 3]));
    }

    #[test]
    fn out_of_range_indices_do_not_panic() {
        let (p, i) = unit_cube_mesh();
        let mut bad = i;
        bad[0] = 99;
        let report = check_mesh(&p, &bad, None);
        assert!(!report.ok);
        assert!(report.degenerate_triangles > 0);
        let report = check_mesh(&[], &[0, 1, 2], None);
        assert!(!report.ok);
    }
}

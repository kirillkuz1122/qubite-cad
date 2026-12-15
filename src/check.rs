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

// ---------------------------------------------------------------------------
// Анализ технологичности (DFM) для 3D-печати
// ---------------------------------------------------------------------------

/// Параметры анализа технологичности (DFM).
#[derive(Debug, Clone, PartialEq)]
pub struct DfmOptions {
    /// Порог нависания: угол между нормалью и направлением вниз (−Z), градусы.
    /// Нависанием считается грань с `n.z < -cos(angle)` (по умолчанию 45°).
    pub overhang_angle_deg: f64,
    /// Порог тонкой стенки, мм (по умолчанию 0.8 — два периметра сопла 0.4).
    pub min_wall_mm: f64,
    /// Число уровней среза на каждую ось при оценке тонких стенок.
    pub slices_per_axis: usize,
}

impl Default for DfmOptions {
    fn default() -> Self {
        Self {
            overhang_angle_deg: 45.0,
            min_wall_mm: 0.8,
            slices_per_axis: 8,
        }
    }
}

/// Кандидат ориентации печати (ось, направленная вверх).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OrientationCandidate {
    /// Ось печати вверх: `"+Z"`, `"-Z"`, `"+X"`, `"-X"`, `"+Y"`, `"-Y"`.
    pub axis: String,
    /// Площадь нависаний для этой ориентации, мм².
    pub overhang_area_mm2: f64,
    /// Доля нависаний от площади граней над столом, %.
    pub overhang_percent: f64,
    /// Площадь граней, лежащих на столе, мм².
    pub bed_contact_area_mm2: f64,
    /// Высота детали вдоль оси печати, мм.
    pub height_mm: f64,
}

/// Рекомендация по ориентации на столе.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OrientationDfm {
    /// Лучшая ось печати вверх (минимум нависаний, затем максимум касания стола).
    pub best_axis: String,
    /// Доля нависаний в лучшей ориентации, %.
    pub best_overhang_percent: f64,
    /// Площадь нависаний в лучшей ориентации, мм².
    pub best_overhang_area_mm2: f64,
    /// Текущая ось печати (всегда `"+Z"`).
    pub current_axis: String,
    /// Доля нависаний в текущей ориентации, %.
    pub current_overhang_percent: f64,
    /// Площадь нависаний в текущей ориентации, мм².
    pub current_overhang_area_mm2: f64,
    /// Высота детали в текущей ориентации, мм.
    pub current_height_mm: f64,
    /// Высота детали в лучшей ориентации, мм.
    pub best_height_mm: f64,
    /// Все шесть осевых ориентаций.
    pub candidates: Vec<OrientationCandidate>,
}

/// Оценка тонких стенок по срезам сетки.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ThinWallsDfm {
    /// Порог тонкой стенки, мм.
    pub min_wall_mm: f64,
    /// Минимальная оценённая толщина, мм (`null`, если замеров нет).
    pub min_thickness_mm: Option<f64>,
    /// Сколько замеров толщины оказалось меньше порога.
    pub segments_below_min: usize,
    /// Всего замеров толщины.
    pub measured_segments: usize,
    /// Число уровней среза на каждую ось.
    pub slices_per_axis: usize,
    /// Пояснение, что это грубая оценка.
    pub note: String,
}

/// Мелкие отверстия/детали (пока не реализовано — честно указано в отчёте).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SmallHolesDfm {
    /// Выполняется ли анализ малых отверстий.
    pub implemented: bool,
    /// Причина/ограничение.
    pub note: String,
}

/// Отчёт анализа технологичности (DFM).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DfmReport {
    /// Порог нависания, градусы.
    pub overhang_angle_deg: f64,
    /// Площадь граней-нависаний в текущей ориентации, мм².
    pub overhang_area_mm2: f64,
    /// Доля нависаний от площади граней над столом, %.
    pub overhang_percent: f64,
    /// Общая площадь поверхности сетки, мм².
    pub total_area_mm2: f64,
    /// Площадь граней над столом (без лежащих на столе), мм².
    pub area_above_bed_mm2: f64,
    /// Ориентация на столе.
    pub orientation: OrientationDfm,
    /// Оценка тонких стенок.
    pub thin_walls: ThinWallsDfm,
    /// Малые отверстия/детали.
    pub small_holes: SmallHolesDfm,
    /// Ограничения эвристик.
    pub limitations: Vec<String>,
}

impl Default for DfmReport {
    fn default() -> Self {
        let candidate = OrientationCandidate {
            axis: "+Z".to_string(),
            overhang_area_mm2: 0.0,
            overhang_percent: 0.0,
            bed_contact_area_mm2: 0.0,
            height_mm: 0.0,
        };
        Self {
            overhang_angle_deg: 45.0,
            overhang_area_mm2: 0.0,
            overhang_percent: 0.0,
            total_area_mm2: 0.0,
            area_above_bed_mm2: 0.0,
            orientation: OrientationDfm {
                best_axis: "+Z".to_string(),
                best_overhang_percent: 0.0,
                best_overhang_area_mm2: 0.0,
                current_axis: "+Z".to_string(),
                current_overhang_percent: 0.0,
                current_overhang_area_mm2: 0.0,
                current_height_mm: 0.0,
                best_height_mm: 0.0,
                candidates: vec![candidate],
            },
            thin_walls: ThinWallsDfm {
                min_wall_mm: 0.8,
                min_thickness_mm: None,
                segments_below_min: 0,
                measured_segments: 0,
                slices_per_axis: 0,
                note: String::new(),
            },
            small_holes: SmallHolesDfm {
                implemented: false,
                note: String::new(),
            },
            limitations: Vec::new(),
        }
    }
}

impl DfmReport {
    /// Предупреждения DFM (не ошибки: печатать можно, но есть риски).
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.overhang_percent > 5.0 && self.overhang_area_mm2 > 0.01 {
            warnings.push(format!(
                "нависания >{}°: {:.1} мм² ({:.1} % площади над столом) — понадобятся поддержки",
                self.overhang_angle_deg, self.overhang_area_mm2, self.overhang_percent
            ));
        }
        if self.orientation.current_overhang_percent > 5.0
            && self.orientation.best_overhang_percent + 1.0
                < self.orientation.current_overhang_percent
            && self.orientation.best_axis != self.orientation.current_axis
        {
            warnings.push(format!(
                "ориентация: сейчас нависаний {:.1} %, а осью {} — {:.1} %; лучше печатать гранью {} вниз (ось печати {})",
                self.orientation.current_overhang_percent,
                self.orientation.best_axis,
                self.orientation.best_overhang_percent,
                down_axis(&self.orientation.best_axis),
                self.orientation.best_axis
            ));
        }
        if let Some(min_thickness) = self.thin_walls.min_thickness_mm
            && self.thin_walls.segments_below_min > 0
        {
            warnings.push(format!(
                "тонкие стенки (оценка по срезам): минимум {:.2} мм < {:.2} мм, замеров ниже порога {} — возможны непрочные стенки",
                min_thickness, self.thin_walls.min_wall_mm, self.thin_walls.segments_below_min
            ));
        }
        warnings
    }
}

/// Противоположная грань для оси печати (`"+X"` → `"-X"`).
pub fn down_axis(axis: &str) -> String {
    match axis {
        "+X" => "-X".to_string(),
        "-X" => "+X".to_string(),
        "+Y" => "-Y".to_string(),
        "-Y" => "+Y".to_string(),
        "+Z" => "-Z".to_string(),
        "-Z" => "+Z".to_string(),
        other => other.to_string(),
    }
}

/// Треугольник сетки, подготовленный для DFM.
struct DfmTriangle {
    vertices: [[f64; 3]; 3],
    normal: [f64; 3],
    area: f64,
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn collect_dfm_triangles(positions: &[[f64; 3]], indices: &[u32]) -> (Vec<DfmTriangle>, f64) {
    let vertices = positions.len();
    let mut triangles = Vec::with_capacity(indices.len() / 3);
    let mut total_area = 0.0;
    for tri in indices.as_chunks::<3>().0 {
        if tri.iter().any(|&index| index as usize >= vertices) {
            continue;
        }
        let v = [
            positions[tri[0] as usize],
            positions[tri[1] as usize],
            positions[tri[2] as usize],
        ];
        let cr = cross(v[1], v[2], v[0]);
        let len = (cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2]).sqrt();
        let area = len / 2.0;
        if !area.is_finite() || area <= 1e-12 {
            continue;
        }
        total_area += area;
        triangles.push(DfmTriangle {
            vertices: v,
            normal: [cr[0] / len, cr[1] / len, cr[2] / len],
            area,
        });
    }
    (triangles, total_area)
}

/// Анализ технологичности (DFM): нависания, ориентация и оценка тонких стенок.
///
/// Нависание — грань, нормаль которой смотрит вниз круче порога
/// (`n·up < -cos(angle)`), не лежащая на столе и площадью больше 0.01 мм².
/// Ориентация перебирает 6 направлений печати (±X, ±Y, ±Z): площадь граней при
/// повороте не меняется, меняются проекция нормали на ось печати, высота и
/// площадь контакта со столом. Тонкие стенки — грубая оценка по срезам сетки.
pub fn analyze_dfm(positions: &[[f64; 3]], indices: &[u32], options: &DfmOptions) -> DfmReport {
    let angle = options.overhang_angle_deg;
    let cos_limit = angle.to_radians().cos();
    let (min, max) = mesh_bounds(positions);
    let (triangles, total_area) = collect_dfm_triangles(positions, indices);

    let axes: [(&str, [f64; 3]); 6] = [
        ("+Z", [0.0, 0.0, 1.0]),
        ("-Z", [0.0, 0.0, -1.0]),
        ("+X", [1.0, 0.0, 0.0]),
        ("-X", [-1.0, 0.0, 0.0]),
        ("+Y", [0.0, 1.0, 0.0]),
        ("-Y", [0.0, -1.0, 0.0]),
    ];

    let mut candidates = Vec::with_capacity(axes.len());
    for (name, up) in axes {
        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;
        for p in positions {
            let value = dot3(*p, up);
            min_v = min_v.min(value);
            max_v = max_v.max(value);
        }
        if !min_v.is_finite() || !max_v.is_finite() {
            min_v = 0.0;
            max_v = 0.0;
        }
        let height_mm = (max_v - min_v).max(0.0);
        let bed_eps = 0.05;
        let mut overhang_area = 0.0;
        let mut above_area = 0.0;
        let mut bed_contact_area = 0.0;
        for tri in &triangles {
            let tri_max = tri
                .vertices
                .iter()
                .map(|p| dot3(*p, up))
                .fold(f64::NEG_INFINITY, f64::max);
            if tri_max <= min_v + bed_eps {
                bed_contact_area += tri.area;
                continue;
            }
            above_area += tri.area;
            if tri.area > 0.01 && dot3(tri.normal, up) < -cos_limit {
                overhang_area += tri.area;
            }
        }
        let overhang_percent = if above_area > 1e-12 {
            overhang_area / above_area * 100.0
        } else {
            0.0
        };
        candidates.push(OrientationCandidate {
            axis: name.to_string(),
            overhang_area_mm2: overhang_area,
            overhang_percent,
            bed_contact_area_mm2: bed_contact_area,
            height_mm,
        });
    }

    let mut best_index = 0;
    for index in 1..candidates.len() {
        let candidate = &candidates[index];
        let best = &candidates[best_index];
        let lower_overhang = candidate.overhang_percent < best.overhang_percent - 1e-9;
        let same_overhang = (candidate.overhang_percent - best.overhang_percent).abs() <= 1e-9;
        let more_contact = candidate.bed_contact_area_mm2 > best.bed_contact_area_mm2 + 1e-9;
        if lower_overhang || (same_overhang && more_contact) {
            best_index = index;
        }
    }
    let current = candidates[0].clone();
    let best = candidates[best_index].clone();
    let area_above_bed_mm2 = (total_area - current.bed_contact_area_mm2).max(0.0);

    let slices_per_axis = options.slices_per_axis.max(1);
    let thin_walls = estimate_thin_walls(
        positions,
        indices,
        options.min_wall_mm,
        slices_per_axis,
        min,
        max,
    );

    DfmReport {
        overhang_angle_deg: angle,
        overhang_area_mm2: current.overhang_area_mm2,
        overhang_percent: current.overhang_percent,
        total_area_mm2: total_area,
        area_above_bed_mm2,
        orientation: OrientationDfm {
            best_axis: best.axis.clone(),
            best_overhang_percent: best.overhang_percent,
            best_overhang_area_mm2: best.overhang_area_mm2,
            current_axis: current.axis.clone(),
            current_overhang_percent: current.overhang_percent,
            current_overhang_area_mm2: current.overhang_area_mm2,
            current_height_mm: current.height_mm,
            best_height_mm: best.height_mm,
            candidates,
        },
        thin_walls,
        small_holes: SmallHolesDfm {
            implemented: false,
            note: "замкнутые контуры малых отверстий < 2 мм пока не анализируются".to_string(),
        },
        limitations: vec![
            "нависания считаются по нормалям треугольников меша; грани на столе не учитываются"
                .to_string(),
            format!(
                "тонкие стенки — грубая оценка по {} срезам на ось (X/Y/Z): толщина меряется по нормали к контуру среза; наклонные и диагональные стенки, а также элементы меньше шага срезов оцениваются неточно",
                slices_per_axis
            ),
            "мелкие отверстия и детали (< 2 мм) не анализируются".to_string(),
        ],
    }
}

/// Оценка тонких стенок по срезам сетки вдоль трёх осей.
fn estimate_thin_walls(
    positions: &[[f64; 3]],
    indices: &[u32],
    min_wall_mm: f64,
    slices_per_axis: usize,
    min: [f64; 3],
    max: [f64; 3],
) -> ThinWallsDfm {
    let mut min_thickness = f64::INFINITY;
    let mut measured = 0usize;
    let mut below = 0usize;

    if !positions.is_empty() && indices.len() >= 3 {
        for axis in 0..3 {
            let extent = max[axis] - min[axis];
            if extent <= 1e-6 {
                continue;
            }
            for level_index in 0..slices_per_axis {
                let level =
                    min[axis] + (level_index as f64 + 0.5) / slices_per_axis as f64 * extent;
                let segments = slice_segments(positions, indices, axis, level);
                if segments.len() < 2 {
                    continue;
                }
                for sample in measure_slice_thickness(&segments) {
                    measured += 1;
                    min_thickness = min_thickness.min(sample);
                    if sample < min_wall_mm {
                        below += 1;
                    }
                }
            }
        }
    }

    ThinWallsDfm {
        min_wall_mm,
        min_thickness_mm: min_thickness.is_finite().then_some(min_thickness),
        segments_below_min: below,
        measured_segments: measured,
        slices_per_axis,
        note: format!(
            "оценка по {} срезам на каждую ось: пересечение сетки с плоскостями и замер толщины по нормали к контуру среза",
            slices_per_axis
        ),
    }
}

/// Пересечение треугольника с плоскостью `координата[axis] = level` в 2D.
fn slice_segments(
    positions: &[[f64; 3]],
    indices: &[u32],
    axis: usize,
    level: f64,
) -> Vec<([f64; 2], [f64; 2])> {
    let vertices = positions.len();
    let eps = 1e-9;
    let mut segments = Vec::new();
    for tri in indices.as_chunks::<3>().0 {
        if tri.iter().any(|&index| index as usize >= vertices) {
            continue;
        }
        let p = [
            positions[tri[0] as usize],
            positions[tri[1] as usize],
            positions[tri[2] as usize],
        ];
        let d = [p[0][axis] - level, p[1][axis] - level, p[2][axis] - level];
        let mut points: Vec<[f64; 2]> = Vec::with_capacity(4);
        for (i, j) in [(0usize, 1usize), (1, 2), (2, 0)] {
            let di = d[i];
            let dj = d[j];
            if di.abs() <= eps {
                push_unique_2d(&mut points, project_2d(p[i], axis));
            }
            if (di < -eps && dj > eps) || (di > eps && dj < -eps) {
                let t = di / (di - dj);
                let q = [
                    p[i][0] + (p[j][0] - p[i][0]) * t,
                    p[i][1] + (p[j][1] - p[i][1]) * t,
                    p[i][2] + (p[j][2] - p[i][2]) * t,
                ];
                push_unique_2d(&mut points, project_2d(q, axis));
            }
        }
        if points.len() >= 2 {
            let a = points[0];
            let b = points[1];
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            if dx.hypot(dy) > 1e-7 {
                segments.push((a, b));
            }
        }
    }
    segments
}

fn project_2d(p: [f64; 3], axis: usize) -> [f64; 2] {
    match axis {
        0 => [p[1], p[2]],
        1 => [p[0], p[2]],
        _ => [p[0], p[1]],
    }
}

fn push_unique_2d(points: &mut Vec<[f64; 2]>, point: [f64; 2]) {
    let exists = points
        .iter()
        .any(|q| (q[0] - point[0]).abs() <= 1e-7 && (q[1] - point[1]).abs() <= 1e-7);
    if !exists {
        points.push(point);
    }
}

/// Замер толщины в срезе: из середины каждого отрезка контура лучом по
/// нормали в обе стороны до ближайшего другого отрезка.
fn measure_slice_thickness(segments: &[([f64; 2], [f64; 2])]) -> Vec<f64> {
    let mut samples = Vec::new();
    for (index, (a, b)) in segments.iter().enumerate() {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let length = dx.hypot(dy);
        if length <= 1e-7 {
            continue;
        }
        let midpoint = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let normal = [-dy / length, dx / length];
        let mut best = f64::INFINITY;
        for (other_index, (c, d)) in segments.iter().enumerate() {
            if other_index == index {
                continue;
            }
            for sign in [1.0, -1.0] {
                let dir = [normal[0] * sign, normal[1] * sign];
                if let Some(t) = ray_segment_distance(midpoint, dir, *c, *d)
                    && t > 0.05
                    && t < best
                {
                    best = t;
                }
            }
        }
        if best.is_finite() {
            samples.push(best);
        }
    }
    samples
}

/// Расстояние по лучу `origin + t·dir` до пересечения с отрезком `a..b`.
fn ray_segment_distance(origin: [f64; 2], dir: [f64; 2], a: [f64; 2], b: [f64; 2]) -> Option<f64> {
    let s = [b[0] - a[0], b[1] - a[1]];
    let denom = dir[0] * s[1] - dir[1] * s[0];
    if denom.abs() < 1e-12 {
        return None;
    }
    let ao = [a[0] - origin[0], a[1] - origin[1]];
    let t = (ao[0] * s[1] - ao[1] * s[0]) / denom;
    let u = (ao[0] * dir[1] - ao[1] * dir[0]) / denom;
    if t > 0.0 && (-1e-9..=1.0 + 1e-9).contains(&u) {
        Some(t)
    } else {
        None
    }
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

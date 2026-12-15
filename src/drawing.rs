//! 2D-чертёж детали в SVG: ортографические проекции, скрытые линии, рамка A4
//! и штамп.
//!
//! В `cadrum` 0.9.3 нет публичного API OCCT HLR (`HLRBRep_Algo` /
//! `HLRToShape`): доступны только проекция точки на грань/ребро и 2D-сцена по
//! сетке (`Mesh::scene`). Поэтому используется честная альтернатива по
//! нормализованной треугольной сетке:
//! - sharp-рёбра: общие рёбра треугольников с двугранным углом > 20°, а также
//!   граничные рёбра;
//! - контур (силуэт): рёбра, у которых соседние грани смотрят в разные
//!   стороны относительно направления взгляда;
//! - видимость: середина каждого отрезка проверяется на перекрытие по глубине
//!   фронтальными треугольниками (ускорение — 2D-сетка по ячейкам);
//! - вид `--hidden` дополнительно отдаёт перекрытые рёбра (штриховые).
//!
//! Раскладка — лист A4 горизонтально (297×210 мм), рамка по ГОСТ-подобию
//! (слева 20 мм, остальные поля 5 мм), штамп в правом нижнем углу. Масштаб:
//! 1:1, если виды влезают, иначе ближайший стандартный масштаб уменьшения
//! (1:2, 1:5, 1:10, 1:20, 1:50, 1:100) или явный `--scale`. Размерные линии
//! не рисуются (см. ограничения в `docs/USAGE.md`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use cadrum::{DVec2, DVec3, Solid, Tessellation};

use crate::error::CadError;
use crate::io::normalize_mesh;

/// Ширина листа A4, мм.
pub const SHEET_WIDTH_MM: f64 = 297.0;
/// Высота листа A4, мм.
pub const SHEET_HEIGHT_MM: f64 = 210.0;
/// Размер треугольной сетки, после которого тесселяция чертежа упрощается.
const MAX_TRIANGLES: usize = 25_000;
/// Предел общего числа отрезков на всех видах (иначе сетка упрощается).
const MAX_TOTAL_LINES: usize = 8_000;
/// Порог sharp-рёбер: cos(20°).
const SHARP_COS: f64 = 0.939_692_621_361_922_5;
/// Порог «грань смотрит на камеру»: `normal · dir > 0.01` (≈0.6°), чтобы
/// почти вертикальные треугольники цилиндра с численным шумом по нормали не
/// рождали лишние силуэтные рёбра.
const FACING_EPS: f64 = 0.01;
/// Поля внутри рамки для области видов, мм.
const VIEW_AREA_X0: f64 = 24.0;
const VIEW_AREA_Y0: f64 = 9.0;
const VIEW_AREA_W: f64 = 264.0;
const VIEW_AREA_H: f64 = 150.0;
/// Зазор между видами, мм листа.
const VIEW_GAP: f64 = 12.0;
/// Штамп, мм листа (правый нижний угол рамки 272×200).
const STAMP_X: f64 = 172.0;
const STAMP_Y: f64 = 169.0;
const STAMP_W: f64 = 120.0;
const STAMP_H: f64 = 36.0;
/// Подпись режима проекций в `--json`.
pub const METHOD: &str = "mesh-silhouette";
/// Пояснение к режиму проекций в `--json`.
pub const METHOD_NOTE: &str = "cadrum 0.9.3 не экспортирует OCCT HLR (HLRBRep_Algo); рёбра сетки: sharp > 20° + силуэт, видимость по глубине";

/// Стандартный вид чертежа.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViewKind {
    /// Вид спереди (плоскость XZ, взгляд со стороны −Y).
    Front,
    /// Вид сверху (плоскость XY, взгляд со стороны +Z).
    Top,
    /// Вид справа (плоскость YZ, взгляд со стороны +X).
    Right,
    /// Изометрия.
    Iso,
}

impl ViewKind {
    /// Разбирает имя вида (`front`/`top`/`right`/`iso`, синоним `side`).
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "front" => Some(ViewKind::Front),
            "top" => Some(ViewKind::Top),
            "right" | "side" => Some(ViewKind::Right),
            "iso" => Some(ViewKind::Iso),
            _ => None,
        }
    }

    /// Машинное имя вида.
    pub fn name(self) -> &'static str {
        match self {
            ViewKind::Front => "front",
            ViewKind::Top => "top",
            ViewKind::Right => "right",
            ViewKind::Iso => "iso",
        }
    }

    /// Подпись вида на чертеже.
    pub fn title(self) -> &'static str {
        match self {
            ViewKind::Front => "Спереди",
            ViewKind::Top => "Сверху",
            ViewKind::Right => "Справа",
            ViewKind::Iso => "Изометрия",
        }
    }
}

/// Параметры чертежа.
#[derive(Debug, Clone)]
pub struct DrawingOptions {
    /// Виды на листе (в порядке раскладки: front, top, right, iso).
    pub views: Vec<ViewKind>,
    /// Явный масштаб лист/деталь; `None` — 1:1 или подбор под A4.
    pub scale: Option<f64>,
    /// Рисовать скрытые линии штриховыми.
    pub hidden: bool,
}

impl Default for DrawingOptions {
    fn default() -> Self {
        Self {
            views: vec![ViewKind::Front, ViewKind::Top, ViewKind::Right],
            scale: None,
            hidden: false,
        }
    }
}

/// Текстовые данные штампа.
#[derive(Debug, Clone)]
pub struct DrawingMeta {
    /// Имя детали.
    pub name: String,
    /// Название материала (для штампа).
    pub material_name: String,
    /// Идентификатор материала (для штампа).
    pub material_id: String,
    /// Масса детали, г.
    pub mass_g: f64,
}

/// Статистика по одному виду.
#[derive(Debug, Clone)]
pub struct ViewStats {
    /// Машинное имя вида.
    pub name: &'static str,
    /// Число видимых отрезков.
    pub visible_lines: usize,
    /// Число скрытых отрезков.
    pub hidden_lines: usize,
}

/// Итоговая статистика чертежа (для `--json`).
#[derive(Debug, Clone)]
pub struct DrawingStats {
    /// Выбранный масштаб (мм листа на мм детали).
    pub scale: f64,
    /// Подпись масштаба (`1:1`, `1:2`, `2:1`, …).
    pub scale_label: String,
    /// Режим проекций (сейчас всегда [`METHOD`]).
    pub method: &'static str,
    /// Статистика по видам.
    pub views: Vec<ViewStats>,
    /// Всего видимых отрезков.
    pub visible_lines: usize,
    /// Всего скрытых отрезков.
    pub hidden_lines: usize,
    /// Число треугольников использованной сетки.
    pub triangles: usize,
    /// Минимум габарита детали, мм.
    pub bbox_min: [f64; 3],
    /// Максимум габарита детали, мм.
    pub bbox_max: [f64; 3],
    /// Размеры габарита (max − min), мм.
    pub size_mm: [f64; 3],
}

/// Отрезок в 2D (мм листа или мм модели до раскладки).
#[derive(Debug, Clone, Copy)]
struct Seg {
    a: DVec2,
    b: DVec2,
}

/// Прямоугольник в 2D-координатах проекции (мм модели).
#[derive(Debug, Clone, Copy)]
struct BBox2 {
    min_u: f64,
    min_v: f64,
    max_u: f64,
    max_v: f64,
}

impl BBox2 {
    fn empty() -> Self {
        Self {
            min_u: f64::INFINITY,
            min_v: f64::INFINITY,
            max_u: f64::NEG_INFINITY,
            max_v: f64::NEG_INFINITY,
        }
    }

    fn add(&mut self, p: DVec2) {
        self.min_u = self.min_u.min(p.x);
        self.min_v = self.min_v.min(p.y);
        self.max_u = self.max_u.max(p.x);
        self.max_v = self.max_v.max(p.y);
    }

    fn is_empty(&self) -> bool {
        !self.min_u.is_finite() || self.min_u > self.max_u
    }

    fn width(&self) -> f64 {
        if self.is_empty() {
            0.0
        } else {
            self.max_u - self.min_u
        }
    }

    fn height(&self) -> f64 {
        if self.is_empty() {
            0.0
        } else {
            self.max_v - self.min_v
        }
    }
}

/// Спроецированный вид: отрезки в 2D-координатах модели (u — вправо, v — вверх).
struct ProjectedView {
    kind: ViewKind,
    visible: Vec<Seg>,
    hidden: Vec<Seg>,
    bbox: BBox2,
}

/// Рёбра треугольной сетки с соседними треугольниками.
struct EdgeAdj {
    a: u32,
    b: u32,
    t0: usize,
    t1: usize,
    count: u32,
}

/// Проекция треугольника для проверки перекрытия.
struct OcclTri {
    pts: [DVec2; 3],
    depths: [f64; 3],
    min: DVec2,
    max: DVec2,
}

/// Сетка ускорения для проверки "точка перекрыта фронтальным треугольником".
struct OcclusionGrid {
    tris: Vec<OcclTri>,
    cells: Vec<Vec<usize>>,
    min_u: f64,
    min_v: f64,
    cell_u: f64,
    cell_v: f64,
    res: usize,
}

impl OcclusionGrid {
    fn build(tris: Vec<OcclTri>) -> Self {
        if tris.is_empty() {
            return Self {
                tris,
                cells: Vec::new(),
                min_u: 0.0,
                min_v: 0.0,
                cell_u: 1.0,
                cell_v: 1.0,
                res: 0,
            };
        }
        let mut min_u = f64::INFINITY;
        let mut min_v = f64::INFINITY;
        let mut max_u = f64::NEG_INFINITY;
        let mut max_v = f64::NEG_INFINITY;
        for tri in &tris {
            min_u = min_u.min(tri.min.x);
            min_v = min_v.min(tri.min.y);
            max_u = max_u.max(tri.max.x);
            max_v = max_v.max(tri.max.y);
        }
        let res = 64usize;
        let span_u = max_u - min_u;
        let span_v = max_v - min_v;
        let cell_u = if span_u > 1e-12 {
            span_u / res as f64
        } else {
            1.0
        };
        let cell_v = if span_v > 1e-12 {
            span_v / res as f64
        } else {
            1.0
        };
        let mut cells = vec![Vec::new(); res * res];
        for (ti, tri) in tris.iter().enumerate() {
            let cx0 = cell_index(tri.min.x, min_u, cell_u, res);
            let cx1 = cell_index(tri.max.x, min_u, cell_u, res);
            let cy0 = cell_index(tri.min.y, min_v, cell_v, res);
            let cy1 = cell_index(tri.max.y, min_v, cell_v, res);
            for cy in cy0..=cy1 {
                for cx in cx0..=cx1 {
                    cells[cy * res + cx].push(ti);
                }
            }
        }
        Self {
            tris,
            cells,
            min_u,
            min_v,
            cell_u,
            cell_v,
            res,
        }
    }

    /// Возвращает `true`, если точка `p` с глубиной `depth` лежит за
    /// фронтальным треугольником (глубина больше `depth + eps`).
    fn occluded(&self, p: DVec2, depth: f64, eps: f64) -> bool {
        if self.tris.is_empty() || self.res == 0 {
            return false;
        }
        let cx = cell_index(p.x, self.min_u, self.cell_u, self.res);
        let cy = cell_index(p.y, self.min_v, self.cell_v, self.res);
        for &ti in &self.cells[cy * self.res + cx] {
            let tri = &self.tris[ti];
            if p.x < tri.min.x - 1e-9
                || p.x > tri.max.x + 1e-9
                || p.y < tri.min.y - 1e-9
                || p.y > tri.max.y + 1e-9
            {
                continue;
            }
            if let Some((w0, w1, w2)) = barycentric(p, tri.pts) {
                let tri_depth = w0 * tri.depths[0] + w1 * tri.depths[1] + w2 * tri.depths[2];
                if tri_depth > depth + eps {
                    return true;
                }
            }
        }
        false
    }
}

fn cell_index(value: f64, min: f64, cell: f64, res: usize) -> usize {
    let scaled = ((value - min) / cell).floor();
    if !scaled.is_finite() {
        return 0;
    }
    scaled.clamp(0.0, (res - 1) as f64) as usize
}

/// Барицентрические координаты точки в треугольнике (с допуском на границе).
fn barycentric(p: DVec2, tri: [DVec2; 3]) -> Option<(f64, f64, f64)> {
    let denom = (tri[1].y - tri[2].y) * (tri[0].x - tri[2].x)
        + (tri[2].x - tri[1].x) * (tri[0].y - tri[2].y);
    if denom.abs() < 1e-12 {
        return None;
    }
    let w0 = ((tri[1].y - tri[2].y) * (p.x - tri[2].x) + (tri[2].x - tri[1].x) * (p.y - tri[2].y))
        / denom;
    let w1 = ((tri[2].y - tri[0].y) * (p.x - tri[2].x) + (tri[0].x - tri[2].x) * (p.y - tri[2].y))
        / denom;
    let w2 = 1.0 - w0 - w1;
    if w0 >= -1e-7 && w1 >= -1e-7 && w2 >= -1e-7 {
        Some((w0, w1, w2))
    } else {
        None
    }
}

/// Тесселирует тело для чертежа и нормализует сетку (сварка вершин,
/// согласованный обход).
fn drawing_mesh(
    solid: &Solid,
    tolerance: f64,
    angular: f64,
) -> Result<(Vec<DVec3>, Vec<u32>), CadError> {
    let tessellation = Tessellation {
        deflection_linear: tolerance,
        deflection_angular: angular,
        relative_linear: false,
    };
    let mesh = Solid::mesh(std::slice::from_ref(solid), tessellation)
        .map_err(|_| CadError::BooleanFailed)?;
    if mesh.indices.len() < 3 || mesh.indices.len() % 3 != 0 {
        return Err(CadError::BooleanFailed);
    }
    let positions: Vec<[f64; 3]> = mesh.vertices.iter().map(|v| [v.x, v.y, v.z]).collect();
    let mut indices = Vec::with_capacity(mesh.indices.len());
    for &index in &mesh.indices {
        let index = u32::try_from(index).map_err(|_| CadError::BooleanFailed)?;
        if index as usize >= positions.len() {
            return Err(CadError::BooleanFailed);
        }
        indices.push(index);
    }
    let normalized = normalize_mesh(&positions, &indices);
    if normalized.indices.is_empty() {
        return Err(CadError::BooleanFailed);
    }
    let points: Vec<DVec3> = normalized
        .positions
        .iter()
        .map(|p| DVec3::new(p[0], p[1], p[2]))
        .collect();
    Ok((points, normalized.indices))
}

/// Геометрические нормали треугольников (наружу, нормализованные; вырожденные —
/// нулевые).
fn triangle_normals(points: &[DVec3], indices: &[u32]) -> Vec<DVec3> {
    let mut normals = Vec::with_capacity(indices.len() / 3);
    for tri in indices.as_chunks::<3>().0 {
        let p0 = points[tri[0] as usize];
        let p1 = points[tri[1] as usize];
        let p2 = points[tri[2] as usize];
        normals.push((p1 - p0).cross(p2 - p0).normalize_or_zero());
    }
    normals
}

/// Строит таблицу неориентированных рёбер сетки с их соседними треугольниками.
fn build_edge_table(indices: &[u32]) -> Vec<EdgeAdj> {
    let mut map: HashMap<(u32, u32), usize> = HashMap::with_capacity(indices.len());
    let mut edges: Vec<EdgeAdj> = Vec::with_capacity(indices.len() / 2);
    for (ti, tri) in indices.as_chunks::<3>().0.iter().enumerate() {
        for &(a, b) in &[(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let key = if a < b { (a, b) } else { (b, a) };
            if let Some(&idx) = map.get(&key) {
                let edge = &mut edges[idx];
                if edge.count == 1 {
                    edge.t1 = ti;
                }
                edge.count += 1;
            } else {
                let idx = edges.len();
                edges.push(EdgeAdj {
                    a: key.0,
                    b: key.1,
                    t0: ti,
                    t1: usize::MAX,
                    count: 1,
                });
                map.insert(key, idx);
            }
        }
    }
    edges
}

/// Базис вида: `(u, v, dir)`, где `dir` — направление от детали к камере.
fn view_basis(kind: ViewKind) -> (DVec3, DVec3, DVec3) {
    match kind {
        ViewKind::Front => (DVec3::X, DVec3::Z, DVec3::new(0.0, -1.0, 0.0)),
        ViewKind::Top => (DVec3::X, DVec3::Y, DVec3::Z),
        ViewKind::Right => (DVec3::Y, DVec3::Z, DVec3::X),
        ViewKind::Iso => {
            let dir = DVec3::new(1.0, 1.0, 1.0).normalize();
            let up = DVec3::Z;
            let v = (up - dir * up.dot(dir)).normalize();
            let u = v.cross(dir);
            (u, v, dir)
        }
    }
}

fn project_point(p: DVec3, u: DVec3, v: DVec3) -> DVec2 {
    DVec2::new(p.dot(u), p.dot(v))
}

/// Проецирует и классифицирует рёбра сетки для одного вида.
#[allow(clippy::too_many_arguments)]
fn project_view(
    kind: ViewKind,
    points: &[DVec3],
    normals: &[DVec3],
    indices: &[u32],
    edges: &[EdgeAdj],
    hidden: bool,
    eps: f64,
    eps_len: f64,
) -> ProjectedView {
    let (u, v, dir) = view_basis(kind);
    let facing: Vec<bool> = normals.iter().map(|n| n.dot(dir) > FACING_EPS).collect();

    let mut front_tris = Vec::new();
    for (ti, tri) in indices.as_chunks::<3>().0.iter().enumerate() {
        if !facing[ti] {
            continue;
        }
        let p0 = points[tri[0] as usize];
        let p1 = points[tri[1] as usize];
        let p2 = points[tri[2] as usize];
        let q0 = project_point(p0, u, v);
        let q1 = project_point(p1, u, v);
        let q2 = project_point(p2, u, v);
        let min = DVec2::new(q0.x.min(q1.x).min(q2.x), q0.y.min(q1.y).min(q2.y));
        let max = DVec2::new(q0.x.max(q1.x).max(q2.x), q0.y.max(q1.y).max(q2.y));
        front_tris.push(OcclTri {
            pts: [q0, q1, q2],
            depths: [p0.dot(dir), p1.dot(dir), p2.dot(dir)],
            min,
            max,
        });
    }
    let grid = OcclusionGrid::build(front_tris);

    let mut visible = Vec::new();
    let mut hidden_segs = Vec::new();
    let mut bbox = BBox2::empty();

    for edge in edges {
        let (candidate, visible_side) = match edge.count {
            1 => {
                let f = facing[edge.t0];
                if f || hidden {
                    (true, f)
                } else {
                    (false, false)
                }
            }
            2 => {
                let f0 = facing[edge.t0];
                let f1 = facing[edge.t1];
                let silhouette = f0 != f1;
                let n0 = normals[edge.t0];
                let n1 = normals[edge.t1];
                let valid_normals = n0.length_squared() > 0.25 && n1.length_squared() > 0.25;
                let sharp = valid_normals && n0.dot(n1) < SHARP_COS;
                if silhouette || (sharp && (f0 || f1)) {
                    (true, f0 || f1)
                } else if sharp && hidden {
                    (true, false)
                } else {
                    (false, false)
                }
            }
            _ => (false, false),
        };
        if !candidate {
            continue;
        }
        let pa = points[edge.a as usize];
        let pb = points[edge.b as usize];
        let a2 = project_point(pa, u, v);
        let b2 = project_point(pb, u, v);
        if !a2.is_finite() || !b2.is_finite() || (b2 - a2).length() <= eps_len {
            continue;
        }
        let mid3 = (pa + pb) * 0.5;
        let mid2 = project_point(mid3, u, v);
        let depth = mid3.dot(dir);
        let is_occluded = grid.occluded(mid2, depth, eps);
        if is_occluded || !visible_side {
            if hidden {
                push_seg(&mut hidden_segs, &mut bbox, Seg { a: a2, b: b2 });
            }
        } else {
            push_seg(&mut visible, &mut bbox, Seg { a: a2, b: b2 });
        }
    }

    ProjectedView {
        kind,
        visible: merge_collinear(visible, &bbox),
        hidden: merge_collinear(hidden_segs, &bbox),
        bbox,
    }
}

/// Склеивает коллинеарные перекрывающиеся/стыкующиеся отрезки в один.
///
/// Круги, спроецированные с ребра (фланец: вид спереди), дают десятки
/// коротких отрезков на одной прямой; после склейки остаётся одна линия.
fn merge_collinear(segs: Vec<Seg>, bbox: &BBox2) -> Vec<Seg> {
    if segs.len() < 2 || bbox.is_empty() {
        return segs;
    }
    let extent = bbox.width().max(bbox.height()).max(1e-6);
    let line_tol = (extent * 1e-5).max(1e-4);
    let off_scale = 1.0 / line_tol;
    let dir_scale = 1e6_f64;

    struct Group {
        d: DVec2,
        c: f64,
        intervals: Vec<(f64, f64)>,
        single: Option<Seg>,
    }
    let mut groups: std::collections::BTreeMap<(i64, i64, i64), Group> =
        std::collections::BTreeMap::new();
    for seg in &segs {
        let delta = seg.b - seg.a;
        let len = delta.length();
        if len <= 1e-12 {
            continue;
        }
        let mut d = delta / len;
        // Каноническое направление, чтобы (a→b) и (b→a) попали в одну группу.
        if d.x < -1e-12 || (d.x.abs() <= 1e-12 && d.y < 0.0) {
            d = -d;
        }
        let n = DVec2::new(-d.y, d.x);
        let c = seg.a.dot(n);
        let key = (
            (d.x * dir_scale).round() as i64,
            (d.y * dir_scale).round() as i64,
            (c * off_scale).round() as i64,
        );
        let t0 = seg.a.dot(d);
        let t1 = seg.b.dot(d);
        let interval = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        match groups.get_mut(&key) {
            Some(group) => {
                group.intervals.push(interval);
                group.single = None;
            }
            None => {
                groups.insert(
                    key,
                    Group {
                        d,
                        c,
                        intervals: vec![interval],
                        single: Some(*seg),
                    },
                );
            }
        }
    }

    let mut out = Vec::with_capacity(groups.len());
    let merge_tol = line_tol * 2.0;
    for group in groups.into_values() {
        if let Some(seg) = group.single {
            out.push(seg);
            continue;
        }
        let mut intervals = group.intervals;
        intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let n = DVec2::new(-group.d.y, group.d.x);
        let base = n * group.c;
        let mut current = intervals[0];
        for &(start, end) in &intervals[1..] {
            if start <= current.1 + merge_tol {
                current.1 = current.1.max(end);
            } else {
                out.push(Seg {
                    a: base + group.d * current.0,
                    b: base + group.d * current.1,
                });
                current = (start, end);
            }
        }
        out.push(Seg {
            a: base + group.d * current.0,
            b: base + group.d * current.1,
        });
    }
    out
}

fn push_seg(vec: &mut Vec<Seg>, bbox: &mut BBox2, seg: Seg) {
    bbox.add(seg.a);
    bbox.add(seg.b);
    vec.push(seg);
}

/// Ячейка сетки видов: `(столбец, строка)`.
fn view_cell(kind: ViewKind) -> (usize, usize) {
    match kind {
        ViewKind::Front => (0, 0),
        ViewKind::Right => (1, 0),
        ViewKind::Top => (0, 1),
        ViewKind::Iso => (1, 1),
    }
}

/// Куда на листе попал вид: центр ячейки и координаты центра проекции.
struct Placement {
    center_x: f64,
    center_y: f64,
    cell_x: f64,
    cell_y: f64,
    cell_w: f64,
    cell_h: f64,
    uc: f64,
    vc: f64,
}

/// Подпись масштаба чертежа.
pub fn scale_label(scale: f64) -> String {
    if (scale - 1.0).abs() < 1e-9 {
        return "1:1".to_string();
    }
    if scale < 1.0 {
        let inv = 1.0 / scale;
        if (inv - inv.round()).abs() < 1e-6 {
            format!("1:{}", inv.round() as i64)
        } else {
            format!("1:{inv:.2}")
        }
    } else if (scale - scale.round()).abs() < 1e-6 {
        format!("{}:1", scale.round() as i64)
    } else {
        format!("{scale:.2}:1")
    }
}

/// Дата в формате ДД.ММ.ГГГГ (UTC; для штампа).
fn today_date() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    // Гражданская дата из числа дней от 1970-01-01 (алгоритм Hinnant).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{d:02}.{m:02}.{y:04}")
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Обрезает слишком длинное имя для штампа.
fn short_name(name: &str) -> String {
    const MAX_CHARS: usize = 38;
    if name.chars().count() <= MAX_CHARS {
        name.to_string()
    } else {
        let mut out: String = name.chars().take(MAX_CHARS - 1).collect();
        out.push('…');
        out
    }
}

fn path_data(segs: &[Seg], placement: &Placement, scale: f64) -> String {
    let mut out = String::new();
    for seg in segs {
        let x1 = placement.center_x + (seg.a.x - placement.uc) * scale;
        let y1 = placement.center_y - (seg.a.y - placement.vc) * scale;
        let x2 = placement.center_x + (seg.b.x - placement.uc) * scale;
        let y2 = placement.center_y - (seg.b.y - placement.vc) * scale;
        let _ = write!(out, "M{x1:.2},{y1:.2} L{x2:.2},{y2:.2} ");
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Строит SVG-чертёж и статистику.
///
/// # Errors
/// - [`CadError::InvalidParameter`] — пустой список видов, неположительный
///   масштаб или пустое тело;
/// - [`CadError::BooleanFailed`] — не удалось построить/тесселировать сетку.
pub fn render_svg(
    solid: &Solid,
    meta: &DrawingMeta,
    options: &DrawingOptions,
) -> Result<(String, DrawingStats), CadError> {
    if options.views.is_empty() {
        return Err(CadError::InvalidParameter(
            "чертёж: не выбран ни один вид".to_string(),
        ));
    }
    if let Some(scale) = options.scale
        && (!scale.is_finite() || scale <= 0.0)
    {
        return Err(CadError::InvalidParameter(format!(
            "масштаб: ожидается положительное конечное число, получено {scale}"
        )));
    }

    let [bmin, bmax] = solid.bounding_box();
    let size = bmax - bmin;
    let diag = size.length();
    if !diag.is_finite() || diag <= 0.0 {
        return Err(CadError::InvalidParameter(
            "чертёж: тело пустое или нулевого размера".to_string(),
        ));
    }
    let bbox_min = [bmin.x, bmin.y, bmin.z];
    let bbox_max = [bmax.x, bmax.y, bmax.z];
    let size_mm = [size.x, size.y, size.z];

    // Тесселяция с адаптивным упрощением, чтобы чертёж coil/скруглений
    // оставался читаемым, а не превращался в 65 тыс. рёбер.
    let mut tolerance = (diag * 0.002).max(0.005);
    let mut angular = 0.15_f64;
    let mut attempt = 0usize;
    let mut projected: Vec<ProjectedView>;
    let mut triangles;
    loop {
        let (points, indices) = drawing_mesh(solid, tolerance, angular)?;
        triangles = indices.len() / 3;
        if triangles > MAX_TRIANGLES && attempt < 3 {
            tolerance *= 1.8;
            angular = (angular * 1.5).min(0.7);
            attempt += 1;
            continue;
        }
        let normals = triangle_normals(&points, &indices);
        let edges = build_edge_table(&indices);
        let eps = (diag * 1e-5).max(1e-5);
        let eps_len = (diag * 1e-7).max(1e-9);
        projected = options
            .views
            .iter()
            .map(|kind| {
                project_view(
                    *kind,
                    &points,
                    &normals,
                    &indices,
                    &edges,
                    options.hidden,
                    eps,
                    eps_len,
                )
            })
            .collect();
        let total: usize = projected
            .iter()
            .map(|view| view.visible.len() + view.hidden.len())
            .sum();
        if total > MAX_TOTAL_LINES && attempt < 3 {
            tolerance *= 1.8;
            angular = (angular * 1.5).min(0.7);
            attempt += 1;
            continue;
        }
        break;
    }

    // Раскладка сетки видов: front (0,0), right (1,0), top (0,1), iso (1,1).
    let mut col_present = [false; 2];
    let mut row_present = [false; 2];
    for view in &projected {
        let (c, r) = view_cell(view.kind);
        col_present[c] = true;
        row_present[r] = true;
    }
    let mut col_index = [0usize; 2];
    let mut ncols = 0usize;
    for (c, present) in col_present.iter().enumerate() {
        if *present {
            col_index[c] = ncols;
            ncols += 1;
        }
    }
    let mut row_index = [0usize; 2];
    let mut nrows = 0usize;
    for (r, present) in row_present.iter().enumerate() {
        if *present {
            row_index[r] = nrows;
            nrows += 1;
        }
    }
    let mut col_w = vec![0.0_f64; ncols];
    let mut row_h = vec![0.0_f64; nrows];
    for view in &projected {
        let (c, r) = view_cell(view.kind);
        let c = col_index[c];
        let r = row_index[r];
        col_w[c] = col_w[c].max(view.bbox.width());
        row_h[r] = row_h[r].max(view.bbox.height());
    }
    let sum_col_w: f64 = col_w.iter().sum();
    let sum_row_h: f64 = row_h.iter().sum();
    let gap_w = VIEW_GAP * (ncols.saturating_sub(1)) as f64;
    let gap_h = VIEW_GAP * (nrows.saturating_sub(1)) as f64;
    let scale = match options.scale {
        Some(scale) => scale,
        None => {
            let fit_w = if sum_col_w > 1e-9 {
                (VIEW_AREA_W - gap_w) / sum_col_w
            } else {
                f64::INFINITY
            };
            let fit_h = if sum_row_h > 1e-9 {
                (VIEW_AREA_H - gap_h) / sum_row_h
            } else {
                f64::INFINITY
            };
            let fit = fit_w.min(fit_h).min(1.0);
            if !fit.is_finite() || fit <= 0.0 {
                1.0
            } else {
                const STANDARD: [f64; 7] = [1.0, 0.5, 0.2, 0.1, 0.05, 0.02, 0.01];
                STANDARD
                    .iter()
                    .copied()
                    .find(|candidate| *candidate <= fit + 1e-9)
                    .unwrap_or(fit)
            }
        }
    };
    let total_w = sum_col_w * scale + gap_w;
    let total_h = sum_row_h * scale + gap_h;
    let grid_x = VIEW_AREA_X0 + (VIEW_AREA_W - total_w) / 2.0;
    let grid_y = VIEW_AREA_Y0 + (VIEW_AREA_H - total_h) / 2.0;

    let placements: Vec<Placement> = projected
        .iter()
        .map(|view| {
            let (c, r) = view_cell(view.kind);
            let c = col_index[c];
            let r = row_index[r];
            let col_x = grid_x + col_w[..c].iter().sum::<f64>() * scale + VIEW_GAP * c as f64;
            let row_y = grid_y + row_h[..r].iter().sum::<f64>() * scale + VIEW_GAP * r as f64;
            let cell_w = col_w[c] * scale;
            let cell_h = row_h[r] * scale;
            let (uc, vc) = if view.bbox.is_empty() {
                (0.0, 0.0)
            } else {
                (
                    (view.bbox.min_u + view.bbox.max_u) * 0.5,
                    (view.bbox.min_v + view.bbox.max_v) * 0.5,
                )
            };
            Placement {
                center_x: col_x + cell_w * 0.5,
                center_y: row_y + cell_h * 0.5,
                cell_x: col_x,
                cell_y: row_y,
                cell_w,
                cell_h,
                uc,
                vc,
            }
        })
        .collect();

    let label = scale_label(scale);
    let date = today_date();
    let font = "DejaVu Sans, Arial, Helvetica, sans-serif";
    let mut svg = String::with_capacity(8192);
    svg.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" version=\"1.1\" width=\"{SHEET_WIDTH_MM}mm\" height=\"{SHEET_HEIGHT_MM}mm\" viewBox=\"0 0 {SHEET_WIDTH_MM} {SHEET_HEIGHT_MM}\">\n"
    ));
    svg.push_str(&format!(
        "  <title>Чертёж «{}»</title>\n",
        xml_escape(&meta.name)
    ));
    svg.push_str(&format!(
        "  <rect x=\"0\" y=\"0\" width=\"{SHEET_WIDTH_MM}\" height=\"{SHEET_HEIGHT_MM}\" fill=\"#ffffff\"/>\n"
    ));
    svg.push_str("  <g id=\"frame\">\n");
    svg.push_str("    <rect x=\"20\" y=\"5\" width=\"272\" height=\"200\" fill=\"none\" stroke=\"#000000\" stroke-width=\"0.7\"/>\n");
    svg.push_str("  </g>\n");

    let mut views_stats = Vec::with_capacity(projected.len());
    let mut total_visible = 0usize;
    let mut total_hidden = 0usize;
    for (view, placement) in projected.iter().zip(&placements) {
        let visible_path = path_data(&view.visible, placement, scale);
        let hidden_path = path_data(&view.hidden, placement, scale);
        svg.push_str(&format!(
            "  <g id=\"view-{}\" class=\"view\" data-view=\"{}\">\n",
            view.kind.name(),
            view.kind.name()
        ));
        svg.push_str(&format!(
            "    <title>{}</title>\n",
            xml_escape(view.kind.title())
        ));
        if !visible_path.is_empty() {
            svg.push_str(&format!(
                "    <path class=\"visible\" d=\"{visible_path}\" fill=\"none\" stroke=\"#000000\" stroke-width=\"0.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n"
            ));
        }
        if !hidden_path.is_empty() {
            svg.push_str(&format!(
                "    <path class=\"hidden\" d=\"{hidden_path}\" fill=\"none\" stroke=\"#666666\" stroke-width=\"0.2\" stroke-dasharray=\"1.5 1.0\" stroke-linecap=\"round\"/>\n"
            ));
        }
        let label_x = placement.cell_x + placement.cell_w * 0.5;
        let label_y = placement.cell_y + placement.cell_h + 3.2;
        svg.push_str(&format!(
            "    <text x=\"{label_x:.2}\" y=\"{label_y:.2}\" font-family=\"{font}\" font-size=\"3.2\" text-anchor=\"middle\" fill=\"#000000\">{}</text>\n",
            xml_escape(view.kind.title())
        ));
        svg.push_str("  </g>\n");

        total_visible += view.visible.len();
        total_hidden += view.hidden.len();
        views_stats.push(ViewStats {
            name: view.kind.name(),
            visible_lines: view.visible.len(),
            hidden_lines: view.hidden.len(),
        });
    }

    // Штамп: название, габариты, масса/материал, масштаб/дата.
    svg.push_str("  <g id=\"stamp\">\n");
    svg.push_str(&format!(
        "    <rect x=\"{STAMP_X}\" y=\"{STAMP_Y}\" width=\"{STAMP_W}\" height=\"{STAMP_H}\" fill=\"#ffffff\" stroke=\"#000000\" stroke-width=\"0.6\"/>\n"
    ));
    svg.push_str(&format!(
        "    <line x1=\"{STAMP_X}\" y1=\"181\" x2=\"{}\" y2=\"181\" stroke=\"#000000\" stroke-width=\"0.4\"/>\n",
        STAMP_X + STAMP_W
    ));
    svg.push_str(&format!(
        "    <line x1=\"{STAMP_X}\" y1=\"193\" x2=\"{}\" y2=\"193\" stroke=\"#000000\" stroke-width=\"0.4\"/>\n",
        STAMP_X + STAMP_W
    ));
    let text_x = STAMP_X + 3.0;
    svg.push_str(&format!(
        "    <text x=\"{text_x}\" y=\"177.2\" font-family=\"{font}\" font-size=\"4.4\" font-weight=\"bold\" fill=\"#000000\">{}</text>\n",
        xml_escape(&short_name(&meta.name))
    ));
    svg.push_str(&format!(
        "    <text x=\"{text_x}\" y=\"186.8\" font-family=\"{font}\" font-size=\"3.0\" fill=\"#000000\">Габариты: {:.2} × {:.2} × {:.2} мм</text>\n",
        size_mm[0], size_mm[1], size_mm[2]
    ));
    svg.push_str(&format!(
        "    <text x=\"{text_x}\" y=\"191.3\" font-family=\"{font}\" font-size=\"2.9\" fill=\"#000000\">Масса: {:.2} г · {} ({})</text>\n",
        meta.mass_g,
        xml_escape(&meta.material_name),
        xml_escape(&meta.material_id)
    ));
    svg.push_str(&format!(
        "    <text x=\"{text_x}\" y=\"198.5\" font-family=\"{font}\" font-size=\"2.8\" fill=\"#000000\">Масштаб {label} · Лист A4, 297 × 210 мм</text>\n"
    ));
    svg.push_str(&format!(
        "    <text x=\"{text_x}\" y=\"203.2\" font-family=\"{font}\" font-size=\"2.7\" fill=\"#000000\">Дата {date} · Кубит CAD, qc drawing</text>\n"
    ));
    svg.push_str("  </g>\n");
    svg.push_str("</svg>\n");

    let stats = DrawingStats {
        scale,
        scale_label: label,
        method: METHOD,
        views: views_stats,
        visible_lines: total_visible,
        hidden_lines: total_hidden,
        triangles,
        bbox_min,
        bbox_max,
        size_mm,
    };
    Ok((svg, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_labels_are_standard_ratios() {
        assert_eq!(scale_label(1.0), "1:1");
        assert_eq!(scale_label(0.5), "1:2");
        assert_eq!(scale_label(0.1), "1:10");
        assert_eq!(scale_label(2.0), "2:1");
    }

    #[test]
    fn xml_escape_handles_special_chars() {
        assert_eq!(xml_escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&apos;");
    }

    #[test]
    fn short_name_truncates() {
        let long = "x".repeat(50);
        let cut = short_name(&long);
        assert_eq!(cut.chars().count(), 38);
        assert!(cut.ends_with('…'));
        assert_eq!(short_name("cube"), "cube");
    }
}

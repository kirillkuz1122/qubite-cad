//! Разрез 3D-вьюпорта по плоскости Z: свободные функции клиппинга
//! сетки, методы `QcApp` (включение, уровень, кэш) и элементы управления.

use super::*;

// ==================== Разрез по плоскости Z ====================

/// Середина габарита по `Z` — уровень разреза по умолчанию.
///
/// Перепутанные `min`/`max` допустимы; неконечный ящик даёт `0.0`.
pub fn default_section_z(bbox: ([f32; 3], [f32; 3])) -> f32 {
    let (min, max) = bbox;
    let (lo, hi) = if min[2] <= max[2] {
        (min[2], max[2])
    } else {
        (max[2], min[2])
    };
    let mid = lo + (hi - lo) * 0.5;
    if mid.is_finite() { mid } else { 0.0 }
}

/// Нижняя и верхняя границы габарита по `Z` (в порядке возрастания).
pub(crate) fn section_z_bounds(bbox: ([f32; 3], [f32; 3])) -> (f32, f32) {
    let (min, max) = bbox;
    if min[2] <= max[2] {
        (min[2], max[2])
    } else {
        (max[2], min[2])
    }
}

/// Диапазон ползунка разреза; для плоского габарита — с запасом ±1 мм,
/// чтобы `egui::Slider` не делил на ноль.
fn section_slider_range(min_z: f32, max_z: f32) -> std::ops::RangeInclusive<f32> {
    if (max_z - min_z).abs() > 1e-6 {
        min_z..=max_z
    } else {
        (min_z - 1.0)..=(max_z + 1.0)
    }
}

/// Вершина треугольника в процессе обрезки: позиция и (опционально)
/// нормаль, которая интерполируется на пересечениях рёбер.
#[derive(Debug, Clone, Copy)]
struct ClipVertex {
    pos: [f32; 3],
    normal: Option<[f32; 3]>,
}

fn same_clip_position(a: [f32; 3], b: [f32; 3]) -> bool {
    (a[0] - b[0]).abs() <= 1e-6 && (a[1] - b[1]).abs() <= 1e-6 && (a[2] - b[2]).abs() <= 1e-6
}

fn push_clip_vertex(polygon: &mut Vec<ClipVertex>, vertex: ClipVertex) {
    if polygon
        .last()
        .is_some_and(|last| same_clip_position(last.pos, vertex.pos))
    {
        return;
    }
    polygon.push(vertex);
}

fn lerp_normal(a: [f32; 3], b: [f32; 3], t: f32) -> Option<[f32; 3]> {
    let mut normal = [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ];
    let len2 = normal.iter().map(|c| c * c).sum::<f32>();
    if len2 > 1e-20 && len2.is_finite() {
        let inv = len2.sqrt().recip();
        for component in &mut normal {
            *component *= inv;
        }
        Some(normal)
    } else {
        None
    }
}

fn triangle_face_normal(triangle: &[ClipVertex; 3]) -> [f32; 3] {
    let [a, b, c] = triangle.map(|vertex| vertex.pos);
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let normal = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    let len2 = normal.iter().map(|c| c * c).sum::<f32>();
    if len2 > 1e-20 && len2.is_finite() {
        let inv = len2.sqrt().recip();
        [normal[0] * inv, normal[1] * inv, normal[2] * inv]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Обрезает треугольник полупространством `z <= clip_z` по алгоритму
/// Сазерленда–Ходжмана: многоугольник из 3–4 вершин разбивается веером на
/// 1–2 треугольника. Обход вершин сохраняется, поэтому нормали не
/// переворачиваются.
fn clip_triangle_by_z(triangle: [ClipVertex; 3], clip_z: f32, out: &mut Vec<[ClipVertex; 3]>) {
    if triangle
        .iter()
        .any(|vertex| !vertex.pos.iter().all(|component| component.is_finite()))
    {
        return;
    }
    let mut polygon: Vec<ClipVertex> = Vec::with_capacity(4);
    for index in 0..3 {
        let current = triangle[index];
        let next = triangle[(index + 1) % 3];
        let current_inside = current.pos[2] <= clip_z;
        let next_inside = next.pos[2] <= clip_z;
        if current_inside {
            push_clip_vertex(&mut polygon, current);
        }
        if current_inside != next_inside {
            let dz = next.pos[2] - current.pos[2];
            let t = if dz.abs() > f32::EPSILON {
                ((clip_z - current.pos[2]) / dz).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pos = [
                current.pos[0] + (next.pos[0] - current.pos[0]) * t,
                current.pos[1] + (next.pos[1] - current.pos[1]) * t,
                clip_z,
            ];
            let normal = match (current.normal, next.normal) {
                (Some(a), Some(b)) => lerp_normal(a, b, t),
                _ => None,
            };
            push_clip_vertex(&mut polygon, ClipVertex { pos, normal });
        }
    }
    if polygon.len() > 1 && same_clip_position(polygon[0].pos, polygon[polygon.len() - 1].pos) {
        polygon.pop();
    }
    if polygon.len() < 3 {
        return;
    }
    for index in 1..polygon.len() - 1 {
        out.push([polygon[0], polygon[index], polygon[index + 1]]);
    }
}

/// Обрезает набор треугольников полупространством `z <= z` (оставляет всё,
/// что ниже плоскости разреза). Пересекающие плоскость треугольники честно
/// режутся по рёбрам с интерполяцией вершин и дают 1–2 треугольника.
/// Неконечная плоскость возвращает вход без изменений.
pub fn clip_triangles_by_z(triangles: &[[[f32; 3]; 3]], z: f32) -> Vec<[[f32; 3]; 3]> {
    if !z.is_finite() {
        return triangles.to_vec();
    }
    let mut clipped: Vec<[ClipVertex; 3]> = Vec::new();
    for triangle in triangles {
        clip_triangle_by_z(
            triangle.map(|pos| ClipVertex { pos, normal: None }),
            z,
            &mut clipped,
        );
    }
    clipped
        .into_iter()
        .map(|triangle| triangle.map(|vertex| vertex.pos))
        .collect()
}

/// Обрезает индексную сетку вьюпорта полупространством `z <= z`.
///
/// Нормали исходных вершин сохраняются и интерполируются на рёбрах среза;
/// если нормалей нет или интерполяция выродилась — берётся нормаль грани.
/// Результат неиндексный (по 3 вершины на треугольник) — так его сразу ест
/// [`OffscreenRenderer::render`].
pub fn clip_mesh_by_z(mesh: &MeshData, z: f32) -> MeshData {
    if !z.is_finite() {
        return mesh.clone();
    }
    let has_normals = mesh.normals.len() == mesh.positions.len();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut scratch: Vec<[ClipVertex; 3]> = Vec::new();
    for triangle_indices in mesh.indices.as_chunks::<3>().0 {
        let mut triangle = [ClipVertex {
            pos: [0.0; 3],
            normal: None,
        }; 3];
        let mut valid = true;
        for (slot, &vertex_index) in triangle_indices.iter().enumerate() {
            let Some(&pos) = mesh.positions.get(vertex_index as usize) else {
                valid = false;
                break;
            };
            let normal = has_normals.then(|| mesh.normals[vertex_index as usize]);
            triangle[slot] = ClipVertex { pos, normal };
        }
        if !valid {
            continue;
        }
        scratch.clear();
        clip_triangle_by_z(triangle, z, &mut scratch);
        for clipped in &scratch {
            let face_normal = triangle_face_normal(clipped);
            for vertex in clipped {
                positions.push(vertex.pos);
                normals.push(vertex.normal.unwrap_or(face_normal));
            }
        }
    }
    let indices = (0..positions.len() as u32).collect();
    MeshData {
        positions,
        normals,
        indices,
    }
}
impl QcApp {
    /// Включён ли разрез вьюпорта по плоскости `Z`.
    pub fn section_enabled(&self) -> bool {
        self.section_enabled
    }

    /// Уровень плоскости разреза по `Z`, мм.
    pub fn section_z(&self) -> f32 {
        self.section_z
    }

    /// Сетка, которая реально уходит в отрисовку: плита, полная или обрезанная
    /// разрезом по `Z`.
    pub fn displayed_mesh(&self) -> Option<&MeshData> {
        if let Some(plate_mesh) = self.plate_mesh.as_ref() {
            Some(plate_mesh)
        } else if self.section_enabled {
            self.section_mesh.as_ref()
        } else {
            self.mesh.as_ref()
        }
    }

    /// Включает или выключает разрез вьюпорта. При включении уровень `z`
    /// ставится в середину габарита детали.
    pub fn set_section_enabled(&mut self, enabled: bool) {
        if self.section_enabled == enabled {
            return;
        }
        self.section_enabled = enabled;
        if enabled && let Some(stats) = self.stats {
            self.section_z = default_section_z(stats.bbox);
        }
        self.rebuild_section_mesh();
        self.dirty = true;
    }

    /// Задаёт уровень разреза `z`, мм; значение зажимается в габарит детали.
    pub fn set_section_z(&mut self, z: f32) {
        if !z.is_finite() {
            return;
        }
        let z = if let Some(stats) = self.stats {
            let (min_z, max_z) = section_z_bounds(stats.bbox);
            if min_z.is_finite() && max_z.is_finite() && min_z <= max_z {
                z.clamp(min_z, max_z)
            } else {
                z
            }
        } else {
            z
        };
        if (self.section_z - z).abs() <= f32::EPSILON {
            return;
        }
        self.section_z = z;
        if self.section_enabled {
            self.rebuild_section_mesh();
            self.dirty = true;
        }
    }

    /// Пересчитывает кэш обрезанной сетки под текущие `section_z` и `mesh`.
    pub(crate) fn rebuild_section_mesh(&mut self) {
        if !self.section_enabled {
            self.section_mesh = None;
            return;
        }
        self.section_mesh = self
            .mesh
            .as_ref()
            .map(|mesh| clip_mesh_by_z(mesh, self.section_z));
    }
}

impl QcApp {
    /// Элементы управления разрезом: чекбокс «Разрез», ползунок уровня `z`,
    /// подпись «z = X.X мм» и кнопка «Середина». Используются и в меню «Вид»,
    /// и в полосе над вьюпортом.
    pub(crate) fn section_controls(&mut self, ui: &mut egui::Ui) {
        let can_section = self.stats.is_some();
        let mut enabled = self.section_enabled;
        if ui
            .add_enabled(can_section, egui::Checkbox::new(&mut enabled, "Разрез"))
            .on_hover_text("Показать часть детали ниже плоскости z = const")
            .changed()
        {
            self.set_section_enabled(enabled);
        }
        if !self.section_enabled {
            return;
        }
        if let Some(stats) = self.stats {
            let (min_z, max_z) = section_z_bounds(stats.bbox);
            if min_z.is_finite() && max_z.is_finite() && min_z <= max_z {
                let mut z = self.section_z.clamp(min_z, max_z);
                if ui
                    .add(
                        egui::Slider::new(&mut z, section_slider_range(min_z, max_z))
                            .fixed_decimals(1)
                            .show_value(false),
                    )
                    .on_hover_text("Уровень плоскости разреза по Z")
                    .changed()
                {
                    self.set_section_z(z);
                }
                ui.label(format!("z = {:.1} мм", self.section_z));
                if ui
                    .button("Середина")
                    .on_hover_text("Вернуть плоскость разреза в середину габарита")
                    .clicked()
                {
                    self.set_section_z(default_section_z(stats.bbox));
                }
                return;
            }
        }
        ui.label(format!("z = {:.1} мм", self.section_z));
    }
}

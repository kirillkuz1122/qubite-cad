//! Maps native workbench draft entities to the same analytic sketch the kernel
//! and serialized Part use. No polygonization at the document boundary.

use crate::exact_sketch::{
    Anchor, Contour, Curve, CurveId, ExactSketch, JOIN_TOL_MM, LoopId, MAX_COORD_MM, MAX_CURVES,
    PointId, SketchPlane,
};
use crate::part::Profile;

use super::{ProfileResult, SketchEditor, SketchEntity, point_distance};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::gui) enum SketchPlanePreset {
    #[default]
    Xy,
    Xz,
    Yz,
}

impl SketchPlanePreset {
    pub(super) const ALL: [Self; 3] = [Self::Xy, Self::Xz, Self::Yz];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Xy => "XY",
            Self::Xz => "XZ",
            Self::Yz => "YZ",
        }
    }

    pub(super) fn names(self) -> [&'static str; 2] {
        match self {
            Self::Xy => ["X", "Y"],
            Self::Xz => ["X", "Z"],
            Self::Yz => ["Y", "Z"],
        }
    }

    pub(super) fn project(self, [x, y, z]: [f32; 3]) -> [f64; 2] {
        match self {
            Self::Xy => [x, y],
            Self::Xz => [x, z],
            Self::Yz => [y, z],
        }
        .map(f64::from)
    }

    pub(super) fn plane(self) -> SketchPlane {
        let (normal, x_axis) = match self {
            Self::Xy => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            Self::Xz => ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
            Self::Yz => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        };
        SketchPlane {
            origin: [0.0; 3],
            normal,
            x_axis,
        }
    }

    pub(in crate::gui) fn for_plane(plane: SketchPlane) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.plane() == plane)
    }

    pub(in crate::gui) fn label_of(plane: SketchPlane) -> &'static str {
        Self::for_plane(plane).map_or("Пользовательская", Self::label)
    }
}

impl SketchEditor {
    /// Build a persistent analytic XY profile from the draft. The older
    /// `build_profile` remains available to applications using legacy
    /// Polygon/Plate/Circle profiles, such as the current Revolve command.
    pub fn build_exact_profile(&self) -> Result<ProfileResult, String> {
        self.build_exact_profile_on(SketchPlanePreset::Xy)
    }

    pub(super) fn build_exact_profile_on(
        &self,
        plane: SketchPlanePreset,
    ) -> Result<ProfileResult, String> {
        if !self.pending.is_empty() {
            return Err("Завершите текущий элемент или нажмите Esc перед построением".into());
        }
        if let Some(draft) = &self.dimensions
            && draft.sketch.straight_slot().is_some()
        {
            draft.check_slot_projection(&self.entities)?;
            let mut sketch = draft.sketch.clone();
            sketch.plane = Some(plane.plane());
            sketch.resolve().map_err(|err| err.to_string())?;
            return Ok(ProfileResult {
                profile: Profile::SketchV1 {
                    sketch: Box::new(sketch),
                },
            });
        }
        let mut sketch = exact_sketch_from_entities(&self.entities, plane.plane())?;
        if let Some(draft) = &self.dimensions {
            draft.attach(&mut sketch)?;
        }
        Ok(ProfileResult {
            profile: Profile::SketchV1 {
                sketch: Box::new(sketch),
            },
        })
    }
}

/// A directed, non-circular edge in the endpoint graph.
#[derive(Clone, Copy)]
struct Segment {
    id: CurveId,
    start: PointId,
    end: PointId,
    through: Option<PointId>,
}

impl Segment {
    fn directed(self, from: PointId) -> (Curve, PointId) {
        let to = if self.start == from {
            self.end
        } else {
            self.start
        };
        let curve = if let Some(through) = self.through {
            Curve::Arc {
                id: self.id,
                start: from,
                through,
                end: to,
            }
        } else {
            Curve::Line {
                id: self.id,
                start: from,
                end: to,
            }
        };
        (curve, to)
    }
}

fn intern(points: &mut Vec<Anchor>, xy: [f64; 2]) -> Result<PointId, String> {
    if xy
        .into_iter()
        .any(|v| !v.is_finite() || v.abs() > MAX_COORD_MM)
    {
        return Err(format!(
            "Координаты должны быть в пределах ±{MAX_COORD_MM} мм"
        ));
    }
    if let Some(anchor) = points
        .iter()
        .find(|p| point_distance(p.xy, xy) <= JOIN_TOL_MM)
    {
        return Ok(anchor.id);
    }
    let id = PointId(points.len() as u32 + 1);
    points.push(Anchor { id, xy });
    Ok(id)
}

pub(super) fn exact_sketch_from_entities(
    entities: &[SketchEntity],
    plane: SketchPlane,
) -> Result<ExactSketch, String> {
    if entities.is_empty() {
        return Err("Эскиз пуст: нарисуйте замкнутый контур или окружность".into());
    }
    if entities.len() > MAX_CURVES {
        return Err(format!(
            "В одном профиле допускается до {MAX_CURVES} кривых"
        ));
    }

    let mut points = Vec::new();
    let mut segments = Vec::new();
    let mut contours = Vec::new();
    for (index, entity) in entities.iter().enumerate() {
        let id = CurveId(index as u32 + 1);
        match *entity {
            SketchEntity::Line { p0, p1 } => segments.push(Segment {
                id,
                start: intern(&mut points, p0)?,
                end: intern(&mut points, p1)?,
                through: None,
            }),
            SketchEntity::Arc {
                start,
                through,
                end,
            } => segments.push(Segment {
                id,
                start: intern(&mut points, start)?,
                end: intern(&mut points, end)?,
                through: Some(intern(&mut points, through)?),
            }),
            SketchEntity::Circle { center, radius } => contours.push(Contour {
                id: LoopId(id.0),
                curves: vec![Curve::Circle {
                    id,
                    center: intern(&mut points, center)?,
                    radius,
                }],
            }),
        }
    }

    // Only endpoints are graph vertices. An arc's third defining point
    // remains an anchor but never accidentally connects another edge.
    let index_of = |id: PointId| (id.0 - 1) as usize;
    let mut adjacent = vec![Vec::new(); points.len()];
    for (index, segment) in segments.iter().enumerate() {
        if segment.start == segment.end {
            return Err(format!("Нулевая длина кривой №{}", segment.id.0));
        }
        adjacent[index_of(segment.start)].push(index);
        adjacent[index_of(segment.end)].push(index);
    }
    for (index, edges) in adjacent.iter().enumerate() {
        if !matches!(edges.len(), 0 | 2) {
            let [x, y] = points[index].xy;
            return Err(format!(
                "Контур не замкнут: в точке ({x:.3}; {y:.3}) сходится {} кривых, нужно 2",
                edges.len()
            ));
        }
    }

    let mut used = vec![false; segments.len()];
    for (index, first) in segments.iter().enumerate() {
        if used[index] {
            continue;
        }
        let mut current = first.start;
        let mut edge = index;
        let mut curves = Vec::new();
        loop {
            let (curve, next) = segments[edge].directed(current);
            curves.push(curve);
            used[edge] = true;
            if next == first.start {
                break;
            }
            current = next;
            edge = adjacent[index_of(current)]
                .iter()
                .copied()
                .find(|&edge| !used[edge])
                .ok_or_else(|| "Контур не замкнут".to_string())?;
        }
        contours.push(Contour {
            id: LoopId(first.id.0),
            curves,
        });
    }

    // The true outer loop has the largest absolute area. Use the same
    // analytic resolver as extrusion, so arcs/circles never become chords.
    // The final resolve checks containment, crossings and disjoint regions.
    let mut largest = None;
    for (index, contour) in contours.iter().enumerate() {
        let isolated = ExactSketch {
            plane: None,
            points: points.clone(),
            outer: contour.clone(),
            holes: vec![],
            relations: None,
        };
        let area = isolated.resolve().map_err(|err| err.to_string())?.area_mm2;
        if largest.is_none_or(|(_, size)| area > size) {
            largest = Some((index, area));
        }
    }
    let (outer, _) = largest.ok_or_else(|| "В эскизе нет замкнутого контура".to_string())?;
    let outer = contours.remove(outer);
    let sketch = ExactSketch {
        plane: Some(plane),
        points,
        outer,
        holes: contours,
        relations: None,
    };
    sketch
        .resolve()
        .map_err(|err| format!("Нужна одна замкнутая внешняя область и отверстия внутри. {err}"))?;
    Ok(sketch)
}

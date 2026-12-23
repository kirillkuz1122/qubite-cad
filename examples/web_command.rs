//! Bounded, one-shot native CAD worker. Transport and permissions belong to the host.
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::io::{self, Read};

use cadrum::{DVec2, DVec3};
use qubite_cad::{
    check::{check_mesh, mesh_bounds},
    command_catalog::CommandId,
    document::{ComponentKind, Document},
    exact_sketch::{
        Anchor, Contour, Curve, CurveId, ExactCurve, ExactSketch, LoopId, PointId, SketchPlane,
        SlotOrientation, StraightSlot,
    },
    io::{TriMesh, tessellate_mesh},
    part::{Feature, FeatureKind, Mode, Part, Profile},
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_REQUEST: usize = 96 * 1024;
// Must match the local workbench's fileCap. This is an admission check
// for the slot class, not an increase to either existing limit.
const MAX_WEB_FILE: usize = 86 * 1024;
const MAX_FEATURES: usize = 24;
const MAX_PART_PARAMETERS: usize = 16;
const MAX_OPEN_ARCS: usize = 4;
const MAX_OPEN_RELATIONS: usize = 32;
const ARC_SWEEP_MARGIN_RAD: f64 = 0.002;
const SLOT_SWEEP_TOL_RAD: f64 = 1e-6;
// Planar separation for normalized-render and raw-STL representations.
// With |coordinate| ≤ 500 mm, f32 raw rounding moves each axis by ≤ 2^-16 mm.
// After uniform viewport normalization, |coordinate| ≤ 0.5 and span ≤
// 1000 mm, the second rounding adds ≤ 1000 * 2^-26 mm per axis.
// The sum for two planar boundaries is < 0.000086 mm.
const SLOT_WEB_CLEARANCE_MM: f64 = 0.00009;
const XY_PLANE: SketchPlane = SketchPlane {
    origin: [0.0; 3],
    normal: [0.0, 0.0, 1.0],
    x_axis: [1.0, 0.0, 0.0],
};
const TOPOLOGY_EDIT_BLOCK: &str =
    "В импортированном эскизе можно менять размеры, но нельзя добавлять или удалять контур.";
const MAX_TRIANGLES: usize = 40_000;
const RELATION_EDIT_BLOCK: &str = "Этот эскиз содержит сохранённые связи. Для него доступен только просмотр; правка в настольной версии.";
const EXPRESSION_EDIT_BLOCK: &str = "Эта операция содержит формулы. Их можно просмотреть, но редактирование в веб-версии пока недоступно.";
const ARC_EDIT_BLOCK: &str =
    "Эскиз с дугами доступен только для просмотра. Редактируйте его в настольной версии.";
const ARC_OPEN_LIMIT: &str = "Вне допуска веб-просмотра: поддерживается одно выдавливание XY с небольшим контуром из отрезков и малых дуг без отверстий.";
const SLOT_EDIT_BLOCK: &str =
    "Прямой паз доступен только для просмотра. Редактируйте его в настольной версии.";
const SLOT_OPEN_LIMIT: &str = "Вне допуска веб-просмотра: прямой паз поддерживается в одном выдавливании XY с небольшим прямолинейным контуром без других отверстий.";
const SLOT_MESH_LIMIT: &str = "Сетка паза не сохраняет точность для просмотра или STL. Откройте исходный файл в настольной версии.";
const SLOT_REOPEN_LIMIT: &str = "Проект с пазом слишком большой для повторного открытия в браузере. Откройте исходный файл в настольной версии.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u16,
    action: Action,
    document: Option<String>,
    feature_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "id", deny_unknown_fields)]
enum Action {
    #[serde(rename = "transport.describe")]
    Describe,
    #[serde(rename = "document.open")]
    Open,
    #[serde(rename = "solid.extrude")]
    Extrude { profile: ProfileInput, height: f64 },
}

/// Deliberately narrow subset of the shared closed-profile command input.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum ProfileInput {
    #[serde(rename = "polygon")]
    Polygon { points: [[f64; 2]; 4] },
    #[serde(rename = "sketch_v1")]
    SketchV1 { sketch: Box<ExactSketch> },
}

type Result<T> = std::result::Result<T, String>;

fn extent_ok(value: f64) -> bool {
    value.is_finite() && (0.25..=500.0).contains(&value)
}

fn coords_ok(coords: &[f64]) -> bool {
    coords.iter().all(|v| v.is_finite() && v.abs() <= 500.0)
}

fn checked_part(doc: &Document) -> Result<&Part> {
    let component = doc.component(doc.root()).map_err(|e| e.to_string())?;
    if doc.components().len() != 1 {
        return Err("Web worker принимает одну деталь, не сборку.".into());
    }
    let ComponentKind::Part {
        part,
        parameter_bindings,
    } = &component.body
    else {
        return Err("Сборка пока не поддерживается.".into());
    };
    if part.features.is_empty() || part.features.len() > MAX_FEATURES || part.rollback.is_some() {
        return Err("История вне допуска web worker или перемотана.".into());
    }
    if part
        .features
        .iter()
        .any(|f| matches!(f.kind, FeatureKind::ThroughAllCut(_)))
    {
        return Err(
            "В документе есть вырез «Сквозь всё». Откройте его в настольном Qubite CAD.".into(),
        );
    }
    if part
        .features
        .iter()
        .any(|f| matches!(f.kind, FeatureKind::FaceSketchBoss(_)))
    {
        return Err("Эскиз на грани пока поддерживается только в настольном Qubite CAD.".into());
    }
    let has_slot = part.features.iter().any(|f| saved_slot(&f.kind).is_some());
    if has_slot || part.features.iter().any(|f| has_arc(&f.kind)) {
        // Distinct open-only classes: do not widen bounded_sketch,
        // editable_exact, or the solid.extrude command.
        let (bounded, error): (fn(&FeatureKind) -> bool, _) = if has_slot {
            (bounded_slot_extrusion, SLOT_OPEN_LIMIT)
        } else {
            (bounded_curved_extrusion, ARC_OPEN_LIMIT)
        };
        if !doc.parameters().is_empty()
            || !parameter_bindings.is_empty()
            || part.parameters.len() > MAX_PART_PARAMETERS
            || !matches!(part.features.as_slice(), [f] if f.enabled && bounded(&f.kind))
        {
            return Err(error.into());
        }
        return Ok(part);
    }
    if !doc.parameters().is_empty()
        || (!part.parameters.is_empty()
            && (part.parameters.len() > MAX_PART_PARAMETERS
                || part.features.len() != 1
                || editable_exact(&part.features[0].kind).is_none()))
    {
        return Err("Именованные выражения поддерживаются только в одной точной операции XY (до 16 параметров).".into());
    }
    for f in &part.features {
        let supported = match &f.kind {
            FeatureKind::Box { size, at, .. } => {
                size.iter().copied().all(extent_ok) && coords_ok(at)
            }
            FeatureKind::Extrude {
                profile: Profile::Polygon { points },
                height,
                at,
                ..
            } => {
                (3..=16).contains(&points.len())
                    && points.iter().all(|p| coords_ok(p))
                    && extent_ok(*height)
                    && coords_ok(at)
            }
            FeatureKind::Extrude {
                profile: Profile::SketchV1 { sketch },
                height,
                at,
                ..
            } => extent_ok(*height) && coords_ok(at) && bounded_sketch(sketch),
            _ => false,
        };
        if !supported {
            return Err(
                "Web worker читает ограниченные Box, Polygon и SketchV1 Extrude без внешних ресурсов."
                    .into(),
            );
        }
    }
    Ok(part)
}

fn bounded_sketch(sketch: &ExactSketch) -> bool {
    (sketch.plane.is_none() || sketch.plane == Some(XY_PLANE))
        && (1..=16).contains(&sketch.points.len())
        && sketch.points.iter().all(|p| coords_ok(&p.xy))
        && (1..=12).contains(&sketch.outer.curves.len())
        && sketch.holes.len() <= 2
        && sketch
            .holes
            .iter()
            .all(|h| (1..=8).contains(&h.curves.len()))
        && std::iter::once(&sketch.outer)
            .chain(&sketch.holes)
            .flat_map(|loop_| &loop_.curves)
            .all(|curve| match curve {
                Curve::Circle { radius, .. } => extent_ok(*radius),
                Curve::Line { .. } => true,
                Curve::Arc { .. } => false,
            })
}

fn exact_sketch(kind: &FeatureKind) -> Option<&ExactSketch> {
    match kind {
        FeatureKind::Extrude {
            profile: Profile::SketchV1 { sketch },
            ..
        } => Some(sketch),
        _ => None,
    }
}

fn saved_slot(kind: &FeatureKind) -> Option<StraightSlot> {
    exact_sketch(kind)?.straight_slot().map(|(_, slot)| slot)
}

fn has_arc(kind: &FeatureKind) -> bool {
    exact_sketch(kind).is_some_and(|sketch| {
        std::iter::once(&sketch.outer)
            .chain(&sketch.holes)
            .flat_map(|contour| &contour.curves)
            .any(|curve| matches!(curve, Curve::Arc { .. }))
    })
}

fn open_only_sketch(kind: &FeatureKind) -> Option<&ExactSketch> {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        height,
        symmetric: false,
        on_plane: None,
        at,
        mode: Mode::Add,
    } = kind
    else {
        return None;
    };
    (*at == [0.0; 3]
        && extent_ok(*height)
        && (sketch.plane.is_none() || sketch.plane == Some(XY_PLANE))
        && (3..=16).contains(&sketch.points.len())
        && sketch.points.iter().all(|p| coords_ok(&p.xy))
        && sketch
            .relations
            .as_ref()
            .is_none_or(|set| set.items.len() <= MAX_OPEN_RELATIONS))
    .then_some(sketch)
}

fn bounded_curved_extrusion(kind: &FeatureKind) -> bool {
    let Some(sketch) = open_only_sketch(kind) else {
        return false;
    };
    if !(2..=12).contains(&sketch.outer.curves.len())
        || !sketch.holes.is_empty()
        || !(1..=MAX_OPEN_ARCS).contains(
            &sketch
                .outer
                .curves
                .iter()
                .filter(|curve| matches!(curve, Curve::Arc { .. }))
                .count(),
        )
    {
        return false;
    }
    // Validate actual analytic geometry before OCCT tessellation. The three
    // stored points do not necessarily enclose all extrema of the arc.
    sketch.resolve().is_ok_and(|resolved| {
        resolved.outer.curves.iter().all(|c| match c.geometry {
            ExactCurve::Line { start, end } => start.distance(end) >= 0.25,
            ExactCurve::Arc {
                start,
                through,
                end,
                center,
                radius,
                sweep_rad,
            } => {
                extent_ok(radius)
                    && (ARC_SWEEP_MARGIN_RAD..=PI - ARC_SWEEP_MARGIN_RAD).contains(&sweep_rad.abs())
                    && start.distance(through) >= 0.25
                    && through.distance(end) >= 0.25
                    && swept_extrema_fit(start, center, radius, sweep_rad)
            }
            ExactCurve::Circle { .. } => false,
        })
    })
}

fn bounded_slot_extrusion(kind: &FeatureKind) -> bool {
    let Some(sketch) = open_only_sketch(kind) else {
        return false;
    };
    let Some((_, slot)) = sketch.straight_slot() else {
        return false;
    };
    if !(3..=10).contains(&sketch.outer.curves.len())
        || !sketch
            .outer
            .curves
            .iter()
            .all(|curve| matches!(curve, Curve::Line { .. }))
        || !matches!(sketch.holes.as_slice(), [hole] if hole.id == slot.hole && hole.curves.len() == 4)
        || !extent_ok(slot.width_mm)
        || !extent_ok(slot.spacing_mm)
    {
        return false;
    }

    // Trust the native analytic slot binding, endpoints, continuity and
    // wall clearance. In particular, never infer a slot or repair anchors
    // from width/spacing/angle while opening a saved document.
    sketch.resolve().is_ok_and(|resolved| {
        let [hole] = resolved.holes.as_slice() else {
            return false;
        };
        resolved.outer.curves.iter().all(|curve| {
            matches!(curve.geometry,
            ExactCurve::Line { start, end } if start.distance(end) >= 0.25)
        }) && hole.curves.iter().all(|curve| match curve.geometry {
            ExactCurve::Line { .. } => true,
            ExactCurve::Arc {
                start,
                center,
                radius,
                sweep_rad,
                ..
            } => {
                // A generated cap is a semicircle, not a generic major arc.
                (sweep_rad.abs() - PI).abs() <= SLOT_SWEEP_TOL_RAD
                    && (radius - slot.width_mm * 0.5).abs() <= 1e-6
                    && swept_extrema_fit(start, center, radius, sweep_rad)
            }
            ExactCurve::Circle { .. } => false,
        })
    })
}

fn swept_extrema_fit(start: DVec2, center: DVec2, radius: f64, sweep_rad: f64) -> bool {
    let radial = start - center;
    let start_angle = radial.y.atan2(radial.x);
    [
        (0.0, DVec2::X),
        (FRAC_PI_2, DVec2::Y),
        (PI, -DVec2::X),
        (-FRAC_PI_2, -DVec2::Y),
    ]
    .into_iter()
    .all(|(angle, axis)| {
        let delta = ((angle - start_angle) * sweep_rad.signum()).rem_euclid(TAU);
        delta > sweep_rad.abs() + 16.0 * f64::EPSILON
            || coords_ok(&(center + radius * axis).to_array())
    })
}

fn rect_sketch(x: f64, y: f64, circle: Option<[f64; 3]>) -> ExactSketch {
    let mut points = [
        [-x / 2., -y / 2.],
        [x / 2., -y / 2.],
        [x / 2., y / 2.],
        [-x / 2., y / 2.],
    ]
    .into_iter()
    .zip(1..=4)
    .map(|(xy, id)| Anchor {
        id: PointId(id),
        xy,
    })
    .collect::<Vec<_>>();
    let outer = Contour {
        id: LoopId(1),
        curves: (1..=4)
            .map(|id| Curve::Line {
                id: CurveId(id),
                start: PointId(id),
                end: PointId(id % 4 + 1),
            })
            .collect(),
    };
    let holes = circle
        .map(|[cx, cy, radius]| {
            points.push(Anchor {
                id: PointId(5),
                xy: [cx, cy],
            });
            Contour {
                id: LoopId(2),
                curves: vec![Curve::Circle {
                    id: CurveId(5),
                    center: PointId(5),
                    radius,
                }],
            }
        })
        .into_iter()
        .collect();
    ExactSketch {
        plane: None,
        points,
        outer,
        holes,
        relations: None,
    }
}

type RectProfile = ([f64; 2], Option<[f64; 3]>);

/// Recognize a centered, axis-aligned rectangle from its directed ring,
/// independent of desktop insertion order, winding, or identifier values.
fn editable_sketch(sketch: &ExactSketch) -> Option<RectProfile> {
    if !bounded_sketch(sketch) || sketch.outer.curves.len() != 4 {
        return None;
    }
    let coords = |id| sketch.points.iter().find(|p| p.id == id).map(|p| p.xy);
    let mut ring = Vec::with_capacity(4);
    for edge in &sketch.outer.curves {
        let Curve::Line { start, end, .. } = *edge else {
            return None;
        };
        let [a, b] = [coords(start)?, coords(end)?];
        if (a[0] == b[0]) == (a[1] == b[1]) {
            return None;
        }
        ring.push((start, end, a));
    }
    for i in 0..4 {
        if ring[i].1 != ring[(i + 1) % 4].0 {
            return None;
        }
    }
    let [rx, ry] = ring[0].2.map(f64::abs);
    if !extent_ok(2. * rx) || !extent_ok(2. * ry) {
        return None;
    }
    for corner in [[-rx, -ry], [rx, -ry], [rx, ry], [-rx, ry]] {
        if !ring.iter().any(|entry| entry.2 == corner) {
            return None;
        }
    }
    let circle = match sketch.holes.as_slice() {
        [] if sketch.points.len() == 4 => None,
        [hole] if sketch.points.len() == 5 => {
            let [Curve::Circle { center, radius, .. }] = hole.curves.as_slice() else {
                return None;
            };
            if ring.iter().any(|entry| entry.0 == *center) {
                return None;
            }
            let [cx, cy] = coords(*center)?;
            Some([cx, cy, *radius])
        }
        _ => return None,
    };
    Some(([rx * 2., ry * 2.], circle))
}

fn web_owned_topology(sketch: &ExactSketch, dims: RectProfile) -> bool {
    let ([x, y], circle) = dims;
    *sketch == rect_sketch(x, y, circle)
}

/// Use the incoming numeric values as a dimension patch, never replace the
/// imported topology with browser-local IDs or an implicit plane.
fn resize_preserving_topology(original: &ExactSketch, dims: RectProfile) -> Result<ExactSketch> {
    let ([x, y], circle) = dims;
    let mut revised = original.clone();
    let center = match (revised.holes.as_mut_slice(), circle) {
        ([], None) => None,
        ([hole], Some([cx, cy, r])) => {
            let [Curve::Circle { center, radius, .. }] = hole.curves.as_mut_slice() else {
                return Err(TOPOLOGY_EDIT_BLOCK.into());
            };
            *radius = r;
            Some((*center, [cx, cy]))
        }
        _ => return Err(TOPOLOGY_EDIT_BLOCK.into()),
    };
    for p in &mut revised.points {
        p.xy = match center {
            Some((id, xy)) if p.id == id => xy,
            _ => [x.copysign(p.xy[0]) / 2., y.copysign(p.xy[1]) / 2.],
        };
    }
    Ok(revised)
}

fn editable_exact(kind: &FeatureKind) -> Option<([f64; 3], Option<[f64; 3]>)> {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        height,
        at,
        symmetric: false,
        on_plane: None,
        mode: Mode::Add,
    } = kind
    else {
        return None;
    };
    if *at != [0.0; 3] {
        return None;
    }
    let ([x, y], circle) = editable_sketch(sketch)?;
    Some(([x, y, *height], circle))
}

fn feature(kind: FeatureKind, id: u32) -> Feature {
    let mut feature = Feature::with_kind(kind, id);
    feature.name = Some("Выдавливание".into());
    feature
}

fn rect_kind(x: f64, y: f64, h: f64) -> FeatureKind {
    FeatureKind::Extrude {
        profile: Profile::Polygon {
            points: vec![
                [-x / 2.0, -y / 2.0],
                [x / 2.0, -y / 2.0],
                [x / 2.0, y / 2.0],
                [-x / 2.0, y / 2.0],
            ],
        },
        height: h,
        symmetric: false,
        on_plane: None,
        at: [0.0; 3],
        mode: Mode::Add,
    }
}

fn own_rectangle(kind: &FeatureKind) -> Option<[f64; 3]> {
    let FeatureKind::Extrude {
        profile: Profile::Polygon { points },
        height,
        ..
    } = kind
    else {
        return None;
    };
    if points.len() != 4 {
        return None;
    }
    let [x, y] = [points[1][0] * 2.0, points[2][1] * 2.0];
    if !extent_ok(x) || !extent_ok(y) {
        return None;
    }
    if &rect_kind(x, y, *height) == kind {
        Some([x, y, *height])
    } else {
        None
    }
}

fn revise(doc: Option<Document>, mut kind: FeatureKind, id: Option<u32>) -> Result<Document> {
    match (doc, id) {
        (None, None) => {
            let part = Part::from_json(
                &json!({
                    "schema_version": 2, "name": "Деталь", "units": "mm",
                    "next_feature_id": 2, "features": [feature(kind,1)],
                })
                .to_string(),
            )
            .map_err(|e| e.to_string())?;
            Document::import_part(part).map_err(|e| e.to_string())
        }
        (Some(mut doc), Some(id)) => {
            let mut part = checked_part(&doc)?.clone();
            // The numeric FeatureKind is the evaluated view. Saving the Part
            // overlays source formulas on it; do not silently flatten them or
            // accept an edit that would be reverted by normalization.
            let expression_source = part.feature_expression_source(id).is_some();
            let f = part
                .features
                .iter_mut()
                .find(|f| f.id == id)
                .ok_or("Операция не найдена в текущем документе.")?;
            if saved_slot(&f.kind).is_some() {
                return Err(SLOT_EDIT_BLOCK.into());
            }
            if has_arc(&f.kind) {
                return Err(ARC_EDIT_BLOCK.into());
            }
            if f.kind.saved_sketch_relations().is_some() {
                return Err(RELATION_EDIT_BLOCK.into());
            }
            if expression_source {
                return Err(EXPRESSION_EDIT_BLOCK.into());
            }
            if !f.enabled || (own_rectangle(&f.kind).is_none() && editable_exact(&f.kind).is_none())
            {
                return Err(
                    "Редактируется только прямоугольное выдавливание XY этого инструмента.".into(),
                );
            }
            if let FeatureKind::Extrude {
                profile: Profile::SketchV1 { sketch: original },
                ..
            } = &f.kind
            {
                let prior = editable_sketch(original).ok_or(TOPOLOGY_EDIT_BLOCK)?;
                let FeatureKind::Extrude {
                    profile: Profile::SketchV1 { sketch: requested },
                    ..
                } = &mut kind
                else {
                    return Err("Эскиз SketchV1 нельзя заменить устаревшим полигоном.".into());
                };
                if !web_owned_topology(original, prior) {
                    let dims = editable_sketch(requested).ok_or(TOPOLOGY_EDIT_BLOCK)?;
                    **requested = resize_preserving_topology(original, dims)?;
                }
            }
            f.kind = kind;
            doc.replace_part(doc.root(), part)
                .map_err(|e| e.to_string())?;
            Ok(doc)
        }
        _ => {
            Err("Выберите прямоугольное выдавливание в истории или начните новый документ.".into())
        }
    }
}

fn slot_has_web_clearance(sketch: &ExactSketch, slot: StraightSlot) -> bool {
    let point = |id| {
        sketch
            .points
            .iter()
            .find(|p| p.id == id)
            .map(|p| DVec2::from_array(p.xy))
    };
    let Some(sides): Option<Vec<_>> = sketch
        .outer
        .curves
        .iter()
        .map(|curve| {
            let Curve::Line { start, end, .. } = *curve else {
                return None;
            };
            Some([point(start)?, point(end)?])
        })
        .collect()
    else {
        return false;
    };

    let point_segment = |p: DVec2, [a, b]: [DVec2; 2]| {
        let d = b - a;
        let t = ((p - a).dot(d) / d.length_squared()).clamp(0., 1.);
        p.distance(a + t * d)
    };
    // Native resolution has already checked that these segments do not
    // intersect. For disjoint planar segments, a closest pair includes an
    // endpoint. The capsule is the axis segment offset by its radius.
    let clearance = |a: [DVec2; 2], b: [DVec2; 2]| {
        a.into_iter()
            .map(|p| point_segment(p, b))
            .chain(b.into_iter().map(|p| point_segment(p, a)))
            .fold(f64::INFINITY, f64::min)
    };
    let axis = [slot.left_center, slot.right_center()].map(DVec2::from_array);
    sides.iter().enumerate().all(|(i, &side)| {
        clearance(axis, side) > slot.width_mm * 0.5 + SLOT_WEB_CLEARANCE_MM
            && sides.iter().enumerate().skip(i + 2).all(|(j, &other)| {
                (i == 0 && j + 1 == sides.len()) // adjacent across the ring closure
                    || clearance(side, other) > SLOT_WEB_CLEARANCE_MM
            })
    })
}

fn slot_face_orientation_ok(mesh: &TriMesh, shown: &[[f64; 3]]) -> bool {
    mesh.indices.as_chunks::<3>().0.iter().all(|triangle| {
        let normal = |positions: &[[f64; 3]]| {
            let [a, b, c] = triangle.map(|i| DVec3::from_array(positions[i as usize]));
            (b - a).cross(c - a)
        };
        normal(&mesh.positions).dot(normal(shown)) > 0.0
    })
}

fn slot_raw_positions(mesh: &TriMesh) -> Vec<[f64; 3]> {
    mesh.positions
        .iter()
        .map(|p| p.map(|v| f64::from(v as f32)))
        .collect()
}

fn slot_display_positions(positions: &[[f64; 3]]) -> Vec<[f64; 3]> {
    // Match the browser's parseSTL renderer input, which first reads
    // Float32 STL then rounds the centered/scaled coordinates once more.
    let (min, max) = mesh_bounds(positions);
    let extent = std::array::from_fn::<_, 3, _>(|i| max[i] - min[i]);
    let center = std::array::from_fn::<_, 3, _>(|i| (max[i] + min[i]) / 2.);
    let scale = extent.into_iter().fold(0.0, f64::max);
    positions
        .iter()
        .map(|p| std::array::from_fn(|i| f64::from(((p[i] - center[i]) / scale) as f32)))
        .collect()
}

fn slot_mesh_ok(mesh: &TriMesh, exact_volume: f64) -> bool {
    let raw = slot_raw_positions(mesh);
    let quality = check_mesh(&raw, &mesh.indices, Some(exact_volume));
    // One extruded outline with one through hole has a torus topology
    // (V − E + F = 0). Aggregate tests alone can miss individual flipped
    // or collapsed triangles or a nonlocal boundary touch.
    quality.ok
        && quality.welded_vertices + quality.triangles == quality.edges
        && slot_face_orientation_ok(mesh, &raw)
        && slot_face_orientation_ok(mesh, &slot_display_positions(&raw))
}

fn slot_reopen_request_size(document: &str) -> Result<usize> {
    // Measure the compact UTF-8 transport body, not just the file. Embedded
    // quote and control escapes can make a small file exceed MAX_REQUEST.
    serde_json::to_vec(&json!({
        "version": 1, "action": {"id": "document.open"},
        "document": document, "feature_id": null,
    }))
    .map(|bytes| bytes.len())
    .map_err(|e| e.to_string())
}

fn describe(doc: &Document) -> Result<Value> {
    let part = checked_part(doc)?;
    let document = doc.to_json().map_err(|e| e.to_string())?;
    let slot = part.features.iter().find_map(|feature| {
        let sketch = exact_sketch(&feature.kind)?;
        Some((sketch, sketch.straight_slot()?.1))
    });
    if let Some((sketch, slot)) = slot {
        if document.len() > MAX_WEB_FILE || slot_reopen_request_size(&document)? > MAX_REQUEST {
            return Err(SLOT_REOPEN_LIMIT.into());
        }
        if !slot_has_web_clearance(sketch, slot) {
            return Err(SLOT_MESH_LIMIT.into());
        }
    }
    let history: Vec<Value> = part
        .features
        .iter()
        .map(|f| {
            let has_formula = part.feature_expression_source(f.id).is_some();
            let has_relations = f.kind.saved_sketch_relations().is_some();
            let has_arc = has_arc(&f.kind);
            let slot = saved_slot(&f.kind);
            let exact = f.enabled.then(|| editable_exact(&f.kind)).flatten();
            let rectangle = f
                .enabled
                .then(|| own_rectangle(&f.kind))
                .flatten()
                .or_else(|| exact.map(|(rect, _)| rect));
            let preserve_topology = match &f.kind {
                FeatureKind::Extrude {
                    profile: Profile::SketchV1 { sketch },
                    ..
                } => editable_sketch(sketch).is_some_and(|dims| !web_owned_topology(sketch, dims)),
                _ => false,
            };
            let mut item = json!({
                "preserve_topology": preserve_topology,
                "id": f.id, "name":f.name.as_deref().unwrap_or(f.kind.display_name()),
                "kind": f.kind.type_name(),
                "rectangle": if has_arc || has_formula || has_relations { None } else { rectangle },
                "exact": exact.is_some(),
                "circle": exact.and_then(|(_, circle)| circle),
                "edit_blocked": if slot.is_some() {
                    Some(SLOT_EDIT_BLOCK)
                } else if has_arc {
                    Some(ARC_EDIT_BLOCK)
                } else if has_relations {
                    Some(RELATION_EDIT_BLOCK)
                } else if has_formula && rectangle.is_some() {
                    Some(EXPRESSION_EDIT_BLOCK)
                } else {
                    None
                }
            });
            if let Some(slot) = slot {
                item["slot"] = json!({
                    "width_mm": slot.width_mm,
                    "spacing_mm": slot.spacing_mm,
                    "angle_degrees": slot.angle_degrees(),
                    "orientation": match slot.orientation {
                        None => "horizontal",
                        Some(SlotOrientation::Free { .. }) => "free",
                        Some(SlotOrientation::Driven { .. }) => "driven",
                    },
                });
            }
            item
        })
        .collect();
    let mut bodies = doc
        .build_bodies()
        .map_err(|_| "Ядро не смогло построить деталь.")?
        .into_iter();
    let body = bodies.next().ok_or("В документе нет тела.")?;
    if bodies.next().is_some() {
        return Err("Ожидалось одно тело.".into());
    }
    let mesh = tessellate_mesh(&body.solid, 0.05).map_err(|_| "Ядро не смогло построить сетку.")?;
    if mesh.triangle_count() > MAX_TRIANGLES || mesh.positions.iter().any(|v| !coords_ok(v)) {
        return Err("Геометрия превышает бюджет браузерного просмотра.".into());
    }
    if slot.is_some() && !slot_mesh_ok(&mesh, body.solid.volume()) {
        return Err(SLOT_MESH_LIMIT.into());
    }
    Ok(json!({
        "version": 1, "name": doc.name(), "document": document, "component":doc.root().0,
        "history":history, "mesh":{"positions":mesh.positions,"indices":mesh.indices}
    }))
}

/// Container wrapping and canonical serialization may add defaults, but must
/// not discard incoming fields or replace values with a normalized subset.
fn retains_input(input: &Value, canonical: &Value) -> bool {
    match (input, canonical) {
        (Value::Object(a), Value::Object(b)) => a
            .iter()
            .all(|(key, value)| b.get(key).is_some_and(|other| retains_input(value, other))),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(left, right)| retains_input(left, right))
        }
        (Value::Number(a), Value::Number(b)) => {
            a == b
                || (a.is_f64() != b.is_f64()
                    && a.as_f64() == b.as_f64()
                    && a.as_f64()
                        .is_some_and(|number| number.abs() <= 9_007_199_254_740_991.))
        }
        _ => input == canonical,
    }
}

fn open_document(input: &str) -> Result<Document> {
    let doc = Document::from_json(input).map_err(|_| "Проект CAD не читается.")?;
    checked_part(&doc)?;
    let value: Value = serde_json::from_str(input).map_err(|_| "Проект CAD не читается.")?;
    let canonical: Value = serde_json::from_str(&doc.to_json().map_err(|err| err.to_string())?)
        .map_err(|_| "Не удалось проверить сохранение проекта CAD.")?;
    // A standalone Part is wrapped, not transformed into a different format
    // of Part. Compare against the serialized root Part in the new container.
    let output = if value.get("format").is_some() {
        Some(&canonical)
    } else {
        canonical.pointer("/components/0/body/part")
    };
    if !output.is_some_and(|output| retains_input(&value, output)) {
        return Err(
            "Проект содержит данные, которые веб-редактор не может сохранить без потерь.".into(),
        );
    }
    Ok(doc)
}

fn handle(request: Request) -> Result<Value> {
    if request.version != 1 {
        return Err("Неподдерживаемая версия транспорта CAD.".into());
    }
    if matches!(request.action, Action::Describe) {
        let id = CommandId::SolidExtrude;
        return Ok(json!({"version":1,"commands":[id.definition()]}));
    }
    let doc = request.document.as_deref().map(open_document).transpose()?;
    let result = match request.action {
        Action::Describe => unreachable!(),
        Action::Open => doc.ok_or("Выберите файл проекта CAD.")?,
        Action::Extrude {
            profile: ProfileInput::Polygon { points },
            height,
        } => {
            let [x, y] = [points[1][0] * 2.0, points[2][1] * 2.0];
            let FeatureKind::Extrude {
                profile: Profile::Polygon { points: expected },
                ..
            } = rect_kind(x, y, height)
            else {
                unreachable!()
            };
            if points.as_slice() != expected.as_slice() {
                return Err(
                    "Web worker принимает замкнутый прямоугольный контур XY по центру.".into(),
                );
            }
            if ![x, y, height].into_iter().all(extent_ok) {
                return Err("Размеры должны быть от 0,25 до 500 мм.".into());
            }
            revise(doc, rect_kind(x, y, height), request.feature_id)?
        }
        Action::Extrude {
            profile: ProfileInput::SketchV1 { sketch },
            height,
        } => {
            if sketch.relations.is_some() {
                return Err(RELATION_EDIT_BLOCK.into());
            }
            if !extent_ok(height) || !bounded_sketch(&sketch) {
                return Err("Размеры или сложность точного эскиза вне допуска.".into());
            }
            let ([x, y], circle) = editable_sketch(&sketch).ok_or(
                "Веб-редактор строит прямоугольник XY с одним круглым сквозным отверстием.",
            )?;
            if !web_owned_topology(&sketch, ([x, y], circle)) {
                return Err(
                    "Изменение ожидает числовые размеры веб-профиля, а не замену топологии.".into(),
                );
            }
            if let Some([cx, cy, r]) = circle
                && (cx.abs() + r + 0.01 > x / 2. || cy.abs() + r + 0.01 > y / 2.)
            {
                return Err(
                    "Окружность должна быть целиком внутри прямоугольника, с зазором 0,01 мм."
                        .into(),
                );
            }
            let mut kind = rect_kind(x, y, height);
            if let FeatureKind::Extrude { profile, .. } = &mut kind {
                *profile = Profile::SketchV1 { sketch };
            }
            revise(doc, kind, request.feature_id)?
        }
    };
    describe(&result)
}

fn main() {
    fn run() -> Result<Value> {
        let mut bytes = vec![];
        io::stdin()
            .lock()
            .take((MAX_REQUEST + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "Ошибка чтения команды CAD.")?;
        if bytes.len() > MAX_REQUEST {
            return Err("Превышен размер команды CAD.".into());
        }
        let request = serde_json::from_slice(&bytes).map_err(|_| "Команда CAD не распознана.")?;
        handle(request)
    }
    let value = run().unwrap_or_else(|error| json!({"version":1,"error":error}));
    println!("{value}");
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: &str = include_str!("../tests/fixtures/persisted-linear-relations.qcad.json");
    const MAIN_FEATURE: &str = "/components/0/body/part/features/0";

    #[test]
    fn constrained_feature_can_be_opened_without_losing_metadata_but_cannot_be_edited() {
        let doc = open_document(SAVED).unwrap();
        let reply = describe(&doc).unwrap();
        assert_eq!(reply["history"][0]["rectangle"], Value::Null);
        assert_eq!(reply["history"][0]["edit_blocked"], RELATION_EDIT_BLOCK);
        assert!(
            reply["mesh"]["positions"]
                .as_array()
                .is_some_and(|p| !p.is_empty())
        );
        let preserved = serde_json::from_str::<Value>(reply["document"].as_str().unwrap()).unwrap();
        let original: Value = serde_json::from_str(SAVED).unwrap();
        let expected = original.pointer(MAIN_FEATURE).unwrap();
        let actual = preserved.pointer(MAIN_FEATURE).unwrap();
        assert_eq!(actual["profile"], expected["profile"]);
        assert_eq!(actual["height"], "thick");

        let refusal = revise(Some(doc), rect_kind(40.0, 24.0, 7.0), Some(52)).unwrap_err();
        assert_eq!(refusal, RELATION_EDIT_BLOCK);
        let incoming = Request {
            version: 1,
            action: Action::Extrude {
                profile: ProfileInput::SketchV1 {
                    sketch: Box::new(rect_sketch(40., 24., None)),
                },
                height: 7.,
            },
            document: Some(SAVED.into()),
            feature_id: Some(52),
        };
        assert_eq!(handle(incoming).unwrap_err(), RELATION_EDIT_BLOCK);
    }

    const HORIZONTAL_SLOT: &str =
        include_str!("../web/test/fixtures/desktop-slot-horizontal-part.json");
    const ORIENTED_SLOT: &str =
        include_str!("../web/test/fixtures/desktop-slot-oriented-part.json");

    fn worker_open(text: &str) -> Result<Value> {
        handle(Request {
            version: 1,
            action: Action::Open,
            document: Some(text.into()),
            feature_id: None,
        })
    }

    #[test]
    fn slot_open_preserves_native_ids_formulas_and_the_saved_angle_mode() {
        let free = ORIENTED_SLOT.replace("\"driven\"", "\"free\"");
        for (source, orientation, dims) in [
            (HORIZONTAL_SLOT, "horizontal", [10., 30., 0.]),
            (ORIENTED_SLOT, "driven", [14., 40., 30.]),
            (&free, "free", [14., 40., 30.]),
        ] {
            let reply = worker_open(source).unwrap();
            let original: Value = serde_json::from_str(source).unwrap();
            let canonical = reply["document"].as_str().unwrap();
            let value: Value = serde_json::from_str(canonical).unwrap();
            let part = value.pointer("/components/0/body/part").unwrap();
            let f = &reply["history"][0];
            assert_eq!(f["id"], 52);
            assert_eq!(f["edit_blocked"], SLOT_EDIT_BLOCK);
            assert!(f["rectangle"].is_null());
            assert_eq!(f["exact"], false);
            assert_eq!(
                f["slot"],
                json!({
                    "width_mm": dims[0], "spacing_mm": dims[1], "angle_degrees": dims[2],
                    "orientation": orientation
                })
            );
            assert_eq!(
                part["features"][0]["profile"],
                original["features"][0]["profile"]
            );
            assert_eq!(part["features"][0]["height"], "stock-2*skin");
            assert_eq!(part["features"][0]["id"], 52);
            assert_eq!(part["next_feature_id"], 70);
            assert_eq!(part["parameters"], original["parameters"]);
            assert_eq!(worker_open(canonical).unwrap(), reply);
            let count = reply["mesh"]["indices"].as_array().unwrap().len() / 3;
            assert!((100..MAX_TRIANGLES).contains(&count));

            for profile in [
                ProfileInput::Polygon {
                    points: [[-20., -10.], [20., -10.], [20., 10.], [-20., 10.]],
                },
                ProfileInput::SketchV1 {
                    sketch: Box::new(rect_sketch(40., 20., None)),
                },
            ] {
                let request = Request {
                    version: 1,
                    action: Action::Extrude {
                        profile,
                        height: 5.,
                    },
                    document: Some(canonical.into()),
                    feature_id: Some(52),
                };
                assert_eq!(handle(request).unwrap_err(), SLOT_EDIT_BLOCK);
            }
            let submitted = Request {
                version: 1,
                action: Action::Extrude {
                    profile: serde_json::from_value(original["features"][0]["profile"].clone())
                        .unwrap(),
                    height: 5.,
                },
                document: None,
                feature_id: None,
            };
            assert_eq!(handle(submitted).unwrap_err(), RELATION_EDIT_BLOCK);
        }
    }

    #[test]
    fn slot_open_rejects_unowned_stale_and_out_of_scope_geometry() {
        let original: Value = serde_json::from_str(ORIENTED_SLOT).unwrap();
        const SKETCH: &str = "/features/0/profile/sketch";
        for (pointer, value) in [
            ("/features/0/at", json!([10., 0., 0.])),
            ("/features/0/enabled", json!(false)),
            (
                "/features/0/profile/sketch/plane/normal",
                json!([0., -1., 0.]),
            ),
            ("/features/0/profile/sketch/points/1/xy/0", json!(500.1)),
        ] {
            let mut source = original.clone();
            if let Some(field) = source.pointer_mut(pointer) {
                *field = value;
            } else {
                source["features"][0][pointer.rsplit('/').next().unwrap()] = value;
            }
            assert_eq!(
                worker_open(&source.to_string()).unwrap_err(),
                SLOT_OPEN_LIMIT
            );
        }
        let mut multiple = original.clone();
        multiple["features"].as_array_mut().unwrap().push(json!({
            "id":53, "type":"box", "size":[10.,11.,12.],
        }));
        assert_eq!(
            worker_open(&multiple.to_string()).unwrap_err(),
            SLOT_OPEN_LIMIT
        );

        let mut unowned = original.clone();
        unowned.pointer_mut(SKETCH).unwrap()["relations"]["items"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_eq!(
            worker_open(&unowned.to_string()).unwrap_err(),
            ARC_OPEN_LIMIT
        );

        let mut stale = original.clone();
        stale.pointer_mut(SKETCH).unwrap()["relations"]["items"][2]["slot"]["orientation"]["degrees"] =
            json!(31.);
        assert!(worker_open(&stale.to_string()).is_err());

        // All six saved anchors are below y=46.5, but the true 30° cap
        // sweeps to y=47. Do not open a false contact-free polygon preview.
        let mut wall = original.clone();
        let points = wall.pointer_mut(SKETCH).unwrap()["points"]
            .as_array_mut()
            .unwrap();
        assert!(
            points[4..]
                .iter()
                .all(|p| p["xy"][1].as_f64().unwrap() < 46.5)
        );
        for i in [2, 3] {
            points[i]["xy"][1] = json!(46.5);
        }
        assert!(worker_open(&wall.to_string()).is_err());
    }

    fn near_wall_slot(gap: f64, degrees: f64, center: [f64; 2]) -> String {
        let mut source: Value = serde_json::from_str(HORIZONTAL_SLOT).unwrap();
        let sketch = &mut source["features"][0]["profile"]["sketch"];
        let (sin, cos) = degrees.to_radians().sin_cos();
        let points = sketch["points"].as_array_mut().unwrap();
        for (i, point) in points.iter_mut().enumerate() {
            let x = if i == 0 || i == 3 {
                -5. - gap
            } else {
                point["xy"][0].as_f64().unwrap() - 20.
            };
            let y = point["xy"][1].as_f64().unwrap() - 20.;
            point["xy"] = json!([center[0] + x * cos - y * sin, center[1] + x * sin + y * cos]);
        }
        let corner = points[0]["xy"].clone();
        let relations = sketch["relations"]["items"].as_array_mut().unwrap();
        relations[1]["xy"] = corner;
        relations[2]["slot"]["left_center"] = json!(center);
        relations[2]["slot"]["orientation"] = json!({"mode":"driven","degrees":degrees});
        relations.remove(0);
        source.to_string()
    }

    fn native_slot_mesh(source: &str) -> (TriMesh, f64) {
        let mut bodies = Document::from_json(source).unwrap().build_bodies().unwrap();
        assert_eq!(bodies.len(), 1, "the native part is genuinely valid");
        let solid = bodies.remove(0).solid;
        (tessellate_mesh(&solid, 0.05).unwrap(), solid.volume())
    }

    #[test]
    fn slot_rejects_raw_fold_and_display_collapse_even_when_native_build_is_valid() {
        let oblique = near_wall_slot(0.00001, 5., [420., 420.]);
        let (mesh, volume) = native_slot_mesh(&oblique);
        let raw = slot_raw_positions(&mesh);
        let aggregate = check_mesh(&raw, &mesh.indices, Some(volume));
        assert!(aggregate.ok, "aggregate checks miss the actual face flips");
        assert_eq!(
            aggregate.welded_vertices + aggregate.triangles,
            aggregate.edges
        );
        assert!(!slot_face_orientation_ok(&mesh, &raw));
        assert!(!slot_mesh_ok(&mesh, volume));
        assert_eq!(worker_open(&oblique).unwrap_err(), SLOT_MESH_LIMIT);

        let collapse = near_wall_slot(0.0000011, 0., [0., 0.]);
        let (mesh, volume) = native_slot_mesh(&collapse);
        let raw = slot_raw_positions(&mesh);
        assert!(
            slot_face_orientation_ok(&mesh, &raw),
            "raw STL still separates the wall"
        );
        assert!(!slot_face_orientation_ok(
            &mesh,
            &slot_display_positions(&raw)
        ));
        assert!(!slot_mesh_ok(&mesh, volume));
        assert_eq!(worker_open(&collapse).unwrap_err(), SLOT_MESH_LIMIT);

        for control in [
            near_wall_slot(0.0001, 5., [420., 420.]),
            near_wall_slot(0.0001, 0., [0., 0.]),
        ] {
            let (mesh, volume) = native_slot_mesh(&control);
            assert!(slot_mesh_ok(&mesh, volume));
            let reply = worker_open(&control).unwrap();
            assert!(!reply["mesh"]["indices"].as_array().unwrap().is_empty());
        }
    }

    #[test]
    fn slot_admission_never_produces_a_file_it_cannot_reopen() {
        let example = |letter: &str, count: usize| {
            let mut source: Value = serde_json::from_str(ORIENTED_SLOT).unwrap();
            source["features"][0]["name"] = json!(letter.repeat(count));
            source.to_string()
        };
        let quote = char::from(34).to_string();
        for (letter, passing, over, escaped) in [
            ("a", 80_700, 82_100, false),
            (quote.as_str(), 22_500, 22_600, true),
        ] {
            let input = example(letter, over);
            assert!(input.len() <= MAX_WEB_FILE);
            assert!(slot_reopen_request_size(&input).unwrap() <= MAX_REQUEST);
            let canonical = Document::from_json(&input).unwrap().to_json().unwrap();
            if escaped {
                assert!(canonical.len() <= MAX_WEB_FILE);
                assert!(slot_reopen_request_size(&canonical).unwrap() > MAX_REQUEST);
            } else {
                assert!(canonical.len() > MAX_WEB_FILE);
                assert!(slot_reopen_request_size(&canonical).unwrap() <= MAX_REQUEST);
            }
            assert_eq!(worker_open(&input).unwrap_err(), SLOT_REOPEN_LIMIT);
            let response = worker_open(&example(letter, passing)).unwrap();
            let saved = response["document"].as_str().unwrap();
            assert!(saved.len() <= MAX_WEB_FILE);
            assert!(slot_reopen_request_size(saved).unwrap() <= MAX_REQUEST);
            assert_eq!(worker_open(saved).unwrap()["document"], saved);
        }
    }

    #[test]
    fn equal_length_opens_read_only_without_dropping_the_relation() {
        use qubite_cad::exact_sketch::relations::RelationEdit;
        let edits = [
            RelationEdit::AddEqualLength {
                first: CurveId(1),
                second: CurveId(2),
            },
            RelationEdit::AddLength {
                line: CurveId(1),
                mm: 40.,
            },
        ];
        let profile = rect_sketch(40., 40., None)
            .solve_relation_edits(&edits, &[])
            .unwrap();
        let part = json!({
            "schema_version": 2, "name": "Equal sides", "units": "mm",
            "next_feature_id": 16, "features": [{
                "id": 15, "type": "extrude", "height": 5.0,
                "profile": {"type": "sketch_v1", "sketch": profile}
            }]
        });
        let opened = open_document(&part.to_string()).unwrap();
        let reply = describe(&opened).unwrap();
        assert_eq!(reply["history"][0]["edit_blocked"], RELATION_EDIT_BLOCK);
        assert!(reply["history"][0]["rectangle"].is_null());
        let text = reply["document"].as_str().unwrap();
        let mut canonical: Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            canonical.pointer(MAIN_FEATURE).unwrap()["profile"],
            part["features"][0]["profile"]
        );
        assert_eq!(describe(&open_document(text).unwrap()).unwrap(), reply);
        assert_eq!(
            revise(Some(opened), rect_kind(40., 20., 4.), Some(15)).unwrap_err(),
            RELATION_EDIT_BLOCK
        );
        canonical.pointer_mut(MAIN_FEATURE).unwrap()["profile"]["sketch"]["points"][2]["xy"][1] =
            json!(19.);
        assert!(open_document(&canonical.to_string()).is_err());
    }

    #[test]
    fn tangent_minor_arc_is_read_only_and_reloads_without_repairing_stale_coordinates() {
        let source = json!({
            "schema_version":2, "name":"Line/arc tangent", "units":"mm",
            "next_feature_id":16, "features":[{"id":15,"type":"extrude","height":5.,
                "profile":{"type":"sketch_v1","sketch":{
                    "points":[{"id":9,"xy":[-18.,24.]},{"id":17,"xy":[0.,0.]},
                        {"id":28,"xy":[20.,-10.]},{"id":73,"xy":[40.,0.]}],
                    "outer":{"id":6,"curves":[
                        {"type":"line","id":41,"start":9,"end":17},
                        {"type":"arc","id":57,"start":17,"through":28,"end":73},
                        {"type":"line","id":89,"start":73,"end":9}
                    ]},
                    "relations":{"version":1,"next_relation_id":2,"items":[
                        {"type":"line_arc_tangent","id":1,"line":41,"arc":57,"vertex":17,"side":"right"}
                    ]}
                }}
            }]
        });
        let opened = open_document(&source.to_string()).unwrap();
        let reply = describe(&opened).unwrap();
        assert_eq!(reply["history"][0]["edit_blocked"], ARC_EDIT_BLOCK);
        assert!(reply["history"][0]["rectangle"].is_null());
        let text = reply["document"].as_str().unwrap();
        let mut canonical: Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            canonical.pointer(MAIN_FEATURE).unwrap()["profile"],
            source["features"][0]["profile"]
        );
        assert_eq!(describe(&open_document(text).unwrap()).unwrap(), reply);
        assert_eq!(
            revise(Some(opened), rect_kind(40., 20., 4.), Some(15)).unwrap_err(),
            ARC_EDIT_BLOCK
        );
        canonical.pointer_mut(MAIN_FEATURE).unwrap()["profile"]["sketch"]["points"][0]["xy"][1] =
            json!(23.5);
        assert!(open_document(&canonical.to_string()).is_err());
    }

    #[test]
    fn web_tangent_uses_the_same_open_minor_turn_boundary_as_the_native_solver() {
        // All dimensions stay inside the worker's documented geometric
        // budget. This lower-bound fixture previously passed this reader
        // but failed the native constraint-state calculation unchanged.
        let half = 0.3125_f64;
        let boundary = 0.001_f64;
        let source = |turn: f64, sag: f64| {
            json!({
                "schema_version":2, "name":"Near-flat tangent", "units":"mm",
                "next_feature_id":16, "features":[{"id":15,"type":"extrude","height":5.,
                    "profile":{"type":"sketch_v1","sketch":{
                        "points":[{"id":9,"xy":[-half * turn.cos(), half * turn.sin()]},
                            {"id":17,"xy":[0.,0.]},{"id":28,"xy":[half,-sag]},{"id":73,"xy":[2. * half,0.]}],
                        "outer":{"id":6,"curves":[
                            {"type":"line","id":41,"start":9,"end":17},
                            {"type":"arc","id":57,"start":17,"through":28,"end":73},
                            {"type":"line","id":89,"start":73,"end":9}
                        ]},
                        "relations":{"version":1,"next_relation_id":2,"items":[
                            {"type":"line_arc_tangent","id":1,"line":41,"arc":57,"vertex":17,"side":"right"}
                        ]}
                    }}
                }]
            })
        };
        let exact = source(boundary, 0.00015625001302083463);
        assert!(open_document(&exact.to_string()).is_err());
        let turn = boundary + 1e-8;
        let near = source(turn, half * (turn * 0.5).tan());
        let reply = describe(&open_document(&near.to_string()).unwrap()).unwrap();
        assert_eq!(reply["history"][0]["edit_blocked"], ARC_EDIT_BLOCK);
        let text = reply["document"].as_str().unwrap();
        let again = describe(&open_document(text).unwrap()).unwrap();
        let relation = |raw| {
            let v: Value = serde_json::from_str(raw).unwrap();
            v.pointer(MAIN_FEATURE).unwrap()["profile"]["sketch"]["relations"].clone()
        };
        assert_eq!(
            relation(text),
            relation(again["document"].as_str().unwrap())
        );
    }

    #[test]
    fn nonlinear_drivers_round_trip_through_worker_without_authoring() {
        // A 3–4–5 triangle, not a rectangle or an axis projection.
        // Numeric height keeps this profile inside the worker's documented
        // browser-open scope (named parameters require an editable rectangle).
        let part = json!({
            "schema_version": 2, "name": "Triangular spacer", "units": "mm",
            "next_feature_id": 16,
            "features": [{
                "id": 15, "type": "extrude", "height": 2.0,
                "profile": {"type": "sketch_v1", "sketch": {
                    "points": [
                        {"id": 11, "xy": [0.0, 0.0]},
                        {"id": 29, "xy": [3.0, 0.0]},
                        {"id": 37, "xy": [3.0, 4.0]}
                    ],
                    "outer": {"id": 4, "curves": [
                        {"type": "line", "id": 41, "start": 11, "end": 29},
                        {"type": "line", "id": 47, "start": 29, "end": 37},
                        {"type": "line", "id": 53, "start": 37, "end": 11}
                    ]},
                    "relations": {"version": 1, "next_relation_id": 3, "items": [
                        {"type": "length", "id": 1, "line": 53, "mm": 5.0},
                        {"type": "angle", "id": 2, "first": 41, "second": 53,
                            "vertex": 11, "signed_deg": 4.0_f64.atan2(3.0).to_degrees()}
                    ]}
                }}
            }]
        });
        let open = |text: &str| {
            handle(Request {
                version: 1,
                action: Action::Open,
                document: Some(text.into()),
                feature_id: None,
            })
        };
        let reply = open(&part.to_string()).unwrap();
        assert_eq!(reply["history"][0]["id"], 15);
        assert!(reply["history"][0]["rectangle"].is_null());
        assert_eq!(reply["history"][0]["edit_blocked"], RELATION_EDIT_BLOCK);
        assert!(!reply["mesh"]["indices"].as_array().unwrap().is_empty());

        let saved = reply["document"].as_str().unwrap();
        let canonical: Value = serde_json::from_str(saved).unwrap();
        let feature = canonical.pointer(MAIN_FEATURE).unwrap();
        assert_eq!(feature["profile"], part["features"][0]["profile"]);
        assert_eq!(open(saved).unwrap(), reply);

        // An otherwise valid rectangle cannot replace the constrained feature.
        let replacement = Request {
            version: 1,
            action: Action::Extrude {
                profile: ProfileInput::Polygon {
                    points: [[-4., -3.], [4., -3.], [4., 3.], [-4., 3.]],
                },
                height: 2.0,
            },
            document: Some(saved.into()),
            feature_id: Some(15),
        };
        assert_eq!(handle(replacement).unwrap_err(), RELATION_EDIT_BLOCK);

        let authoring = Request {
            version: 1,
            action: Action::Extrude {
                profile: ProfileInput::SketchV1 {
                    sketch: Box::new(
                        serde_json::from_value(feature["profile"]["sketch"].clone()).unwrap(),
                    ),
                },
                height: 2.0,
            },
            document: None,
            feature_id: None,
        };
        assert_eq!(handle(authoring).unwrap_err(), RELATION_EDIT_BLOCK);

        // Do not repair stale geometry or drop the length before returning mesh.
        for (index, key, value) in [(0, "mm", 5.00001), (1, "signed_deg", -53.13010235415598)] {
            let mut stale = canonical.clone();
            stale.pointer_mut(MAIN_FEATURE).unwrap()["profile"]["sketch"]["relations"]["items"]
                [index][key] = json!(value);
            assert!(open(&stale.to_string()).is_err());
        }
    }

    const CURVED: &str = include_str!("../web/test/fixtures/desktop-arc-part.json");

    fn open_curved(document: &str) -> Result<Value> {
        handle(Request {
            version: 1,
            action: Action::Open,
            document: Some(document.into()),
            feature_id: None,
        })
    }

    #[test]
    fn curved_documents_round_trip_without_converting_the_native_arc() {
        let reply = open_curved(CURVED).unwrap();
        assert_eq!(reply["history"][0]["id"], 15);
        assert!(reply["history"][0]["rectangle"].is_null());
        assert_eq!(reply["history"][0]["edit_blocked"], ARC_EDIT_BLOCK);
        let n = reply["mesh"]["indices"].as_array().unwrap().len() / 3;
        assert!((12..=MAX_TRIANGLES).contains(&n));
        let saved = reply["document"].as_str().unwrap();
        assert_eq!(open_curved(saved).unwrap(), reply);
        let original: Value = serde_json::from_str(CURVED).unwrap();
        let output: Value = serde_json::from_str(saved).unwrap();
        let feature = output.pointer(MAIN_FEATURE).unwrap();
        assert_eq!(feature["profile"], original["features"][0]["profile"]);
        assert_eq!(feature["height"], "thickness");
        assert_eq!(
            output["components"][0]["body"]["part"]["parameters"],
            original["parameters"]
        );
        assert_eq!(
            output["components"][0]["body"]["part"]["next_feature_id"],
            16
        );

        // Reopen the browser JSON with the native document loader, evaluate
        // the whole part and prove the STEP still carries a 30 mm surface.
        let native = Document::from_json(saved)
            .unwrap()
            .editable_root_part()
            .unwrap();
        let solid = native.evaluate().unwrap();
        let want = 5047.706475521559;
        assert!((solid.volume() - want).abs() < 1e-6);
        let dir = std::env::temp_dir().join(format!("web-curved-step-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("arched.step");
        qubite_cad::io::export_step(&solid, &path).unwrap();
        let step = std::fs::read_to_string(&path).unwrap();
        assert!(
            step.lines()
                .any(|l| l.contains("CYLINDRICAL_SURFACE") && l.contains("30."))
        );
        let bodies = qubite_cad::io::read_step(&mut std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(bodies.len(), 1);
        assert!((bodies[0].volume() - want).abs() < 1e-5);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn curved_view_cannot_author_or_replace_either_arc_profile() {
        let mut raw: Value = serde_json::from_str(CURVED).unwrap();
        for driver in [true, false] {
            if !driver {
                raw["features"][0]["profile"]["sketch"]
                    .as_object_mut()
                    .unwrap()
                    .remove("relations");
            }
            let source = raw.to_string();
            let reply = open_curved(&source).unwrap();
            assert!(reply["history"][0]["rectangle"].is_null());
            assert_eq!(reply["history"][0]["edit_blocked"], ARC_EDIT_BLOCK);

            let replace = Request {
                version: 1,
                action: Action::Extrude {
                    profile: ProfileInput::SketchV1 {
                        sketch: Box::new(rect_sketch(40., 24., None)),
                    },
                    height: 7.,
                },
                document: Some(source),
                feature_id: Some(15),
            };
            assert_eq!(handle(replace).unwrap_err(), ARC_EDIT_BLOCK);
            let mut draft = raw["features"][0]["profile"]["sketch"].clone();
            draft["points"][3]["xy"][1] = json!(-20.);
            let create = Request {
                version: 1,
                action: Action::Extrude {
                    profile: ProfileInput::SketchV1 {
                        sketch: serde_json::from_value(draft).unwrap(),
                    },
                    height: 7.,
                },
                document: None,
                feature_id: None,
            };
            assert!(handle(create).is_err());
        }
    }

    #[test]
    fn curved_view_rejects_stale_bad_geometry_and_over_budget_profiles() {
        let good: Value = serde_json::from_str(CURVED).unwrap();
        let invalid = |f: fn(&mut Value)| {
            let mut case = good.clone();
            f(&mut case);
            assert!(open_curved(&case.to_string()).is_err(), "{case}");
        };
        invalid(|v| {
            v["features"][0]["profile"]["sketch"]["relations"]["items"][3]["mm"] = json!(29.0)
        });
        invalid(|v| {
            v["features"][0]["profile"]["sketch"]["relations"]["items"][3]["side"] = json!("right")
        });
        invalid(|v| {
            v["features"][0]["profile"]["sketch"]["relations"]["items"][3]["arc"] = json!(203)
        });
        invalid(|v| {
            v["features"][0]["profile"]["sketch"]["outer"]["curves"][0]["through"] = json!(99)
        });
        invalid(|v| {
            let sketch = &mut v["features"][0]["profile"]["sketch"];
            sketch["relations"]["items"]
                .as_array_mut()
                .unwrap()
                .remove(0);
        });
        invalid(|v| {
            let sketch = &mut v["features"][0]["profile"]["sketch"];
            sketch.as_object_mut().unwrap().remove("relations");
            sketch["points"][1]["xy"] = json!([20., 0.]);
        });
        invalid(|v| {
            let sketch = &mut v["features"][0]["profile"]["sketch"];
            sketch.as_object_mut().unwrap().remove("relations");
            sketch["points"][1]["xy"] = json!([20., 30.]);
        });
        invalid(|v| v["features"][0]["at"] = json!([1., 0., 0.]));
        invalid(|v| v["features"][0]["on_plane"] = json!("xz"));
        invalid(|v| v["features"][0]["symmetric"] = json!(true));
        invalid(|v| v["features"][0]["opaque_metadata"] = json!({"keep": true}));
        invalid(|v| {
            v["features"].as_array_mut().unwrap().push(json!({
                "type":"box","id":31,"size":[10.,10.,10.]
            }))
        });

        // All sampled points are in bounds; the clockwise arc's unsampled
        // apex is not. Mirroring/reversing must not bypass the sweep check.
        let mut boundary = good.clone();
        let s = &mut boundary["features"][0]["profile"]["sketch"];
        s.as_object_mut().unwrap().remove("relations");
        let peak = 800.0_f64.sqrt() - 500.0_f64.sqrt();
        s["points"][0]["xy"] = json!([0., 493.]);
        s["points"][1]["xy"] = json!([10., 493. + peak]);
        s["points"][2]["xy"] = json!([40., 493.]);
        s["points"][3]["xy"] = json!([40., 473.]);
        s["points"][4]["xy"] = json!([0., 473.]);
        assert!(
            Part::from_json(&boundary.to_string())
                .unwrap()
                .evaluate()
                .is_ok()
        );
        assert_eq!(
            open_curved(&boundary.to_string()).unwrap_err(),
            ARC_OPEN_LIMIT
        );
        let s = &mut boundary["features"][0]["profile"]["sketch"];
        s["outer"]["curves"].as_array_mut().unwrap().reverse();
        for curve in s["outer"]["curves"].as_array_mut().unwrap() {
            let start = curve["start"].clone();
            curve["start"] = curve["end"].clone();
            curve["end"] = start;
        }
        assert!(
            Part::from_json(&boundary.to_string())
                .unwrap()
                .evaluate()
                .is_ok()
        );
        assert_eq!(
            open_curved(&boundary.to_string()).unwrap_err(),
            ARC_OPEN_LIMIT
        );
        for p in boundary["features"][0]["profile"]["sketch"]["points"]
            .as_array_mut()
            .unwrap()
        {
            p["xy"][1] = json!(-p["xy"][1].as_f64().unwrap());
        }
        assert!(
            Part::from_json(&boundary.to_string())
                .unwrap()
                .evaluate()
                .is_ok()
        );
        assert_eq!(
            open_curved(&boundary.to_string()).unwrap_err(),
            ARC_OPEN_LIMIT
        );
        for p in boundary["features"][0]["profile"]["sketch"]["points"]
            .as_array_mut()
            .unwrap()
        {
            p["xy"][1] = json!(p["xy"][1].as_f64().unwrap() + 1.);
        }
        assert!(open_curved(&boundary.to_string()).is_ok());
    }

    #[test]
    fn through_all_cut_is_never_downgraded_to_finite_in_web_worker() {
        let doc = json!({"schema_version":2,"name":"Stock","units":"mm","features":[
            {"type":"box","id":1,"size":[40,30,10]},
            {"type":"through_all_cut","id":2,"profile":{"type":"circle","radius":2},"direction":"both"}
        ]});
        assert!(
            Part::from_json(&doc.to_string())
                .unwrap()
                .evaluate()
                .is_ok()
        );
        assert!(
            open_curved(&doc.to_string())
                .unwrap_err()
                .contains("Сквозь всё")
        );
    }

    #[test]
    fn face_sketch_boss_never_loses_its_reference_in_web_worker() {
        let mut doc: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/located-rectangular-extrusion.json"
        ))
        .unwrap();
        let boss = json!({
            "type":"face_sketch_boss", "id":2, "height":1,
            "support":{"source_feature_id":1,"side":"z_max"},
            "profile":{"type":"sketch_v1","sketch":{"points":[{"id":1,"xy":[3,3]}],
                "outer":{"id":1,"curves":[{"type":"circle","id":1,"center":1,"radius":1}]}}}
        });
        doc["features"].as_array_mut().unwrap().push(boss);
        for enabled in [true, false] {
            doc["features"][1]["enabled"] = json!(enabled);
            assert!(
                open_curved(&doc.to_string())
                    .unwrap_err()
                    .contains("Эскиз на грани")
            );
        }
    }

    #[test]
    fn invalid_or_unknown_saved_relations_do_not_open_in_web_worker() {
        let mut original: Value = serde_json::from_str(SAVED).unwrap();
        original["components"][0]["body"]["part"]["parameters"]["drift"] = json!(1.);
        assert!(open_document(&original.to_string()).is_err());
        let mut original: Value = serde_json::from_str(SAVED).unwrap();
        original.pointer_mut(MAIN_FEATURE).unwrap()["profile"]["sketch"]["relations"]["version"] =
            json!(2);
        assert!(open_document(&original.to_string()).is_err());
    }
}

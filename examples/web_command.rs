//! Bounded, one-shot native CAD worker. Transport and permissions belong to the host.
use std::io::{self, Read};

use qubite_cad::{
    command_catalog::CommandId,
    document::{ComponentKind, Document},
    exact_sketch::{Anchor, Contour, Curve, CurveId, ExactSketch, LoopId, PointId, SketchPlane},
    io::tessellate_mesh,
    part::{Feature, FeatureKind, Mode, Part, Profile},
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_REQUEST: usize = 96 * 1024;
const MAX_FEATURES: usize = 24;
const MAX_PART_PARAMETERS: usize = 16;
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
    let ComponentKind::Part { part, .. } = &component.body else {
        return Err("Сборка пока не поддерживается.".into());
    };
    if part.features.is_empty() || part.features.len() > MAX_FEATURES || part.rollback.is_some() {
        return Err("История вне допуска web worker или перемотана.".into());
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

fn describe(doc: &Document) -> Result<Value> {
    let part = checked_part(doc)?;
    let history: Vec<Value> = part
        .features
        .iter()
        .map(|f| {
            let has_formula = part.feature_expression_source(f.id).is_some();
            let has_relations = f.kind.saved_sketch_relations().is_some();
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
            json!({
                "preserve_topology": preserve_topology,
                "id": f.id, "name":f.name.as_deref().unwrap_or(f.kind.display_name()),
                "kind": f.kind.type_name(),
                "rectangle": if has_formula || has_relations { None } else { rectangle },
                "exact": exact.is_some(),
                "circle": exact.and_then(|(_, circle)| circle),
                "edit_blocked": if has_relations {
                    Some(RELATION_EDIT_BLOCK)
                } else if has_formula && rectangle.is_some() {
                    Some(EXPRESSION_EDIT_BLOCK)
                } else {
                    None
                }
            })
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
    let document = doc.to_json().map_err(|e| e.to_string())?;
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

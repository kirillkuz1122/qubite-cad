//! Bounded, one-shot native CAD worker. Transport and permissions belong to the host.
use std::io::{self, Read};

use qubite_cad::{
    command_catalog::CommandId,
    document::{ComponentKind, Document},
    io::tessellate_mesh,
    part::{Feature, FeatureKind, Mode, Part, Profile},
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_REQUEST: usize = 96 * 1024;
const MAX_FEATURES: usize = 24;
const MAX_TRIANGLES: usize = 40_000;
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
    if !part.parameters.is_empty() || !doc.parameters().is_empty() {
        return Err("Именованные выражения пока не поддерживаются web worker.".into());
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
            _ => false,
        };
        if !supported {
            return Err(
                "Web worker читает только ограниченные Box и Polygon Extrude без внешних ресурсов."
                    .into(),
            );
        }
    }
    Ok(part)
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

fn revise(doc: Option<Document>, x: f64, y: f64, h: f64, id: Option<u32>) -> Result<Document> {
    if ![x, y, h].into_iter().all(extent_ok) {
        return Err("Размеры должны быть от 0,25 до 500 мм.".into());
    }
    let kind = rect_kind(x, y, h);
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
            if part.feature_expression_source(id).is_some() {
                return Err(EXPRESSION_EDIT_BLOCK.into());
            }
            let f = part
                .features
                .iter_mut()
                .find(|f| f.id == id)
                .ok_or("Операция не найдена в текущем документе.")?;
            if !f.enabled || own_rectangle(&f.kind).is_none() {
                return Err(
                    "Редактируется только прямоугольное выдавливание XY этого инструмента.".into(),
                );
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
            let rectangle = f.enabled.then(|| own_rectangle(&f.kind)).flatten();
            json!({
                "id": f.id, "name":f.name.as_deref().unwrap_or(f.kind.display_name()),
                "kind": f.kind.type_name(),
                "rectangle": if has_formula { None } else { rectangle },
                "edit_blocked": if has_formula && rectangle.is_some() {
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

fn handle(request: Request) -> Result<Value> {
    if request.version != 1 {
        return Err("Неподдерживаемая версия транспорта CAD.".into());
    }
    if matches!(request.action, Action::Describe) {
        let id = CommandId::SolidExtrude;
        return Ok(json!({"version":1,"commands":[id.definition()]}));
    }
    let doc = request
        .document
        .as_deref()
        .map(Document::from_json)
        .transpose()
        .map_err(|_| "Проект CAD не читается.")?;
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
            revise(doc, x, y, height, request.feature_id)?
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

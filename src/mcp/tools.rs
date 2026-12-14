//! Реестр инструментов MCP-сервера и их реализация.

use std::fs;
use std::path::{Path, PathBuf};

use qubite_cad::error::CadError;
use qubite_cad::io;
use qubite_cad::part::{Part, SCHEMA_VERSION, UNITS_MM};
use serde_json::{Map, Value, json};

use super::model::{
    E_CONFLICT, E_INTERNAL, E_IO, E_LIMIT, E_MODEL, E_NOT_FOUND, E_SCHEMA, MAX_FEATURES,
    MAX_NAME_LEN, PartDoc, ToolError, build_solid, cad_error_tool, feature_mode, feature_summary,
    feature_type_name, feature_value, geometry_value, parse_feature, part_value,
    validate_feature_value,
};
use super::render::{self, base64_encode};
use super::sandbox::MAX_MODEL_BYTES;
use super::server::Server;

/// Имена всех инструментов MVP.
pub const TOOL_NAMES: [&str; 15] = [
    "new_part",
    "open_part",
    "save_part",
    "add_feature",
    "list_features",
    "get_feature",
    "evaluate",
    "info",
    "validate",
    "export_step",
    "export_stl",
    "measure",
    "render_snapshot",
    "list_examples",
    "get_example",
];

/// Результат успешного вызова инструмента.
pub struct ToolOutput {
    /// `structuredContent`.
    pub structured: Value,
    /// Текст для `content[0]`.
    pub text: String,
    /// PNG для `content[1]` (mime, base64).
    pub image: Option<(String, String)>,
}

impl ToolOutput {
    /// Текстовый результат без картинки.
    pub fn ok(structured: Value) -> Self {
        let text = serde_json::to_string(&structured).unwrap_or_default();
        Self {
            structured,
            text,
            image: None,
        }
    }
}

/// Есть ли инструмент с таким именем.
pub fn is_known_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

// ==================== Схемы tools/list ====================

fn prop(kind: &str, description: &str) -> Value {
    json!({ "type": kind, "description": description })
}

fn part_id_prop() -> Value {
    prop("string", "Идентификатор открытой детали (p1, p2, …)")
}

fn path_prop(description: &str) -> Value {
    prop("string", description)
}

fn through_prop() -> Value {
    json!({
        "type": "integer",
        "minimum": 0,
        "description": "Индекс последней активной фичи (0-based включительно); без поля — все активные фичи",
    })
}

fn bool_prop(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}

fn schema_object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

fn feature_schema() -> Value {
    json!({
        "type": "object",
        "description": "Фича по serde-схеме part.json: type = box|cylinder|sphere|cone|extrude|sketch_extrude|revolve|fillet_all|chamfer_all|hole|shell|fillet_edges|chamfer_edges|linear_pattern|mirror. Длины в мм; at — центр (box/sphere) или центр основания (cylinder/cone/extrude/hole).",
        "properties": {
            "type": {
                "type": "string",
                "enum": [
                    "box", "cylinder", "sphere", "cone", "extrude",
                    "sketch_extrude", "revolve", "fillet_all", "chamfer_all",
                    "hole", "shell", "fillet_edges", "chamfer_edges",
                    "linear_pattern", "mirror"
                ]
            },
            "name": { "type": "string", "maxLength": 128 },
            "mode": { "type": "string", "enum": ["add", "cut", "intersect"] }
        },
        "required": ["type"]
    })
}

fn tool_entry(
    name: &str,
    title: &str,
    description: &str,
    input_schema: Value,
    read_only: bool,
    destructive: bool,
) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": input_schema,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
        }
    })
}

/// JSON-список инструментов для `tools/list` и `--dump-tools`.
pub fn list_tools() -> Vec<Value> {
    vec![
        tool_entry(
            "new_part",
            "Новая деталь",
            "Создать пустую деталь в памяти и получить part_id; файл ещё не создаётся.",
            schema_object(
                json!({
                    "name": { "type": "string", "maxLength": 128, "description": "Имя детали (по умолчанию untitled)" },
                    "path": path_prop("Будущий путь part.json относительно --root"),
                }),
                &[],
            ),
            false,
            false,
        ),
        tool_entry(
            "open_part",
            "Открыть деталь",
            "Открыть существующий part.json из sandbox и получить part_id; тот же путь даёт тот же part_id.",
            schema_object(
                json!({
                    "path": path_prop("Путь к part.json относительно --root"),
                    "reload": bool_prop("Перечитать файл с диска (по умолчанию false); грязный документ — E_CONFLICT"),
                }),
                &["path"],
            ),
            false,
            false,
        ),
        tool_entry(
            "save_part",
            "Сохранить деталь",
            "Атомарно записать текущую модель (полную историю фич) в part.json внутри --root.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "path": path_prop("Путь относительно --root (по умолчанию путь документа)"),
                    "overwrite": bool_prop("Перезаписать чужой существующий файл (по умолчанию false)"),
                }),
                &["part_id"],
            ),
            false,
            true,
        ),
        tool_entry(
            "add_feature",
            "Добавить фичу",
            "Добавить фичу и при check=true сразу проверить, что тело строится; при ошибке изменение откатывается.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "feature": feature_schema(),
                    "index": { "type": "integer", "minimum": 0, "description": "Позиция вставки (по умолчанию в конец)" },
                    "check": bool_prop("Проверить построение тела до применения (по умолчанию true)"),
                }),
                &["part_id", "feature"],
            ),
            false,
            false,
        ),
        tool_entry(
            "list_features",
            "Список фич",
            "Компактный список истории фич для планирования правок.",
            schema_object(json!({ "part_id": part_id_prop() }), &["part_id"]),
            true,
            false,
        ),
        tool_entry(
            "get_feature",
            "Получить фичу",
            "Полный JSON одной фичи по индексу (0-based).",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "index": { "type": "integer", "minimum": 0, "description": "Индекс фичи (0-based)" },
                }),
                &["part_id", "index"],
            ),
            true,
            false,
        ),
        tool_entry(
            "evaluate",
            "Построить тело",
            "Построить тело по активному префиксу фич и вернуть геометрию (объём, габариты, грани, рёбра).",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "through": through_prop(),
                }),
                &["part_id"],
            ),
            true,
            false,
        ),
        tool_entry(
            "info",
            "Информация о детали",
            "Метаданные документа и последний известный статус без обязательного пересчёта.",
            schema_object(json!({ "part_id": part_id_prop() }), &["part_id"]),
            true,
            false,
        ),
        tool_entry(
            "validate",
            "Проверить деталь",
            "Проверить схему и (опционально) геометрию, вернуть список проблем с путями и вердикт.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "geometry": bool_prop("Проверять построение тела (по умолчанию true)"),
                    "strict": bool_prop("Строгий режим: предупреждения становятся ошибками (по умолчанию false)"),
                }),
                &["part_id"],
            ),
            true,
            false,
        ),
        tool_entry(
            "export_step",
            "Экспорт STEP",
            "Записать STEP активного префикса детали (с обратной проверкой чтением).",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "path": path_prop("Куда записать STEP относительно --root"),
                    "through": through_prop(),
                    "overwrite": bool_prop("Перезаписать существующий файл (по умолчанию false)"),
                }),
                &["part_id", "path"],
            ),
            false,
            true,
        ),
        tool_entry(
            "export_stl",
            "Экспорт STL",
            "Записать бинарный STL с допуском триангуляции.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "path": path_prop("Куда записать STL относительно --root"),
                    "tolerance_mm": { "type": "number", "exclusiveMinimum": 0, "description": "Допуск триангуляции, мм (по умолчанию 0.05)" },
                    "binary": bool_prop("Бинарный STL (по умолчанию true; поддерживается только true)"),
                    "through": through_prop(),
                    "overwrite": bool_prop("Перезаписать существующий файл (по умолчанию false)"),
                }),
                &["part_id", "path"],
            ),
            false,
            true,
        ),
        tool_entry(
            "measure",
            "Измерить",
            "Геометрия детали, масса по плотности и расстояние между двумя точками.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "density_g_cm3": { "type": "number", "exclusiveMinimum": 0, "description": "Плотность материала, г/см³ (например 7.85 для стали)" },
                    "between": {
                        "type": "array",
                        "description": "Две точки [[x,y,z],[x,y,z]] для расстояния, мм",
                        "minItems": 2,
                        "maxItems": 2,
                    },
                    "through": through_prop(),
                }),
                &["part_id"],
            ),
            true,
            false,
        ),
        tool_entry(
            "render_snapshot",
            "Снимок детали",
            "PNG-превью с камеры (iso/front/top/right или своя камера); файл в <root>/.qc-mcp/previews/ и image в ответе.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "view": {
                        "description": "iso|front|top|right или {azimuth_deg,elevation_deg}",
                        "oneOf": [
                            { "type": "string", "enum": ["iso", "front", "top", "right"] },
                            {
                                "type": "object",
                                "properties": {
                                    "azimuth_deg": { "type": "number" },
                                    "elevation_deg": { "type": "number" }
                                },
                                "required": ["azimuth_deg", "elevation_deg"]
                            }
                        ]
                    },
                    "width": { "type": "integer", "minimum": 1, "maximum": 1600, "description": "Ширина PNG, по умолчанию 800" },
                    "height": { "type": "integer", "minimum": 1, "maximum": 1600, "description": "Высота PNG, по умолчанию 600" },
                    "through": through_prop(),
                }),
                &["part_id"],
            ),
            true,
            false,
        ),
        tool_entry(
            "list_examples",
            "Примеры",
            "Встроенные примеры деталей как стартовые точки и эталоны.",
            schema_object(
                json!({
                    "tag": { "type": "string", "description": "Фильтр по тегу (например flange, holes, plate)" },
                }),
                &[],
            ),
            true,
            false,
        ),
        tool_entry(
            "get_example",
            "Получить пример",
            "JSON встроенного примера; с open=true сразу открывает его как деталь.",
            schema_object(
                json!({
                    "name": { "type": "string", "description": "Имя примера из list_examples" },
                    "open": bool_prop("Открыть пример как документ и вернуть part_id (по умолчанию false)"),
                }),
                &["name"],
            ),
            true,
            false,
        ),
    ]
}

// ==================== Аргументы ====================

fn need_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, ToolError> {
    match obj.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text),
        Some(Value::String(_)) => {
            Err(ToolError::arg(format!("{key}: пустая строка")).with_path(format!("/{key}")))
        }
        Some(_) => {
            Err(ToolError::arg(format!("{key}: ожидается строка")).with_path(format!("/{key}")))
        }
        None => {
            Err(ToolError::arg(format!("{key}: обязательное поле")).with_path(format!("/{key}")))
        }
    }
}

fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => {
            Err(ToolError::arg(format!("{key}: ожидается строка")).with_path(format!("/{key}")))
        }
    }
}

fn opt_bool(obj: &Map<String, Value>, key: &str, default: bool) -> Result<bool, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => {
            Err(ToolError::arg(format!("{key}: ожидается true или false"))
                .with_path(format!("/{key}")))
        }
    }
}

fn opt_u32(obj: &Map<String, Value>, key: &str, default: u32) -> Result<u32, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .ok_or_else(|| {
                ToolError::arg(format!("{key}: ожидается целое неотрицательное число"))
                    .with_path(format!("/{key}"))
            }),
    }
}

fn opt_usize(obj: &Map<String, Value>, key: &str) -> Result<Option<usize>, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(|number| usize::try_from(number).ok())
            .unwrap_or(None)
            .map(Some)
            .ok_or_else(|| {
                ToolError::arg(format!("{key}: ожидается целое неотрицательное число"))
                    .with_path(format!("/{key}"))
            }),
    }
}

fn need_index(obj: &Map<String, Value>, key: &str) -> Result<usize, ToolError> {
    opt_usize(obj, key)?.ok_or_else(|| {
        ToolError::arg(format!("{key}: обязательное целое неотрицательное число"))
            .with_path(format!("/{key}"))
    })
}

fn opt_f64(obj: &Map<String, Value>, key: &str) -> Result<Option<f64>, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .map(Some)
            .ok_or_else(|| {
                ToolError::arg(format!("{key}: ожидается конечное число"))
                    .with_path(format!("/{key}"))
            }),
    }
}

// ==================== Общие помощники ====================

fn internal_error(message: &str) -> ToolError {
    ToolError::new(E_INTERNAL, message).with_retryable(false)
}

fn empty_part_error() -> ToolError {
    ToolError::new(E_MODEL, "деталь пуста: сначала добавьте фичу")
        .with_hint("вызовите add_feature с первой add-фичей")
        .with_retryable(false)
}

fn active_or_through(doc: &PartDoc, through: Option<usize>) -> Result<usize, ToolError> {
    match through {
        Some(last) => {
            let count = last + 1;
            if count > doc.part.features.len() {
                return Err(ToolError::arg(format!(
                    "through: индекс {last} вне диапазона фич (всего {})",
                    doc.part.features.len()
                ))
                .with_path("/through")
                .with_retryable(false));
            }
            Ok(count)
        }
        None => Ok(doc.active_count()),
    }
}

fn ensure_evaluated(doc: &mut PartDoc, count: usize) -> Result<(), ToolError> {
    if count == 0 {
        return Err(empty_part_error());
    }
    doc.ensure_solid(count)
}

fn parse_part_text(text: &str) -> Result<Part, ToolError> {
    Part::from_json(text).map_err(|err| match err {
        CadError::Json(source) => ToolError::new(
            E_SCHEMA,
            format!("не удалось разобрать part.json: {source}"),
        )
        .with_retryable(false),
        other => cad_error_tool(&other),
    })
}

fn extract_meta(text: &str) -> (Vec<Option<String>>, Option<Value>) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return (Vec::new(), None);
    };
    let names = value
        .get("features")
        .and_then(Value::as_array)
        .map(|features| {
            features
                .iter()
                .map(|feature| {
                    feature
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let material = value.get("material").cloned();
    (names, material)
}

fn open_result(doc: &PartDoc) -> Value {
    json!({
        "part_id": doc.id,
        "path": doc.rel_path,
        "name": doc.part.name,
        "units": doc.part.units,
        "feature_count": doc.part.features.len(),
        "active_through": doc.active_through(),
        "dirty": doc.dirty,
        "revision": doc.revision,
    })
}

fn check_name(name: &str) -> Result<(), ToolError> {
    if name.trim().is_empty() || name.chars().count() > MAX_NAME_LEN {
        return Err(ToolError::arg(format!(
            "name: ожидается непустое имя до {MAX_NAME_LEN} символов"
        ))
        .with_path("/name")
        .with_retryable(false));
    }
    Ok(())
}

// ==================== Инструменты ====================

fn tool_new_part(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let name = opt_str(obj, "name")?.unwrap_or("untitled");
    check_name(name)?;
    let (path, rel) = match opt_str(obj, "path")? {
        Some(raw) => {
            let (abs, rel) = server.sandbox.resolve(raw)?;
            (Some(abs), Some(rel))
        }
        None => (None, None),
    };
    let part = Part {
        schema_version: SCHEMA_VERSION,
        name: name.to_string(),
        units: UNITS_MM.to_string(),
        rollback: None,
        next_feature_id: 0,
        features: Vec::new(),
    };
    let part_id = server
        .store
        .insert(part, path, rel.clone(), Vec::new(), None)?;
    Ok(json!({
        "part_id": part_id,
        "name": name,
        "path": rel,
        "feature_count": 0,
        "revision": 0,
    }))
}

fn tool_open_part(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let raw = need_str(obj, "path")?;
    let reload = opt_bool(obj, "reload", false)?;
    let (abs, _) = server.sandbox.resolve(raw)?;

    let existing = server
        .store
        .find_by_path(&abs)
        .map(|doc| (doc.id.clone(), doc.dirty));
    if let Some((id, dirty)) = existing {
        if reload {
            if dirty {
                return Err(ToolError::new(
                    E_CONFLICT,
                    format!("документ {id} изменён (dirty): reload запрещён до сохранения"),
                )
                .with_hint("вызовите save_part или перезапустите сервер")
                .with_retryable(false));
            }
            let (_, _, text) = server.sandbox.read_text(raw, MAX_MODEL_BYTES)?;
            let part = parse_part_text(&text)?;
            let (names, material) = extract_meta(&text);
            let doc = server.store.get_mut(&id)?;
            doc.part = part;
            doc.feature_names = names;
            doc.sync_names();
            doc.material = material;
            doc.rollback = None;
            doc.revision += 1;
            doc.dirty = false;
            doc.cached = None;
            doc.cached_key = None;
            doc.last_error = None;
            doc.path_owned = true;
        }
        let doc = server.store.get(&id)?;
        return Ok(open_result(doc));
    }

    let (_, rel_text, text) = server.sandbox.read_text(raw, MAX_MODEL_BYTES)?;
    let part = parse_part_text(&text)?;
    let (names, material) = extract_meta(&text);
    let id = server
        .store
        .insert(part, Some(abs), Some(rel_text), names, material)?;
    let doc = server.store.get_mut(&id)?;
    doc.path_owned = true;
    let doc = server.store.get(&id)?;
    Ok(open_result(doc))
}

fn tool_save_part(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let overwrite = opt_bool(obj, "overwrite", false)?;
    let path_arg = opt_str(obj, "path")?.map(str::to_string);

    let (abs, rel, own, text, revision) = {
        let doc = server.store.get(&part_id)?;
        let (abs, rel) = match path_arg {
            Some(raw) => server.sandbox.resolve(&raw)?,
            None => match (&doc.path, &doc.rel_path) {
                (Some(abs), Some(rel)) => (abs.clone(), rel.clone()),
                _ => {
                    return Err(ToolError::arg(
                        "path: у детали нет пути — укажите path (например, \"out/part.json\")",
                    )
                    .with_path("/path")
                    .with_retryable(false));
                }
            },
        };
        let own = if doc.path_owned {
            doc.path.clone()
        } else {
            None
        };
        let value = part_value(doc);
        let text = serde_json::to_string_pretty(&value)
            .map_err(|err| internal_error(&format!("сериализация part.json: {err}")))?;
        (abs, rel, own, format!("{text}\n"), doc.revision)
    };

    server
        .sandbox
        .write_atomic(&abs, &rel, text.as_bytes(), overwrite, own.as_deref())?;
    let doc = server.store.get_mut(&part_id)?;
    doc.path = Some(abs);
    doc.rel_path = Some(rel.clone());
    doc.path_owned = true;
    doc.dirty = false;
    Ok(json!({
        "path": rel,
        "bytes": text.len(),
        "revision": revision,
        "dirty": false,
    }))
}

fn tool_add_feature(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let feature_json = obj
        .get("feature")
        .ok_or_else(|| ToolError::arg("feature: обязательное поле").with_path("/feature"))?;
    let index_arg = opt_usize(obj, "index")?;
    let check = opt_bool(obj, "check", true)?;

    let (mut feature, feature_name) = parse_feature(feature_json)?;
    let (len, rollback) = {
        let doc = server.store.get(&part_id)?;
        (doc.part.features.len(), doc.rollback)
    };
    // Новый id по тем же правилам, что в history::apply (монотонно, >= 1).
    let new_id = {
        let doc = server.store.get(&part_id)?;
        let max_id = doc.part.features.iter().map(|f| f.id).max().unwrap_or(0);
        doc.part.next_feature_id.max(max_id + 1).max(1)
    };
    feature.id = new_id;
    if feature.name.is_none() {
        feature.name = feature_name.clone();
    }
    if len >= MAX_FEATURES {
        return Err(ToolError::new(
            E_LIMIT,
            format!("в детали уже {len} фич — предел {MAX_FEATURES}"),
        )
        .with_retryable(false));
    }
    let index = index_arg.unwrap_or(len);
    if index > len {
        return Err(
            ToolError::arg(format!("index: {index} вне диапазона 0..={len}"))
                .with_path("/index")
                .with_retryable(false),
        );
    }

    let mut candidate_features = server.store.get(&part_id)?.part.features.clone();
    candidate_features.insert(index, feature.clone());
    let candidate = Part {
        schema_version: SCHEMA_VERSION,
        name: server.store.get(&part_id)?.part.name.clone(),
        units: UNITS_MM.to_string(),
        rollback: None,
        next_feature_id: new_id + 1,
        features: candidate_features,
    };

    let check_count = match rollback {
        Some(active) if index >= active => active,
        Some(active) => active + 1,
        None => candidate.features.len(),
    }
    .min(candidate.features.len());

    let solid = if check && check_count > 0 {
        let check_part = Part {
            schema_version: candidate.schema_version,
            name: candidate.name.clone(),
            units: candidate.units.clone(),
            rollback: None,
            next_feature_id: candidate.next_feature_id,
            features: candidate.features[..check_count].to_vec(),
        };
        match build_solid(&check_part) {
            Ok(solid) => Some(solid),
            Err(mut err) => {
                if err.feature_index.is_none() {
                    err.feature_index = Some(index);
                }
                err.retryable = Some(true);
                return Err(err);
            }
        }
    } else {
        None
    };
    let geometry = solid.as_ref().map(geometry_value);

    let doc = server.store.get_mut(&part_id)?;
    doc.part.features.insert(index, feature);
    doc.part.next_feature_id = doc.part.next_feature_id.max(new_id + 1);
    if doc.feature_names.len() < doc.part.features.len() - 1 {
        doc.feature_names.resize(doc.part.features.len() - 1, None);
    }
    doc.feature_names.insert(index, feature_name);
    doc.sync_names();
    doc.mark_dirty();
    let revision = doc.revision;
    let feature_count = doc.part.features.len();
    let active_through = doc.active_through();
    if let Some(solid) = solid
        && check_count == doc.active_count()
    {
        doc.cached = Some(solid);
        doc.cached_key = Some((revision, doc.active_count()));
    }
    let evaluation = match geometry {
        Some(geometry) => json!({ "ok": true, "geometry": geometry }),
        None if check => json!({ "ok": true }),
        None => json!({ "ok": true, "checked": false }),
    };
    Ok(json!({
        "index": index,
        "feature_count": feature_count,
        "active_through": active_through,
        "revision": revision,
        "evaluation": evaluation,
    }))
}

fn tool_list_features(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?;
    let doc = server.store.get(part_id)?;
    let active = doc.active_count();
    let features = doc
        .part
        .features
        .iter()
        .enumerate()
        .map(|(index, feature)| {
            let name = doc.feature_name(index);
            let mut map = Map::new();
            map.insert("index".to_string(), json!(index));
            map.insert("type".to_string(), json!(feature_type_name(feature)));
            if let Some(name) = name {
                map.insert("name".to_string(), json!(name));
            }
            if let Some(mode) = feature_mode(feature) {
                map.insert("mode".to_string(), json!(mode));
            }
            map.insert("active".to_string(), json!(index < active));
            map.insert("summary".to_string(), json!(feature_summary(feature, name)));
            Value::Object(map)
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "part_id": doc.id,
        "active_through": doc.active_through(),
        "features": features,
    }))
}

fn tool_get_feature(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?;
    let index = need_index(obj, "index")?;
    let doc = server.store.get(part_id)?;
    let feature = doc.part.features.get(index).ok_or_else(|| {
        ToolError::arg(format!(
            "index: фичи #{index} нет (всего {})",
            doc.part.features.len()
        ))
        .with_path("/index")
        .with_retryable(false)
    })?;
    let name = doc.feature_name(index);
    Ok(json!({
        "index": index,
        "active": index < doc.active_count(),
        "feature": feature_value(feature, name),
    }))
}

fn tool_evaluate(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let through = opt_usize(obj, "through")?;
    let doc = server.store.get_mut(&part_id)?;
    let count = active_or_through(doc, through)?;
    if count == 0 {
        return Err(empty_part_error());
    }
    let key = (doc.revision, count);
    let cached = doc.cached.is_some() && doc.cached_key == Some(key);
    doc.ensure_solid(count)?;
    let solid = doc
        .solid()
        .ok_or_else(|| internal_error("тело не построено после evaluate"))?;
    let geometry = geometry_value(solid);
    Ok(json!({
        "ok": true,
        "part_id": doc.id,
        "revision": doc.revision,
        "active_features": count,
        "geometry": geometry,
        "cached": cached,
    }))
}

fn tool_info(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?;
    let doc = server.store.get(part_id)?;
    let mut map = Map::new();
    map.insert("name".to_string(), json!(doc.part.name));
    map.insert("path".to_string(), json!(doc.rel_path));
    map.insert("units".to_string(), json!(doc.part.units));
    map.insert("schema_version".to_string(), json!(doc.part.schema_version));
    map.insert("feature_count".to_string(), json!(doc.part.features.len()));
    map.insert("active_through".to_string(), json!(doc.active_through()));
    map.insert("dirty".to_string(), json!(doc.dirty));
    map.insert("revision".to_string(), json!(doc.revision));
    map.insert("evaluated".to_string(), json!(doc.cached.is_some()));
    if let Some(solid) = doc.solid() {
        map.insert("geometry".to_string(), geometry_value(solid));
    }
    if let Some(last_error) = &doc.last_error {
        map.insert("last_error".to_string(), json!(last_error));
    }
    Ok(Value::Object(map))
}

fn problem(code: &str, severity: &str, path: &str, message: &str, hint: Option<&str>) -> Value {
    let mut map = Map::new();
    map.insert("code".to_string(), json!(code));
    map.insert("severity".to_string(), json!(severity));
    map.insert("path".to_string(), json!(path));
    map.insert("message".to_string(), json!(message));
    if let Some(hint) = hint {
        map.insert("hint".to_string(), json!(hint));
    }
    Value::Object(map)
}

fn tool_validate(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?;
    let check_geometry = opt_bool(obj, "geometry", true)?;
    let strict = opt_bool(obj, "strict", false)?;
    let doc = server.store.get(part_id)?;
    let mut problems: Vec<Value> = Vec::new();

    let name_severity = if strict { "error" } else { "warning" };
    if doc.part.name.trim().is_empty() {
        problems.push(problem(
            if strict { "E_NAME" } else { "W_NAME" },
            name_severity,
            "/name",
            "имя детали пустое",
            Some("задайте name при new_part"),
        ));
    }
    if doc.part.schema_version != SCHEMA_VERSION {
        problems.push(problem(
            "E_SCHEMA",
            "error",
            "/schema_version",
            &format!(
                "schema_version: поддерживается только {SCHEMA_VERSION}, получено {}",
                doc.part.schema_version
            ),
            None,
        ));
    }
    if doc.part.units != UNITS_MM {
        problems.push(problem(
            "E_UNITS",
            "error",
            "/units",
            &format!(
                "units: поддерживаются только миллиметры (\"{UNITS_MM}\"), получено \"{}\"",
                doc.part.units
            ),
            None,
        ));
    }
    if doc.part.features.is_empty() {
        problems.push(problem(
            if strict { "E_EMPTY" } else { "W_EMPTY" },
            if strict { "error" } else { "warning" },
            "/features",
            "деталь пуста — нет фич",
            Some("добавьте первую фичу через add_feature"),
        ));
    }
    for (index, feature) in doc.part.features.iter().enumerate() {
        let name = doc.feature_name(index);
        let value = feature_value(feature, name);
        if let Err(err) = validate_feature_value(&value) {
            let raw_path = err.path.unwrap_or_else(|| "/feature".to_string());
            let path = match raw_path.strip_prefix("/feature") {
                Some(rest) => format!("/features/{index}{rest}"),
                None => raw_path,
            };
            problems.push(problem(
                err.code,
                "error",
                &path,
                &err.message,
                err.hint.as_deref(),
            ));
        }
    }

    if check_geometry && !doc.part.features.is_empty() {
        let count = doc.active_count();
        let prefix = doc.prefix_part(count);
        if let Err(err) = build_solid(&prefix) {
            let path = match err.feature_index {
                Some(index) => format!("/features/{index}"),
                None => "/features".to_string(),
            };
            problems.push(problem(
                err.code,
                "error",
                &path,
                &err.message,
                err.hint.as_deref(),
            ));
        }
    }

    problems.sort_by(|left, right| {
        left["path"]
            .as_str()
            .unwrap_or("")
            .cmp(right["path"].as_str().unwrap_or(""))
    });
    let has_error = problems
        .iter()
        .any(|item| item["severity"].as_str() == Some("error"));
    let has_warning = problems
        .iter()
        .any(|item| item["severity"].as_str() == Some("warning"));
    let verdict = if has_error {
        "fail"
    } else if has_warning {
        "warning"
    } else {
        "ok"
    };
    Ok(json!({
        "ok": !has_error,
        "verdict": verdict,
        "problems": problems,
        "checked": { "schema": true, "geometry": check_geometry },
    }))
}

fn resolve_output(
    server: &Server,
    raw: &str,
    overwrite: bool,
) -> Result<(PathBuf, String), ToolError> {
    let (abs, rel) = server.sandbox.resolve(raw)?;
    server.sandbox.check_writable(&abs, &rel, overwrite, None)?;
    Ok((abs, rel))
}

fn file_size(path: &Path, rel: &str) -> Result<u64, ToolError> {
    fs::metadata(path).map(|meta| meta.len()).map_err(|source| {
        ToolError::new(E_IO, format!("не удалось прочитать размер {rel}: {source}"))
    })
}

fn tool_export_step(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let raw_path = need_str(obj, "path")?.to_string();
    let through = opt_usize(obj, "through")?;
    let overwrite = opt_bool(obj, "overwrite", false)?;
    let (abs, rel) = resolve_output(server, &raw_path, overwrite)?;

    let doc = server.store.get_mut(&part_id)?;
    let count = active_or_through(doc, through)?;
    ensure_evaluated(doc, count)?;
    let doc = server.store.get_mut(&part_id)?;
    let solid = doc
        .solid()
        .ok_or_else(|| internal_error("тело не построено перед export_step"))?;
    io::export_step(solid, &abs).map_err(|err| cad_error_tool(&err))?;
    let bytes = file_size(&abs, &rel)?;
    let geometry = geometry_value(solid);
    Ok(json!({
        "format": "step",
        "path": rel,
        "bytes": bytes,
        "geometry": geometry,
    }))
}

fn tool_export_stl(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let raw_path = need_str(obj, "path")?.to_string();
    let through = opt_usize(obj, "through")?;
    let overwrite = opt_bool(obj, "overwrite", false)?;
    let tolerance = opt_f64(obj, "tolerance_mm")?.unwrap_or(0.05);
    if tolerance <= 0.0 || !tolerance.is_finite() {
        return Err(
            ToolError::arg("tolerance_mm: ожидается положительное число")
                .with_path("/tolerance_mm")
                .with_retryable(false),
        );
    }
    let binary = opt_bool(obj, "binary", true)?;
    if !binary {
        return Err(
            ToolError::arg("binary=false: поддерживается только бинарный STL")
                .with_path("/binary")
                .with_hint("оставьте binary:true")
                .with_retryable(false),
        );
    }
    let (abs, rel) = resolve_output(server, &raw_path, overwrite)?;

    let doc = server.store.get_mut(&part_id)?;
    let count = active_or_through(doc, through)?;
    ensure_evaluated(doc, count)?;
    let doc = server.store.get_mut(&part_id)?;
    let solid = doc
        .solid()
        .ok_or_else(|| internal_error("тело не построено перед export_stl"))?;
    io::export_stl(solid, &abs, tolerance).map_err(|err| cad_error_tool(&err))?;
    let bytes = file_size(&abs, &rel)?;
    let triangles = if bytes >= 84 { (bytes - 84) / 50 } else { 0 };
    let geometry = geometry_value(solid);
    Ok(json!({
        "format": "stl",
        "path": rel,
        "bytes": bytes,
        "triangles": triangles,
        "tolerance_mm": tolerance,
        "geometry": geometry,
    }))
}

fn parse_between(value: &Value) -> Result<f64, ToolError> {
    let Some(pair) = value.as_array().filter(|array| array.len() == 2) else {
        return Err(
            ToolError::arg("between: ожидается две точки [[x,y,z],[x,y,z]]")
                .with_path("/between")
                .with_retryable(false),
        );
    };
    let mut points = [[0.0_f64; 3]; 2];
    for (index, point) in pair.iter().enumerate() {
        let Some(coords) = point.as_array().filter(|array| array.len() == 3) else {
            return Err(
                ToolError::arg(format!("between[{index}]: ожидается [x, y, z]"))
                    .with_path(format!("/between/{index}"))
                    .with_retryable(false),
            );
        };
        for (axis, raw) in coords.iter().enumerate() {
            let Some(num) = raw.as_f64().filter(|value| value.is_finite()) else {
                return Err(
                    ToolError::arg("between: координаты должны быть конечными числами")
                        .with_path(format!("/between/{index}/{axis}"))
                        .with_retryable(false),
                );
            };
            points[index][axis] = num;
        }
    }
    let dx = points[1][0] - points[0][0];
    let dy = points[1][1] - points[0][1];
    let dz = points[1][2] - points[0][2];
    Ok((dx * dx + dy * dy + dz * dz).sqrt())
}

fn tool_measure(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let through = opt_usize(obj, "through")?;
    let density = opt_f64(obj, "density_g_cm3")?;
    if let Some(value) = density
        && value <= 0.0
    {
        return Err(
            ToolError::arg("density_g_cm3: ожидается положительное число")
                .with_path("/density_g_cm3")
                .with_retryable(false),
        );
    }
    let distance = match obj.get("between") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_between(value)?),
    };
    let doc = server.store.get_mut(&part_id)?;
    let count = active_or_through(doc, through)?;
    ensure_evaluated(doc, count)?;
    let solid = doc
        .solid()
        .ok_or_else(|| internal_error("тело не построено перед measure"))?;
    let volume = solid.volume();
    let geometry = geometry_value(solid);
    let mut result = Map::new();
    result.insert("geometry".to_string(), geometry);
    if let Some(density) = density {
        result.insert("density_g_cm3".to_string(), json!(density));
        result.insert("mass_g".to_string(), json!(volume / 1000.0 * density));
    }
    if let Some(distance) = distance {
        result.insert("distance_mm".to_string(), json!(distance));
    }
    Ok(Value::Object(result))
}

fn tool_render_snapshot(
    server: &mut Server,
    obj: &Map<String, Value>,
) -> Result<ToolOutput, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let view = render::parse_view(obj.get("view"))?;
    let width = opt_u32(obj, "width", 800)?;
    let height = opt_u32(obj, "height", 600)?;
    render::check_size(width, height)?;
    let through = opt_usize(obj, "through")?;

    {
        let doc = server.store.get_mut(&part_id)?;
        let count = active_or_through(doc, through)?;
        ensure_evaluated(doc, count)?;
    }
    let (revision, preview_rel, abs) = {
        let doc = server.store.get(&part_id)?;
        let preview_rel = format!(".qc-mcp/previews/{}-{}.png", doc.id, doc.revision);
        let abs = server.sandbox.root().join(&preview_rel);
        (doc.revision, preview_rel, abs)
    };
    let (camera, bytes) = {
        let doc = server.store.get(&part_id)?;
        let solid = doc
            .solid()
            .ok_or_else(|| internal_error("тело не построено перед render_snapshot"))?;
        render::render_png(solid, &view, width, height, &abs)?
    };
    let structured = json!({
        "mime": "image/png",
        "path": preview_rel,
        "width": width,
        "height": height,
        "bytes": bytes.len(),
        "camera": {
            "eye": camera.eye,
            "target": camera.target,
            "up": camera.up,
        },
        "part_id": part_id,
        "revision": revision,
    });
    let text = serde_json::to_string(&structured).unwrap_or_default();
    Ok(ToolOutput {
        structured,
        text,
        image: Some(("image/png".to_string(), base64_encode(&bytes))),
    })
}

// ==================== Встроенные примеры ====================

struct Example {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    tags: &'static [&'static str],
    json: &'static str,
}

const EXAMPLES: &[Example] = &[
    Example {
        name: "cube",
        title: "Куб 20×20×20 мм",
        description: "Базовая призма 20 мм с центром в начале координат.",
        tags: &["primitive", "box"],
        json: include_str!("../../examples/parts/cube.json"),
    },
    Example {
        name: "flange",
        title: "Фланец Ø80×10 с 10 отверстиями",
        description: "Цилиндр Ø80×10, центральное отверстие Ø20 и 8 отверстий Ø6 на PCD 60.",
        tags: &["flange", "holes", "cylinder"],
        json: include_str!("../../examples/parts/flange.json"),
    },
    Example {
        name: "bracket",
        title: "Кронштейн 60×40×8",
        description: "Плита 60×40×8, стенка 8×40×50 и два сквозных отверстия Ø8.",
        tags: &["bracket", "holes", "box"],
        json: include_str!("../../examples/parts/bracket.json"),
    },
    Example {
        name: "rounded_block",
        title: "Блок 30³ со сквозным отверстием Ø12",
        description: "Куб 30×30×30 и сквозное цилиндрическое отверстие Ø12.",
        tags: &["block", "holes", "hole"],
        json: include_str!("../../examples/parts/rounded_block.json"),
    },
    Example {
        name: "l_beam",
        title: "Уголок L 4×3, длина 120 мм",
        description: "Выдавливание L-образного полигонального профиля на 120 мм.",
        tags: &["beam", "extrude", "profile"],
        json: include_str!("../../examples/parts/l_beam.json"),
    },
    Example {
        name: "plate_hole",
        title: "Пластина 80×60×2 с отверстием Ø30",
        description: "Extrude профиля plate: внешний контур и круглое отверстие.",
        tags: &["plate", "holes", "extrude"],
        json: include_str!("../../examples/parts/plate_hole.json"),
    },
    Example {
        name: "rounded_plate",
        title: "Пластина 100×60×10 со скруглением R3",
        description: "Плита 100×60×10 и скругление всех рёбер R3.",
        tags: &["plate", "rounded", "fillet"],
        json: include_str!("../../examples/parts/rounded_plate.json"),
    },
    Example {
        name: "flange_rounded",
        title: "Фланец с 10 отверстиями и скруглением R1.5",
        description: "Фланец из 11 фич с финальным скруглением всех рёбер R1.5.",
        tags: &["flange", "rounded", "holes", "fillet"],
        json: include_str!("../../examples/parts/flange_rounded.json"),
    },
];

fn example_feature_count(example: &Example) -> usize {
    serde_json::from_str::<Value>(example.json)
        .ok()
        .and_then(|value| {
            value
                .get("features")
                .and_then(Value::as_array)
                .map(Vec::len)
        })
        .unwrap_or(0)
}

fn tool_list_examples(_server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let tag = opt_str(obj, "tag")?;
    let examples = EXAMPLES
        .iter()
        .filter(|example| tag.is_none_or(|tag| example.tags.contains(&tag) || example.name == tag))
        .map(|example| {
            json!({
                "name": example.name,
                "title": example.title,
                "description": example.description,
                "feature_count": example_feature_count(example),
                "tags": example.tags,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({ "examples": examples }))
}

fn tool_get_example(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let name = need_str(obj, "name")?;
    let open = opt_bool(obj, "open", false)?;
    let example = EXAMPLES
        .iter()
        .find(|example| example.name == name)
        .ok_or_else(|| {
            ToolError::new(E_NOT_FOUND, format!("пример «{name}» не найден"))
                .with_hint("список примеров: list_examples")
                .with_retryable(false)
        })?;
    let part_json: Value = serde_json::from_str(example.json).map_err(|err| {
        internal_error(&format!("встроенный пример {} битый: {err}", example.name))
    })?;
    let mut result = Map::new();
    result.insert("name".to_string(), json!(example.name));
    result.insert("part".to_string(), part_json);
    if open {
        let part = parse_part_text(example.json)?;
        let (names, material) = extract_meta(example.json);
        let part_id = server.store.insert(part, None, None, names, material)?;
        result.insert("part_id".to_string(), json!(part_id));
    }
    Ok(Value::Object(result))
}

/// Вызывает инструмент по имени. `arguments` уже проверен на объект.
pub fn call_tool(
    server: &mut Server,
    name: &str,
    arguments: &Value,
) -> Result<ToolOutput, ToolError> {
    let Some(obj) = arguments.as_object() else {
        return Err(ToolError::arg("arguments: ожидается JSON-объект"));
    };
    match name {
        "new_part" => Ok(ToolOutput::ok(tool_new_part(server, obj)?)),
        "open_part" => Ok(ToolOutput::ok(tool_open_part(server, obj)?)),
        "save_part" => Ok(ToolOutput::ok(tool_save_part(server, obj)?)),
        "add_feature" => Ok(ToolOutput::ok(tool_add_feature(server, obj)?)),
        "list_features" => Ok(ToolOutput::ok(tool_list_features(server, obj)?)),
        "get_feature" => Ok(ToolOutput::ok(tool_get_feature(server, obj)?)),
        "evaluate" => Ok(ToolOutput::ok(tool_evaluate(server, obj)?)),
        "info" => Ok(ToolOutput::ok(tool_info(server, obj)?)),
        "validate" => Ok(ToolOutput::ok(tool_validate(server, obj)?)),
        "export_step" => Ok(ToolOutput::ok(tool_export_step(server, obj)?)),
        "export_stl" => Ok(ToolOutput::ok(tool_export_stl(server, obj)?)),
        "measure" => Ok(ToolOutput::ok(tool_measure(server, obj)?)),
        "render_snapshot" => tool_render_snapshot(server, obj),
        "list_examples" => Ok(ToolOutput::ok(tool_list_examples(server, obj)?)),
        "get_example" => Ok(ToolOutput::ok(tool_get_example(server, obj)?)),
        other => Err(
            ToolError::new(E_NOT_FOUND, format!("инструмент «{other}» не найден"))
                .with_hint("список инструментов: tools/list"),
        ),
    }
}

//! Реестр инструментов MCP-сервера и их реализация.

use std::fs;
use std::path::{Path, PathBuf};

use qubite_cad::Solid;
use qubite_cad::atomic::{LockError, PartLock};
use qubite_cad::document::{
    AssemblyEdit, AssemblyEditError, AssemblySession, Document, DocumentError, MAX_ASSEMBLY_EDITS,
};
use qubite_cad::error::CadError;
use qubite_cad::io;
use qubite_cad::materials;
use qubite_cad::part::{
    Feature, FeatureKind, Mode, ParamValue, Part, SCHEMA_VERSION, UNITS_MM, resolve_feature_value,
};
use qubite_cad::threemf;
use serde_json::{Map, Value, json};

use super::model::{
    E_CONFLICT, E_INTERNAL, E_IO, E_LIMIT, E_MODEL, E_NOT_FOUND, E_PATH, E_SCHEMA, E_STATE,
    MAX_FEATURES, MAX_NAME_LEN, PartDoc, ToolError, build_solid, cad_error_tool, content_hash,
    feature_mode, feature_summary, feature_type_name, feature_value, geometry_value, parse_feature,
    validate_feature_value,
};
use super::render::{self, base64_encode};
use super::sandbox::MAX_MODEL_BYTES;
use super::server::Server;

/// Имена всех инструментов MCP-сервера.
pub const TOOL_NAMES: [&str; 24] = [
    "new_part",
    "open_part",
    "save_part",
    "add_feature",
    "update_feature",
    "delete_feature",
    "reorder_feature",
    "freeze_feature",
    "set_parameters",
    "apply_edits",
    "list_features",
    "get_feature",
    "evaluate",
    "info",
    "validate",
    "export_step",
    "export_stl",
    "export_3mf",
    "measure",
    "render_snapshot",
    "list_examples",
    "get_example",
    "import_step",
    "assembly_edit",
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

fn expected_revision_prop() -> Value {
    json!({
        "type": "integer",
        "minimum": 0,
        "description": "Ожидаемая ревизия детали (из прошлого ответа); при расхождении — E_CONFLICT и правка не применяется. Синоним: if_revision",
    })
}

fn idempotency_key_prop() -> Value {
    json!({
        "type": "string",
        "maxLength": 256,
        "description": "Ключ идемпотентности: повторный вызов с тем же ключом в этой сессии вернёт сохранённый результат без повторного применения",
    })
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
        "description": "Фича по serde-схеме part.json: type = box|cylinder|sphere|cone|extrude|face_sketch_boss|through_all_cut|sketch_extrude|revolve|loft|sweep|coil|thread|scale|split|offset|step|text|rib|fillet_all|chamfer_all|hole|shell|fillet_edges|chamfer_edges|linear_pattern|circular_pattern|mirror. Длины в мм; at — центр (box/sphere) или центр основания (cylinder/cone/extrude/hole). face_sketch_boss: support из list_features(include_sketch_supports:true), локальный профиль sketch_v1 целиком внутри контура без касания краёв, height > 0 наружу. Координаты в мм: U=frame.x_axis, V=normal × U. Не задавайте mode, at или plane. through_all_cut: profile, direction (forward/reverse/both), at?, on_plane?; без фиксированной высоты. extrude принимает точный профиль sketch_v1 с аналитическими дугами и отверстиями (см. docs/EXACT-SKETCH.md). loft — тело по сечениям (sections: [{profile, at}]), sweep — профиль по траектории (profile, path, frame?), coil — пружина (radius, wire_radius, pitch, turns, at?, axis?, handedness?), thread — резьба (kind: external|internal, standard M3..M20 или M10x1.5, либо diameter+pitch; length, at?, axis?, handedness?, clearance?), text — плоская надпись шрифтом 5×7 (text, height, depth, at?, mode add|cut), rib — ребро жёсткости (start, end, thickness, height, mode), scale — масштаб тела (factor, center?), split — разрез плоскостью (point, normal, keep: positive|negative), offset — отступ всех граней (distance). step импортирует STEP-файл из sandbox (path относительно --root).",
        "properties": {
            "type": {
                "type": "string",
                "enum": [
                    "box", "cylinder", "sphere", "cone", "extrude", "face_sketch_boss", "through_all_cut",
                    "sketch_extrude", "revolve", "loft", "sweep", "coil",
                    "thread", "scale", "split", "offset", "step", "text", "rib",
                    "fillet_all", "chamfer_all", "hole", "shell",
                    "fillet_edges", "chamfer_edges", "linear_pattern", "circular_pattern", "mirror"
                ]
            },
            "name": { "type": "string", "maxLength": 128 },
            "mode": { "type": "string", "enum": ["add", "cut", "intersect"] },
            "support": {"type":"object", "description":"Семантическая грань одной поддерживаемой исходной экструзии, не индекс грани",
                "properties":{"source_feature_id":{"type":"integer","minimum":1,"maximum":u32::MAX},
                    "side":{"type":"string","enum":["x_min","x_max","y_min","y_max","z_min","z_max"]}},
                "required":["source_feature_id","side"],"additionalProperties": false},
            "direction": { "type":"string","enum":["forward","reverse","both"],"description":"through_all_cut: по нормали плоскости, против нормали или в обе стороны" }
        },
        "required": ["type"],
        "allOf":[{
            "if":{"properties":{"type":{"const":"face_sketch_boss"}},"required":["type"]},
            "then":{
                "required":["support","profile","height"],
                "properties":{
                    "height":{"oneOf":[{"type":"number","exclusiveMinimum":0,"maximum":1000000},{"type":"string","minLength":1}]},
                    "profile":{"type":"object","required":["type","sketch"],"additionalProperties":false,
                        "properties":{"type":{"const":"sketch_v1"}, "sketch":{"type":"object","not":{"required":["plane"]}}}}
                },
                "not":{"anyOf":[{"required":["mode"]},{"required":["at"]},{"required":["on_plane"]},{"required":["direction"]}]}
            }
        }]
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
                    "expected_revision": expected_revision_prop(),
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
                    "expected_revision": expected_revision_prop(),
                    "idempotency_key": idempotency_key_prop(),
                }),
                &["part_id", "feature"],
            ),
            false,
            false,
        ),
        tool_entry(
            "update_feature",
            "Изменить фичу",
            "Точечно изменить параметры фичи по JSON merge patch (без смены type) и при check=true проверить построение; при ошибке изменение откатывается.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "index": { "type": "integer", "minimum": 0, "description": "Индекс фичи (0-based)" },
                    "patch": {
                        "type": "object",
                        "description": "JSON merge patch полей фичи, например {\"radius\":5} или {\"mode\":\"cut\"}; поле type менять нельзя",
                    },
                    "check": bool_prop("Проверить построение префикса до применения (по умолчанию true)"),
                    "sketch_id": { "type": "string", "description": "Зарезервировано под подстановку SketchSpec (скетчи пока не поддерживаются)" },
                    "expected_revision": expected_revision_prop(),
                }),
                &["part_id", "index", "patch"],
            ),
            false,
            true,
        ),
        tool_entry(
            "delete_feature",
            "Удалить фичу",
            "Удалить фичу из истории; последнюю фичу удалить нельзя, первая оставшаяся должна быть add; при ошибке фича остаётся на месте.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "index": { "type": "integer", "minimum": 0, "description": "Индекс удаляемой фичи (0-based)" },
                    "check": bool_prop("Проверить построение префикса до применения (по умолчанию true)"),
                    "expected_revision": expected_revision_prop(),
                }),
                &["part_id", "index"],
            ),
            false,
            true,
        ),
        tool_entry(
            "reorder_feature",
            "Переставить фичу",
            "Переставить фичу из from в to (итоговый индекс); порядок применения и есть параметрика, первая фича должна остаться add; при ошибке порядок не меняется.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "from": { "type": "integer", "minimum": 0, "description": "Текущий индекс фичи (0-based)" },
                    "to": { "type": "integer", "minimum": 0, "description": "Новый индекс фичи в итоговом списке (0-based)" },
                    "check": bool_prop("Проверить построение префикса до применения (по умолчанию true)"),
                    "expected_revision": expected_revision_prop(),
                }),
                &["part_id", "from", "to"],
            ),
            false,
            false,
        ),
        tool_entry(
            "freeze_feature",
            "Заморозить историю",
            "Rollback-бар: считать активными только первые N фич (through — сколько первых фич активно, 0..=len); null снимает ограничение; история и файл не меняются.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "through": {
                        "type": ["integer", "null"],
                        "minimum": 0,
                        "description": "Сколько первых фич считать активными (0 — ничего, len — все); null — снять ограничение",
                    },
                    "evaluate": bool_prop("Построить активный префикс и вернуть геометрию (по умолчанию true)"),
                    "expected_revision": expected_revision_prop(),
                }),
                &["part_id"],
            ),
            false,
            false,
        ),
        tool_entry(
            "set_parameters",
            "Задать параметры",
            "Задать/обновить именованные параметры детали (число или строка-выражение; остальные параметры сохраняются), пересчитать выражения в фичах и проверить построение тела.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "parameters": {
                        "type": "object",
                        "description": "Имя параметра → число или строка-выражение, например {\"width\": 120, \"hole\": \"width/4\"}",
                        "additionalProperties": { "type": ["number", "string"] },
                    },
                    "evaluate": bool_prop("Проверить построение тела после изменения (по умолчанию true)"),
                    "expected_revision": expected_revision_prop(),
                }),
                &["part_id", "parameters"],
            ),
            false,
            true,
        ),
        tool_entry(
            "apply_edits",
            "Пакет правок",
            "Атомарно применить пакет правок (add_feature/update_feature/delete_feature/reorder_feature/freeze_feature/set_parameters): всё или ничего, при ошибке модель откатывается к исходной; поддерживает expected_revision и idempotency_key.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "expected_revision": expected_revision_prop(),
                    "idempotency_key": idempotency_key_prop(),
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Правки по порядку; каждая — объект с op = add_feature|update_feature|delete_feature|reorder_feature|freeze_feature|set_parameters и полями этой операции (без part_id)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": {
                                    "type": "string",
                                    "enum": [
                                        "add_feature", "update_feature", "delete_feature",
                                        "reorder_feature", "freeze_feature", "set_parameters"
                                    ]
                                }
                            },
                            "required": ["op"]
                        }
                    }
                }),
                &["part_id", "edits"],
            ),
            false,
            true,
        ),
        tool_entry(
            "list_features",
            "Список фич",
            "История со стабильными id. Запросите include_sketch_supports для шести проверенных сторон одиночного прямоугольного выдавливания XY и локальных координат. Пустой список означает, что подтверждённых опор нет.",
            schema_object(
                json!({ "part_id": part_id_prop(), "include_sketch_supports":{"type":"boolean","default":false} }),
                &["part_id"],
            ),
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
            "export_3mf",
            "Экспорт 3MF",
            "Записать 3MF активного префикса детали (OPC/ZIP) для слайсеров, с необязательными копиями на полке.",
            schema_object(
                json!({
                    "part_id": part_id_prop(),
                    "path": path_prop("Куда записать 3MF относительно --root"),
                    "tolerance_mm": { "type": "number", "exclusiveMinimum": 0, "description": "Допуск триангуляции, мм (по умолчанию 0.05)" },
                    "parts": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "Число копий детали в файле (по умолчанию 1)" },
                    "spacing": { "type": "number", "minimum": 0, "description": "Зазор между копиями, мм (по умолчанию 5)" },
                    "place_on_bed": bool_prop("Опустить копии на z=0 (по умолчанию false)"),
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
        tool_entry(
            "import_step",
            "Импорт STEP",
            "Импортировать STEP-файл из sandbox как готовое тело без истории и получить part_id; возвращает объём и габариты.",
            schema_object(
                json!({
                    "path": path_prop("Путь к STEP-файлу относительно --root"),
                    "name": { "type": "string", "maxLength": 128, "description": "Имя детали (по умолчанию — имя файла STEP)" },
                }),
                &["path"],
            ),
            false,
            false,
        ),
        tool_entry(
            "assembly_edit",
            "Правка размещений сборки",
            "Inspect or edit an inline .qcad.json assembly snapshot. Returns updated document and world transforms; never loads files or builds geometry. Undo/redo apply only to edits in this batch.",
            assembly_schema(),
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

/// Опциональная ожидаемая ревизия: `expected_revision` или его синоним `if_revision`.
fn opt_expected_revision(
    obj: &Map<String, Value>,
) -> Result<Option<(u64, &'static str)>, ToolError> {
    for key in ["expected_revision", "if_revision"] {
        match obj.get(key) {
            None | Some(Value::Null) => continue,
            Some(value) => {
                let Some(number) = value.as_u64() else {
                    return Err(ToolError::arg(format!(
                        "{key}: ожидается целое неотрицательное число"
                    ))
                    .with_path(format!("/{key}"))
                    .with_retryable(false));
                };
                return Ok(Some((number, key)));
            }
        }
    }
    Ok(None)
}

/// Сверяет ожидаемую ревизию с текущей ревизией документа.
fn check_expected_revision(
    doc: &PartDoc,
    expected: Option<&(u64, &'static str)>,
) -> Result<(), ToolError> {
    let Some((expected, field)) = expected else {
        return Ok(());
    };
    if *expected != doc.revision {
        return Err(ToolError::new(
            E_CONFLICT,
            format!(
                "файл изменён другим процессом — перечитайте: ожидалась ревизия {expected}, текущая {}",
                doc.revision
            ),
        )
        .with_path(format!("/{field}"))
        .with_hint("вызовите info или open_part и повторите операцию с актуальной revision")
        .with_retryable(false));
    }
    Ok(())
}

/// Опциональный ключ идемпотентности (непустая строка до 256 символов).
fn opt_idempotency_key<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, ToolError> {
    match opt_str(obj, key)? {
        None => Ok(None),
        Some("") => Err(ToolError::arg(format!("{key}: пустая строка"))
            .with_path(format!("/{key}"))
            .with_retryable(false)),
        Some(text) if text.chars().count() > 256 => Err(ToolError::new(
            E_LIMIT,
            format!("{key}: длиннее 256 символов"),
        )
        .with_path(format!("/{key}"))
        .with_retryable(false)),
        Some(text) => Ok(Some(text)),
    }
}

/// Ошибка захвата lock-файла → доменная ошибка инструмента.
fn lock_to_tool_error(err: LockError) -> ToolError {
    match err {
        LockError::Busy { .. } => ToolError::new(
            E_CONFLICT,
            format!("{err} — дождитесь завершения другой операции или повторите позже"),
        )
        .with_hint("устаревший part.json.lock от мёртвого процесса удаляется автоматически; проверьте `qc doctor`")
        .with_retryable(true),
        LockError::Io { path, source } => ToolError::new(
            E_IO,
            format!("не удалось взять блокировку {}: {source}", path.display()),
        )
        .with_retryable(true),
    }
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

// ==================== Помощники правки истории ====================

/// Нормализует rollback-границу к длине истории: `Some(len)` → `None`.
fn normalize_rollback(rollback: Option<usize>, len: usize) -> Option<usize> {
    rollback
        .map(|value| value.min(len))
        .filter(|value| *value < len)
}

fn mode_text(mode: Mode) -> &'static str {
    match mode {
        Mode::Add => "add",
        Mode::Cut => "cut",
        Mode::Intersect => "intersect",
    }
}

/// Проверяет, что первая активная фича — примитив режима add (не cut/fillet).
fn check_first_feature(features: &[Feature]) -> Result<(), ToolError> {
    let Some((index, feature)) = features
        .iter()
        .enumerate()
        .find(|(_, feature)| feature.enabled)
    else {
        return Err(ToolError::new(
            E_MODEL,
            "в истории не осталось активных фич: первая фича должна быть add",
        )
        .with_hint("включите фичу или добавьте примитив с mode:add")
        .with_retryable(false));
    };
    if feature.kind.is_body_operation() {
        return Err(ToolError::new(
            E_MODEL,
            format!(
                "фича #{index} ({}) не может быть первой: первая фича должна быть примитивом с mode:add",
                feature.kind.type_name()
            ),
        )
        .with_feature_index(index)
        .with_hint("поставьте первой фичу режима add")
        .with_retryable(false));
    }
    match feature.kind.mode() {
        Some(Mode::Add) => Ok(()),
        Some(mode) => Err(ToolError::new(
            E_MODEL,
            format!(
                "первая активная фича #{index} ({}) имеет режим {}: нужна фича с mode:add",
                feature.kind.type_name(),
                mode_text(mode)
            ),
        )
        .with_feature_index(index)
        .with_hint("переставьте add-фичу в начало или добавьте её первой")
        .with_retryable(false)),
        None => Err(ToolError::new(
            E_MODEL,
            format!(
                "фича #{index} ({}) не может быть первой: нужна фича с mode:add",
                feature.kind.type_name()
            ),
        )
        .with_feature_index(index)
        .with_retryable(false)),
    }
}

/// Новая деталь с тем же именем/схемой/rollback и заданной историей.
fn make_part(base: &Part, features: Vec<Feature>, rollback: Option<usize>) -> Part {
    Part {
        schema_version: base.schema_version,
        name: base.name.clone(),
        units: base.units.clone(),
        parameters: base.parameters.clone(),
        material: base.material.clone(),
        rollback,
        next_feature_id: base.next_feature_id,
        features,
        expression_sources: base.expression_sources.clone(),
        base_dir: base.base_dir.clone(),
    }
}

/// Префикс детали из первых `count` фич (без rollback).
fn part_prefix(part: &Part, count: usize) -> Part {
    let count = count.min(part.features.len());
    Part {
        features: part.features[..count].to_vec(),
        rollback: None,
        ..part.clone()
    }
}

// A face attachment writes a semantic dependency, not a sampled world
// plane. Refuse mutations that would invalidate an active attachment even
// when optional general geometry checking is disabled by the caller.
fn has_face_attachment(part: &Part, count: usize) -> bool {
    part.features
        .iter()
        .take(count)
        .any(|feature| feature.enabled && matches!(feature.kind, FeatureKind::FaceSketchBoss(_)))
}

fn validate_active_face_attachments(part: &Part) -> Result<(), ToolError> {
    if has_face_attachment(part, part.built_count()) {
        build_solid(part)?;
    }
    Ok(())
}

/// Строит префикс, если проверка включена и он не пуст.
fn checked_solid(part: &Part, count: usize, check: bool) -> Result<Option<Solid>, ToolError> {
    if count > 0 && (check || has_face_attachment(part, count)) {
        build_solid(&part_prefix(part, count)).map(Some)
    } else {
        Ok(None)
    }
}

fn evaluation_value(solid: Option<&Solid>, checked: bool) -> Value {
    match solid {
        Some(solid) => json!({ "ok": true, "geometry": geometry_value(solid) }),
        None => json!({ "ok": true, "checked": checked }),
    }
}

/// JSON merge patch (объекты сливаются рекурсивно, `null` удаляет ключ).
fn merge_json(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                if value.is_null() {
                    base_map.remove(key);
                } else if let Some(existing) = base_map.get_mut(key) {
                    merge_json(existing, value);
                } else {
                    base_map.insert(key.clone(), value.clone());
                }
            }
        }
        (base, patch) => *base = patch.clone(),
    }
}

fn remap_patch_error(mut err: ToolError) -> ToolError {
    if let Some(path) = err.path.take() {
        err.path = Some(match path.strip_prefix("/feature") {
            Some(rest) => format!("/patch{rest}"),
            None => path,
        });
    }
    err.retryable = Some(false);
    err
}

fn parse_part_text(text: &str) -> Result<Part, ToolError> {
    let part = Part::from_json(text).map_err(|err| match err {
        CadError::Json(source) => ToolError::new(
            E_SCHEMA,
            format!("не удалось разобрать part.json: {source}"),
        )
        .with_retryable(false),
        other => cad_error_tool(&other),
    })?;
    if part.features.len() > MAX_FEATURES {
        return Err(ToolError::new(
            E_LIMIT,
            format!(
                "в детали {} фич — предел {MAX_FEATURES}",
                part.features.len()
            ),
        )
        .with_retryable(false));
    }
    Ok(part)
}

fn extract_material(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text)
        .ok()?
        .get("material")
        .cloned()
}

/// Лексический относительный путь от каталога `from` к пути `to`.
fn lexical_relative(from: &Path, to: &Path) -> String {
    let from_parts: Vec<_> = from.components().collect();
    let to_parts: Vec<_> = to.components().collect();
    let common = from_parts
        .iter()
        .zip(&to_parts)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for _ in common..from_parts.len() {
        relative.push("..");
    }
    for component in &to_parts[common..] {
        relative.push(component.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    relative.to_string_lossy().into_owned()
}

/// Проверяет, что STEP-файл внутри sandbox существует, это обычный файл и
/// не превышает лимит размера. Сообщения не раскрывают существование файлов
/// вне root: путь `rel` уже нормализован относительно sandbox.
fn check_step_file(abs: &Path, rel: &str, field: &str) -> Result<(), ToolError> {
    let meta = fs::metadata(abs).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            ToolError::new(E_NOT_FOUND, format!("файл STEP не найден: {rel}"))
                .with_path(field)
                .with_hint("путь указывается относительно --root")
                .with_retryable(false)
        } else {
            ToolError::new(
                E_IO,
                format!("не удалось прочитать STEP-файл {rel}: {source}"),
            )
            .with_path(field)
        }
    })?;
    if !meta.is_file() {
        return Err(
            ToolError::new(E_PATH, format!("{rel}: ожидается обычный файл")).with_path(field),
        );
    }
    if meta.len() > MAX_STEP_BYTES {
        return Err(ToolError::new(
            E_LIMIT,
            format!(
                "{rel}: STEP больше предела {MAX_STEP_BYTES} байт ({} байт)",
                meta.len()
            ),
        )
        .with_path(field)
        .with_retryable(false));
    }
    Ok(())
}

/// Проверяет путь STEP, уже сохранённый в фиче детали: путь относительный,
/// отсчитывается от `base_dir` (каталога `part.json`) и не выходит из root.
fn validate_stored_step_path(
    server: &Server,
    base_dir: &Path,
    path: &str,
    field: &str,
) -> Result<(), ToolError> {
    let (abs, rel) = server.sandbox.resolve_from(base_dir, path)?;
    check_step_file(&abs, &rel, field)
}

/// Проверяет все step-фичи загруженной детали до открытия документа.
fn validate_loaded_step_features(
    server: &Server,
    part: &Part,
    base_dir: &Path,
) -> Result<(), ToolError> {
    for (index, feature) in part.features.iter().enumerate() {
        if let FeatureKind::Step { path, .. } = &feature.kind {
            validate_stored_step_path(server, base_dir, path, &format!("/features/{index}/path"))?;
        }
    }
    Ok(())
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
    let base_dir = Some(
        path.as_ref()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| server.sandbox.root().to_path_buf()),
    );
    let part = Part {
        schema_version: SCHEMA_VERSION,
        name: name.to_string(),
        units: UNITS_MM.to_string(),
        parameters: std::collections::BTreeMap::new(),
        material: None,
        rollback: None,
        next_feature_id: 0,
        features: Vec::new(),
        expression_sources: std::collections::BTreeMap::new(),
        base_dir,
    };
    let part_id = server.store.insert(part, path, rel.clone(), None)?;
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
            let mut part = parse_part_text(&text)?;
            let base_dir = abs
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| server.sandbox.root().to_path_buf());
            validate_loaded_step_features(server, &part, &base_dir)?;
            part.base_dir = Some(base_dir);
            validate_active_face_attachments(&part)?;
            let material = extract_material(&text);
            let hash = content_hash(text.as_bytes());
            let doc = server.store.get_mut(&id)?;
            doc.part = part;
            doc.material = material;
            doc.revision += 1;
            doc.dirty = false;
            doc.cached = None;
            doc.cached_key = None;
            doc.last_error = None;
            doc.path_owned = true;
            doc.disk_hash = Some(hash);
        }
        let doc = server.store.get(&id)?;
        return Ok(open_result(doc));
    }

    let (_, rel_text, text) = server.sandbox.read_text(raw, MAX_MODEL_BYTES)?;
    let mut part = parse_part_text(&text)?;
    let base_dir = abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| server.sandbox.root().to_path_buf());
    validate_loaded_step_features(server, &part, &base_dir)?;
    part.base_dir = Some(base_dir);
    validate_active_face_attachments(&part)?;
    let material = extract_material(&text);
    let hash = content_hash(text.as_bytes());
    let id = server
        .store
        .insert(part, Some(abs), Some(rel_text), material)?;
    let doc = server.store.get_mut(&id)?;
    doc.path_owned = true;
    doc.disk_hash = Some(hash);
    let doc = server.store.get(&id)?;
    Ok(open_result(doc))
}

fn tool_save_part(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let overwrite = opt_bool(obj, "overwrite", false)?;
    let path_arg = opt_str(obj, "path")?.map(str::to_string);
    let expected = opt_expected_revision(obj)?;

    let (abs, rel, own, text, _revision, new_base, saved_part, known_hash) = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        if doc.part.features.is_empty() {
            return Err(ToolError::new(
                E_STATE,
                "нельзя сохранить пустую деталь: в истории нет фич",
            )
            .with_hint("добавьте первую фичу через add_feature")
            .with_retryable(false));
        }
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
        let known_hash = if doc.path.as_deref() == Some(abs.as_path()) {
            doc.disk_hash
        } else {
            None
        };
        let new_base = abs.parent().map(Path::to_path_buf);
        let mut saved_part = doc.part.clone();
        if let Some(dir) = &new_base {
            saved_part.rebase_step_paths(dir);
        }
        validate_active_face_attachments(&saved_part)?;
        let mut value = saved_part
            .to_value()
            .map_err(|err| internal_error(&format!("сериализация part.json: {err}")))?;
        if let (Some(map), Some(material)) = (value.as_object_mut(), &doc.material) {
            map.insert("material".to_string(), material.clone());
        }
        let text = serde_json::to_string_pretty(&value)
            .map_err(|err| internal_error(&format!("сериализация part.json: {err}")))?;
        (
            abs,
            rel,
            own,
            format!("{text}\n"),
            doc.revision,
            new_base,
            saved_part,
            known_hash,
        )
    };

    // Взаимное исключение с CLI (`part.json.lock`): lock держим от сверки
    // файла на диске до атомарной записи.
    if let Some(parent) = abs.parent() {
        fs::create_dir_all(parent).map_err(|source| {
            ToolError::new(
                E_IO,
                format!("не удалось создать каталог для {rel}: {source}"),
            )
            .with_path("/path")
        })?;
    }
    let lock = PartLock::acquire(&abs).map_err(lock_to_tool_error)?;
    if let Some(expected_hash) = known_hash {
        match fs::read(&abs) {
            Ok(bytes) => {
                if content_hash(&bytes) != expected_hash {
                    return Err(ToolError::new(
                        E_CONFLICT,
                        format!(
                            "{rel}: файл изменён другим процессом — перечитайте (open_part с reload:true) или сохраните в другой path"
                        ),
                    )
                    .with_path("/path")
                    .with_hint("файл на диске отличается от последнего открытого/сохранённого состояния")
                    .with_retryable(false));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(ToolError::new(
                    E_CONFLICT,
                    format!(
                        "{rel}: файл удалён другим процессом — перечитайте или сохраните заново"
                    ),
                )
                .with_path("/path")
                .with_retryable(false));
            }
            Err(source) => {
                return Err(ToolError::new(
                    E_IO,
                    format!("не удалось прочитать {rel} перед сохранением: {source}"),
                )
                .with_path("/path"));
            }
        }
    }
    server
        .sandbox
        .write_atomic(&abs, &rel, text.as_bytes(), overwrite, own.as_deref())?;
    drop(lock);
    let doc = server.store.get_mut(&part_id)?;
    doc.part = saved_part;
    doc.part.base_dir = new_base;
    doc.path = Some(abs);
    doc.rel_path = Some(rel.clone());
    doc.path_owned = true;
    doc.disk_hash = Some(content_hash(text.as_bytes()));
    doc.dirty = false;
    doc.revision += 1;
    let revision = doc.revision;
    // Сохранилась новая ревизия файла, но не изменился диапазон
    // построения. Кэш явного `evaluate(through: N)` не становится полным.
    if let Some((_, count)) = doc.cached_key {
        doc.cached_key = Some((revision, count));
    }
    Ok(json!({
        "path": rel,
        "bytes": text.len(),
        "revision": revision,
        "dirty": false,
    }))
}

/// Максимальный размер STEP-файла для `import_step`, байт.
const MAX_STEP_BYTES: u64 = 64 * 1024 * 1024;

fn tool_import_step(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let raw_path = need_str(obj, "path")?;
    let (abs, rel) = server.sandbox.resolve(raw_path)?;
    let meta = fs::metadata(&abs).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            ToolError::new(E_NOT_FOUND, format!("файл STEP не найден: {rel}"))
                .with_path("/path")
                .with_hint("путь указывается относительно --root")
                .with_retryable(false)
        } else {
            ToolError::new(E_IO, format!("не удалось прочитать {rel}: {source}")).with_path("/path")
        }
    })?;
    if !meta.is_file() {
        return Err(
            ToolError::new(E_PATH, format!("{rel}: ожидается обычный файл")).with_path("/path"),
        );
    }
    if meta.len() > MAX_STEP_BYTES {
        return Err(ToolError::new(
            E_LIMIT,
            format!(
                "{rel}: STEP больше предела {MAX_STEP_BYTES} байт ({} байт)",
                meta.len()
            ),
        )
        .with_path("/path")
        .with_retryable(false));
    }
    let name = match opt_str(obj, "name")? {
        Some(name) => {
            check_name(name)?;
            name.to_string()
        }
        None => abs
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .unwrap_or("imported")
            .to_string(),
    };
    let part = Part {
        schema_version: SCHEMA_VERSION,
        name: name.clone(),
        units: UNITS_MM.to_string(),
        parameters: std::collections::BTreeMap::new(),
        material: None,
        rollback: None,
        next_feature_id: 2,
        features: vec![Feature::with_kind(
            FeatureKind::Step {
                path: rel.clone(),
                at: [0.0; 3],
                scale: None,
                mode: Mode::Add,
            },
            1,
        )],
        expression_sources: std::collections::BTreeMap::new(),
        base_dir: Some(server.sandbox.root().to_path_buf()),
    };
    let solid = build_solid(&part).map_err(|mut err| {
        if err.feature_index.is_none() {
            err.feature_index = Some(0);
        }
        err
    })?;
    let geometry = geometry_value(&solid);
    let part_id = server.store.insert(part, None, None, None)?;
    Ok(json!({
        "part_id": part_id,
        "name": name,
        "path": rel,
        "feature_count": 1,
        "revision": 0,
        "geometry": geometry,
        "volume_mm3": geometry["volume_mm3"],
        "bbox": geometry["bbox"],
    }))
}

fn tool_add_feature(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let feature_json = obj
        .get("feature")
        .ok_or_else(|| ToolError::arg("feature: обязательное поле").with_path("/feature"))?;
    let index_arg = opt_usize(obj, "index")?;
    let check = opt_bool(obj, "check", true)?;
    let expected = opt_expected_revision(obj)?;
    let idempotency_key = opt_idempotency_key(obj, "idempotency_key")?;
    if let Some(key) = idempotency_key
        && let Some(cached) = server.idempotent_get("add_feature", &part_id, key)
    {
        return Ok(cached);
    }

    let (base_part, len, rollback) = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        (doc.part.clone(), doc.part.features.len(), doc.part.rollback)
    };
    let resolved_value = resolve_feature_value(feature_json, &base_part.parameters, "/feature")
        .map_err(|err| cad_error_tool(&err))?;
    let uses_expressions = resolved_value != *feature_json;
    let mut feature = parse_feature(&resolved_value)?;
    feature
        .kind
        .validate_saved_sketch_relations()
        .map_err(|error| cad_error_tool(&error))?;
    if let FeatureKind::Step { path, .. } = &mut feature.kind {
        let raw_path = path.clone();
        let (abs, rel) = server.sandbox.resolve(&raw_path)?;
        check_step_file(&abs, &rel, "/feature/path")?;
        let base_dir = base_part
            .base_dir
            .clone()
            .unwrap_or_else(|| server.sandbox.root().to_path_buf());
        *path = lexical_relative(&base_dir, &abs);
    }
    // Новый id по тем же правилам, что в history::apply (монотонно, >= 1).
    let new_id = {
        let max_id = base_part.features.iter().map(|f| f.id).max().unwrap_or(0);
        base_part.next_feature_id.max(max_id + 1).max(1)
    };
    feature.id = new_id;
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

    let mut candidate_features = base_part.features.clone();
    candidate_features.insert(index, feature);
    let mut expression_sources = base_part.expression_sources.clone();
    if uses_expressions {
        expression_sources.insert(new_id, feature_json.clone());
    }
    // Inserting exactly at the marker advances the active prefix, just as in
    // native history. Validate and commit one candidate, never two separately
    // calculated prefixes (including the zero-length rollback case).
    let candidate_marker = normalize_rollback(
        rollback.map(|n| n + usize::from(index <= n)),
        candidate_features.len(),
    );
    let candidate = Part {
        schema_version: base_part.schema_version,
        name: base_part.name.clone(),
        units: base_part.units.clone(),
        parameters: base_part.parameters.clone(),
        material: base_part.material.clone(),
        rollback: candidate_marker,
        next_feature_id: new_id + 1,
        features: candidate_features,
        expression_sources,
        base_dir: base_part.base_dir.clone(),
    };

    let check_count = candidate.built_count();

    let solid = if check_count > 0 && (check || has_face_attachment(&candidate, check_count)) {
        let check_part = Part {
            schema_version: candidate.schema_version,
            name: candidate.name.clone(),
            units: candidate.units.clone(),
            parameters: candidate.parameters.clone(),
            material: candidate.material.clone(),
            rollback: None,
            next_feature_id: candidate.next_feature_id,
            features: candidate.features[..check_count].to_vec(),
            expression_sources: candidate.expression_sources.clone(),
            base_dir: candidate.base_dir.clone(),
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
    doc.part = candidate;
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
    let result = json!({
        "index": index,
        "feature_count": feature_count,
        "active_through": active_through,
        "revision": revision,
        "evaluation": evaluation,
    });
    if let Some(key) = idempotency_key {
        server.idempotent_put("add_feature", &part_id, key, &result);
    }
    Ok(result)
}

fn tool_update_feature(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let index = need_index(obj, "index")?;
    let check = opt_bool(obj, "check", true)?;
    let expected = opt_expected_revision(obj)?;
    if let Some(sketch_id) = opt_str(obj, "sketch_id")? {
        return Err(ToolError::arg(format!(
            "sketch_id «{sketch_id}»: скетчи пока не поддерживаются, задайте параметры фичи в patch"
        ))
        .with_path("/sketch_id")
        .with_retryable(false));
    }
    let patch_raw = obj
        .get("patch")
        .ok_or_else(|| ToolError::arg("patch: обязательное поле").with_path("/patch"))?;
    if !patch_raw.is_object() {
        return Err(ToolError::arg("patch: ожидается JSON-объект (merge patch)")
            .with_path("/patch")
            .with_retryable(false));
    }

    let (old_feature, base_part, base_features, rollback_cur) = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        let feature = doc.part.features.get(index).cloned().ok_or_else(|| {
            ToolError::arg(format!(
                "index: фичи #{index} нет (всего {})",
                doc.part.features.len()
            ))
            .with_path("/index")
            .with_retryable(false)
        })?;
        (
            feature,
            doc.part.clone(),
            doc.part.features.clone(),
            doc.part.rollback,
        )
    };

    let old_type = feature_type_name(&old_feature);
    if let Some(kind) = patch_raw.get("type") {
        match kind.as_str() {
            Some(text) if text == old_type => {}
            Some(text) => {
                return Err(ToolError::arg(format!(
                    "patch.type: смена типа фичи запрещена ({old_type} → {text}); удалите фичу и добавьте новую"
                ))
                .with_path("/patch/type")
                .with_retryable(false));
            }
            None => {
                return Err(ToolError::arg("patch.type: ожидается строка")
                    .with_path("/patch/type")
                    .with_retryable(false));
            }
        }
    }
    if let Some(id) = patch_raw.get("id")
        && id.as_u64() != Some(old_feature.id as u64)
    {
        return Err(ToolError::arg(format!(
            "patch.id: идентификатор фичи менять нельзя (сейчас {})",
            old_feature.id
        ))
        .with_path("/patch/id")
        .with_retryable(false));
    }

    let mut merged = base_part.feature_value_preserving_expressions(&old_feature);
    merge_json(&mut merged, patch_raw);
    if let Some(map) = merged.as_object_mut() {
        map.insert("id".to_string(), json!(old_feature.id));
    }
    let resolved_value = resolve_feature_value(&merged, &base_part.parameters, "/patch")
        .map_err(|err| remap_patch_error(cad_error_tool(&err)))?;
    let uses_expressions = resolved_value != merged;
    validate_feature_value(&resolved_value).map_err(remap_patch_error)?;
    let mut new_feature: Feature = serde_json::from_value(resolved_value).map_err(|err| {
        ToolError::arg(format!("patch: не удалось собрать фичу: {err}"))
            .with_path("/patch")
            .with_retryable(false)
    })?;
    old_feature
        .kind
        .preserve_saved_sketch_relations_on_update(&new_feature.kind)
        .map_err(|error| remap_patch_error(cad_error_tool(&error)))?;
    new_feature
        .kind
        .validate_saved_sketch_relations()
        .map_err(|error| remap_patch_error(cad_error_tool(&error)))?;
    if let FeatureKind::Step { path, .. } = &mut new_feature.kind {
        if patch_raw.get("path").is_some() {
            let raw_path = path.clone();
            let (abs, rel) = server.sandbox.resolve(&raw_path)?;
            check_step_file(&abs, &rel, "/patch/path")?;
            let base_dir = base_part
                .base_dir
                .clone()
                .unwrap_or_else(|| server.sandbox.root().to_path_buf());
            *path = lexical_relative(&base_dir, &abs);
        } else {
            let base_dir = base_part
                .base_dir
                .clone()
                .unwrap_or_else(|| server.sandbox.root().to_path_buf());
            validate_stored_step_path(server, &base_dir, path, "/patch/path")?;
        }
    }

    let len = base_features.len();
    let rollback = normalize_rollback(rollback_cur, len);
    // Обновление не меняет число фич, поэтому проверяем ровно активный
    // префикс: фичи за маркером rollback не должны ломать правку.
    let check_count = rollback.unwrap_or(len).min(len);

    let mut features = base_features;
    features[index] = new_feature.clone();
    check_first_feature(&features)?;
    let candidate = make_part(&base_part, features, rollback);

    let solid = match checked_solid(&candidate, check_count, check) {
        Ok(solid) => solid,
        Err(mut err) => {
            if err.feature_index.is_none() {
                err.feature_index = Some(index);
            }
            err.retryable = Some(true);
            return Err(err);
        }
    };
    let evaluation = evaluation_value(solid.as_ref(), check && check_count > 0);

    let doc = server.store.get_mut(&part_id)?;
    doc.part = candidate;
    if uses_expressions {
        doc.part
            .set_feature_expression_source(new_feature.id, merged.clone());
    } else {
        doc.part.clear_feature_expression_source(new_feature.id);
    }
    doc.mark_dirty();
    let revision = doc.revision;
    if let Some(solid) = solid
        && check_count == doc.active_count()
    {
        doc.cached = Some(solid);
        doc.cached_key = Some((revision, check_count));
    }
    let feature_json = if uses_expressions {
        merged
    } else {
        feature_value(&new_feature)
    };
    Ok(json!({
        "index": index,
        "feature": feature_json,
        "evaluation": evaluation,
        "revision": revision,
    }))
}

fn tool_delete_feature(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let index = need_index(obj, "index")?;
    let check = opt_bool(obj, "check", true)?;
    let expected = opt_expected_revision(obj)?;
    let (base_part, mut features, rollback_cur) = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        let len = doc.part.features.len();
        if index >= len {
            return Err(
                ToolError::arg(format!("index: фичи #{index} нет (всего {len})"))
                    .with_path("/index")
                    .with_retryable(false),
            );
        }
        if len <= 1 {
            return Err(ToolError::new(
                E_STATE,
                "нельзя удалить последнюю фичу: у детали должна остаться хотя бы одна фича",
            )
            .with_hint("измените её через update_feature")
            .with_retryable(false));
        }
        (
            doc.part.clone(),
            doc.part.features.clone(),
            doc.part.rollback,
        )
    };
    let removed_feature = features.remove(index);
    let new_len = features.len();
    let rollback = match rollback_cur {
        Some(value) if index < value => Some(value - 1),
        other => other,
    };
    let rollback = normalize_rollback(rollback, new_len);
    check_first_feature(&features)?;
    let candidate = make_part(&base_part, features, rollback);
    let count = rollback.unwrap_or(new_len);
    let solid = match checked_solid(&candidate, count, check) {
        Ok(solid) => solid,
        Err(mut err) => {
            if err.feature_index.is_none() && index < new_len {
                err.feature_index = Some(index);
            }
            err.retryable = Some(true);
            return Err(err);
        }
    };
    let evaluation = evaluation_value(solid.as_ref(), check && count > 0);
    let removed = feature_value(&removed_feature);

    let doc = server.store.get_mut(&part_id)?;
    doc.part = candidate;
    doc.mark_dirty();
    let revision = doc.revision;
    if let Some(solid) = solid
        && count == doc.active_count()
    {
        doc.cached = Some(solid);
        doc.cached_key = Some((revision, count));
    }
    let active_through = doc.active_through();
    Ok(json!({
        "removed": removed,
        "feature_count": new_len,
        "active_through": active_through,
        "evaluation": evaluation,
        "revision": revision,
    }))
}

fn tool_reorder_feature(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let from = need_index(obj, "from")?;
    let to = need_index(obj, "to")?;
    let check = opt_bool(obj, "check", true)?;
    let expected = opt_expected_revision(obj)?;
    let (base_part, base_features, rollback_cur) = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        let len = doc.part.features.len();
        if from >= len {
            return Err(
                ToolError::arg(format!("from: фичи #{from} нет (всего {len})"))
                    .with_path("/from")
                    .with_retryable(false),
            );
        }
        if to >= len {
            return Err(ToolError::arg(format!(
                "to: индекс {to} вне диапазона 0..={}",
                len.saturating_sub(1)
            ))
            .with_path("/to")
            .with_retryable(false));
        }
        (
            doc.part.clone(),
            doc.part.features.clone(),
            doc.part.rollback,
        )
    };
    let len = base_features.len();

    if from == to {
        check_first_feature(&base_features)?;
        let rollback = normalize_rollback(rollback_cur, len);
        let candidate = make_part(&base_part, base_features, rollback);
        let count = rollback.unwrap_or(len);
        let solid = checked_solid(&candidate, count, check)?;
        let evaluation = evaluation_value(solid.as_ref(), check && count > 0);
        let order: Vec<&'static str> = candidate.features.iter().map(feature_type_name).collect();
        let revision = server.store.get(&part_id)?.revision;
        return Ok(json!({
            "from": from,
            "to": to,
            "order": order,
            "active_through": count.checked_sub(1),
            "evaluation": evaluation,
            "revision": revision,
        }));
    }

    let mut features = base_features;
    let feature = features.remove(from);
    features.insert(to, feature);
    let rollback = rollback_cur.map(|value| {
        let after_delete = if from < value { value - 1 } else { value };
        if to <= after_delete {
            after_delete + 1
        } else {
            after_delete
        }
    });
    let rollback = normalize_rollback(rollback, len);
    check_first_feature(&features)?;
    let candidate = make_part(&base_part, features, rollback);
    let count = rollback.unwrap_or(len);
    let solid = match checked_solid(&candidate, count, check) {
        Ok(solid) => solid,
        Err(mut err) => {
            if err.feature_index.is_none() {
                err.feature_index = Some(to);
            }
            err.retryable = Some(true);
            return Err(err);
        }
    };
    let evaluation = evaluation_value(solid.as_ref(), check && count > 0);
    let order: Vec<&'static str> = candidate.features.iter().map(feature_type_name).collect();

    let doc = server.store.get_mut(&part_id)?;
    doc.part = candidate;
    doc.mark_dirty();
    let revision = doc.revision;
    if let Some(solid) = solid
        && count == doc.active_count()
    {
        doc.cached = Some(solid);
        doc.cached_key = Some((revision, count));
    }
    let active_through = doc.active_through();
    Ok(json!({
        "from": from,
        "to": to,
        "order": order,
        "active_through": active_through,
        "revision": revision,
        "evaluation": evaluation,
    }))
}

fn tool_freeze_feature(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let evaluate = opt_bool(obj, "evaluate", true)?;
    let expected = opt_expected_revision(obj)?;
    let (base_part, len) = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        (doc.part.clone(), doc.part.features.len())
    };
    let through = match obj.get("through") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let number = value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    ToolError::arg("through: ожидается целое число первых активных фич или null")
                        .with_path("/through")
                        .with_retryable(false)
                })?;
            if number > len {
                return Err(ToolError::arg(format!(
                    "through: {number} больше длины истории ({len})"
                ))
                .with_path("/through")
                .with_retryable(false));
            }
            Some(number)
        }
    };
    let rollback = match through {
        None => None,
        Some(count) if count >= len => None,
        Some(count) => Some(count),
    };
    let count = rollback.unwrap_or(len);
    let (solid, evaluation) = if evaluate || has_face_attachment(&base_part, count) {
        if count > 0 {
            let candidate = part_prefix(&base_part, count);
            let solid = build_solid(&candidate).map_err(|mut err| {
                err.retryable = Some(true);
                err
            })?;
            let evaluation = evaluation_value(Some(&solid), true);
            (Some(solid), Some(evaluation))
        } else {
            (None, Some(json!({ "ok": true, "checked": false })))
        }
    } else {
        (None, None)
    };

    let doc = server.store.get_mut(&part_id)?;
    doc.part.rollback = rollback;
    doc.mark_dirty();
    let revision = doc.revision;
    if let Some(solid) = solid
        && count == doc.active_count()
    {
        doc.cached = Some(solid);
        doc.cached_key = Some((revision, count));
    }
    let active_through = doc.active_through();
    let active_features = doc.active_count();
    let inactive_features = len - active_features;
    let mut result = Map::new();
    result.insert("active_through".to_string(), json!(active_through));
    result.insert("active_features".to_string(), json!(active_features));
    result.insert("inactive_features".to_string(), json!(inactive_features));
    result.insert("revision".to_string(), json!(revision));
    if let Some(evaluation) = evaluation {
        result.insert("evaluation".to_string(), evaluation);
    }
    Ok(Value::Object(result))
}

fn tool_set_parameters(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let evaluate = opt_bool(obj, "evaluate", true)?;
    let expected = opt_expected_revision(obj)?;
    let raw = obj
        .get("parameters")
        .ok_or_else(|| ToolError::arg("parameters: обязательное поле").with_path("/parameters"))?;
    let Some(raw_obj) = raw.as_object() else {
        return Err(ToolError::arg(
            "parameters: ожидается JSON-объект (имя → число или выражение)",
        )
        .with_path("/parameters")
        .with_retryable(false));
    };
    let mut updates: Vec<(String, ParamValue)> = Vec::with_capacity(raw_obj.len());
    for (name, value) in raw_obj {
        let path = format!("/parameters/{name}");
        if let Some(number) = value.as_f64() {
            if !number.is_finite() {
                return Err(ToolError::arg(format!(
                    "parameters.{name}: значение не является конечным числом"
                ))
                .with_path(path)
                .with_retryable(false));
            }
            updates.push((name.clone(), ParamValue::Number(number)));
        } else if let Some(text) = value.as_str() {
            updates.push((name.clone(), ParamValue::Text(text.to_string())));
        } else {
            return Err(ToolError::arg(format!(
                "parameters.{name}: ожидается число или строка-выражение"
            ))
            .with_path(path)
            .with_retryable(false));
        }
    }

    let base_part = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        doc.part.clone()
    };
    let mut parameters = base_part.parameters.clone();
    for (name, value) in updates {
        parameters.insert(name, value);
    }
    let mut candidate = base_part;
    candidate
        .set_parameters(parameters)
        .map_err(|err| cad_error_tool(&err))?;
    let resolved = candidate
        .resolved_parameters()
        .map_err(|err| cad_error_tool(&err))?;
    let definitions = serde_json::to_value(&candidate.parameters).unwrap_or_else(|_| json!({}));
    let checked = (evaluate || has_face_attachment(&candidate, candidate.built_count()))
        && !candidate.features.is_empty();
    let solid = if checked {
        Some(build_solid(&candidate)?)
    } else {
        None
    };
    let evaluation = evaluation_value(solid.as_ref(), checked);

    let doc = server.store.get_mut(&part_id)?;
    doc.part = candidate;
    doc.mark_dirty();
    let revision = doc.revision;
    let feature_count = doc.part.features.len();
    if let Some(solid) = solid {
        doc.cached = Some(solid);
        doc.cached_key = Some((revision, doc.active_count()));
    }
    Ok(json!({
        "parameters": resolved,
        "definitions": definitions,
        "evaluation": evaluation,
        "revision": revision,
        "feature_count": feature_count,
    }))
}

/// Максимум правок в одном `apply_edits`.
const MAX_APPLY_EDITS: usize = 1000;

struct DocSnapshot {
    part: Part,
    revision: u64,
    dirty: bool,
    last_error: Option<String>,
}

fn snapshot_doc(doc: &PartDoc) -> DocSnapshot {
    DocSnapshot {
        part: doc.part.clone(),
        revision: doc.revision,
        dirty: doc.dirty,
        last_error: doc.last_error.clone(),
    }
}

fn restore_doc(server: &mut Server, part_id: &str, snapshot: &DocSnapshot) {
    if let Ok(doc) = server.store.get_mut(part_id) {
        doc.part = snapshot.part.clone();
        doc.revision = snapshot.revision;
        doc.dirty = snapshot.dirty;
        doc.last_error = snapshot.last_error.clone();
        doc.cached = None;
        doc.cached_key = None;
    }
}

fn edit_error(index: usize, op: Option<&str>, mut err: ToolError) -> ToolError {
    let prefix = match op {
        Some(op) => format!("edits[{index}] ({op}): "),
        None => format!("edits[{index}]: "),
    };
    err.message = format!("{prefix}{}", err.message);
    err.path = Some(match err.path.take() {
        Some(path) => format!("/edits/{index}{path}"),
        None => format!("/edits/{index}"),
    });
    err
}

fn apply_one_edit(
    server: &mut Server,
    part_id: &str,
    op: &str,
    edit: &Map<String, Value>,
) -> Result<Value, ToolError> {
    const OPS: [&str; 6] = [
        "add_feature",
        "update_feature",
        "delete_feature",
        "reorder_feature",
        "freeze_feature",
        "set_parameters",
    ];
    if !OPS.contains(&op) {
        return Err(ToolError::arg(format!(
            "op: неизвестная операция «{op}» (допустимо: {})",
            OPS.join(", ")
        ))
        .with_path("/op")
        .with_retryable(false));
    }
    let mut args = edit.clone();
    args.remove("op");
    args.remove("expected_revision");
    args.remove("if_revision");
    args.remove("idempotency_key");
    args.insert("part_id".to_string(), json!(part_id));
    match op {
        "add_feature" => tool_add_feature(server, &args),
        "update_feature" => tool_update_feature(server, &args),
        "delete_feature" => tool_delete_feature(server, &args),
        "reorder_feature" => tool_reorder_feature(server, &args),
        "freeze_feature" => tool_freeze_feature(server, &args),
        "set_parameters" => tool_set_parameters(server, &args),
        _ => unreachable!("op проверен выше"),
    }
}

fn tool_apply_edits(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?.to_string();
    let expected = opt_expected_revision(obj)?;
    let idempotency_key = opt_idempotency_key(obj, "idempotency_key")?;
    if let Some(key) = idempotency_key
        && let Some(cached) = server.idempotent_get("apply_edits", &part_id, key)
    {
        return Ok(cached);
    }
    let raw_edits = obj.get("edits").ok_or_else(|| {
        ToolError::arg("edits: обязательное поле (массив правок)")
            .with_path("/edits")
            .with_retryable(false)
    })?;
    let Some(edits) = raw_edits.as_array() else {
        return Err(ToolError::arg("edits: ожидается массив объектов правок")
            .with_path("/edits")
            .with_retryable(false));
    };
    if edits.is_empty() {
        return Err(ToolError::arg("edits: нужна хотя бы одна правка")
            .with_path("/edits")
            .with_retryable(false));
    }
    if edits.len() > MAX_APPLY_EDITS {
        return Err(ToolError::new(
            E_LIMIT,
            format!("edits: {} правок — предел {MAX_APPLY_EDITS}", edits.len()),
        )
        .with_path("/edits")
        .with_retryable(false));
    }

    let snapshot = {
        let doc = server.store.get(&part_id)?;
        check_expected_revision(doc, expected.as_ref())?;
        snapshot_doc(doc)
    };
    let start_revision = snapshot.revision;
    let mut results: Vec<Value> = Vec::with_capacity(edits.len());
    for (index, raw_edit) in edits.iter().enumerate() {
        let Some(edit_obj) = raw_edit.as_object() else {
            restore_doc(server, &part_id, &snapshot);
            return Err(edit_error(
                index,
                None,
                ToolError::arg(format!("edits[{index}]: ожидается объект правки"))
                    .with_retryable(false),
            ));
        };
        let Some(op) = edit_obj.get("op").and_then(Value::as_str) else {
            restore_doc(server, &part_id, &snapshot);
            return Err(edit_error(
                index,
                None,
                ToolError::arg(format!("edits[{index}].op: обязательное поле"))
                    .with_retryable(false),
            ));
        };
        match apply_one_edit(server, &part_id, op, edit_obj) {
            Ok(result) => results.push(result),
            Err(err) => {
                restore_doc(server, &part_id, &snapshot);
                return Err(edit_error(index, Some(op), err));
            }
        }
    }

    // Одна транзакция — одна новая ревизия; кэш сбрасываем, чтобы он не
    // ссылался на промежуточные ревизии вложенных правок.
    let final_revision = start_revision + 1;
    {
        let doc = server.store.get_mut(&part_id)?;
        doc.revision = final_revision;
        doc.dirty = true;
        doc.cached = None;
        doc.cached_key = None;
        doc.last_error = None;
    }
    for result in &mut results {
        if let Some(map) = result.as_object_mut() {
            map.insert("revision".to_string(), json!(final_revision));
        }
    }
    let response = json!({
        "revision": final_revision,
        "applied": results.len(),
        "results": results,
    });
    if let Some(key) = idempotency_key {
        server.idempotent_put("apply_edits", &part_id, key, &response);
    }
    Ok(response)
}

fn tool_list_features(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
    let part_id = need_str(obj, "part_id")?;
    let include_supports = opt_bool(obj, "include_sketch_supports", false)?;
    let doc = server.store.get(part_id)?;
    let active = doc.active_count();
    let features = doc
        .part
        .features
        .iter()
        .enumerate()
        .map(|(index, feature)| {
            let name = feature.name.as_deref();
            let mut map = Map::new();
            map.insert("index".to_string(), json!(index));
            map.insert("id".to_string(), json!(feature.id));
            map.insert("enabled".to_string(), json!(feature.enabled));
            map.insert("type".to_string(), json!(feature_type_name(feature)));
            if let Some(name) = name {
                map.insert("name".to_string(), json!(name));
            }
            if let Some(mode) = feature_mode(feature) {
                map.insert("mode".to_string(), json!(mode));
            }
            map.insert("active".to_string(), json!(index < active));
            map.insert("summary".to_string(), json!(feature_summary(feature)));
            Value::Object(map)
        })
        .collect::<Vec<_>>();
    let mut result = json!({
        "part_id": doc.id,
        "revision": doc.revision,
        "active_through": doc.active_through(),
        "features": features,
    });
    if include_supports {
        use qubite_cad::topology::located_prism::LocatedPrism;
        // First verify source semantics, then the B-rep; never substitute a
        // sampled world plane when the source is unsupported or ambiguous.
        result["sketch_supports"] = json!(
            LocatedPrism::from_part(&doc.part)
                .map(|prism| prism.supports().collect::<Vec<_>>())
                .unwrap_or_default()
        );
    }
    Ok(result)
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
    Ok(json!({
        "index": index,
        "active": index < doc.active_count(),
        "feature": feature_value(feature),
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
    let active = doc.cached_key == Some((doc.revision, doc.active_count()));
    map.insert(
        "evaluated".to_string(),
        json!(active && doc.cached.is_some()),
    );
    if let Some(solid) = doc.solid().filter(|_| active) {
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
        let value = feature_value(feature);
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
    let doc = server.store.get(&part_id)?;
    let solid = doc
        .solid()
        .ok_or_else(|| internal_error("тело не построено перед export_step"))?;
    server
        .sandbox
        .write_with(&abs, &rel, overwrite, None, |tmp| {
            io::export_step(solid, tmp).map_err(|err| cad_error_tool(&err))
        })?;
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
    let doc = server.store.get(&part_id)?;
    let solid = doc
        .solid()
        .ok_or_else(|| internal_error("тело не построено перед export_stl"))?;
    server
        .sandbox
        .write_with(&abs, &rel, overwrite, None, |tmp| {
            io::export_stl(solid, tmp, tolerance).map_err(|err| cad_error_tool(&err))
        })?;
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

fn tool_export_3mf(server: &mut Server, obj: &Map<String, Value>) -> Result<Value, ToolError> {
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
    let parts = match obj.get("parts") {
        None | Some(Value::Null) => 1usize,
        Some(value) => value
            .as_u64()
            .and_then(|number| usize::try_from(number).ok())
            .filter(|number| (1..=1000).contains(number))
            .ok_or_else(|| {
                ToolError::arg("parts: ожидается целое число 1..=1000")
                    .with_path("/parts")
                    .with_retryable(false)
            })?,
    };
    let spacing = opt_f64(obj, "spacing")?.unwrap_or(5.0);
    if spacing < 0.0 || !spacing.is_finite() {
        return Err(ToolError::arg("spacing: ожидается неотрицательное число")
            .with_path("/spacing")
            .with_retryable(false));
    }
    let place_on_bed = opt_bool(obj, "place_on_bed", false)?;
    let (abs, rel) = resolve_output(server, &raw_path, overwrite)?;

    let doc = server.store.get_mut(&part_id)?;
    let count = active_or_through(doc, through)?;
    ensure_evaluated(doc, count)?;
    let doc = server.store.get(&part_id)?;
    let solid = doc
        .solid()
        .ok_or_else(|| internal_error("тело не построено перед export_3mf"))?;
    let name = doc.part.name.clone();
    let material = doc.material.clone();
    let meta =
        materials::export_metadata(material.as_ref(), None).map_err(|err| cad_error_tool(&err))?;
    let meta_refs: Vec<(&str, &str)> = meta
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let stats = server
        .sandbox
        .write_with(&abs, &rel, overwrite, None, |tmp| {
            threemf::export_3mf_parts_with_meta(
                solid,
                &name,
                tmp,
                tolerance,
                parts,
                spacing,
                place_on_bed,
                &meta_refs,
            )
            .map_err(|err| cad_error_tool(&err))
        })?;
    let geometry = geometry_value(solid);
    Ok(json!({
        "format": "3mf",
        "path": rel,
        "bytes": stats.bytes,
        "objects": stats.objects,
        "triangles": stats.triangles,
        "parts": parts,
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
    Example {
        name: "text_plate",
        title: "Пластина 60×20×5 с гравировкой «ABC»",
        description: "Пластина и вырезанная надпись встроенным шрифтом 5×7 высотой 10 мм.",
        tags: &["text", "engraving", "plate"],
        json: include_str!("../../examples/parts/text_plate.json"),
    },
    Example {
        name: "rib_bracket",
        title: "Пластина 60×40×5 с ребром жёсткости",
        description: "Пластина и ребро жёсткости 50×4×12 вдоль оси X.",
        tags: &["rib", "plate", "stiffener"],
        json: include_str!("../../examples/parts/rib_bracket.json"),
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
        let material = extract_material(example.json);
        let part_id = server.store.insert(part, None, None, material)?;
        result.insert("part_id".to_string(), json!(part_id));
    }
    Ok(Value::Object(result))
}

fn assembly_schema() -> Value {
    let tuple = |length| json!({"type": "array", "items": {"type": "number"}, "minItems": length, "maxItems": length});
    let pose = json!({
        "type": "object", "additionalProperties": false,
        "properties": {"translation_mm": tuple(3), "rotation_xyzw": tuple(4)},
        "required": ["translation_mm", "rotation_xyzw"],
        "description": "Parent-local translation in mm and unit quaternion in x,y,z,w order"
    });
    let id = json!({"type": "integer", "minimum": 1, "maximum": u32::MAX});
    json!({
        "type": "object", "additionalProperties": false,
        "properties": {
            "document": {"type": "object", "description": "Inline Qubite CAD assembly parsed from .qcad.json; not a path"},
            "edits": {
                "type": "array", "maxItems": MAX_ASSEMBLY_EDITS, "items": { "oneOf": [
                    {"type": "object", "additionalProperties": false, "required": ["op", "parent", "component", "name"],
                     "properties": {"op": {"const": "insert"}, "parent": id, "component": id,
                                    "name": {"type": "string", "minLength": 1, "maxLength": 128}, "pose": pose}},
                    {"type": "object", "additionalProperties": false, "required": ["op", "parent", "instance", "pose"],
                     "properties": {"op": {"const": "set_pose"}, "parent": id, "instance": id, "pose": pose}},
                    {"type": "object", "additionalProperties": false, "required": ["op"],
                     "properties": {"op": {"enum": ["undo", "redo"]}}}
                ]}
            }
        },
        "required": ["document"]
    })
}

fn tool_assembly_edit(arguments: &Value) -> Result<Value, ToolError> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        document: serde_json::Map<String, Value>,
        #[serde(default)]
        edits: Vec<AssemblyEdit>,
    }
    fn model_error(error: DocumentError) -> ToolError {
        match error {
            DocumentError::Limit(..) => ToolError::new(E_LIMIT, error.to_string()),
            DocumentError::Json(_) | DocumentError::Format(_) | DocumentError::Version(_) => {
                ToolError::new(E_SCHEMA, error.to_string())
            }
            _ => ToolError::new(E_MODEL, error.to_string()),
        }
    }

    let request: Request = serde_json::from_value(arguments.clone())
        .map_err(|e| ToolError::new(E_SCHEMA, e.to_string()))?;
    let document_text =
        serde_json::to_string(&request.document).map_err(|e| internal_error(&e.to_string()))?;
    if document_text.len() as u64 > MAX_MODEL_BYTES {
        return Err(ToolError::new(
            E_LIMIT,
            "inline assembly exceeds the MCP model size limit",
        ));
    }
    let document = Document::from_json(&document_text).map_err(model_error)?;
    let mut session = AssemblySession::new(document).map_err(model_error)?;
    let edits = session.apply_batch(request.edits).map_err(|e| {
        let code = match e {
            AssemblyEditError::Limit
            | AssemblyEditError::Edit {
                source: DocumentError::Limit(..),
                ..
            } => E_LIMIT,
            _ => E_MODEL,
        };
        ToolError::new(code, e.to_string())
    })?;
    let document = session.document();
    let snapshot = document.to_json().map_err(model_error)?;
    let document_json: Value =
        serde_json::from_str(&snapshot).map_err(|e| internal_error(&e.to_string()))?;
    let assembly = document.inspect_assembly().map_err(model_error)?;
    let result = json!({"document": document_json, "assembly": assembly, "edits": edits});
    // MCP sends both structuredContent and text; keep the payload under half
    // of the message cap even before server serialization.
    if result.to_string().len() as u64 > (MAX_MODEL_BYTES / 2) {
        return Err(ToolError::new(
            E_LIMIT,
            "assembly response exceeds the MCP model size limit",
        ));
    }
    Ok(result)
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
        "update_feature" => Ok(ToolOutput::ok(tool_update_feature(server, obj)?)),
        "delete_feature" => Ok(ToolOutput::ok(tool_delete_feature(server, obj)?)),
        "reorder_feature" => Ok(ToolOutput::ok(tool_reorder_feature(server, obj)?)),
        "freeze_feature" => Ok(ToolOutput::ok(tool_freeze_feature(server, obj)?)),
        "set_parameters" => Ok(ToolOutput::ok(tool_set_parameters(server, obj)?)),
        "apply_edits" => Ok(ToolOutput::ok(tool_apply_edits(server, obj)?)),
        "list_features" => Ok(ToolOutput::ok(tool_list_features(server, obj)?)),
        "get_feature" => Ok(ToolOutput::ok(tool_get_feature(server, obj)?)),
        "evaluate" => Ok(ToolOutput::ok(tool_evaluate(server, obj)?)),
        "info" => Ok(ToolOutput::ok(tool_info(server, obj)?)),
        "validate" => Ok(ToolOutput::ok(tool_validate(server, obj)?)),
        "export_step" => Ok(ToolOutput::ok(tool_export_step(server, obj)?)),
        "export_stl" => Ok(ToolOutput::ok(tool_export_stl(server, obj)?)),
        "export_3mf" => Ok(ToolOutput::ok(tool_export_3mf(server, obj)?)),
        "measure" => Ok(ToolOutput::ok(tool_measure(server, obj)?)),
        "render_snapshot" => tool_render_snapshot(server, obj),
        "list_examples" => Ok(ToolOutput::ok(tool_list_examples(server, obj)?)),
        "get_example" => Ok(ToolOutput::ok(tool_get_example(server, obj)?)),
        "import_step" => Ok(ToolOutput::ok(tool_import_step(server, obj)?)),
        "assembly_edit" => Ok(ToolOutput::ok(tool_assembly_edit(arguments)?)),
        other => Err(
            ToolError::new(E_NOT_FOUND, format!("инструмент «{other}» не найден"))
                .with_hint("список инструментов: tools/list"),
        ),
    }
}

//! Состояние документов MCP-сервера, доменные ошибки и работа с фичами.
//!
//! `PartDoc` — сессионная оболочка над [`qubite_cad::part::Part`]: ревизия,
//! dirty-флаг и кэш построенного тела. Rollback и имена фич живут в самом
//! `Part` (`rollback`, `Feature.name`). Мутации увеличивают `revision` и
//! сбрасывают кэш; `evaluate` ленивый.

use std::path::{Path, PathBuf};

use qubite_cad::Solid;
use qubite_cad::error::CadError;
use qubite_cad::part::{Axis, Feature, FeatureKind, MAX_PATTERN_COUNT, MAX_TEXT_LEN, Mode, Part};
use serde_json::{Map, Value, json};

/// Коды доменных ошибок (см. `docs/ideas/mcp-server.md`, §2).
pub const E_ARG: &str = "E_ARG";
pub const E_SCHEMA: &str = "E_SCHEMA";
pub const E_NOT_FOUND: &str = "E_NOT_FOUND";
pub const E_PATH: &str = "E_PATH";
pub const E_LIMIT: &str = "E_LIMIT";
pub const E_IO: &str = "E_IO";
pub const E_MODEL: &str = "E_MODEL";
pub const E_KERNEL: &str = "E_KERNEL";
pub const E_SKETCH: &str = "E_SKETCH";
pub const E_RENDER: &str = "E_RENDER";
pub const E_STATE: &str = "E_STATE";
pub const E_CONFLICT: &str = "E_CONFLICT";
pub const E_INTERNAL: &str = "E_INTERNAL";

/// Максимум фич в детали.
pub const MAX_FEATURES: usize = 500;
/// Максимум точек скетча.
pub const MAX_SKETCH_POINTS: usize = 300;
/// Максимум линий скетча.
pub const MAX_SKETCH_LINES: usize = 600;
/// Максимум ограничений скетча.
pub const MAX_SKETCH_CONSTRAINTS: usize = 600;
/// Максимум символов в имени.
pub const MAX_NAME_LEN: usize = 128;
/// Предел модуля координат/размеров, мм.
pub const MAX_COORD: f64 = 1.0e6;

/// Доменная ошибка инструмента: превращается в `isError:true` + `structuredContent`.
#[derive(Debug, Clone)]
pub struct ToolError {
    /// Машиночитаемый код `E_*`.
    pub code: &'static str,
    /// Русское сообщение.
    pub message: String,
    /// Путь к полю/фиче, если известен.
    pub path: Option<String>,
    /// Индекс проблемной фичи.
    pub feature_index: Option<usize>,
    /// Подсказка, что поправить.
    pub hint: Option<String>,
    /// Можно ли повторить вызов после исправления.
    pub retryable: Option<bool>,
}

impl ToolError {
    /// Новая ошибка с кодом и сообщением.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            path: None,
            feature_index: None,
            hint: None,
            retryable: None,
        }
    }

    /// Ошибка аргумента.
    pub fn arg(message: impl Into<String>) -> Self {
        Self::new(E_ARG, message)
    }

    /// Добавляет путь к полю.
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Добавляет индекс фичи.
    pub fn with_feature_index(mut self, index: usize) -> Self {
        self.feature_index = Some(index);
        self
    }

    /// Добавляет подсказку.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Задаёт признак повторяемости.
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = Some(retryable);
        self
    }

    /// JSON-представление `{"error":{...}}` для `structuredContent`.
    pub fn to_json(&self) -> Value {
        let mut err = Map::new();
        err.insert("code".to_string(), json!(self.code));
        err.insert("message".to_string(), json!(self.message));
        if let Some(path) = &self.path {
            err.insert("path".to_string(), json!(path));
        }
        if let Some(index) = self.feature_index {
            err.insert("feature_index".to_string(), json!(index));
        }
        if let Some(hint) = &self.hint {
            err.insert("hint".to_string(), json!(hint));
        }
        if let Some(retryable) = self.retryable {
            err.insert("retryable".to_string(), json!(retryable));
        }
        json!({ "error": Value::Object(err) })
    }
}

// ==================== Ошибки ядра ====================

/// Маппит [`CadError`] в доменную ошибку MCP-сервера.
pub fn cad_error_tool(err: &CadError) -> ToolError {
    match err {
        CadError::Json(source) => {
            ToolError::new(E_SCHEMA, format!("ошибка JSON: {source}")).with_retryable(false)
        }
        CadError::InvalidParameter(message) => {
            let mut tool = ToolError::new(E_MODEL, message.clone()).with_retryable(false);
            if let Some(path) = message
                .strip_prefix("features[")
                .and_then(|rest| rest.split_once(']'))
            {
                tool = tool.with_path(format!("/features/{}", path.0));
                if let Ok(index) = path.0.parse::<usize>() {
                    tool = tool.with_feature_index(index);
                }
            } else if message.starts_with("features:") {
                tool = tool.with_path("/features");
            } else if message.starts_with("parameters:") {
                tool = tool.with_path("/parameters");
            } else if let Some((path, _)) = message.split_once(':')
                && path.starts_with('/')
            {
                tool = tool.with_path(path.to_string());
            } else if let Some(path) = parameter_path(message) {
                tool = tool.with_path(path);
            }
            tool
        }
        CadError::BooleanFailed => ToolError::new(
            E_KERNEL,
            "геометрическая операция не удалась: тело пустое или вырожденное \
             (булева операция, скругление или фаска не вмещаются)",
        )
        .with_hint("проверьте размеры и взаимное положение фич")
        .with_retryable(true),
        CadError::Io { path, source } => ToolError::new(
            E_IO,
            format!("ошибка ввода-вывода {}: {source}", path.display()),
        )
        .with_retryable(false),
        CadError::StepValidation(message) => ToolError::new(
            E_KERNEL,
            format!("STEP не прошёл обратный разбор: {message}"),
        )
        .with_retryable(false),
        CadError::StepImport(message) => {
            ToolError::new(E_KERNEL, format!("ошибка импорта STEP: {message}"))
                .with_retryable(false)
        }
        CadError::SketchUnsatisfied(message) => ToolError::new(
            E_SKETCH,
            format!("ограничения скетча несовместны: {message}"),
        )
        .with_retryable(true),
        CadError::Viewport(message) => {
            ToolError::new(E_RENDER, format!("ошибка рендера: {message}"))
                .with_hint("проверьте Vulkan/GL: на headless-сервере нужен lavapipe/llvmpipe")
                .with_retryable(true)
        }
    }
}

/// Извлекает имя параметра из сообщения вида `radius: ожидается ...`.
fn parameter_path(message: &str) -> Option<String> {
    let prefix = message.split(':').next()?.trim();
    if prefix.is_empty() || prefix.len() > 64 {
        return None;
    }
    let ok = prefix
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '[' | ']'));
    ok.then(|| format!("/feature/{prefix}"))
}

/// Индекс фичи из сообщения `features[N]...`.
fn parse_feature_index(message: &str) -> Option<usize> {
    let rest = message.split("features[").nth(1)?;
    let end = rest.find(']')?;
    rest[..end].parse().ok()
}

/// Строит тело детали, обогащая ошибку номером фичи.
pub fn build_solid(part: &Part) -> Result<Solid, ToolError> {
    let (report, error) = part.evaluate_detailed();
    if report.failed_at.is_some()
        && let Some(err) = error
    {
        let message = err.to_string();
        let mut tool = cad_error_tool(&err);
        if tool.feature_index.is_none() {
            tool.feature_index = parse_feature_index(&message).or(report.failed_at);
        }
        return Err(tool);
    }
    if let Some(solid) = report.solid {
        return Ok(solid);
    }
    if let Some(err) = error {
        return Err(cad_error_tool(&err));
    }
    Err(cad_error_tool(&CadError::InvalidParameter(
        "нет построенного тела: все фичи до маркера подавлены или rollback равен 0".to_string(),
    )))
}

// ==================== Геометрия ====================

/// Геометрия тела в JSON-форме (`Geometry` из ТЗ).
pub fn geometry_value(solid: &Solid) -> Value {
    let [min, max] = solid.bounding_box();
    let size = [max.x - min.x, max.y - min.y, max.z - min.z];
    json!({
        "volume_mm3": solid.volume(),
        "surface_area_mm2": solid.area(),
        "bbox": {
            "min": [min.x, min.y, min.z],
            "max": [max.x, max.y, max.z],
        },
        "size_mm": size,
        "faces": solid.iter_face().count(),
        "edges": solid.iter_edge().count(),
    })
}

// ==================== Проверка фич ====================

fn finite_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

fn number_array<const N: usize>(
    obj: &Map<String, Value>,
    key: &str,
    base: &str,
) -> Result<[f64; N], ToolError> {
    let path = format!("{base}/{key}");
    let Some(raw) = obj.get(key) else {
        return Err(ToolError::new(E_ARG, format!("поле {key} обязательно")).with_path(path));
    };
    let Some(array) = raw.as_array() else {
        return Err(
            ToolError::new(E_ARG, format!("{key}: ожидается массив из {N} чисел")).with_path(path),
        );
    };
    if array.len() != N {
        return Err(ToolError::new(
            E_ARG,
            format!("{key}: ожидается {N} чисел, получено {}", array.len()),
        )
        .with_path(path));
    }
    let mut out = [0.0; N];
    for (index, item) in array.iter().enumerate() {
        let item_path = format!("{base}/{key}/{index}");
        let Some(num) = finite_number(item) else {
            return Err(
                ToolError::new(E_ARG, format!("{key}[{index}]: ожидается конечное число"))
                    .with_path(item_path),
            );
        };
        if num.abs() > MAX_COORD {
            return Err(ToolError::new(
                E_LIMIT,
                format!("{key}[{index}]: значение {num} выходит за предел ±{MAX_COORD} мм"),
            )
            .with_path(item_path));
        }
        out[index] = num;
    }
    Ok(out)
}

fn positive_number(obj: &Map<String, Value>, key: &str, base: &str) -> Result<f64, ToolError> {
    let path = format!("{base}/{key}");
    let Some(raw) = obj.get(key) else {
        return Err(ToolError::new(E_ARG, format!("поле {key} обязательно")).with_path(path));
    };
    let Some(num) = finite_number(raw) else {
        return Err(
            ToolError::new(E_ARG, format!("{key}: ожидается конечное число")).with_path(path),
        );
    };
    if num.abs() > MAX_COORD {
        return Err(ToolError::new(
            E_LIMIT,
            format!("{key}: значение {num} выходит за предел ±{MAX_COORD} мм"),
        )
        .with_path(path));
    }
    if num <= 0.0 {
        return Err(ToolError::new(
            E_ARG,
            format!("{key}: ожидается положительное число, получено {num}"),
        )
        .with_path(path));
    }
    Ok(num)
}

fn optional_at(obj: &Map<String, Value>, base: &str) -> Result<(), ToolError> {
    if obj.contains_key("at") {
        number_array::<3>(obj, "at", base)?;
    }
    Ok(())
}

fn optional_segments(obj: &Map<String, Value>, base: &str) -> Result<(), ToolError> {
    let Some(raw) = obj.get("segments") else {
        return Ok(());
    };
    let Some(value) = raw.as_u64() else {
        return Err(ToolError::new(E_ARG, "segments: ожидается целое число")
            .with_path(format!("{base}/segments")));
    };
    if !(3..=1024).contains(&value) {
        return Err(ToolError::new(
            E_ARG,
            format!("segments: допустимо 3..=1024, получено {value}"),
        )
        .with_path(format!("{base}/segments")));
    }
    Ok(())
}

fn optional_number(obj: &Map<String, Value>, key: &str, base: &str) -> Result<(), ToolError> {
    let Some(raw) = obj.get(key) else {
        return Ok(());
    };
    let path = format!("{base}/{key}");
    let Some(num) = finite_number(raw) else {
        return Err(
            ToolError::new(E_ARG, format!("{key}: ожидается конечное число")).with_path(path),
        );
    };
    if num.abs() > MAX_COORD {
        return Err(ToolError::new(
            E_LIMIT,
            format!("{key}: значение {num} выходит за предел ±{MAX_COORD} мм"),
        )
        .with_path(path));
    }
    Ok(())
}

fn required_uint(obj: &Map<String, Value>, key: &str, base: &str) -> Result<u64, ToolError> {
    let path = format!("{base}/{key}");
    let Some(raw) = obj.get(key) else {
        return Err(ToolError::new(E_ARG, format!("поле {key} обязательно")).with_path(path));
    };
    raw.as_u64().ok_or_else(|| {
        ToolError::new(
            E_ARG,
            format!("{key}: ожидается целое неотрицательное число"),
        )
        .with_path(path)
    })
}

fn optional_uint(
    obj: &Map<String, Value>,
    key: &str,
    base: &str,
) -> Result<Option<u64>, ToolError> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    let Some(value) = raw.as_u64() else {
        return Err(ToolError::new(
            E_ARG,
            format!("{key}: ожидается целое неотрицательное число"),
        )
        .with_path(format!("{base}/{key}")));
    };
    Ok(Some(value))
}

fn validate_edges_selector(obj: &Map<String, Value>, base: &str) -> Result<(), ToolError> {
    let path = format!("{base}/edges");
    let Some(raw) = obj.get("edges") else {
        return Err(ToolError::new(E_ARG, "поле edges обязательно").with_path(path));
    };
    let Some(selector) = raw.as_object() else {
        return Err(ToolError::new(E_ARG, "edges: ожидается объект-селектор").with_path(path));
    };
    if let Some(indices) = selector.get("indices") {
        let Some(array) = indices.as_array() else {
            return Err(
                ToolError::new(E_ARG, "edges.indices: ожидается массив индексов")
                    .with_path(format!("{path}/indices")),
            );
        };
        if array.is_empty() {
            return Err(
                ToolError::new(E_ARG, "edges.indices: список не должен быть пустым")
                    .with_path(format!("{path}/indices")),
            );
        }
        for (index, item) in array.iter().enumerate() {
            if item.as_u64().is_none() {
                return Err(ToolError::new(
                    E_ARG,
                    format!("edges.indices[{index}]: ожидается целое неотрицательное число"),
                )
                .with_path(format!("{path}/indices/{index}")));
            }
        }
        return Ok(());
    }
    if selector.contains_key("at") {
        number_array::<3>(selector, "at", &path)?;
        if selector.contains_key("tol") {
            positive_number(selector, "tol", &path)?;
        }
        return Ok(());
    }
    if selector.contains_key("dir") {
        number_array::<3>(selector, "dir", &path)?;
        if selector.contains_key("tol") {
            positive_number(selector, "tol", &path)?;
        }
        return Ok(());
    }
    Err(ToolError::new(
        E_ARG,
        "edges: ожидается {\"indices\": [...]}, {\"at\": [x, y, z], \"tol\": ...} \
         или {\"dir\": [dx, dy, dz], \"tol\": ...}",
    )
    .with_path(path))
}

fn validate_points2(value: &Value, base: &str, min: usize, max: usize) -> Result<usize, ToolError> {
    let Some(array) = value.as_array() else {
        return Err(ToolError::new(E_SCHEMA, "points: ожидается массив точек").with_path(base));
    };
    if array.len() < min {
        return Err(ToolError::new(
            E_ARG,
            format!("нужно не меньше {min} точек, получено {}", array.len()),
        )
        .with_path(base));
    }
    if array.len() > max {
        return Err(ToolError::new(
            E_LIMIT,
            format!("точек больше предела {max}: получено {}", array.len()),
        )
        .with_path(base));
    }
    for (index, point) in array.iter().enumerate() {
        let point_path = format!("{base}/{index}");
        let Some(pair) = point.as_array().filter(|p| p.len() == 2) else {
            return Err(ToolError::new(E_ARG, "точка: ожидается [x, y]").with_path(point_path));
        };
        for (axis, raw) in pair.iter().enumerate() {
            let Some(num) = finite_number(raw) else {
                return Err(
                    ToolError::new(E_ARG, "координата: ожидается конечное число")
                        .with_path(format!("{point_path}/{axis}")),
                );
            };
            if num.abs() > MAX_COORD {
                return Err(ToolError::new(
                    E_LIMIT,
                    format!("координата {num} выходит за предел ±{MAX_COORD} мм"),
                )
                .with_path(format!("{point_path}/{axis}")));
            }
        }
    }
    Ok(array.len())
}

fn validate_points3(value: &Value, base: &str, min: usize) -> Result<usize, ToolError> {
    let Some(array) = value.as_array() else {
        return Err(ToolError::new(E_SCHEMA, "points: ожидается массив точек").with_path(base));
    };
    if array.len() < min {
        return Err(ToolError::new(
            E_ARG,
            format!("нужно не меньше {min} точек, получено {}", array.len()),
        )
        .with_path(base));
    }
    if array.len() > MAX_SKETCH_POINTS {
        return Err(ToolError::new(
            E_LIMIT,
            format!(
                "точек больше предела {MAX_SKETCH_POINTS}: получено {}",
                array.len()
            ),
        )
        .with_path(base));
    }
    for (index, point) in array.iter().enumerate() {
        let point_path = format!("{base}/{index}");
        let Some(coords) = point.as_array().filter(|p| p.len() == 3) else {
            return Err(ToolError::new(E_ARG, "точка: ожидается [x, y, z]").with_path(point_path));
        };
        for (axis, raw) in coords.iter().enumerate() {
            let Some(num) = finite_number(raw) else {
                return Err(
                    ToolError::new(E_ARG, "координата: ожидается конечное число")
                        .with_path(format!("{point_path}/{axis}")),
                );
            };
            if num.abs() > MAX_COORD {
                return Err(ToolError::new(
                    E_LIMIT,
                    format!("координата {num} выходит за предел ±{MAX_COORD} мм"),
                )
                .with_path(format!("{point_path}/{axis}")));
            }
        }
    }
    Ok(array.len())
}

fn validate_path_spec(path: &Value, base: &str) -> Result<(), ToolError> {
    let Some(obj) = path.as_object() else {
        return Err(ToolError::new(E_SCHEMA, "path: ожидается объект").with_path(base));
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Err(
            ToolError::new(E_SCHEMA, "path.type: не указан тип траектории")
                .with_path(format!("{base}/type")),
        );
    };
    match kind {
        "polyline" => {
            let Some(points) = obj.get("points") else {
                return Err(ToolError::new(E_ARG, "поле points обязательно")
                    .with_path(format!("{base}/points")));
            };
            validate_points3(points, &format!("{base}/points"), 2)?;
            if let Some(raw) = obj.get("corner_radius").filter(|value| !value.is_null()) {
                let Some(radius) = finite_number(raw) else {
                    return Err(ToolError::new(E_ARG, "corner_radius: ожидается число")
                        .with_path(format!("{base}/corner_radius")));
                };
                if radius < 0.0 || radius > MAX_COORD {
                    return Err(ToolError::new(
                        E_ARG,
                        format!(
                            "corner_radius: ожидается число в [0, {MAX_COORD}], получено {radius}"
                        ),
                    )
                    .with_path(format!("{base}/corner_radius")));
                }
            }
        }
        "helix" => {
            positive_number(obj, "radius", base)?;
            positive_number(obj, "pitch", base)?;
            positive_number(obj, "height", base)?;
            optional_at(obj, base)?;
            if let Some(axis) = obj.get("axis")
                && !matches!(axis.as_str(), Some("x" | "y" | "z"))
            {
                return Err(ToolError::new(E_ARG, "axis: допустимо x, y или z")
                    .with_path(format!("{base}/axis")));
            }
            if let Some(handedness) = obj.get("handedness")
                && !matches!(handedness.as_str(), Some("right" | "left"))
            {
                return Err(
                    ToolError::new(E_ARG, "handedness: допустимо right или left")
                        .with_path(format!("{base}/handedness")),
                );
            }
        }
        "spline" => {
            let Some(points) = obj.get("points") else {
                return Err(ToolError::new(E_ARG, "поле points обязательно")
                    .with_path(format!("{base}/points")));
            };
            let closed = match obj.get("closed") {
                None => false,
                Some(value) => value.as_bool().ok_or_else(|| {
                    ToolError::new(E_ARG, "closed: ожидается true или false")
                        .with_path(format!("{base}/closed"))
                })?,
            };
            validate_points3(
                points,
                &format!("{base}/points"),
                if closed { 3 } else { 2 },
            )?;
        }
        other => {
            return Err(ToolError::new(
                E_SCHEMA,
                format!("неизвестный тип траектории «{other}»; допустимы polyline, helix, spline"),
            )
            .with_path(format!("{base}/type")));
        }
    }
    Ok(())
}

fn validate_frame_spec(frame: &Value, base: &str) -> Result<(), ToolError> {
    let Some(obj) = frame.as_object() else {
        return Err(ToolError::new(E_SCHEMA, "frame: ожидается объект").with_path(base));
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Err(
            ToolError::new(E_SCHEMA, "frame.type: не указан тип ориентации")
                .with_path(format!("{base}/type")),
        );
    };
    match kind {
        "auto" | "fixed" | "torsion" => Ok(()),
        "up" => {
            if obj.contains_key("axis") {
                let axis = number_array::<3>(obj, "axis", base)?;
                let length = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
                if length <= 1.0e-12 {
                    return Err(ToolError::new(
                        E_ARG,
                        "axis: ожидается ненулевой вектор направления",
                    )
                    .with_path(format!("{base}/axis")));
                }
            }
            Ok(())
        }
        other => Err(ToolError::new(
            E_SCHEMA,
            format!("неизвестный тип frame «{other}»; допустимы auto, fixed, torsion, up"),
        )
        .with_path(format!("{base}/type"))),
    }
}

fn validate_profile(profile: &Value, base: &str) -> Result<(), ToolError> {
    let Some(obj) = profile.as_object() else {
        return Err(ToolError::new(E_SCHEMA, "profile: ожидается объект").with_path(base));
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Err(
            ToolError::new(E_SCHEMA, "profile.type: не указан тип профиля")
                .with_path(format!("{base}/type")),
        );
    };
    match kind {
        "circle" => {
            positive_number(obj, "radius", base)?;
            Ok(())
        }
        "polygon" => {
            let Some(points) = obj.get("points") else {
                return Err(ToolError::new(E_ARG, "поле points обязательно")
                    .with_path(format!("{base}/points")));
            };
            validate_points2(points, &format!("{base}/points"), 3, MAX_SKETCH_POINTS)?;
            Ok(())
        }
        "plate" => {
            let Some(outer) = obj.get("outer") else {
                return Err(ToolError::new(E_ARG, "поле outer обязательно")
                    .with_path(format!("{base}/outer")));
            };
            validate_points2(outer, &format!("{base}/outer"), 3, MAX_SKETCH_POINTS)?;
            if let Some(holes) = obj.get("holes") {
                let Some(holes) = holes.as_array() else {
                    return Err(ToolError::new(E_ARG, "holes: ожидается массив")
                        .with_path(format!("{base}/holes")));
                };
                if holes.len() > MAX_FEATURES {
                    return Err(ToolError::new(
                        E_LIMIT,
                        format!("отверстий больше предела {MAX_FEATURES}"),
                    )
                    .with_path(format!("{base}/holes")));
                }
                for (index, hole) in holes.iter().enumerate() {
                    let hole_base = format!("{base}/holes/{index}");
                    let Some(hole_obj) = hole.as_object() else {
                        return Err(ToolError::new(E_ARG, "отверстие: ожидается объект")
                            .with_path(hole_base));
                    };
                    positive_number(hole_obj, "radius", &hole_base)?;
                    number_array::<2>(hole_obj, "center", &hole_base)?;
                }
            }
            Ok(())
        }
        "sketch_v1" => {
            let sketch = obj.get("sketch").ok_or_else(|| {
                ToolError::new(E_SCHEMA, "sketch_v1 requires a sketch")
                    .with_path(format!("{base}/sketch"))
            })?;
            let parsed: qubite_cad::exact_sketch::ExactSketch =
                serde_json::from_value(sketch.clone()).map_err(|e| {
                    ToolError::new(E_SCHEMA, format!("invalid sketch_v1: {e}"))
                        .with_path(format!("{base}/sketch"))
                })?;
            parsed.resolve().map_err(|e| {
                ToolError::new(E_ARG, e.to_string()).with_path(format!("{base}/sketch"))
            })?;
            Ok(())
        }
        other => Err(ToolError::new(
            E_SCHEMA,
            format!(
                "неизвестный тип профиля «{other}»; допустимы circle, polygon, plate, sketch_v1"
            ),
        )
        .with_path(format!("{base}/type"))),
    }
}

fn validate_sketch(sketch: &Value, base: &str) -> Result<(), ToolError> {
    let Some(obj) = sketch.as_object() else {
        return Err(ToolError::new(E_SCHEMA, "sketch: ожидается объект").with_path(base));
    };
    let Some(points) = obj.get("points") else {
        return Err(
            ToolError::new(E_ARG, "поле points обязательно").with_path(format!("{base}/points"))
        );
    };
    let point_count = validate_points2(points, &format!("{base}/points"), 3, MAX_SKETCH_POINTS)?;

    let Some(lines) = obj.get("lines").and_then(Value::as_array) else {
        return Err(
            ToolError::new(E_ARG, "lines: ожидается массив пар индексов")
                .with_path(format!("{base}/lines")),
        );
    };
    if lines.len() > MAX_SKETCH_LINES {
        return Err(ToolError::new(
            E_LIMIT,
            format!(
                "линий больше предела {MAX_SKETCH_LINES}: получено {}",
                lines.len()
            ),
        )
        .with_path(format!("{base}/lines")));
    }
    for (index, line) in lines.iter().enumerate() {
        let line_path = format!("{base}/lines/{index}");
        let Some(pair) = line.as_array().filter(|p| p.len() == 2) else {
            return Err(ToolError::new(E_ARG, "линия: ожидается [p0, p1]").with_path(line_path));
        };
        for (end, raw) in pair.iter().enumerate() {
            let Some(point) = raw.as_u64() else {
                return Err(ToolError::new(E_ARG, "индекс точки: ожидается целое")
                    .with_path(format!("{line_path}/{end}")));
            };
            if point as usize >= point_count {
                return Err(ToolError::new(
                    E_ARG,
                    format!("точка #{point} не существует (всего {point_count})"),
                )
                .with_path(format!("{line_path}/{end}")));
            }
        }
    }

    if let Some(constraints) = obj.get("constraints") {
        let Some(array) = constraints.as_array() else {
            return Err(ToolError::new(E_ARG, "constraints: ожидается массив")
                .with_path(format!("{base}/constraints")));
        };
        if array.len() > MAX_SKETCH_CONSTRAINTS {
            return Err(ToolError::new(
                E_LIMIT,
                format!("ограничений больше предела {MAX_SKETCH_CONSTRAINTS}"),
            )
            .with_path(format!("{base}/constraints")));
        }
        for (index, constraint) in array.iter().enumerate() {
            let constraint_path = format!("{base}/constraints/{index}");
            let Some(kind) = constraint.get("type").and_then(Value::as_str) else {
                return Err(ToolError::new(E_SCHEMA, "constraint.type: не указан тип")
                    .with_path(format!("{constraint_path}/type")));
            };
            match kind {
                "coincident" | "horizontal" | "vertical" | "distance" | "fixed_point" => {}
                other => {
                    return Err(ToolError::new(
                        E_SCHEMA,
                        format!(
                            "неизвестный тип ограничения «{other}»; допустимы coincident, \
                             horizontal, vertical, distance, fixed_point"
                        ),
                    )
                    .with_path(format!("{constraint_path}/type")));
                }
            }
        }
    }
    Ok(())
}

/// Проверяет JSON-поля фичи и лимиты; индексы/пути — в стиле `/feature/...`.
pub fn validate_feature_value(value: &Value) -> Result<(), ToolError> {
    const BASE: &str = "/feature";
    let Some(obj) = value.as_object() else {
        return Err(ToolError::new(E_SCHEMA, "фича должна быть JSON-объектом").with_path(BASE));
    };
    if let Some(name) = obj.get("name") {
        let valid = name
            .as_str()
            .is_some_and(|text| !text.is_empty() && text.chars().count() <= MAX_NAME_LEN);
        if !valid {
            return Err(ToolError::new(
                E_ARG,
                format!("name: ожидается непустая строка до {MAX_NAME_LEN} символов"),
            )
            .with_path(format!("{BASE}/name")));
        }
    }
    if let Some(mode) = obj.get("mode") {
        let valid = matches!(mode.as_str(), Some("add" | "cut" | "intersect"));
        if !valid {
            return Err(
                ToolError::new(E_ARG, "mode: допустимо add, cut или intersect")
                    .with_path(format!("{BASE}/mode")),
            );
        }
    }
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Err(
            ToolError::new(E_SCHEMA, "не указано поле type").with_path(format!("{BASE}/type"))
        );
    };
    match kind {
        "box" => {
            let size = number_array::<3>(obj, "size", BASE)?;
            for (index, value) in size.iter().enumerate() {
                if *value <= 0.0 {
                    return Err(ToolError::new(
                        E_ARG,
                        format!(
                            "size[{index}]: размер должен быть положительным, получено {value}"
                        ),
                    )
                    .with_path(format!("{BASE}/size/{index}")));
                }
            }
            optional_at(obj, BASE)?;
        }
        "cylinder" => {
            positive_number(obj, "radius", BASE)?;
            positive_number(obj, "height", BASE)?;
            optional_at(obj, BASE)?;
            optional_segments(obj, BASE)?;
        }
        "sphere" => {
            positive_number(obj, "radius", BASE)?;
            optional_at(obj, BASE)?;
            optional_segments(obj, BASE)?;
        }
        "cone" => {
            positive_number(obj, "radius", BASE)?;
            positive_number(obj, "height", BASE)?;
            optional_at(obj, BASE)?;
            optional_segments(obj, BASE)?;
        }
        "face_sketch_boss" => {
            positive_number(obj, "height", BASE)?;
            let support = obj
                .get("support")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    ToolError::new(E_SCHEMA, "support: укажите source_feature_id и side")
                        .with_path("/feature/support")
                })?;
            if !support
                .get("source_feature_id")
                .and_then(Value::as_u64)
                .is_some_and(|id| id > 0 && id <= u64::from(u32::MAX))
            {
                return Err(ToolError::new(
                    E_ARG,
                    "source_feature_id: нужен стабильный id фичи, не её index",
                )
                .with_path("/feature/support/source_feature_id"));
            }
            if !matches!(
                support.get("side").and_then(Value::as_str),
                Some("x_min" | "x_max" | "y_min" | "y_max" | "z_min" | "z_max")
            ) {
                return Err(ToolError::new(E_ARG, "side: неизвестная сторона опоры")
                    .with_path("/feature/support/side"));
            }
            let profile = obj.get("profile").ok_or_else(|| {
                ToolError::new(E_SCHEMA, "требуется локальный профиль sketch_v1")
                    .with_path("/feature/profile")
            })?;
            if profile.get("type").and_then(Value::as_str) != Some("sketch_v1")
                || profile.pointer("/sketch/plane").is_some()
            {
                return Err(ToolError::new(
                    E_ARG,
                    "привязка грани требует локальный sketch_v1 без отдельной плоскости",
                )
                .with_path("/feature/profile"));
            }
            validate_profile(profile, "/feature/profile")?;
        }
        "through_all_cut" => {
            if !matches!(
                obj.get("direction").and_then(Value::as_str),
                Some("both" | "forward" | "reverse")
            ) {
                return Err(
                    ToolError::new(E_ARG, "direction: both, forward или reverse")
                        .with_path(format!("{BASE}/direction")),
                );
            }
            let profile = obj.get("profile").ok_or_else(|| {
                ToolError::new(E_ARG, "поле profile обязательно")
                    .with_path(format!("{BASE}/profile"))
            })?;
            validate_profile(profile, &format!("{BASE}/profile"))?;
            optional_at(obj, BASE)?;
        }
        "extrude" => {
            positive_number(obj, "height", BASE)?;
            optional_at(obj, BASE)?;
            let Some(profile) = obj.get("profile") else {
                return Err(ToolError::new(E_ARG, "поле profile обязательно")
                    .with_path(format!("{BASE}/profile")));
            };
            validate_profile(profile, &format!("{BASE}/profile"))?;
            if let Some(plane) = obj.get("on_plane")
                && !plane.is_null()
            {
                let valid = matches!(plane.as_str(), Some("xy" | "xz" | "yz"));
                if !valid {
                    return Err(ToolError::new(E_ARG, "on_plane: допустимо xy, xz или yz")
                        .with_path(format!("{BASE}/on_plane")));
                }
            }
            if let Some(symmetric) = obj.get("symmetric")
                && !symmetric.is_boolean()
            {
                return Err(ToolError::new(E_ARG, "symmetric: ожидается true или false")
                    .with_path(format!("{BASE}/symmetric")));
            }
        }
        "sketch_extrude" => {
            positive_number(obj, "height", BASE)?;
            optional_at(obj, BASE)?;
            let Some(sketch) = obj.get("sketch") else {
                return Err(ToolError::new(E_ARG, "поле sketch обязательно")
                    .with_path(format!("{BASE}/sketch")));
            };
            validate_sketch(sketch, &format!("{BASE}/sketch"))?;
        }
        "revolve" => {
            let angle = positive_number(obj, "angle_deg", BASE)?;
            if angle > 360.0 {
                return Err(ToolError::new(
                    E_ARG,
                    format!("angle_deg: допустимо (0, 360], получено {angle}"),
                )
                .with_path(format!("{BASE}/angle_deg")));
            }
            optional_at(obj, BASE)?;
            let Some(profile) = obj.get("profile") else {
                return Err(ToolError::new(E_ARG, "поле profile обязательно")
                    .with_path(format!("{BASE}/profile")));
            };
            validate_profile(profile, &format!("{BASE}/profile"))?;
            if profile.get("type").and_then(Value::as_str) != Some("polygon") {
                return Err(ToolError::new(
                    E_ARG,
                    "profile: тело вращения поддерживает только polygon",
                )
                .with_path(format!("{BASE}/profile/type")));
            }
        }
        "loft" => {
            let Some(sections) = obj.get("sections") else {
                return Err(ToolError::new(E_ARG, "поле sections обязательно")
                    .with_path(format!("{BASE}/sections")));
            };
            let Some(array) = sections.as_array() else {
                return Err(ToolError::new(E_ARG, "sections: ожидается массив сечений")
                    .with_path(format!("{BASE}/sections")));
            };
            if array.len() < 2 {
                return Err(ToolError::new(
                    E_ARG,
                    format!(
                        "sections: нужно не меньше 2 сечений, получено {}",
                        array.len()
                    ),
                )
                .with_path(format!("{BASE}/sections")));
            }
            if array.len() > MAX_FEATURES {
                return Err(ToolError::new(
                    E_LIMIT,
                    format!(
                        "сечений больше предела {MAX_FEATURES}: получено {}",
                        array.len()
                    ),
                )
                .with_path(format!("{BASE}/sections")));
            }
            let mut polygon_count: Option<usize> = None;
            for (index, section) in array.iter().enumerate() {
                let section_base = format!("{BASE}/sections/{index}");
                let Some(section_obj) = section.as_object() else {
                    return Err(
                        ToolError::new(E_ARG, "сечение: ожидается объект").with_path(section_base)
                    );
                };
                let Some(profile) = section_obj.get("profile") else {
                    return Err(ToolError::new(E_ARG, "поле profile обязательно")
                        .with_path(format!("{section_base}/profile")));
                };
                validate_profile(profile, &format!("{section_base}/profile"))?;
                if profile.get("type").and_then(Value::as_str) == Some("plate") {
                    return Err(ToolError::new(
                        E_ARG,
                        "profile: loft поддерживает только circle или polygon",
                    )
                    .with_path(format!("{section_base}/profile/type")));
                }
                if section_obj.contains_key("at") {
                    number_array::<3>(section_obj, "at", &section_base)?;
                }
                if let Some(points) = profile.get("points").and_then(Value::as_array) {
                    match polygon_count {
                        Some(count) if count != points.len() => {
                            return Err(ToolError::new(
                                E_ARG,
                                format!(
                                    "у polygon-секций должно быть одинаковое число точек \
                                     (ожидалось {count}, получено {})",
                                    points.len()
                                ),
                            )
                            .with_path(format!("{section_base}/profile/points")));
                        }
                        None => polygon_count = Some(points.len()),
                        _ => {}
                    }
                }
            }
            if let Some(ruled) = obj.get("ruled")
                && !ruled.is_boolean()
            {
                return Err(ToolError::new(E_ARG, "ruled: ожидается true или false")
                    .with_path(format!("{BASE}/ruled")));
            }
        }
        "sweep" => {
            let Some(profile) = obj.get("profile") else {
                return Err(ToolError::new(E_ARG, "поле profile обязательно")
                    .with_path(format!("{BASE}/profile")));
            };
            validate_profile(profile, &format!("{BASE}/profile"))?;
            if profile.get("type").and_then(Value::as_str) == Some("plate") {
                return Err(ToolError::new(
                    E_ARG,
                    "profile: sweep поддерживает только circle или polygon",
                )
                .with_path(format!("{BASE}/profile/type")));
            }
            let Some(path) = obj.get("path") else {
                return Err(ToolError::new(E_ARG, "поле path обязательно")
                    .with_path(format!("{BASE}/path")));
            };
            validate_path_spec(path, &format!("{BASE}/path"))?;
            if let Some(frame) = obj.get("frame") {
                validate_frame_spec(frame, &format!("{BASE}/frame"))?;
            }
        }
        "coil" => {
            positive_number(obj, "radius", BASE)?;
            let wire_radius = positive_number(obj, "wire_radius", BASE)?;
            let pitch = positive_number(obj, "pitch", BASE)?;
            positive_number(obj, "turns", BASE)?;
            optional_at(obj, BASE)?;
            if pitch < 2.0 * wire_radius {
                return Err(ToolError::new(
                    E_ARG,
                    format!(
                        "pitch: шаг {pitch} меньше диаметра провода {} — витки самопересекаются",
                        2.0 * wire_radius
                    ),
                )
                .with_path(format!("{BASE}/pitch")));
            }
            if let Some(axis) = obj.get("axis")
                && !matches!(axis.as_str(), Some("x" | "y" | "z"))
            {
                return Err(ToolError::new(E_ARG, "axis: допустимо x, y или z")
                    .with_path(format!("{BASE}/axis")));
            }
            if let Some(handedness) = obj.get("handedness")
                && !matches!(handedness.as_str(), Some("right" | "left"))
            {
                return Err(
                    ToolError::new(E_ARG, "handedness: допустимо right или left")
                        .with_path(format!("{BASE}/handedness")),
                );
            }
        }
        "scale" => {
            positive_number(obj, "factor", BASE)?;
            if obj.contains_key("center") && !obj["center"].is_null() {
                number_array::<3>(obj, "center", BASE)?;
            }
        }
        "split" => {
            if obj.contains_key("point") && !obj["point"].is_null() {
                number_array::<3>(obj, "point", BASE)?;
            }
            let normal = number_array::<3>(obj, "normal", BASE)?;
            let magnitude =
                (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            if magnitude <= 1.0e-12 {
                return Err(
                    ToolError::new(E_ARG, "normal: вектор нормали не должен быть нулевым")
                        .with_path(format!("{BASE}/normal")),
                );
            }
            if !matches!(
                obj.get("keep").and_then(Value::as_str),
                Some("positive" | "negative")
            ) {
                return Err(
                    ToolError::new(E_ARG, "keep: ожидается positive или negative")
                        .with_path(format!("{BASE}/keep")),
                );
            }
        }
        "offset" => {
            let Some(raw) = obj.get("distance") else {
                return Err(ToolError::new(E_ARG, "поле distance обязательно")
                    .with_path(format!("{BASE}/distance")));
            };
            let Some(distance) = finite_number(raw) else {
                return Err(ToolError::new(E_ARG, "distance: ожидается конечное число")
                    .with_path(format!("{BASE}/distance")));
            };
            if distance == 0.0 {
                return Err(
                    ToolError::new(E_ARG, "distance: смещение должно быть ненулевым")
                        .with_path(format!("{BASE}/distance")),
                );
            }
            if distance.abs() > MAX_COORD {
                return Err(ToolError::new(
                    E_LIMIT,
                    format!("distance: значение {distance} выходит за предел ±{MAX_COORD} мм"),
                )
                .with_path(format!("{BASE}/distance")));
            }
        }
        "thread" => {
            let thread_kind = match obj.get("kind").and_then(Value::as_str) {
                Some(kind @ ("external" | "internal")) => kind,
                _ => {
                    return Err(ToolError::new(
                        E_ARG,
                        "kind: ожидается \"external\" или \"internal\"",
                    )
                    .with_path(format!("{BASE}/kind")));
                }
            };
            positive_number(obj, "length", BASE)?;
            optional_at(obj, BASE)?;
            if let Some(axis) = obj.get("axis")
                && !matches!(axis.as_str(), Some("x" | "y" | "z"))
            {
                return Err(ToolError::new(E_ARG, "axis: допустимо x, y или z")
                    .with_path(format!("{BASE}/axis")));
            }
            if let Some(handedness) = obj.get("handedness")
                && !matches!(handedness.as_str(), Some("right" | "left"))
            {
                return Err(
                    ToolError::new(E_ARG, "handedness: допустимо right или left")
                        .with_path(format!("{BASE}/handedness")),
                );
            }
            if let Some(clearance) = obj.get("clearance")
                && !clearance.is_null()
            {
                let Some(num) = finite_number(clearance) else {
                    return Err(ToolError::new(E_ARG, "clearance: ожидается число")
                        .with_path(format!("{BASE}/clearance")));
                };
                if num < 0.0 || num > MAX_COORD {
                    return Err(ToolError::new(
                        E_ARG,
                        format!("clearance: ожидается число от 0 до {MAX_COORD}, получено {num}"),
                    )
                    .with_path(format!("{BASE}/clearance")));
                }
            }
            if let Some(mode) = obj.get("mode") {
                let expected = if thread_kind == "external" {
                    "add"
                } else {
                    "cut"
                };
                if mode.as_str() != Some(expected) {
                    return Err(ToolError::new(
                        E_ARG,
                        format!(
                            "mode: для резьбы kind \"{thread_kind}\" допустим только режим {expected}"
                        ),
                    )
                    .with_path(format!("{BASE}/mode")));
                }
            }
            let standard = obj.get("standard").filter(|value| !value.is_null());
            if let Some(standard) = standard
                && !standard
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty())
            {
                return Err(ToolError::new(E_ARG, "standard: ожидается непустая строка")
                    .with_path(format!("{BASE}/standard")));
            }
            let has_diameter = obj.get("diameter").is_some_and(|value| !value.is_null());
            let has_pitch = obj.get("pitch").is_some_and(|value| !value.is_null());
            if standard.is_none() && !(has_diameter && has_pitch) {
                return Err(ToolError::new(
                    E_ARG,
                    "thread: укажите standard (M3…M20 или M10x1.5) либо оба поля diameter и pitch",
                )
                .with_path(format!("{BASE}/standard")));
            }
            if has_diameter {
                positive_number(obj, "diameter", BASE)?;
            }
            if has_pitch {
                positive_number(obj, "pitch", BASE)?;
            }
        }
        "text" => {
            let Some(text) = obj.get("text") else {
                return Err(ToolError::new(E_ARG, "поле text обязательно")
                    .with_path(format!("{BASE}/text")));
            };
            let Some(text) = text.as_str() else {
                return Err(ToolError::new(E_ARG, "text: ожидается строка")
                    .with_path(format!("{BASE}/text")));
            };
            if text.is_empty() {
                return Err(ToolError::new(E_ARG, "text: строка не должна быть пустой")
                    .with_path(format!("{BASE}/text")));
            }
            if text.chars().count() > MAX_TEXT_LEN {
                return Err(ToolError::new(
                    E_LIMIT,
                    format!(
                        "text: длина не больше {MAX_TEXT_LEN} символов, получено {}",
                        text.chars().count()
                    ),
                )
                .with_path(format!("{BASE}/text")));
            }
            let mut visible = false;
            for ch in text.chars() {
                let Some(rows) = qubite_cad::font5x7::glyph(ch) else {
                    return Err(ToolError::new(
                        E_ARG,
                        format!(
                            "text: неизвестный символ «{ch}» (поддерживаются латинские A–Z, \
                             цифры 0–9, кириллица А–Я/Ё, пробел и знаки - _ . , : / ! ?)"
                        ),
                    )
                    .with_path(format!("{BASE}/text")));
                };
                if rows.iter().any(|row| *row != 0) {
                    visible = true;
                }
            }
            if !visible {
                return Err(ToolError::new(
                    E_ARG,
                    "text: строка не содержит видимых символов (только пробелы)",
                )
                .with_path(format!("{BASE}/text")));
            }
            positive_number(obj, "height", BASE)?;
            positive_number(obj, "depth", BASE)?;
            optional_at(obj, BASE)?;
            if obj.get("mode").and_then(Value::as_str) == Some("intersect") {
                return Err(ToolError::new(
                    E_ARG,
                    "mode: для text поддерживаются только add и cut",
                )
                .with_path(format!("{BASE}/mode")));
            }
        }
        "rib" => {
            let start = number_array::<3>(obj, "start", BASE)?;
            let end = number_array::<3>(obj, "end", BASE)?;
            if (start[2] - end[2]).abs() > 1.0e-9 {
                return Err(ToolError::new(
                    E_ARG,
                    format!(
                        "rib: ребро должно быть горизонтальным: start[2] = {} и end[2] = {} не совпадают",
                        start[2], end[2]
                    ),
                )
                .with_path(format!("{BASE}/end")));
            }
            let length = ((end[0] - start[0]).powi(2) + (end[1] - start[1]).powi(2)).sqrt();
            if length <= 1.0e-12 {
                return Err(ToolError::new(
                    E_ARG,
                    "rib: длина отрезка start→end по XY должна быть больше нуля",
                )
                .with_path(format!("{BASE}/end")));
            }
            positive_number(obj, "thickness", BASE)?;
            positive_number(obj, "height", BASE)?;
        }
        "step" => {
            let Some(path) = obj.get("path") else {
                return Err(ToolError::new(E_ARG, "поле path обязательно")
                    .with_path(format!("{BASE}/path")));
            };
            let Some(path_text) = path.as_str().filter(|text| !text.trim().is_empty()) else {
                return Err(
                    ToolError::new(E_ARG, "path: ожидается непустой путь к STEP-файлу")
                        .with_path(format!("{BASE}/path")),
                );
            };
            if path_text.contains('\0')
                || path_text.starts_with('~')
                || Path::new(path_text).is_absolute()
            {
                return Err(ToolError::new(
                    E_PATH,
                    "path: путь должен быть относительным внутри sandbox (без абсолютных путей, «~» и NUL)",
                )
                .with_path(format!("{BASE}/path")));
            }
            if path_text.len() > super::sandbox::MAX_PATH_LEN {
                return Err(ToolError::new(
                    E_LIMIT,
                    format!(
                        "path: путь длиннее предела {} символов",
                        super::sandbox::MAX_PATH_LEN
                    ),
                )
                .with_path(format!("{BASE}/path")));
            }
            optional_at(obj, BASE)?;
            if let Some(scale) = obj.get("scale").filter(|value| !value.is_null()) {
                let Some(num) = finite_number(scale) else {
                    return Err(
                        ToolError::new(E_ARG, "scale: ожидается положительное число")
                            .with_path(format!("{BASE}/scale")),
                    );
                };
                if num <= 0.0 || num > MAX_COORD {
                    return Err(ToolError::new(
                        E_ARG,
                        format!("scale: ожидается число в (0, {MAX_COORD}], получено {num}"),
                    )
                    .with_path(format!("{BASE}/scale")));
                }
            }
        }
        "fillet_all" => {
            positive_number(obj, "radius", BASE)?;
        }
        "chamfer_all" => {
            positive_number(obj, "distance", BASE)?;
        }
        "hole" => {
            positive_number(obj, "radius", BASE)?;
            optional_at(obj, BASE)?;
            if let Some(depth) = obj.get("depth")
                && !depth.is_null()
            {
                let Some(num) = finite_number(depth) else {
                    return Err(ToolError::new(E_ARG, "depth: ожидается число или null")
                        .with_path(format!("{BASE}/depth")));
                };
                if num <= 0.0 || num > MAX_COORD {
                    return Err(ToolError::new(
                        E_ARG,
                        format!(
                            "depth: ожидается положительное число до {MAX_COORD}, получено {num}"
                        ),
                    )
                    .with_path(format!("{BASE}/depth")));
                }
            }
        }
        "shell" => {
            positive_number(obj, "thickness", BASE)?;
            if let Some(open_top) = obj.get("open_top")
                && !open_top.is_boolean()
            {
                return Err(ToolError::new(E_ARG, "open_top: ожидается true или false")
                    .with_path(format!("{BASE}/open_top")));
            }
        }
        "fillet_edges" => {
            positive_number(obj, "radius", BASE)?;
            validate_edges_selector(obj, BASE)?;
        }
        "chamfer_edges" => {
            positive_number(obj, "distance", BASE)?;
            validate_edges_selector(obj, BASE)?;
        }
        "linear_pattern" => {
            required_uint(obj, "of", BASE)?;
            optional_number(obj, "dx", BASE)?;
            optional_number(obj, "dy", BASE)?;
            optional_number(obj, "dz", BASE)?;
            if let Some(count) = optional_uint(obj, "count", BASE)? {
                if count == 0 {
                    return Err(ToolError::new(E_ARG, "count: ожидается не меньше 1")
                        .with_path(format!("{BASE}/count")));
                }
                if count > u64::from(MAX_PATTERN_COUNT) {
                    return Err(ToolError::new(
                        E_LIMIT,
                        format!("count: допустимо 1..={MAX_PATTERN_COUNT}, получено {count}"),
                    )
                    .with_path(format!("{BASE}/count")));
                }
            }
        }
        "mirror" => {
            required_uint(obj, "of", BASE)?;
            if let Some(plane) = obj.get("plane") {
                let valid = matches!(plane.as_str(), Some("xy" | "xz" | "yz"));
                if !valid {
                    return Err(ToolError::new(E_ARG, "plane: допустимо yz, xz или xy")
                        .with_path(format!("{BASE}/plane")));
                }
            }
            optional_number(obj, "offset", BASE)?;
        }
        "circular_pattern" => {
            required_uint(obj, "of", BASE)?;
            if let Some(count) = optional_uint(obj, "count", BASE)? {
                if count < 2 {
                    return Err(ToolError::new(E_ARG, "count: ожидается не меньше 2")
                        .with_path(format!("{BASE}/count")));
                }
                if count > u64::from(MAX_PATTERN_COUNT) {
                    return Err(ToolError::new(
                        E_LIMIT,
                        format!("count: допустимо 2..={MAX_PATTERN_COUNT}, получено {count}"),
                    )
                    .with_path(format!("{BASE}/count")));
                }
            }
            if let Some(axis) = obj.get("axis") {
                let valid = matches!(axis.as_str(), Some("x" | "y" | "z"));
                if !valid {
                    return Err(ToolError::new(E_ARG, "axis: допустимо x, y или z")
                        .with_path(format!("{BASE}/axis")));
                }
            }
            optional_at(obj, BASE)?;
            let angle = obj
                .get("angle_deg")
                .or_else(|| obj.get("angle"))
                .filter(|value| !value.is_null());
            if let Some(raw) = angle {
                let path = format!("{BASE}/angle_deg");
                let Some(num) = finite_number(raw) else {
                    return Err(ToolError::new(E_ARG, "angle_deg: ожидается конечное число")
                        .with_path(path));
                };
                if !(0.0 < num && num <= 360.0) {
                    return Err(ToolError::new(
                        E_ARG,
                        format!("angle_deg: ожидается число в (0, 360], получено {num}"),
                    )
                    .with_path(path));
                }
            }
        }
        other => {
            return Err(ToolError::new(
                E_SCHEMA,
                format!(
                    "неизвестный тип фичи «{other}»; допустимы box, cylinder, sphere, cone, \
                     extrude, face_sketch_boss, through_all_cut, sketch_extrude, revolve, loft, sweep, coil, thread, scale, split, \
                     offset, step, text, rib, fillet_all, chamfer_all, hole, shell, fillet_edges, \
                     chamfer_edges, linear_pattern, mirror, circular_pattern"
                ),
            )
            .with_path(format!("{BASE}/type")));
        }
    }
    Ok(())
}

/// Разбирает JSON фичи в [`Feature`] (имя хранится в `Feature.name`).
pub fn parse_feature(value: &Value) -> Result<Feature, ToolError> {
    validate_feature_value(value)?;
    let feature: Feature = serde_json::from_value(value.clone()).map_err(|err| {
        ToolError::new(E_SCHEMA, format!("не удалось разобрать фичу: {err}"))
            .with_path("/feature")
            .with_retryable(false)
    })?;
    Ok(feature)
}

// ==================== Сериализация фич ====================

/// Имя типа фичи (как в JSON).
pub fn feature_type_name(feature: &Feature) -> &'static str {
    match &feature.kind {
        FeatureKind::Box { .. } => "box",
        FeatureKind::Cylinder { .. } => "cylinder",
        FeatureKind::Sphere { .. } => "sphere",
        FeatureKind::Cone { .. } => "cone",
        FeatureKind::FaceSketchBoss(_) => "face_sketch_boss",
        FeatureKind::ThroughAllCut(_) => "through_all_cut",
        FeatureKind::Extrude { .. } => "extrude",
        FeatureKind::SketchExtrude { .. } => "sketch_extrude",
        FeatureKind::Revolve { .. } => "revolve",
        FeatureKind::Loft { .. } => "loft",
        FeatureKind::Sweep { .. } => "sweep",
        FeatureKind::Coil { .. } => "coil",
        FeatureKind::Scale { .. } => "scale",
        FeatureKind::Split { .. } => "split",
        FeatureKind::Offset { .. } => "offset",
        FeatureKind::Thread { .. } => "thread",
        FeatureKind::Step { .. } => "step",
        FeatureKind::FilletAll { .. } => "fillet_all",
        FeatureKind::ChamferAll { .. } => "chamfer_all",
        FeatureKind::Hole { .. } => "hole",
        FeatureKind::Shell { .. } => "shell",
        FeatureKind::FilletEdges { .. } => "fillet_edges",
        FeatureKind::ChamferEdges { .. } => "chamfer_edges",
        FeatureKind::LinearPattern { .. } => "linear_pattern",
        FeatureKind::CircularPattern { .. } => "circular_pattern",
        FeatureKind::Mirror { .. } => "mirror",
        FeatureKind::Text { .. } => "text",
        FeatureKind::Rib { .. } => "rib",
    }
}

/// Режим фичи (у операций над телом и паттернов его нет).
pub fn feature_mode(feature: &Feature) -> Option<&'static str> {
    match &feature.kind {
        FeatureKind::FaceSketchBoss(_) => Some("add"),
        FeatureKind::ThroughAllCut(_) => Some("cut"),
        FeatureKind::Box { mode, .. }
        | FeatureKind::Cylinder { mode, .. }
        | FeatureKind::Sphere { mode, .. }
        | FeatureKind::Cone { mode, .. }
        | FeatureKind::Extrude { mode, .. }
        | FeatureKind::SketchExtrude { mode, .. }
        | FeatureKind::Revolve { mode, .. }
        | FeatureKind::Loft { mode, .. }
        | FeatureKind::Sweep { mode, .. }
        | FeatureKind::Coil { mode, .. }
        | FeatureKind::Step { mode, .. }
        | FeatureKind::Text { mode, .. }
        | FeatureKind::Rib { mode, .. }
        | FeatureKind::Hole { mode, .. } => Some(mode_name(*mode)),
        FeatureKind::Thread { kind, .. } => Some(match kind {
            qubite_cad::part::ThreadKind::External => "add",
            qubite_cad::part::ThreadKind::Internal => "cut",
        }),
        FeatureKind::FilletAll { .. }
        | FeatureKind::ChamferAll { .. }
        | FeatureKind::Shell { .. }
        | FeatureKind::FilletEdges { .. }
        | FeatureKind::ChamferEdges { .. }
        | FeatureKind::LinearPattern { .. }
        | FeatureKind::CircularPattern { .. }
        | FeatureKind::Mirror { .. }
        | FeatureKind::Scale { .. }
        | FeatureKind::Split { .. }
        | FeatureKind::Offset { .. } => None,
    }
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Add => "add",
        Mode::Cut => "cut",
        Mode::Intersect => "intersect",
    }
}

fn num(value: f64) -> String {
    if (value - value.round()).abs() < 1e-9 {
        format!("{}", value.round() as i64)
    } else {
        let text = format!("{value:.4}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn vec3_text(at: [f64; 3]) -> String {
    format!("[{}, {}, {}]", num(at[0]), num(at[1]), num(at[2]))
}

/// Короткое описание фичи для `list_features`.
pub fn feature_summary(feature: &Feature) -> String {
    let body = match &feature.kind {
        FeatureKind::Box { size, at, .. } => format!(
            "box {}×{}×{} @ {}",
            num(size[0]),
            num(size[1]),
            num(size[2]),
            vec3_text(*at)
        ),
        FeatureKind::Cylinder {
            radius, height, at, ..
        } => format!(
            "cylinder r={} h={} @ {}",
            num(*radius),
            num(*height),
            vec3_text(*at)
        ),
        FeatureKind::Sphere { radius, at, .. } => {
            format!("sphere r={} @ {}", num(*radius), vec3_text(*at))
        }
        FeatureKind::Cone {
            radius, height, at, ..
        } => format!(
            "cone r={} h={} @ {}",
            num(*radius),
            num(*height),
            vec3_text(*at)
        ),
        FeatureKind::FaceSketchBoss(boss) => format!(
            "face_sketch_boss #{} {} h={}",
            boss.support.source_feature_id,
            boss.support.side.label(),
            num(boss.height)
        ),
        FeatureKind::ThroughAllCut(cut) => format!(
            "through_all_cut {} @ {}",
            cut.direction.label(),
            vec3_text(cut.at)
        ),
        FeatureKind::Extrude {
            profile,
            height,
            at,
            ..
        } => format!(
            "extrude h={} profile={} @ {}",
            num(*height),
            profile_name(profile),
            vec3_text(*at)
        ),
        FeatureKind::SketchExtrude {
            sketch, height, at, ..
        } => format!(
            "sketch_extrude h={} точек={} линий={} @ {}",
            num(*height),
            sketch.points.len(),
            sketch.lines.len(),
            vec3_text(*at)
        ),
        FeatureKind::Revolve {
            profile,
            angle_deg,
            at,
            ..
        } => format!(
            "revolve angle={}° profile={} @ {}",
            num(*angle_deg),
            profile_name(profile),
            vec3_text(*at)
        ),
        FeatureKind::Loft {
            sections, ruled, ..
        } => format!(
            "loft секций={} {}",
            sections.len(),
            if *ruled {
                "линейчатый"
            } else {
                "гладкий"
            }
        ),
        FeatureKind::Sweep { profile, path, .. } => format!(
            "sweep profile={} path={}",
            profile_name(profile),
            match path {
                qubite_cad::part::PathSpec::Polyline { .. } => "polyline",
                qubite_cad::part::PathSpec::Helix { .. } => "helix",
                qubite_cad::part::PathSpec::Spline { .. } => "spline",
            }
        ),
        FeatureKind::Coil {
            radius,
            wire_radius,
            pitch,
            turns,
            ..
        } => format!(
            "coil r={} wire={} pitch={} turns={}",
            num(*radius),
            num(*wire_radius),
            num(*pitch),
            num(*turns)
        ),
        FeatureKind::Thread {
            kind,
            standard,
            diameter,
            pitch,
            length,
            ..
        } => {
            let kind = match kind {
                qubite_cad::part::ThreadKind::External => "external",
                qubite_cad::part::ThreadKind::Internal => "internal",
            };
            let size = match standard {
                Some(standard) => standard.clone(),
                None => format!(
                    "d{}×{}",
                    num(diameter.unwrap_or(0.0)),
                    num(pitch.unwrap_or(0.0))
                ),
            };
            format!("thread {kind} {size} L={}", num(*length))
        }
        FeatureKind::Step { path, at, .. } => {
            format!("step {} @ {}", path, vec3_text(*at))
        }
        FeatureKind::FilletAll { radius } => format!("fillet_all r={}", num(*radius)),
        FeatureKind::ChamferAll { distance } => format!("chamfer_all d={}", num(*distance)),
        FeatureKind::Hole {
            radius, depth, at, ..
        } => format!(
            "hole r={} {} @ {}",
            num(*radius),
            depth
                .map(|depth| format!("h={}", num(depth)))
                .unwrap_or_else(|| "насквозь".to_string()),
            vec3_text(*at)
        ),
        FeatureKind::Shell {
            thickness,
            open_top,
            ..
        } => format!(
            "shell t={}{}",
            num(*thickness),
            if *open_top {
                " (открыт верх)"
            } else {
                " (замкнута)"
            }
        ),
        FeatureKind::FilletEdges { radius, .. } => format!("fillet_edges r={}", num(*radius)),
        FeatureKind::ChamferEdges { distance, .. } => {
            format!("chamfer_edges d={}", num(*distance))
        }
        FeatureKind::LinearPattern {
            of,
            dx,
            dy,
            dz,
            count,
        } => format!(
            "linear_pattern of=#{of} ×{count} шаг=({}, {}, {})",
            num(*dx),
            num(*dy),
            num(*dz)
        ),
        FeatureKind::CircularPattern {
            of,
            count,
            axis,
            at,
            angle_deg,
        } => format!(
            "circular_pattern of=#{of} ×{count} ось={} угол={}° @ {}",
            match axis {
                Axis::X => "x",
                Axis::Y => "y",
                Axis::Z => "z",
            },
            num(*angle_deg),
            vec3_text(*at)
        ),
        FeatureKind::Mirror { of, plane, offset } => {
            format!("mirror of=#{of} {plane} off={}", num(*offset))
        }
        FeatureKind::Scale { factor, center } => match center {
            Some(center) => format!("scale ×{} @ {}", num(*factor), vec3_text(*center)),
            None => format!("scale ×{}", num(*factor)),
        },
        FeatureKind::Split {
            point,
            normal,
            keep,
        } => format!(
            "split {} {} keep={}",
            vec3_text(*point),
            vec3_text(*normal),
            match keep {
                qubite_cad::part::SplitKeep::Positive => "positive",
                qubite_cad::part::SplitKeep::Negative => "negative",
            }
        ),
        FeatureKind::Offset { distance } => format!("offset {}", num(*distance)),
        FeatureKind::Text {
            text,
            height,
            depth,
            at,
            ..
        } => format!(
            "text «{}» h={} depth={} @ {}",
            text,
            num(*height),
            num(*depth),
            vec3_text(*at)
        ),
        FeatureKind::Rib {
            start,
            end,
            thickness,
            height,
            ..
        } => format!(
            "rib {}→{} t={} h={}",
            vec3_text(*start),
            vec3_text(*end),
            num(*thickness),
            num(*height)
        ),
    };
    match feature.name.as_deref().filter(|n| !n.is_empty()) {
        Some(name) => format!("{name}: {body}"),
        None => body,
    }
}

fn profile_name(profile: &qubite_cad::part::Profile) -> &'static str {
    match profile {
        qubite_cad::part::Profile::Circle { .. } => "circle",
        qubite_cad::part::Profile::Polygon { .. } => "polygon",
        qubite_cad::part::Profile::Plate { .. } => "plate",
        qubite_cad::part::Profile::SketchV1 { .. } => "sketch_v1",
    }
}

/// JSON фичи по serde-схеме (включая `name`).
pub fn feature_value(feature: &Feature) -> Value {
    serde_json::to_value(feature).unwrap_or(Value::Null)
}

// ==================== Документы ====================

/// Документ детали в памяти сессии.
pub struct PartDoc {
    /// Идентификатор документа (`p1`, `p2`, …).
    pub id: String,
    /// Абсолютный путь внутри sandbox, если деталь привязана к файлу.
    pub path: Option<PathBuf>,
    /// Путь относительно `--root` (то, что показываем клиенту).
    pub rel_path: Option<String>,
    /// Можно ли перезаписывать `path` без `overwrite` (документ открыт из файла
    /// или уже сохранялся).
    pub path_owned: bool,
    /// Параметрическая модель.
    pub part: Part,
    /// Ревизия: растёт на каждой мутации.
    pub revision: u64,
    /// Есть ли несохранённые изменения.
    pub dirty: bool,
    /// Кэш построенного тела для `(revision, active_count)`.
    pub cached: Option<Solid>,
    /// Ключ кэша.
    pub cached_key: Option<(u64, usize)>,
    /// Необязательный блок `material` из `part.json`.
    pub material: Option<Value>,
    /// Текст последней ошибки построения.
    pub last_error: Option<String>,
    /// Хеш содержимого файла на диске на момент открытия/последнего
    /// сохранения: по нему `save_part` ловит внешнюю правку (CLI/другой
    /// процесс) и возвращает `E_CONFLICT`.
    pub disk_hash: Option<u64>,
}

impl PartDoc {
    /// Новый документ.
    pub fn new(id: String, part: Part, path: Option<PathBuf>, rel_path: Option<String>) -> Self {
        Self {
            id,
            path,
            rel_path,
            path_owned: false,
            part,
            revision: 0,
            dirty: false,
            cached: None,
            cached_key: None,
            material: None,
            last_error: None,
            disk_hash: None,
        }
    }

    /// Сколько фич активно с учётом `Part.rollback`.
    pub fn active_count(&self) -> usize {
        self.part.built_count()
    }

    /// Последний активный индекс (0-based) или `None` для пустой детали.
    pub fn active_through(&self) -> Option<usize> {
        self.active_count().checked_sub(1)
    }

    /// Мутация: новая ревизия, dirty, сброс кэша.
    pub fn mark_dirty(&mut self) {
        self.revision += 1;
        self.dirty = true;
        self.cached = None;
        self.cached_key = None;
        self.last_error = None;
    }

    /// Префикс детали из первых `count` фич.
    pub fn prefix_part(&self, count: usize) -> Part {
        Part {
            schema_version: self.part.schema_version,
            name: self.part.name.clone(),
            units: self.part.units.clone(),
            parameters: self.part.parameters.clone(),
            material: self.part.material.clone(),
            rollback: None,
            next_feature_id: self.part.next_feature_id,
            features: self.part.features.iter().take(count).cloned().collect(),
            expression_sources: self.part.expression_sources.clone(),
            base_dir: self.part.base_dir.clone(),
        }
    }

    /// Строит (или берёт из кэша) тело из первых `count` фич.
    pub fn ensure_solid(&mut self, count: usize) -> Result<(), ToolError> {
        let key = (self.revision, count);
        if self.cached.is_some() && self.cached_key == Some(key) {
            return Ok(());
        }
        let part = self.prefix_part(count);
        match build_solid(&part) {
            Ok(solid) => {
                self.cached = Some(solid);
                self.cached_key = Some(key);
                self.last_error = None;
                Ok(())
            }
            Err(err) => {
                self.cached = None;
                self.cached_key = None;
                self.last_error = Some(err.message.clone());
                Err(err)
            }
        }
    }

    /// Построенное тело из кэша.
    pub fn solid(&self) -> Option<&Solid> {
        self.cached.as_ref()
    }
}

/// Хранилище открытых документов.
pub struct DocStore {
    docs: Vec<PartDoc>,
    next_id: u64,
    max_docs: usize,
}

impl DocStore {
    /// Пустое хранилище с лимитом документов.
    pub fn new(max_docs: usize) -> Self {
        Self {
            docs: Vec::new(),
            next_id: 1,
            max_docs,
        }
    }

    /// Добавляет документ и выдаёт `part_id`.
    pub fn insert(
        &mut self,
        part: Part,
        path: Option<PathBuf>,
        rel_path: Option<String>,
        material: Option<Value>,
    ) -> Result<String, ToolError> {
        if self.docs.len() >= self.max_docs {
            return Err(ToolError::new(
                E_LIMIT,
                format!("открыто максимум {} документов", self.max_docs),
            )
            .with_hint("сохраните и перезапустите сервер или увеличьте --max-docs")
            .with_retryable(false));
        }
        let id = format!("p{}", self.next_id);
        self.next_id += 1;
        let mut doc = PartDoc::new(id.clone(), part, path, rel_path);
        doc.material = material;
        self.docs.push(doc);
        Ok(id)
    }

    /// Документ по идентификатору.
    pub fn get(&self, id: &str) -> Result<&PartDoc, ToolError> {
        self.docs
            .iter()
            .find(|doc| doc.id == id)
            .ok_or_else(|| not_found_doc(id))
    }

    /// Документ по идентификатору (изменяемый).
    pub fn get_mut(&mut self, id: &str) -> Result<&mut PartDoc, ToolError> {
        self.docs
            .iter_mut()
            .find(|doc| doc.id == id)
            .ok_or_else(|| not_found_doc(id))
    }

    /// Документ, привязанный к абсолютному пути.
    pub fn find_by_path(&self, path: &Path) -> Option<&PartDoc> {
        self.docs
            .iter()
            .find(|doc| doc.path.as_deref() == Some(path))
    }
}

fn not_found_doc(id: &str) -> ToolError {
    ToolError::new(E_NOT_FOUND, format!("деталь «{id}» не найдена"))
        .with_hint("вызовите open_part или new_part и используйте выданный part_id")
        .with_retryable(false)
}

/// Детерминированный хеш содержимого файла (FNV-1a 64) для сверки ревизий
/// между процессами без внешних зависимостей.
pub fn content_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

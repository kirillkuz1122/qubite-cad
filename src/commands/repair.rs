//! `qc repair`: диагностика и безопасная починка `part.json`.
//!
//! Команда читает сырой JSON (даже если `Part::from_json` его не принимает),
//! находит нарушения инвариантов модели и по `--write` применяет только
//! безопасные автопочинки:
//!
//! - дубли `id` и `id <= 0`/отсутствующие `id` — новые последовательные `id`;
//! - `next_feature_id <= max(id)` или `0` — `max(id) + 1`;
//! - `rollback` больше длины истории или отрицательный — `min(rollback, len)`
//!   (отрицательный приводится к `0`);
//! - `schema_version: 1` — миграция в v2 (как в `Part::from_json`);
//! - пустое `name`, неизвестные поля — только предупреждения.
//!
//! Битые выражения, отсутствующие STEP-файлы и недопустимые параметры фич не
//! чинятся молча: они остаются в списке проблем и дают код возврата `5`.
//! Перед записью создаётся резервная копия `<file>.bak`, запись атомарная;
//! после починки файл проверяется через `Part::from_json`.
//!
//! Коды возврата: `0` — проблем нет или все найденные исправлены; `5` — есть
//! неисправленные проблемы (или предупреждения при `--strict`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::expr::{self, ParamValue};
use qubite_cad::part::{
    Feature, Part, SCHEMA_VERSION, UNITS_MM, resolve_feature_value, validate_kind,
};

use super::{acquire_part_lock, print_json};
use crate::cli::Cli;

/// Код возврата, когда остались проблемы модели.
const EXIT_REPAIR: u8 = 5;

/// Известные поля верхнего уровня `part.json`.
const KNOWN_FIELDS: [&str; 8] = [
    "schema_version",
    "name",
    "units",
    "parameters",
    "material",
    "rollback",
    "next_feature_id",
    "features",
];

/// Параметры `qc repair`.
#[derive(Debug, Args)]
pub struct RepairArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Применить безопасные починки и записать файл (с резервной копией `<file>.bak`).
    #[arg(long)]
    pub write: bool,

    /// Считать предупреждения ошибками.
    #[arg(long)]
    pub strict: bool,
}

/// Найденная проблема модели.
#[derive(Debug, Clone)]
struct Problem {
    /// Машиночитаемый код (`duplicate_id`, `rollback`, `expression`, …).
    code: &'static str,
    /// `error` или `warning`.
    severity: &'static str,
    /// Текст для пользователя.
    message: String,
    /// Путь до поля в JSON (`/features[0].id`, `/parameters.width`, …).
    path: String,
}

impl Problem {
    /// Проблема уровня `error`.
    fn error(code: &'static str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: "error",
            message: message.into(),
            path: path.into(),
        }
    }

    /// Предупреждение уровня `warning`.
    fn warning(code: &'static str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: "warning",
            message: message.into(),
            path: path.into(),
        }
    }

    /// JSON-представление `{code, severity, message, path}`.
    fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "severity": self.severity,
            "message": self.message,
            "path": self.path,
        })
    }
}

/// `qc repair`: диагностика, опциональная безопасная починка и отчёт.
pub fn run(cli: &Cli, args: &RepairArgs) -> Result<ExitCode, CadError> {
    let _lock = if args.write {
        Some(acquire_part_lock(&args.part)?)
    } else {
        None
    };

    let original = fs::read_to_string(&args.part).map_err(|source| CadError::Io {
        path: args.part.clone(),
        source,
    })?;
    let value: Value = serde_json::from_str(&original)?;
    let base_dir = part_base_dir(&args.part)?;
    let mut problems = diagnose(&value, &base_dir, args.strict);
    let mut fixed: Vec<String> = Vec::new();
    let mut written = false;

    if args.write && !problems.is_empty() {
        let mut candidate = value.clone();
        apply_fixes(&mut candidate, &mut fixed)?;
        if !fixed.is_empty() {
            let new_text = format!("{}\n", serde_json::to_string_pretty(&candidate)?);
            let mut remaining = diagnose(&candidate, &base_dir, args.strict);
            let mut abort = false;
            if let Err(err) = Part::from_json(&new_text)
                && !remaining.iter().any(|problem| problem.severity == "error")
            {
                remaining.push(Problem::error(
                    "unreadable",
                    "/",
                    format!("после починки файл не читается: {err}"),
                ));
                abort = true;
            }
            if abort {
                fixed.clear();
            } else {
                let backup = backup_path(&args.part);
                atomic::write_bytes(&backup, original.as_bytes()).map_err(|source| {
                    CadError::Io {
                        path: backup.clone(),
                        source,
                    }
                })?;
                atomic::write_bytes(&args.part, new_text.as_bytes()).map_err(|source| {
                    CadError::Io {
                        path: args.part.clone(),
                        source,
                    }
                })?;
                written = true;
                if remaining.iter().all(|problem| problem.severity != "error") {
                    let saved = fs::read_to_string(&args.part).map_err(|source| CadError::Io {
                        path: args.part.clone(),
                        source,
                    })?;
                    if let Err(err) = Part::from_json(&saved) {
                        remaining.push(Problem::error(
                            "unreadable",
                            "/",
                            format!("записанный файл не читается: {err}"),
                        ));
                    }
                }
            }
            problems = remaining;
        }
    }

    let failed = problems.iter().any(|problem| problem.severity == "error");
    if cli.json {
        let items: Vec<Value> = problems.iter().map(Problem::to_json).collect();
        print_json(&json!({
            "ok": !failed,
            "problems": items,
            "fixed": fixed,
        }))?;
    } else if !cli.quiet {
        print_report(&args.part, &problems, &fixed, written);
    }

    Ok(if failed {
        ExitCode::from(EXIT_REPAIR)
    } else {
        ExitCode::SUCCESS
    })
}

/// Абсолютный каталог файла `part.json` для относительных путей STEP.
fn part_base_dir(path: &Path) -> Result<PathBuf, CadError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if parent.is_absolute() {
        Ok(parent.to_path_buf())
    } else {
        let cwd = std::env::current_dir().map_err(|source| CadError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        Ok(cwd.join(parent))
    }
}

/// Путь резервной копии `<file>.bak`.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

/// Текстовый отчёт о проблемах и исправлениях.
fn print_report(path: &Path, problems: &[Problem], fixed: &[String], written: bool) {
    if problems.is_empty() {
        println!("Проблем нет: {}", path.display());
    } else {
        println!("Проблемы ({}):", problems.len());
        for problem in problems {
            println!(
                "  [{}] {} {}: {}",
                problem.severity, problem.code, problem.path, problem.message
            );
        }
    }
    if !fixed.is_empty() {
        println!("Исправлено ({}):", fixed.len());
        for item in fixed {
            println!("  — {item}");
        }
        if written {
            println!(
                "Записано: {} (резервная копия {})",
                path.display(),
                backup_path(path).display()
            );
        }
    }
}

/// Переводит предупреждения в ошибки при `--strict`.
fn finish(mut problems: Vec<Problem>, strict: bool) -> Vec<Problem> {
    if strict {
        for problem in &mut problems {
            if problem.severity == "warning" {
                problem.severity = "error";
            }
        }
    }
    problems
}

/// Диагностика сырого JSON детали.
fn diagnose(value: &Value, base_dir: &Path, strict: bool) -> Vec<Problem> {
    let mut problems = Vec::new();
    let Some(object) = value.as_object() else {
        problems.push(Problem::error(
            "structure",
            "/",
            "корневой элемент part.json должен быть объектом",
        ));
        return finish(problems, strict);
    };

    let schema_version = match object.get("schema_version") {
        None => SCHEMA_VERSION,
        Some(raw) => match raw.as_u64() {
            Some(version) if version == 1 || version == u64::from(SCHEMA_VERSION) => version as u32,
            Some(version) => {
                problems.push(Problem::error(
                    "schema_version",
                    "/schema_version",
                    format!(
                        "неподдерживаемая schema_version {version} (поддерживаются 1 и {SCHEMA_VERSION})"
                    ),
                ));
                SCHEMA_VERSION
            }
            None => {
                problems.push(Problem::error(
                    "schema_version",
                    "/schema_version",
                    "schema_version должен быть целым числом",
                ));
                SCHEMA_VERSION
            }
        },
    };
    let is_v1 = schema_version == 1;
    if is_v1 {
        problems.push(Problem::error(
            "schema_v1",
            "/schema_version",
            "устаревшая schema_version 1 — нужна миграция в v2",
        ));
    }

    match object.get("name") {
        Some(Value::String(name)) if name.trim().is_empty() => {
            problems.push(Problem::warning("empty_name", "/name", "имя детали пустое"));
        }
        Some(Value::String(_)) => {}
        Some(_) => problems.push(Problem::error(
            "structure",
            "/name",
            "name должен быть строкой",
        )),
        None => problems.push(Problem::error(
            "structure",
            "/name",
            "отсутствует поле name",
        )),
    }

    if let Some(units) = object.get("units") {
        match units.as_str() {
            Some(units) if units == UNITS_MM => {}
            Some(units) => problems.push(Problem::error(
                "units",
                "/units",
                format!("поддерживаются только миллиметры (\"{UNITS_MM}\"), получено \"{units}\""),
            )),
            None => problems.push(Problem::error(
                "units",
                "/units",
                "units должен быть строкой",
            )),
        }
    }

    for key in object.keys() {
        if !KNOWN_FIELDS.contains(&key.as_str()) {
            problems.push(Problem::warning(
                "unknown_field",
                format!("/{key}"),
                format!("неизвестное поле верхнего уровня «{key}»"),
            ));
        }
    }

    let features = match object.get("features").and_then(Value::as_array) {
        Some(features) if !features.is_empty() => features,
        Some(_) => {
            problems.push(Problem::error(
                "structure",
                "/features",
                "features: деталь должна содержать хотя бы одну фичу",
            ));
            return finish(problems, strict);
        }
        None => {
            problems.push(Problem::error(
                "structure",
                "/features",
                "отсутствует массив features",
            ));
            return finish(problems, strict);
        }
    };

    let mut parameters_valid = true;
    let parameters: BTreeMap<String, ParamValue> = match object.get("parameters") {
        None => BTreeMap::new(),
        Some(raw) => match serde_json::from_value(raw.clone()) {
            Ok(parameters) => parameters,
            Err(err) => {
                parameters_valid = false;
                problems.push(Problem::error(
                    "parameters",
                    "/parameters",
                    format!("parameters: {err}"),
                ));
                BTreeMap::new()
            }
        },
    };
    if parameters_valid && !parameters.is_empty() {
        let table = expr::resolve_parameters_detailed(&parameters);
        if let Some(fatal) = table.fatal {
            parameters_valid = false;
            problems.push(Problem::error(
                "expression",
                "/parameters",
                format!("parameters: {fatal}"),
            ));
        }
        for (name, err) in &table.errors {
            parameters_valid = false;
            problems.push(Problem::error(
                "expression",
                format!("/parameters.{name}"),
                format!("parameters.{name}: {err}"),
            ));
        }
    }

    let mut seen: HashSet<u32> = HashSet::new();
    for (index, feature) in features.iter().enumerate() {
        if !feature.is_object() {
            continue;
        }
        let raw = feature.get("id");
        let id = raw
            .and_then(Value::as_u64)
            .and_then(|id| u32::try_from(id).ok())
            .filter(|id| *id > 0);
        match id {
            Some(id) => {
                if !seen.insert(id) {
                    problems.push(Problem::error(
                        "duplicate_id",
                        format!("/features[{index}].id"),
                        format!("features[{index}].id: повторный id {id}"),
                    ));
                }
            }
            None if !is_v1 => {
                let detail = match raw {
                    None => "id отсутствует (в схеме v2 обязателен)".to_string(),
                    Some(Value::Number(number))
                        if number.as_i64().is_some_and(|value| value <= 0) =>
                    {
                        format!("id {number} должен быть больше нуля")
                    }
                    Some(other) => {
                        format!("id должен быть положительным целым числом, получено {other}")
                    }
                };
                problems.push(Problem::error(
                    "invalid_id",
                    format!("/features[{index}].id"),
                    format!("features[{index}].id: {detail}"),
                ));
            }
            None => {}
        }
    }
    let max_id = seen.iter().copied().max().unwrap_or(0);

    if object.contains_key("next_feature_id") || !is_v1 {
        match object.get("next_feature_id") {
            None => problems.push(Problem::error(
                "next_feature_id",
                "/next_feature_id",
                "поле next_feature_id отсутствует",
            )),
            Some(raw) => match raw.as_u64().and_then(|value| u32::try_from(value).ok()) {
                Some(next) if next > max_id => {}
                Some(next) => problems.push(Problem::error(
                    "next_feature_id",
                    "/next_feature_id",
                    format!(
                        "next_feature_id {next} должен быть больше максимального id фич ({max_id})"
                    ),
                )),
                None => problems.push(Problem::error(
                    "next_feature_id",
                    "/next_feature_id",
                    "next_feature_id должен быть неотрицательным целым числом",
                )),
            },
        }
    }

    if let Some(raw) = object.get("rollback")
        && !raw.is_null()
    {
        let message = match raw.as_i64() {
            Some(value) if value < 0 => Some(format!("rollback {value} отрицательный")),
            Some(value) if value > features.len() as i64 => Some(format!(
                "rollback {value} больше длины истории ({})",
                features.len()
            )),
            Some(_) => None,
            None => match raw.as_u64() {
                Some(value) if value > features.len() as u64 => Some(format!(
                    "rollback {value} больше длины истории ({})",
                    features.len()
                )),
                Some(_) => None,
                None => Some("rollback должен быть целым числом".to_string()),
            },
        };
        if let Some(message) = message {
            problems.push(Problem::error("rollback", "/rollback", message));
        }
    }

    for (index, feature) in features.iter().enumerate() {
        let Some(feature_object) = feature.as_object() else {
            problems.push(Problem::error(
                "structure",
                format!("/features[{index}]"),
                format!("features[{index}] должна быть объектом"),
            ));
            continue;
        };
        let base = format!("features[{index}]");

        if feature_object.get("type").and_then(Value::as_str) == Some("step") {
            match feature_object.get("path").and_then(Value::as_str) {
                Some(path) if path.trim().is_empty() => problems.push(Problem::error(
                    "step_path",
                    format!("/features[{index}].path"),
                    format!("{base}.path: путь к STEP пустой"),
                )),
                Some(path) => {
                    let raw_path = Path::new(path);
                    let resolved = if raw_path.is_absolute() {
                        raw_path.to_path_buf()
                    } else {
                        base_dir.join(raw_path)
                    };
                    if !resolved.is_file() {
                        problems.push(Problem::error(
                            "step_path",
                            format!("/features[{index}].path"),
                            format!(
                                "файл STEP не найден: {} (path «{path}»)",
                                resolved.display()
                            ),
                        ));
                    }
                }
                None => problems.push(Problem::error(
                    "step_path",
                    format!("/features[{index}].path"),
                    format!("{base}.path: путь к STEP отсутствует"),
                )),
            }
        }

        if !parameters_valid {
            continue;
        }
        let resolved = match resolve_feature_value(feature, &parameters, &base) {
            Ok(resolved) => resolved,
            Err(err) => {
                let message = match err {
                    CadError::InvalidParameter(message) => message,
                    other => other.to_string(),
                };
                if !message.starts_with("parameters:") {
                    let path = feature_error_path(&message, index);
                    problems.push(Problem::error("expression", path, message));
                }
                continue;
            }
        };
        let mut check = resolved;
        if let Some(object) = check.as_object_mut() {
            let id_ok = object
                .get("id")
                .and_then(Value::as_u64)
                .and_then(|id| u32::try_from(id).ok())
                .is_some_and(|id| id > 0);
            if !id_ok {
                object.insert("id".to_string(), json!(1));
            }
        }
        match serde_json::from_value::<Feature>(check) {
            Ok(feature) => {
                if let Err(err) = validate_kind(&feature.kind) {
                    problems.push(Problem::error(
                        "invalid_feature",
                        format!("/features[{index}]"),
                        format!("{base}: {err}"),
                    ));
                }
            }
            Err(err) => problems.push(Problem::error(
                "invalid_feature",
                format!("/features[{index}]"),
                format!("{base}: {err}"),
            )),
        }
    }

    finish(problems, strict)
}

/// Путь из сообщения `resolve_feature_value` (`features[0].size[0]: …`).
fn feature_error_path(message: &str, index: usize) -> String {
    if let Some((head, _)) = message.split_once(": ")
        && head.starts_with(&format!("features[{index}]"))
    {
        return format!("/{head}");
    }
    format!("/features[{index}]")
}

/// Применяет безопасные починки к сырому JSON и записывает их в `fixed`.
fn apply_fixes(value: &mut Value, fixed: &mut Vec<String>) -> Result<(), CadError> {
    let Some(object) = value.as_object_mut() else {
        return Ok(());
    };
    let is_v1 = object.get("schema_version").and_then(Value::as_u64) == Some(1);
    if is_v1 {
        fixed.push(format!(
            "schema_version: 1 → {SCHEMA_VERSION} (миграция v1→v2)"
        ));
    }
    let Some(features) = object.get_mut("features").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let feature_count = features.len();

    let mut used: HashSet<u32> = HashSet::new();
    let mut reassign: Vec<(usize, Option<u32>)> = Vec::new();
    for (index, feature) in features.iter().enumerate() {
        if !feature.is_object() {
            continue;
        }
        let id = feature
            .get("id")
            .and_then(Value::as_u64)
            .and_then(|id| u32::try_from(id).ok())
            .filter(|id| *id > 0);
        match id {
            Some(id) if used.insert(id) => {}
            Some(id) => reassign.push((index, Some(id))),
            None => reassign.push((index, None)),
        }
    }
    let mut candidate = used.iter().copied().max().unwrap_or(0).checked_add(1);
    for (index, old) in reassign {
        while candidate.is_none_or(|id| used.contains(&id)) {
            candidate = candidate.and_then(|id| id.checked_add(1));
        }
        let new_id = candidate.ok_or_else(|| {
            CadError::InvalidParameter(
                "features: не удалось назначить новый id (переполнение u32)".to_string(),
            )
        })?;
        if let Some(feature) = features.get_mut(index).and_then(Value::as_object_mut) {
            feature.insert("id".to_string(), json!(new_id));
        }
        let label = match old {
            Some(old) => format!("id {old}"),
            None => "id".to_string(),
        };
        fixed.push(format!("features[{index}]: {label} → {new_id}"));
        used.insert(new_id);
        candidate = candidate.and_then(|id| id.checked_add(1));
    }
    if is_v1 {
        for (index, feature) in features.iter_mut().enumerate() {
            if let Some(feature) = feature.as_object_mut()
                && feature.get("enabled") == Some(&Value::Bool(false))
            {
                feature.insert("enabled".to_string(), Value::Bool(true));
                fixed.push(format!(
                    "features[{index}].enabled: false → true (миграция v1)"
                ));
            }
        }
    }

    let max_id = used.iter().copied().max().unwrap_or(0);
    let desired_next = max_id.checked_add(1).ok_or_else(|| {
        CadError::InvalidParameter(
            "features: id фичи не может быть максимальным u32 (next_feature_id переполнен)"
                .to_string(),
        )
    })?;
    let current_next = object.get("next_feature_id");
    let next_needs_fix = match current_next {
        None => true,
        Some(raw) => !matches!(
            raw.as_u64().and_then(|value| u32::try_from(value).ok()),
            Some(next) if next > max_id
        ),
    };
    if next_needs_fix {
        let old = current_next
            .map(|raw| raw.to_string())
            .unwrap_or_else(|| "нет".to_string());
        object.insert("next_feature_id".to_string(), json!(desired_next));
        fixed.push(format!("next_feature_id: {old} → {desired_next}"));
    }

    if let Some(raw) = object.get("rollback").cloned()
        && !raw.is_null()
    {
        let fixed_value = match raw.as_i64() {
            Some(value) if value < 0 => 0usize,
            Some(value) => usize::try_from(value)
                .unwrap_or(feature_count)
                .min(feature_count),
            None => match raw.as_u64() {
                Some(value) => usize::try_from(value)
                    .unwrap_or(feature_count)
                    .min(feature_count),
                None => 0,
            },
        };
        if raw.as_u64() != Some(fixed_value as u64) {
            object.insert("rollback".to_string(), json!(fixed_value));
            fixed.push(format!("rollback: {raw} → {fixed_value}"));
        }
    }

    if is_v1 {
        object.insert("schema_version".to_string(), json!(SCHEMA_VERSION));
    }
    Ok(())
}

//! `qc params`: просмотр и правка именованных параметров и выражений.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};
use serde_json::{Map, Value, json};

use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::expr::{self, ParamValue};
use qubite_cad::part::Part;

use super::{acquire_part_lock, print_json, read_part};
use crate::cli::Cli;

/// Подкоманды `qc params`.
#[derive(Debug, Args)]
pub struct ParamsArgs {
    #[command(subcommand)]
    pub command: ParamsCommand,
}

/// Команды над параметрами детали.
#[derive(Debug, Subcommand)]
pub enum ParamsCommand {
    /// Показать параметры, их выражения и вычисленные значения.
    List(ParamsListArgs),
    /// Изменить или добавить параметр (`имя=число` или `имя=выражение`).
    Set(ParamsSetArgs),
    /// Показать вычисленные значения параметров (все или один).
    Eval(ParamsEvalArgs),
}

/// Аргументы `qc params list`.
#[derive(Debug, Args)]
pub struct ParamsListArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
}

/// Аргументы `qc params set`.
#[derive(Debug, Args)]
pub struct ParamsSetArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Присваивание `имя=значение` (число или строка-выражение).
    #[arg(value_name = "KEY=VALUE")]
    pub assignment: String,

    /// Дополнительно проверить, что геометрия собирается.
    #[arg(long)]
    pub geometry: bool,
}

/// Аргументы `qc params eval`.
#[derive(Debug, Args)]
pub struct ParamsEvalArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Имя параметра; без него показываются все.
    #[arg(value_name = "KEY")]
    pub key: Option<String>,
}

/// `qc params ...`: просмотр и правка параметров.
pub fn run(cli: &Cli, args: &ParamsArgs) -> Result<ExitCode, CadError> {
    match &args.command {
        ParamsCommand::List(args) => run_list(cli, args),
        ParamsCommand::Set(args) => run_set(cli, args),
        ParamsCommand::Eval(args) => run_eval(cli, args),
    }
}

fn read_value(path: &Path) -> Result<Value, CadError> {
    let text = fs::read_to_string(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(serde_json::from_str(&text)?)
}

fn parameters_from_value(value: &Value) -> Result<BTreeMap<String, ParamValue>, CadError> {
    match value.get("parameters") {
        Some(raw) => Ok(serde_json::from_value(raw.clone())?),
        None => Ok(BTreeMap::new()),
    }
}

fn format_number(value: f64) -> String {
    let rounded = value.round();
    if (value - rounded).abs() < 1e-9 && value.abs() <= 9.0e15 {
        format!("{}", rounded as i64)
    } else if value.is_finite() {
        let text = format!("{value:.6}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        value.to_string()
    }
}

fn available(values: &BTreeMap<String, f64>) -> String {
    if values.is_empty() {
        "нет".to_string()
    } else {
        values.keys().cloned().collect::<Vec<_>>().join(", ")
    }
}

fn run_list(cli: &Cli, args: &ParamsListArgs) -> Result<ExitCode, CadError> {
    let value = read_value(&args.part)?;
    let parameters = parameters_from_value(&value)?;
    let unit = value
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm")
        .to_string();
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let table = expr::resolve_parameters_detailed(&parameters);
    let ok = table.errors.is_empty() && table.fatal.is_none();

    if cli.json {
        let mut rows = Vec::new();
        for (param_name, param_value) in &parameters {
            let expression = match param_value {
                ParamValue::Number(number) => json!(number),
                ParamValue::Text(text) => json!(text),
            };
            rows.push(json!({
                "name": param_name,
                "expression": expression,
                "value": table.values.get(param_name).map(|v| json!(v)).unwrap_or(Value::Null),
                "unit": unit,
                "error": table
                    .errors
                    .get(param_name)
                    .map(|e| json!(e.to_string()))
                    .or_else(|| table.fatal.as_ref().map(|e| json!(e.to_string())))
                    .unwrap_or(Value::Null),
            }));
        }
        print_json(&json!({
            "command": "params",
            "action": "list",
            "name": name,
            "parameters": rows,
            "ok": ok,
        }))?;
    } else if cli.quiet {
        if let Some(err) = &table.fatal {
            eprintln!("{err}");
        }
        for (param_name, err) in &table.errors {
            eprintln!("{param_name}: {err}");
        }
    } else {
        println!("Параметры «{name}»:");
        if let Some(err) = &table.fatal {
            println!("  ошибка: {err}");
        }
        if parameters.is_empty() {
            println!("  параметров нет");
        } else {
            println!("{:<16} {:<24} {:<16} Ед.", "Имя", "Выражение", "Значение");
            for (param_name, param_value) in &parameters {
                let expression = match param_value {
                    ParamValue::Number(number) => format_number(*number),
                    ParamValue::Text(text) => text.clone(),
                };
                let resolved = table
                    .values
                    .get(param_name)
                    .map(|v| format_number(*v))
                    .unwrap_or_else(|| "ОШИБКА".to_string());
                println!(
                    "{:<16} {:<24} {:<16} {}",
                    param_name, expression, resolved, unit
                );
                if let Some(err) = table.errors.get(param_name) {
                    println!("  ошибка: {err}");
                }
            }
        }
    }

    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn parse_param_value(key: &str, raw: &str) -> Result<ParamValue, CadError> {
    if let Ok(number) = raw.parse::<f64>() {
        if number.is_finite() {
            return Ok(ParamValue::Number(number));
        }
        return Err(CadError::InvalidParameter(format!(
            "E032: значение параметра «{key}» не является конечным числом"
        )));
    }
    Ok(ParamValue::Text(raw.to_string()))
}

fn run_set(cli: &Cli, args: &ParamsSetArgs) -> Result<ExitCode, CadError> {
    let (key, raw_value) = args.assignment.split_once('=').ok_or_else(|| {
        CadError::InvalidParameter(format!(
            "«{}»: ожидается присваивание имя=значение",
            args.assignment
        ))
    })?;
    let key = key.trim();
    let raw_value = raw_value.trim();
    if key.is_empty() {
        return Err(CadError::InvalidParameter(
            "E034: недопустимое имя параметра «»: имя не может быть пустым".to_string(),
        ));
    }
    let param_value = parse_param_value(key, raw_value)?;

    let _lock = acquire_part_lock(&args.part)?;
    let mut value = read_value(&args.part)?;
    let Some(root) = value.as_object_mut() else {
        return Err(CadError::InvalidParameter(
            "part.json: ожидается JSON-объект".to_string(),
        ));
    };
    let parameters = root
        .entry("parameters".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(map) = parameters.as_object_mut() else {
        return Err(CadError::InvalidParameter(
            "parameters: ожидается JSON-объект".to_string(),
        ));
    };
    map.insert(key.to_string(), serde_json::to_value(&param_value)?);

    let candidate_text = serde_json::to_string_pretty(&value)?;
    let mut part = Part::from_json(&candidate_text)?;
    part.base_dir = read_part(&args.part)?.base_dir;
    if args.geometry || super::active_face_boss(&part) {
        part.evaluate()?;
    }
    let resolved_values = part.resolved_parameters()?;
    let resolved = resolved_values.get(key).copied().ok_or_else(|| {
        CadError::InvalidParameter(format!(
            "параметр «{key}» не найден после разбора; есть: {}",
            available(&resolved_values)
        ))
    })?;

    let mut output = candidate_text;
    output.push('\n');
    atomic::write_bytes(&args.part, output.as_bytes()).map_err(|source| CadError::Io {
        path: args.part.clone(),
        source,
    })?;

    if cli.json {
        print_json(&json!({
            "command": "params",
            "action": "set",
            "name": part.name,
            "parameter": key,
            "expression": match &param_value {
                ParamValue::Number(number) => json!(number),
                ParamValue::Text(text) => json!(text),
            },
            "value": resolved,
            "unit": part.units,
            "written": true,
            "file": args.part.display().to_string(),
        }))?;
    } else if !cli.quiet {
        println!(
            "Параметр «{key}» = {} {} (записано в {})",
            format_number(resolved),
            part.units,
            args.part.display()
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn run_eval(cli: &Cli, args: &ParamsEvalArgs) -> Result<ExitCode, CadError> {
    let part = read_part(&args.part)?;
    let values = part.resolved_parameters()?;
    if let Some(key) = &args.key {
        let key = key.trim();
        let value = values.get(key).copied().ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "параметр «{key}» не найден; есть: {}",
                available(&values)
            ))
        })?;
        if cli.json {
            print_json(&json!({
                "command": "params",
                "action": "eval",
                "name": key,
                "value": value,
                "unit": part.units,
            }))?;
        } else if !cli.quiet {
            println!("{key} = {}", format_number(value));
        }
    } else if cli.json {
        print_json(&json!({
            "command": "params",
            "action": "eval",
            "name": part.name,
            "parameters": values,
            "unit": part.units,
        }))?;
    } else if !cli.quiet {
        if values.is_empty() {
            println!("Параметров нет");
        } else {
            for (name, value) in &values {
                println!("{name} = {}", format_number(*value));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

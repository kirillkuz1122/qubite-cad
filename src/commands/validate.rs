//! `qc validate`: проверка `part.json` — разбор JSON, схема, параметры и
//! сборка тела без записи файлов.
//!
//! `--json` печатает отчёт `{ok, verdict, problems}`; `--geometry` оставлен
//! для совместимости (тело проверяется всегда), `--strict` превращает
//! предупреждения в ошибки.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::{Map, Value, json};

use qubite_cad::error::CadError;

use super::{EXIT_MODEL, exit_code, print_json, read_part};
use crate::cli::Cli;

/// Параметры проверки детали.
#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Проверить сборку тела (validate всегда строит тело; флаг для совместимости).
    #[arg(long)]
    pub geometry: bool,

    /// Считать предупреждения ошибками.
    #[arg(long)]
    pub strict: bool,
}

/// Одно замечание валидации.
struct Problem {
    /// `warning` или `error`.
    severity: &'static str,
    /// Текст замечания.
    message: String,
    /// Путь до поля в JSON (если известен).
    path: Option<&'static str>,
}

impl Problem {
    /// JSON-представление `{severity, message, path?}`.
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("severity".to_string(), json!(self.severity));
        map.insert("message".to_string(), json!(self.message));
        if let Some(path) = self.path {
            map.insert("path".to_string(), json!(path));
        }
        Value::Object(map)
    }
}

/// Печатает JSON-отчёт при `--json`.
fn emit_report(cli: &Cli, ok: bool, verdict: &str, problems: &[Problem]) -> Result<(), CadError> {
    if cli.json {
        let items: Vec<Value> = problems.iter().map(Problem::to_json).collect();
        print_json(&json!({
            "ok": ok,
            "verdict": verdict,
            "problems": items,
        }))?;
    }
    Ok(())
}

/// Ошибка чтения/разбора/сборки: отдаёт её как единственную проблему отчёта.
fn finish_error(cli: &Cli, err: &CadError) -> Result<ExitCode, CadError> {
    let problem = Problem {
        severity: "error",
        message: err.to_string(),
        path: None,
    };
    if cli.json {
        emit_report(cli, false, "errors", std::slice::from_ref(&problem))?;
    } else {
        eprintln!("qc: {err}");
    }
    Ok(ExitCode::from(exit_code(err)))
}

/// `qc validate`: разбор JSON, построение тела без записи файлов и отчёт.
pub fn run(cli: &Cli, args: &ValidateArgs) -> Result<ExitCode, CadError> {
    // Тело всегда строится (как и раньше); `--geometry` принимается для
    // совместимости с прежним обещанным интерфейсом и CI-примерами.
    let _ = args.geometry;

    let part = match read_part(&args.part) {
        Ok(part) => part,
        Err(err) => return finish_error(cli, &err),
    };
    let solid = match part.evaluate() {
        Ok(solid) => solid,
        Err(err) => return finish_error(cli, &err),
    };
    let faces = solid.iter_face().count();

    let mut problems: Vec<Problem> = Vec::new();
    let warning_severity = if args.strict { "error" } else { "warning" };
    if part.name.trim().is_empty() {
        problems.push(Problem {
            severity: warning_severity,
            message: "имя детали пустое".to_string(),
            path: Some("/name"),
        });
    }
    if let Some(rollback) = part.rollback {
        problems.push(Problem {
            severity: warning_severity,
            message: format!("установлен маркер rollback: строятся первые {rollback} фич"),
            path: Some("/rollback"),
        });
    }

    let has_error = problems.iter().any(|problem| problem.severity == "error");
    let has_warning = problems.iter().any(|problem| problem.severity == "warning");
    let verdict = if has_error {
        "errors"
    } else if has_warning {
        "warnings"
    } else {
        "ok"
    };
    let ok = !has_error;

    if cli.json {
        emit_report(cli, ok, verdict, &problems)?;
    } else if !cli.quiet {
        if has_error {
            for problem in &problems {
                match problem.path {
                    Some(path) => eprintln!("qc: {path}: {}", problem.message),
                    None => eprintln!("qc: {}", problem.message),
                }
            }
        } else {
            println!(
                "OK: {} — фич {}, граней {}",
                part.name,
                part.features.len(),
                faces
            );
            for problem in &problems {
                println!("WARN: {}", problem.message);
            }
        }
    }

    if has_error {
        Ok(ExitCode::from(EXIT_MODEL))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

//! `qc import`: импорт STEP-файла как готового тела без истории.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde_json::json;

use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::part::{Feature, FeatureKind, Mode, Part, SCHEMA_VERSION, UNITS_MM};

use super::{bbox_line, default_output, merge_geometry, print_json};
use crate::cli::Cli;

/// Параметры импорта STEP.
#[derive(Debug, Args)]
pub struct ImportArgs {
    /// STEP-файл (`.stp` / `.step`).
    #[arg(value_name = "FILE.stp")]
    pub input: PathBuf,

    /// Куда записать part.json (по умолчанию `<имя>.part.json` в текущем каталоге).
    #[arg(short, long, value_name = "OUT.json")]
    pub out: Option<PathBuf>,

    /// Имя детали (по умолчанию — имя STEP-файла без расширения).
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
}

/// `qc import`: создаёт part.json с одной фичей `step` и печатает геометрию.
///
/// STEP-файл кладётся рядом с `out.json` (если он ещё не там), а в фиче
/// записывается путь относительно каталога `part.json`.
pub fn run(cli: &Cli, args: &ImportArgs) -> Result<ExitCode, CadError> {
    let meta = fs::metadata(&args.input).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            CadError::StepImport(format!("файл STEP не найден: {}", args.input.display()))
        } else {
            CadError::Io {
                path: args.input.clone(),
                source,
            }
        }
    })?;
    if !meta.is_file() {
        return Err(CadError::StepImport(format!(
            "{}: ожидается файл STEP, а не каталог",
            args.input.display()
        )));
    }

    let file_name = args
        .input
        .file_name()
        .ok_or_else(|| CadError::InvalidParameter("в пути STEP нет имени файла".to_string()))?;
    let step_name = file_name.to_string_lossy().into_owned();
    let out_path = args
        .out
        .clone()
        .unwrap_or_else(|| default_output(&args.input, "part.json"));
    let out_dir = out_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(out_dir).map_err(|source| CadError::Io {
        path: out_dir.to_path_buf(),
        source,
    })?;
    let out_dir_abs = fs::canonicalize(out_dir).map_err(|source| CadError::Io {
        path: out_dir.to_path_buf(),
        source,
    })?;
    let input_abs = fs::canonicalize(&args.input).map_err(|source| CadError::Io {
        path: args.input.clone(),
        source,
    })?;
    let dest = out_dir_abs.join(file_name);
    let already_there = input_abs.parent() == Some(out_dir_abs.as_path())
        || (dest.exists()
            && fs::canonicalize(&dest)
                .map(|path| path == input_abs)
                .unwrap_or(false));
    let copied = if already_there {
        false
    } else if dest.exists() {
        let existing = fs::read(&dest).map_err(|source| CadError::Io {
            path: dest.clone(),
            source,
        })?;
        let incoming = fs::read(&input_abs).map_err(|source| CadError::Io {
            path: args.input.clone(),
            source,
        })?;
        if existing != incoming {
            return Err(CadError::InvalidParameter(format!(
                "{} уже существует и отличается от {}: переименуйте входной файл, укажите --name или другой каталог (-o)",
                dest.display(),
                args.input.display()
            )));
        }
        // Содержимое совпадает — оставляем существующий файл как есть.
        false
    } else {
        fs::copy(&input_abs, &dest).map_err(|source| CadError::Io {
            path: dest.clone(),
            source,
        })?;
        true
    };

    let name = args
        .name
        .clone()
        .unwrap_or_else(|| {
            args.input
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| !stem.is_empty())
                .unwrap_or("imported")
                .to_string()
        })
        .trim()
        .to_string();
    if name.is_empty() {
        return Err(CadError::InvalidParameter(
            "--name: имя детали не должно быть пустым".to_string(),
        ));
    }

    let part = Part {
        schema_version: SCHEMA_VERSION,
        name,
        units: UNITS_MM.to_string(),
        parameters: BTreeMap::new(),
        material: None,
        rollback: None,
        next_feature_id: 2,
        features: vec![Feature {
            id: 1,
            name: None,
            enabled: true,
            folder: None,
            kind: FeatureKind::Step {
                path: step_name.clone(),
                at: [0.0; 3],
                scale: None,
                mode: Mode::Add,
            },
        }],
        expression_sources: BTreeMap::new(),
        base_dir: Some(out_dir_abs.clone()),
    };
    let solid = part.evaluate()?;

    let mut text = serde_json::to_string_pretty(&part.to_value()?)?;
    text.push('\n');
    atomic::write_bytes(&out_path, text.as_bytes()).map_err(|source| CadError::Io {
        path: out_path.clone(),
        source,
    })?;

    if cli.json {
        let mut value = json!({
            "command": "import",
            "part": out_path.display().to_string(),
            "name": part.name,
            "features": part.features.len(),
            "source": args.input.display().to_string(),
            "step": step_name,
            "step_file": dest.display().to_string(),
            "copied": copied,
        });
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!("Импорт STEP «{}»: без истории", part.name);
        if copied {
            println!("STEP скопирован: {}", dest.display());
        } else {
            println!("STEP: {}", dest.display());
        }
        println!("{}", bbox_line(&solid));
        println!("Граней: {}", solid.iter_face().count());
        println!("Объём: {:.3} мм³", solid.volume());
        println!("part.json: {}", out_path.display());
    }

    Ok(ExitCode::SUCCESS)
}

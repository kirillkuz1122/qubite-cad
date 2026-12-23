//! `qc feature ...`: мутации истории фич.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};

use qubite_cad::error::CadError;
use qubite_cad::history::{HistoryCommand, default_kind};
use qubite_cad::part::{FeatureKind, Part};

use super::{acquire_part_lock, mutate_and_report_locked, read_part};
use crate::cli::Cli;

/// Выбор фичи по стабильному `id` или по позиции (1-based).
#[derive(Debug, Args)]
pub struct Selector {
    /// Стабильный id фичи.
    #[arg(long, value_name = "ID", conflicts_with = "index")]
    pub id: Option<u32>,
    /// Позиция фичи в таймлайне, 1-based.
    #[arg(long, value_name = "K")]
    pub index: Option<usize>,
}

/// Подкоманды `qc feature`.
#[derive(Debug, Args)]
pub struct FeatureArgs {
    #[command(subcommand)]
    pub command: FeatureCommand,
}

/// Команды над историей фич.
#[derive(Debug, Subcommand)]
pub enum FeatureCommand {
    /// Добавить фичу (по умолчанию в позицию маркера, иначе в конец).
    Add(FeatureAddArgs),
    /// Изменить параметры/имя/режим фичи (тип не меняется).
    Edit(FeatureEditArgs),
    /// Удалить фичу (последнюю нельзя).
    Remove(FeatureSelectArgs),
    /// Переставить фичу в позицию `--to-index` (1-based).
    Move(FeatureMoveArgs),
    /// Включить фичу.
    Enable(FeatureSelectArgs),
    /// Подавить фичу.
    Disable(FeatureSelectArgs),
    /// Переименовать фичу.
    Rename(FeatureRenameArgs),
    /// Дублировать фичу (копия сразу после оригинала, новый id).
    Duplicate(FeatureSelectArgs),
}

/// Аргументы `qc feature add`.
#[derive(Debug, Args)]
pub struct FeatureAddArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Тип фичи (text/rib/thread/scale/split/offset/step/coil используются с
    /// JSON-полями): box, cylinder, sphere, cone, extrude, revolve, loft, sweep,
    /// coil, thread, scale, split, offset, text, rib, fillet_all, chamfer_all,
    /// hole, shell, fillet_edges, chamfer_edges, linear_pattern, circular_pattern, mirror; для
    /// step/sketch_extrude/through_all_cut/face_sketch_boss используйте --feature-json.
    #[arg(long = "type", value_name = "TYPE")]
    pub kind_type: Option<String>,

    /// Фича целиком как JSON (альтернатива --type/--param).
    #[arg(long = "feature-json", value_name = "JSON")]
    pub feature_json: Option<String>,

    /// Подпись фичи.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,

    /// Вставить перед позицией K (1-based); по умолчанию — маркер/конец.
    #[arg(long, value_name = "K")]
    pub before: Option<usize>,

    /// Параметр `ключ=значение` (можно несколько раз).
    #[arg(long = "param", value_name = "K=V")]
    pub params: Vec<String>,

    /// Режим применения: add, cut, intersect.
    #[arg(long, value_name = "MODE")]
    pub mode: Option<String>,
}

/// Аргументы `qc feature edit`.
#[derive(Debug, Args)]
pub struct FeatureEditArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    #[command(flatten)]
    pub selector: Selector,

    /// Новая подпись (пустая строка сбрасывает).
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,

    /// Режим применения: add, cut, intersect.
    #[arg(long, value_name = "MODE")]
    pub mode: Option<String>,

    /// Параметр `ключ=значение` (можно несколько раз).
    #[arg(long = "param", value_name = "K=V")]
    pub params: Vec<String>,

    /// Новое тело фичи как JSON (тот же тип).
    #[arg(long = "feature-json", value_name = "JSON")]
    pub feature_json: Option<String>,
}

/// Аргументы команд с выбором фичи.
#[derive(Debug, Args)]
pub struct FeatureSelectArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    #[command(flatten)]
    pub selector: Selector,
}

/// Аргументы `qc feature move`.
#[derive(Debug, Args)]
pub struct FeatureMoveArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    #[command(flatten)]
    pub selector: Selector,

    /// Новая позиция, 1-based.
    #[arg(long = "to-index", value_name = "K")]
    pub to_index: usize,
}

/// Аргументы `qc feature rename`.
#[derive(Debug, Args)]
pub struct FeatureRenameArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    #[command(flatten)]
    pub selector: Selector,

    /// Новая подпись (пустая строка сбрасывает).
    #[arg(long, value_name = "NAME")]
    pub name: String,
}

/// `qc feature ...`: мутации истории с атомарной записью.
pub fn run(cli: &Cli, args: &FeatureArgs) -> Result<ExitCode, CadError> {
    // Lock берётся до чтения файла: read-modify-write целиком сериализуется,
    // поэтому параллельные мутации не теряют фичи друг друга.
    let lock_path = feature_path(&args.command).to_path_buf();
    let _lock = acquire_part_lock(&lock_path)?;
    let part = read_part(&lock_path)?;
    let spec = feature_json_input(&args.command, &part)?;
    let (kind, explicit_source) = spec.map_or((None, None), |(kind, source)| (Some(kind), source));
    let (part_path, command, name) = build_feature_command(&args.command, &part, kind)?;
    let source = match explicit_source {
        Some(source) => Some(source),
        None => dependent_edit_source(&args.command, &command, &part)?,
    };
    mutate_and_report_locked(cli, &part_path, part, command, name, source, "feature")
}

/// Путь к part.json из команды `qc feature`.
fn feature_path(command: &FeatureCommand) -> &Path {
    match command {
        FeatureCommand::Add(args) => &args.part,
        FeatureCommand::Edit(args) => &args.part,
        FeatureCommand::Remove(args) => &args.part,
        FeatureCommand::Move(args) => &args.part,
        FeatureCommand::Enable(args) => &args.part,
        FeatureCommand::Disable(args) => &args.part,
        FeatureCommand::Rename(args) => &args.part,
        FeatureCommand::Duplicate(args) => &args.part,
    }
}

/// Parse an explicit specification. The dependent boss accepts
/// the same height/profile expressions as saved documents and MCP. Do not
/// silently erase those expressions by mixing a full input with overrides.
fn feature_json_input(
    command: &FeatureCommand,
    part: &Part,
) -> Result<Option<(FeatureKind, Option<serde_json::Value>)>, CadError> {
    let (text, params) = match command {
        FeatureCommand::Add(a) => (a.feature_json.as_deref(), &a.params),
        FeatureCommand::Edit(a) => (a.feature_json.as_deref(), &a.params),
        _ => return Ok(None),
    };
    let Some(text) = text else {
        return Ok(None);
    };
    // Keep the existing single typed parse and diagnostics for ordinary
    // specs. Only fall back to resolving a boss spec with actual expressions.
    let parse_error = match serde_json::from_str::<FeatureKind>(text) {
        Ok(kind) => return Ok(Some((kind, None))),
        Err(error) => error,
    };
    let raw: serde_json::Value = serde_json::from_str(text)?;
    if raw.get("type").and_then(serde_json::Value::as_str) != Some("face_sketch_boss") {
        return Err(parse_error.into());
    }
    let numeric = qubite_cad::part::resolve_feature_value(&raw, &part.parameters, "feature")?;
    if raw == numeric {
        return Err(parse_error.into());
    }
    if !params.is_empty() {
        return Err(CadError::InvalidParameter("Для выступа с формулами передайте полный --feature-json без --param. Затем при необходимости выполните feature edit.".into()));
    }
    Ok(Some((serde_json::from_value(numeric)?, Some(raw))))
}

/// Разбирает [`FeatureCommand`] в путь, [`HistoryCommand`] и опциональное
/// имя (для `add`/`edit`, применяется как `Rename` после основной команды).
fn build_feature_command(
    command: &FeatureCommand,
    part: &Part,
    specified: Option<FeatureKind>,
) -> Result<(PathBuf, HistoryCommand, Option<String>), CadError> {
    match command {
        FeatureCommand::Add(args) => {
            let mut kind = if let Some(kind) = specified {
                kind
            } else {
                let type_name = args.kind_type.as_deref().ok_or_else(|| {
                    CadError::InvalidParameter("add: укажите --type или --feature-json".to_string())
                })?;
                default_kind(type_name)?
            };
            if let Some(mode) = &args.mode {
                kind_set_mode(&mut kind, parse_mode(mode)?)?;
            }
            apply_params(&mut kind, &args.params)?;
            let at = match args.before {
                Some(k) => before_to_at(part, k)?,
                None => part.rollback.unwrap_or(part.features.len()),
            };
            Ok((
                args.part.clone(),
                HistoryCommand::Add { kind, at },
                args.name.clone(),
            ))
        }
        FeatureCommand::Edit(args) => {
            let position = resolve_selector(part, &args.selector)?;
            let current = part.features[position].kind.clone();
            let mut kind = if let Some(kind) = specified {
                kind
            } else {
                current
            };
            if let Some(mode) = &args.mode {
                kind_set_mode(&mut kind, parse_mode(mode)?)?;
            }
            apply_params(&mut kind, &args.params)?;
            Ok((
                args.part.clone(),
                HistoryCommand::Update { position, kind },
                args.name.clone(),
            ))
        }
        FeatureCommand::Remove(args) => {
            let position = resolve_selector(part, &args.selector)?;
            Ok((args.part.clone(), HistoryCommand::Delete { position }, None))
        }
        FeatureCommand::Move(args) => {
            let from = resolve_selector(part, &args.selector)?;
            let to = args.to_index.checked_sub(1).ok_or_else(|| {
                CadError::InvalidParameter("--to-index: позиции нумеруются с 1".to_string())
            })?;
            Ok((args.part.clone(), HistoryCommand::Move { from, to }, None))
        }
        FeatureCommand::Enable(args) => {
            let position = resolve_selector(part, &args.selector)?;
            Ok((
                args.part.clone(),
                HistoryCommand::SetEnabled {
                    position,
                    enabled: true,
                },
                None,
            ))
        }
        FeatureCommand::Disable(args) => {
            let position = resolve_selector(part, &args.selector)?;
            Ok((
                args.part.clone(),
                HistoryCommand::SetEnabled {
                    position,
                    enabled: false,
                },
                None,
            ))
        }
        FeatureCommand::Rename(args) => {
            let position = resolve_selector(part, &args.selector)?;
            Ok((
                args.part.clone(),
                HistoryCommand::Rename {
                    position,
                    name: Some(args.name.clone()),
                },
                None,
            ))
        }
        FeatureCommand::Duplicate(args) => {
            let position = resolve_selector(part, &args.selector)?;
            Ok((
                args.part.clone(),
                HistoryCommand::Duplicate { position },
                None,
            ))
        }
    }
}

/// A partial edit does not replace unrelated expressions in a dependent
/// sketch operation, or in the extrusion on which a face sketch depends.
fn dependent_edit_source(
    args: &FeatureCommand,
    command: &HistoryCommand,
    part: &Part,
) -> Result<Option<serde_json::Value>, CadError> {
    let (FeatureCommand::Edit(edit), HistoryCommand::Update { position, kind }) = (args, command)
    else {
        return Ok(None);
    };
    let old = &part.features[*position];
    if edit.feature_json.is_some() || part.feature_expression_source(old.id).is_none() {
        return Ok(None);
    }
    let relevant = match kind {
        FeatureKind::ThroughAllCut(_) | FeatureKind::FaceSketchBoss(_) => true,
        FeatureKind::Extrude { .. } => part.features.iter().any(|f|
            matches!(&f.kind, FeatureKind::FaceSketchBoss(boss) if boss.support.source_feature_id == old.id)),
        _ => false,
    };
    if !relevant {
        return Ok(None);
    }

    let mut next = old.clone();
    next.kind = kind.clone();
    let numeric = serde_json::to_value(&next)?;
    let mut source = part.feature_value_preserving_expressions(&next);
    for assignment in &edit.params {
        let key = assignment
            .split_once('=')
            .map(|(k, _)| k.trim().to_ascii_lowercase().replace('.', "_"))
            .unwrap_or_default();
        // apply_params already verified the key for this particular kind.
        // Explicitly writing the old numeric value ALSO detaches that expression.
        match key.as_str() {
            "h" | "height" => source["height"] = numeric["height"].clone(),
            "at_x" | "at0" => source["at"][0] = numeric["at"][0].clone(),
            "at_y" | "at1" => source["at"][1] = numeric["at"][1].clone(),
            "at_z" | "at2" => source["at"][2] = numeric["at"][2].clone(),
            _ => {
                return Err(CadError::InvalidParameter(format!(
                    "unsupported partial parameter {key}"
                )));
            }
        }
    }
    Ok((source != numeric).then_some(source))
}

/// Устанавливает режим у «тела» фичи (для CLI до мутации).
fn kind_set_mode(kind: &mut FeatureKind, mode: qubite_cad::part::Mode) -> Result<(), CadError> {
    if matches!(kind, FeatureKind::ThroughAllCut(_)) && mode != qubite_cad::part::Mode::Cut {
        return Err(CadError::InvalidParameter(
            "through_all_cut: поддерживается только вычитание".into(),
        ));
    }
    if matches!(kind, FeatureKind::FaceSketchBoss(_)) && mode != qubite_cad::part::Mode::Add {
        return Err(CadError::InvalidParameter(
            "face_sketch_boss: поддерживается только добавление материала".into(),
        ));
    }
    let mut feature = qubite_cad::part::Feature::with_kind(
        std::mem::replace(kind, FeatureKind::FilletAll { radius: 1.0 }),
        0,
    );
    feature.set_mode(mode);
    *kind = feature.kind;
    Ok(())
}

/// Разбирает режим из строки.
fn parse_mode(text: &str) -> Result<qubite_cad::part::Mode, CadError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "add" => Ok(qubite_cad::part::Mode::Add),
        "cut" => Ok(qubite_cad::part::Mode::Cut),
        "intersect" => Ok(qubite_cad::part::Mode::Intersect),
        other => Err(CadError::InvalidParameter(format!(
            "режим «{other}» неизвестен (add, cut, intersect)"
        ))),
    }
}

/// Применяет набор `--param key=value` к «телу» фичи.
fn apply_params(kind: &mut FeatureKind, params: &[String]) -> Result<(), CadError> {
    if params.is_empty() {
        return Ok(());
    }
    let mut feature = qubite_cad::part::Feature::with_kind(
        std::mem::replace(kind, FeatureKind::FilletAll { radius: 1.0 }),
        0,
    );
    let result = params.iter().try_for_each(|param| {
        let (key, value) = param.split_once('=').ok_or_else(|| {
            CadError::InvalidParameter(format!("--param «{param}»: ожидается ключ=значение"))
        })?;
        let value: f64 = value.trim().parse().map_err(|_| {
            CadError::InvalidParameter(format!("--param «{param}»: значение не число"))
        })?;
        feature.set_param(key, value)
    });
    *kind = feature.kind;
    result
}

/// Переводит 1-based `--before K` в 0-based индекс вставки.
fn before_to_at(part: &Part, k: usize) -> Result<usize, CadError> {
    if k == 0 || k > part.features.len() {
        return Err(CadError::InvalidParameter(format!(
            "--before: позиция {k} вне диапазона 1..={}",
            part.features.len()
        )));
    }
    Ok(k - 1)
}

/// Находит позицию фичи по `--id`/`--index` (ровно один из них).
fn resolve_selector(part: &Part, selector: &Selector) -> Result<usize, CadError> {
    match (selector.id, selector.index) {
        (Some(id), None) => part
            .position_of(id)
            .ok_or_else(|| CadError::InvalidParameter(format!("фича с id={id} не найдена"))),
        (None, Some(index)) => {
            if index == 0 || index > part.features.len() {
                return Err(CadError::InvalidParameter(format!(
                    "--index: позиция {index} вне диапазона 1..={}",
                    part.features.len()
                )));
            }
            Ok(index - 1)
        }
        (None, None) => Err(CadError::InvalidParameter(
            "укажите --id ID или --index K".to_string(),
        )),
        (Some(_), Some(_)) => Err(CadError::InvalidParameter(
            "--id и --index взаимоисключающие".to_string(),
        )),
    }
}

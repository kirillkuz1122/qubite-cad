//! `qc profile`: мастер профилей печати OrcaSlicer — список профилей и
//! запись выбранных принтера/процесса/филамента в `slicer.json`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use qubite_cad::error::CadError;
use qubite_cad::slicer::{
    self, ProfileEntry, ProfileKind, ProfileSelection, ProfileUpdate, SlicerError,
};

use super::print_json;
use crate::cli::Cli;

/// Параметры `qc profile <list|set>`.
#[derive(Debug, Args)]
pub struct ProfileArgs {
    /// Действие: список профилей или выбор и запись в slicer.json.
    #[command(subcommand)]
    pub command: ProfileCommand,
}

/// Подкоманды `qc profile`.
#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// Показать профили OrcaSlicer: принтеры, процессы, филаменты.
    List(ProfileListArgs),
    /// Выбрать профили по имени/пути и записать абсолютные пути в slicer.json.
    Set(ProfileSetArgs),
}

/// Параметры `qc profile list`.
#[derive(Debug, Args)]
pub struct ProfileListArgs {
    /// Каталог `resources/profiles` OrcaSlicer (по умолчанию — автопоиск).
    #[arg(long, value_name = "DIR")]
    pub profiles_dir: Option<PathBuf>,
}

/// Параметры `qc profile set`.
#[derive(Debug, Args)]
pub struct ProfileSetArgs {
    /// Каталог `resources/profiles` OrcaSlicer (по умолчанию — автопоиск).
    #[arg(long, value_name = "DIR")]
    pub profiles_dir: Option<PathBuf>,

    /// Профиль принтера: имя из списка или путь к JSON.
    #[arg(long, value_name = "ИМЯ|ПУТЬ")]
    pub printer: Option<String>,

    /// Профиль процесса: имя из списка или путь к JSON.
    #[arg(long, value_name = "ИМЯ|ПУТЬ")]
    pub process: Option<String>,

    /// Профиль филамента: имя из списка или путь к JSON.
    #[arg(long, value_name = "ИМЯ|ПУТЬ")]
    pub filament: Option<String>,
}

/// `qc profile`: список профилей OrcaSlicer и выбор их в `slicer.json`.
pub fn run(cli: &Cli, args: &ProfileArgs) -> Result<ExitCode, CadError> {
    match &args.command {
        ProfileCommand::List(list_args) => run_list(cli, list_args),
        ProfileCommand::Set(set_args) => run_set(cli, set_args),
    }
}

fn resolve_profiles_dir(explicit: Option<&Path>) -> Result<PathBuf, CadError> {
    if let Some(dir) = explicit {
        if !dir.is_dir() {
            return Err(CadError::InvalidParameter(format!(
                "каталог профилей не найден: {}. Укажите --profiles-dir DIR, где DIR — каталог resources/profiles OrcaSlicer",
                dir.display()
            )));
        }
        return Ok(dir.to_path_buf());
    }
    slicer::find_profiles_dir().ok_or_else(|| {
        CadError::InvalidParameter(
            "каталог профилей OrcaSlicer не найден: установите OrcaSlicer или укажите --profiles-dir DIR (например /usr/share/OrcaSlicer/resources/profiles)".to_string(),
        )
    })
}

fn map_slicer_error(err: SlicerError) -> CadError {
    match err {
        SlicerError::Io { path, source } => CadError::Io { path, source },
        SlicerError::BadInput(message)
        | SlicerError::SlicerNotFound(message)
        | SlicerError::Failed(message) => CadError::InvalidParameter(message),
        SlicerError::Timeout { secs } => CadError::InvalidParameter(format!(
            "OrcaSlicer не завершил нарезку за {secs} с (таймаут)"
        )),
    }
}

fn run_list(cli: &Cli, args: &ProfileListArgs) -> Result<ExitCode, CadError> {
    let dir = resolve_profiles_dir(args.profiles_dir.as_deref())?;
    let entries = slicer::list_profiles(&dir).map_err(map_slicer_error)?;
    let counts = [
        count_kind(&entries, ProfileKind::Printer),
        count_kind(&entries, ProfileKind::Process),
        count_kind(&entries, ProfileKind::Filament),
    ];
    if cli.json {
        let profiles: Vec<Value> = entries
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        let value = json!({
            "command": "profile",
            "action": "list",
            "profiles_dir": dir.display().to_string(),
            "counts": {
                "printer": counts[0],
                "process": counts[1],
                "filament": counts[2],
            },
            "profiles": profiles,
        });
        print_json(&value)?;
    } else if !cli.quiet {
        println!("Каталог профилей: {}", dir.display());
        for kind in [
            ProfileKind::Printer,
            ProfileKind::Process,
            ProfileKind::Filament,
        ] {
            let group: Vec<&ProfileEntry> =
                entries.iter().filter(|entry| entry.kind == kind).collect();
            println!("{} ({}):", group_title(kind), group.len());
            if group.is_empty() {
                println!("  (нет)");
                continue;
            }
            for entry in group {
                let details = entry_details(entry);
                if details.is_empty() {
                    println!("  - {}", entry.name);
                } else {
                    println!("  - {} ({details})", entry.name);
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn run_set(cli: &Cli, args: &ProfileSetArgs) -> Result<ExitCode, CadError> {
    let dir = resolve_profiles_dir(args.profiles_dir.as_deref())?;
    let selection = ProfileSelection {
        printer: args.printer.clone(),
        process: args.process.clone(),
        filament: args.filament.clone(),
    };
    let update = slicer::apply_profile_selection(&dir, &selection).map_err(map_slicer_error)?;
    if !cli.json && !cli.quiet {
        for warning in &update.warnings {
            eprintln!("qc: предупреждение: {warning}");
        }
    }
    if cli.json {
        let value = json!({
            "command": "profile",
            "action": "set",
            "written": true,
            "config": update.config_path.display().to_string(),
            "profiles_dir": update.dir.display().to_string(),
            "profiles": {
                "printer": entry_json(update.printer.as_ref())?,
                "process": entry_json(update.process.as_ref())?,
                "filament": entry_json(update.filament.as_ref())?,
            },
            "bed": update.bed,
            "warnings": update.warnings,
        });
        print_json(&value)?;
    } else if !cli.quiet {
        print_set_text(&update);
    }
    Ok(ExitCode::SUCCESS)
}

fn entry_json(entry: Option<&ProfileEntry>) -> Result<Value, CadError> {
    match entry {
        Some(entry) => Ok(serde_json::to_value(entry)?),
        None => Ok(Value::Null),
    }
}

fn print_set_text(update: &ProfileUpdate) {
    println!("Записано в {}:", update.config_path.display());
    let rows = [
        (
            "принтер",
            update.printer.as_ref(),
            update.config.printer_profile.as_ref(),
        ),
        (
            "процесс",
            update.process.as_ref(),
            update.config.process_profile.as_ref(),
        ),
        (
            "филамент",
            update.filament.as_ref(),
            update.config.filament_profile.as_ref(),
        ),
    ];
    for (label, entry, path) in rows {
        let Some(path) = path else { continue };
        match entry {
            Some(entry) => println!("  {label}: {} — {}", path.display(), entry.name),
            None => println!("  {label}: {}", path.display()),
        }
    }
    match &update.bed {
        Some(bed) => println!("  стол: {bed}"),
        None => println!("  стол: не задан"),
    }
}

fn count_kind(entries: &[ProfileEntry], kind: ProfileKind) -> usize {
    entries.iter().filter(|entry| entry.kind == kind).count()
}

fn group_title(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Printer => "Принтеры",
        ProfileKind::Process => "Процессы",
        ProfileKind::Filament => "Филаменты",
    }
}

fn entry_details(entry: &ProfileEntry) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(nozzle) = entry.nozzle {
        parts.push(format!("{nozzle} мм"));
    }
    if let Some(vendor) = &entry.vendor {
        parts.push(vendor.clone());
    }
    if let Some(bed) = &entry.bed {
        parts.push(format!("стол {bed}"));
    }
    parts.join(", ")
}

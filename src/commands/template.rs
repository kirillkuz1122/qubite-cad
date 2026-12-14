//! `qc template`: каталог шаблонов печати и раскрытие шаблона.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use qubite_cad::error::CadError;
use qubite_cad::template::{self, Catalog, TemplateDef};

use super::{EXIT_MODEL, print_json};
use crate::cli::Cli;

/// Параметры `qc template`.
#[derive(Debug, Args)]
pub struct TemplateArgs {
    #[command(subcommand)]
    pub command: TemplateCommand,

    /// Каталог шаблонов (по умолчанию examples/templates).
    #[arg(long, global = true, value_name = "DIR")]
    pub dir: Option<PathBuf>,
}

/// Подкоманды `qc template`.
#[derive(Debug, Subcommand)]
pub enum TemplateCommand {
    /// Список шаблонов каталога.
    List,
    /// Подробности одного шаблона: параметры, диапазоны, части, эталоны.
    Info(TemplateInfoArgs),
    /// Раскрыть шаблон в part.json по частям и manifest.json.
    Expand(TemplateExpandArgs),
    /// Проверить все шаблоны: строятся ли части, объёмы, стол.
    Check,
}

/// Аргументы `qc template info`.
#[derive(Debug, Args)]
pub struct TemplateInfoArgs {
    /// Имя шаблона (`enclosure`, `gridfinity-box`).
    #[arg(value_name = "NAME")]
    pub name: String,
}

/// Аргументы `qc template expand`.
#[derive(Debug, Args)]
pub struct TemplateExpandArgs {
    /// Имя шаблона (`enclosure`, `gridfinity-box`).
    #[arg(value_name = "NAME")]
    pub name: String,

    /// Переопределить параметр: `--param length=120` (можно несколько раз).
    #[arg(long = "param", value_name = "K=V")]
    pub params: Vec<String>,

    /// Выбрать переключатель: `--variant magnet`, `--variant variant=plain`.
    #[arg(long = "variant", value_name = "NAME|K=V")]
    pub variants: Vec<String>,

    /// Каталог для part.json и manifest.json (по умолчанию out/<name>).
    #[arg(short, long, value_name = "DIR")]
    pub out: Option<PathBuf>,
}

/// `qc template list|info|expand|check`: каталог шаблонов печати.
pub fn run(cli: &Cli, args: &TemplateArgs) -> Result<ExitCode, CadError> {
    let root = template::resolve_catalog_dir(args.dir.as_deref())?;
    let catalog = Catalog::load(&root)?;
    let names = catalog
        .entries()
        .iter()
        .map(|entry| entry.def.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    match &args.command {
        TemplateCommand::List => {
            if cli.json {
                print_json(&catalog.list_json())?;
            } else if !cli.quiet {
                println!("Шаблоны печати: {}", root.display());
                if catalog.entries().is_empty() {
                    println!("  (пусто)");
                }
                for entry in catalog.entries() {
                    let def = &entry.def;
                    let parts: Vec<&str> =
                        def.parts.iter().map(|part| part.file.as_str()).collect();
                    println!(
                        "  {:<16} {} — {}; части: {}",
                        def.name,
                        def.title,
                        def.kind.as_str(),
                        parts.join(", ")
                    );
                }
                for warning in &catalog.warnings {
                    eprintln!("предупреждение: {warning}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        TemplateCommand::Info(info) => {
            let entry = find_template(&catalog, &info.name, &names)?;
            if cli.json {
                print_json(&catalog.info_json(entry))?;
            } else if !cli.quiet {
                let def: &TemplateDef = &entry.def;
                println!("Шаблон: {} ({})", def.name, def.title);
                println!(
                    "Тип: {}, версия шаблона {}",
                    def.kind.as_str(),
                    def.template_version
                );
                println!("Части:");
                for part in &def.parts {
                    println!("  {} → {}  {}", part.id, part.file, part.note);
                }
                println!("Параметры ({}):", def.parameters.len());
                for (name, default) in &def.parameters {
                    let spec = def.param_specs.get(name);
                    let range = spec
                        .map(|spec| format!("{}..={}", spec.min, spec.max))
                        .unwrap_or_else(|| "—".to_string());
                    let label = spec.map(|spec| spec.label.as_str()).unwrap_or("");
                    println!("  {name:<22} = {default:<8} [{range}] {label}");
                }
                for (name, spec) in &def.variants {
                    println!(
                        "Переключатель {name}: {} (по умолчанию {})",
                        spec.options.join("|"),
                        spec.default
                    );
                }
                println!(
                    "Печать: {} {}, сопло {}, слой {}, периметров {}, поддержки: {}",
                    def.print.material,
                    def.print.density_g_cm3,
                    def.print.nozzle,
                    def.print.layer,
                    def.print.perimeters,
                    if def.print.supports { "да" } else { "нет" }
                );
                for (id, volume) in &def.expect.volumes_mm3 {
                    println!("Эталон: {id} = {:.2} см³", volume / 1000.0);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        TemplateCommand::Expand(request) => {
            let entry = find_template(&catalog, &request.name, &names)?;
            let params = parse_param_pairs(&request.params)?;
            let variants = parse_variant_pairs(&request.variants)?;
            let out = request
                .out
                .clone()
                .unwrap_or_else(|| PathBuf::from("out").join(&entry.def.name));
            let expanded = template::expand_to_dir(&entry.def, &params, &variants, &out)?;
            if cli.json {
                let parts: Vec<Value> = expanded
                    .parts
                    .iter()
                    .map(|part| {
                        json!({
                            "id": part.id,
                            "file": part.file,
                            "part": part.part_name,
                            "volume_mm3": part.volume_mm3,
                            "volume_cm3": part.volume_mm3 / 1000.0,
                            "mass_mono_g": part.mass_mono_g,
                            "time_est_min": part.time_est_min,
                            "bbox": {"min": part.bbox_min, "max": part.bbox_max},
                            "sha256": part.sha256,
                        })
                    })
                    .collect();
                print_json(&json!({
                    "command": "template-expand",
                    "template": entry.def.name,
                    "variant": expanded.variants,
                    "params": expanded.params,
                    "out": out.display().to_string(),
                    "manifest": expanded.manifest_path.display().to_string(),
                    "parts": parts,
                }))?;
            } else if !cli.quiet {
                println!(
                    "Шаблон «{}» → {} (вариант: {})",
                    entry.def.name,
                    out.display(),
                    expanded
                        .variants
                        .iter()
                        .map(|(key, value)| format!("{key}={value}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                for part in &expanded.parts {
                    println!(
                        "  {}: {} — {:.2} см³, {:.1} г, ~{:.0} мин, sha256 {}…",
                        part.id,
                        part.path.display(),
                        part.volume_mm3 / 1000.0,
                        part.mass_mono_g,
                        part.time_est_min,
                        &part.sha256[..12]
                    );
                }
                println!("  manifest: {}", expanded.manifest_path.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        TemplateCommand::Check => {
            let checks: Vec<template::TemplateCheck> = catalog
                .entries()
                .iter()
                .map(|entry| template::check_template(&entry.def))
                .collect();
            let all_ok = checks.iter().all(|check| check.ok);
            if cli.json {
                print_json(&template::check_json(&checks))?;
            } else if !cli.quiet {
                for check in &checks {
                    if check.ok {
                        println!("OK   {}", check.name);
                    } else {
                        println!(
                            "FAIL {} — {}",
                            check.name,
                            check.error.as_deref().unwrap_or("ошибка")
                        );
                    }
                    for part in &check.parts {
                        let deviation = part
                            .deviation_percent
                            .map(|dev| format!(", отклонение {dev:+.2} %"))
                            .unwrap_or_default();
                        println!(
                            "       {} ({}) — {:.2} см³{deviation}, стол: {}",
                            part.id,
                            part.file,
                            part.volume_mm3 / 1000.0,
                            if part.fits_bed {
                                "ok"
                            } else {
                                "НЕ помещается"
                            }
                        );
                    }
                    println!(
                        "       масса монолита {:.1} г, время ≈{:.0} мин",
                        check
                            .parts
                            .iter()
                            .map(|part| part.volume_mm3 / 1000.0 * template::PLA_DENSITY)
                            .sum::<f64>(),
                        check
                            .parts
                            .iter()
                            .map(|part| template::estimate_time_min(part.volume_mm3))
                            .sum::<f64>()
                    );
                }
            }
            Ok(if all_ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(EXIT_MODEL)
            })
        }
    }
}

/// Находит шаблон по имени или отдаёт ошибку со списком известных.
fn find_template<'a>(
    catalog: &'a Catalog,
    name: &str,
    names: &str,
) -> Result<&'a template::CatalogEntry, CadError> {
    catalog.get(name).ok_or_else(|| {
        CadError::InvalidParameter(format!(
            "шаблон «{name}» не найден; известные: {}",
            if names.is_empty() { "—" } else { names }
        ))
    })
}

/// Разбирает `--param key=value` в числовые параметры.
fn parse_param_pairs(
    params: &[String],
) -> Result<std::collections::BTreeMap<String, f64>, CadError> {
    let mut out = std::collections::BTreeMap::new();
    for param in params {
        let (key, value) = param.split_once('=').ok_or_else(|| {
            CadError::InvalidParameter(format!("--param «{param}»: ожидается ключ=значение"))
        })?;
        let key = key.trim();
        if key.is_empty() {
            return Err(CadError::InvalidParameter(format!(
                "--param «{param}»: пустое имя параметра"
            )));
        }
        let value: f64 = value.trim().parse().map_err(|_| {
            CadError::InvalidParameter(format!(
                "--param «{param}»: значение «{}» не число",
                value.trim()
            ))
        })?;
        out.insert(key.to_string(), value);
    }
    Ok(out)
}

/// Разбирает `--variant name` (ключ `variant`) или `--variant key=value`.
fn parse_variant_pairs(
    variants: &[String],
) -> Result<std::collections::BTreeMap<String, String>, CadError> {
    let mut out = std::collections::BTreeMap::new();
    for item in variants {
        let (key, value) = match item.split_once('=') {
            Some((key, value)) => (key.trim().to_string(), value.trim().to_string()),
            None => ("variant".to_string(), item.trim().to_string()),
        };
        if key.is_empty() || value.is_empty() {
            return Err(CadError::InvalidParameter(format!(
                "--variant «{item}»: ожидается имя или ключ=значение"
            )));
        }
        out.insert(key, value);
    }
    Ok(out)
}

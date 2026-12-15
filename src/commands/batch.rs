//! `qc batch`: пакетная проверка каталога или списка деталей.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::materials;
use qubite_cad::part::Part;

use super::{EXIT_BATCH, bbox_json, print_json};
use crate::cli::Cli;

/// Параметры `qc batch`.
#[derive(Debug, Args)]
pub struct BatchArgs {
    /// Файлы part.json и/или каталоги (рекурсивно все *.json).
    #[arg(value_name = "PATH", required = true)]
    pub paths: Vec<PathBuf>,

    /// Выводить CSV-строки вместо таблицы.
    #[arg(long)]
    pub csv: bool,

    /// Считать активной историю до фичи N включительно (0-based, как в MCP и measure).
    #[arg(long, value_name = "N")]
    pub through: Option<usize>,

    /// Считать файлы «не part.json» ошибками.
    #[arg(long)]
    pub strict: bool,

    /// Записать отчёт в Markdown-файл.
    #[arg(long, value_name = "FILE.md")]
    pub report: Option<PathBuf>,
}

/// Результат обработки одного файла.
struct BatchRow {
    path: PathBuf,
    name: String,
    material: Option<String>,
    status: &'static str,
    features: Option<usize>,
    volume_mm3: Option<f64>,
    mass_g: Option<f64>,
    cost_rub: Option<f64>,
    bbox: Option<Value>,
    error: Option<String>,
}

impl BatchRow {
    fn not_part(path: PathBuf, name: String) -> Self {
        Self {
            path,
            name,
            material: None,
            status: "not_part",
            features: None,
            volume_mm3: None,
            mass_g: None,
            cost_rub: None,
            bbox: None,
            error: None,
        }
    }

    fn failed(path: PathBuf, name: String, features: Option<usize>, error: String) -> Self {
        Self {
            path,
            name,
            material: None,
            status: "error",
            features,
            volume_mm3: None,
            mass_g: None,
            cost_rub: None,
            bbox: None,
            error: Some(error),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "path": self.path.display().to_string(),
            "name": self.name,
            "material": self.material,
            "status": self.status,
            "features": self.features,
            "volume_mm3": self.volume_mm3,
            "mass_pla_g": self.mass_g,
            "mass_g": self.mass_g,
            "cost_rub": self.cost_rub,
            "bbox": self.bbox,
            "error": self.error,
        })
    }

    fn status_text(&self) -> String {
        match self.status {
            "not_part" => "не part".to_string(),
            "error" => format!(
                "ошибка: {}",
                self.error.as_deref().unwrap_or("неизвестная причина")
            ),
            _ => "ok".to_string(),
        }
    }
}

/// `qc batch`: собирает все детали и печатает отчёт.
pub fn run(cli: &Cli, args: &BatchArgs) -> Result<ExitCode, CadError> {
    let mut files = Vec::new();
    for path in &args.paths {
        let metadata = fs::metadata(path).map_err(|source| {
            CadError::InvalidParameter(format!("путь не найден: {} ({source})", path.display()))
        })?;
        if metadata.is_dir() {
            collect_json_files(path, &mut files)?;
        } else if metadata.is_file() {
            files.push(path.clone());
        }
    }

    let rows: Vec<BatchRow> = files
        .iter()
        .map(|path| process_file(path, args.through, args.strict))
        .collect();

    let total = rows.len();
    let errors = rows.iter().filter(|row| row.status == "error").count();
    let skipped = rows.iter().filter(|row| row.status == "not_part").count();

    if let Some(report_path) = &args.report {
        write_markdown_report(report_path, &rows, total, errors)?;
    }

    if cli.json {
        let values: Vec<Value> = rows.iter().map(BatchRow::to_json).collect();
        print_json(&Value::Array(values))?;
    } else if args.csv {
        print_csv(&rows);
    } else if !cli.quiet {
        print_table(&rows, total, errors, skipped);
    }

    Ok(if errors > 0 {
        ExitCode::from(EXIT_BATCH)
    } else {
        ExitCode::SUCCESS
    })
}

/// Имя файла автосохранения GUI (`<stem>.autosave.json`).
fn is_autosave_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".autosave.json"))
}

/// Рекурсивно собирает `*.json` из каталога в детерминированном порядке.
///
/// Автосохранения GUI (`*.autosave.json`) и симлинки пропускаются, чтобы не
/// считать копии деталями и не зациклиться на ссылках.
fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), CadError> {
    let read_dir = fs::read_dir(dir).map_err(|source| CadError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut entries = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|source| CadError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        entries.push(entry.path());
    }
    entries.sort();

    for entry in entries {
        let metadata = fs::symlink_metadata(&entry).map_err(|source| CadError::Io {
            path: entry.clone(),
            source,
        })?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_json_files(&entry, out)?;
        } else if metadata.is_file()
            && !is_autosave_file(&entry)
            && entry
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        {
            out.push(entry);
        }
    }
    Ok(())
}

/// Разбирает и собирает один файл, превращая любую ошибку в строку отчёта.
fn process_file(path: &Path, through: Option<usize>, strict: bool) -> BatchRow {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            return BatchRow::failed(
                path.to_path_buf(),
                stem,
                None,
                format!("не удалось прочитать файл: {err}"),
            );
        }
    };

    let parsed: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => {
            return BatchRow::failed(
                path.to_path_buf(),
                stem,
                None,
                CadError::Json(err).to_string(),
            );
        }
    };
    let name_hint = parsed
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(&stem)
        .to_string();
    let is_part_like = matches!(&parsed, Value::Object(map) if map.contains_key("features"));
    if !is_part_like {
        if strict {
            return BatchRow::failed(
                path.to_path_buf(),
                name_hint,
                None,
                "не part.json: в JSON-объекте нет массива features".to_string(),
            );
        }
        return BatchRow::not_part(path.to_path_buf(), name_hint);
    }

    let mut part = match Part::from_file(path) {
        Ok(part) => part,
        Err(err) => return BatchRow::failed(path.to_path_buf(), name_hint, None, err.to_string()),
    };
    if let Some(last) = through {
        let len = part.features.len();
        if last >= len {
            return BatchRow::failed(
                path.to_path_buf(),
                name_hint,
                Some(len),
                format!("through: индекс {last} вне диапазона фич (всего {len})"),
            );
        }
        part.rollback = Some(last + 1);
    }
    let features = part.features.len();
    let name = if part.name.is_empty() {
        name_hint
    } else {
        part.name.clone()
    };
    let material = match materials::resolve_part_material(part.material.as_ref(), None, None) {
        Ok(material) => material,
        Err(err) => {
            return BatchRow::failed(path.to_path_buf(), name, Some(features), err.to_string());
        }
    };
    match part.evaluate() {
        Ok(solid) => {
            let volume = solid.volume();
            let mass_g = volume / 1000.0 * material.density_g_cm3;
            let cost_rub = material.cost_rub(mass_g);
            BatchRow {
                path: path.to_path_buf(),
                name,
                material: Some(material.id.to_string()),
                status: "ok",
                features: Some(features),
                volume_mm3: Some(volume),
                mass_g: Some(mass_g),
                cost_rub: Some(cost_rub),
                bbox: Some(bbox_json(&solid)),
                error: None,
            }
        }
        Err(err) => BatchRow::failed(path.to_path_buf(), name, Some(features), err.to_string()),
    }
}

fn format_volume(volume_mm3: Option<f64>) -> String {
    volume_mm3
        .map(|volume| format!("{:.3}", volume / 1000.0))
        .unwrap_or_else(|| "—".to_string())
}

fn format_mass(mass_g: Option<f64>) -> String {
    mass_g
        .map(|mass| format!("{mass:.2}"))
        .unwrap_or_else(|| "—".to_string())
}

fn format_cost(cost_rub: Option<f64>) -> String {
    cost_rub
        .map(|cost| format!("{cost:.2}"))
        .unwrap_or_else(|| "—".to_string())
}

fn format_material(material: Option<&str>) -> &str {
    material.unwrap_or("—")
}

fn format_features(features: Option<usize>) -> String {
    features
        .map(|count| count.to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn print_table(rows: &[BatchRow], total: usize, errors: usize, skipped: usize) {
    println!(
        "{:<24} {:<8} {:<5} {:>11} {:>9} {:>9}  Статус",
        "Имя", "Материал", "Фич", "Объём см³", "Масса г", "Цена ₽"
    );
    for row in rows {
        println!(
            "{:<24} {:<8} {:<5} {:>11} {:>9} {:>9}  {}",
            row.name,
            format_material(row.material.as_deref()),
            format_features(row.features),
            format_volume(row.volume_mm3),
            format_mass(row.mass_g),
            format_cost(row.cost_rub),
            row.status_text()
        );
    }
    let suffix = if skipped > 0 {
        format!(" (не part: {skipped})")
    } else {
        String::new()
    };
    println!("{total} деталей, {errors} с ошибками{suffix}");
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

fn csv_number(value: Option<f64>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

fn print_csv(rows: &[BatchRow]) {
    println!("path,name,status,features,volume_mm3,mass_pla_g,error,material,mass_g,cost_rub");
    for row in rows {
        println!(
            "{},{},{},{},{},{},{},{},{},{}",
            csv_escape(&row.path.display().to_string()),
            csv_escape(&row.name),
            row.status,
            row.features
                .map(|value| value.to_string())
                .unwrap_or_default(),
            csv_number(row.volume_mm3),
            csv_number(row.mass_g),
            csv_escape(row.error.as_deref().unwrap_or("")),
            csv_escape(row.material.as_deref().unwrap_or("")),
            csv_number(row.mass_g),
            csv_number(row.cost_rub)
        );
    }
}

fn markdown_escape(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn write_markdown_report(
    path: &Path,
    rows: &[BatchRow],
    total: usize,
    errors: usize,
) -> Result<(), CadError> {
    let mut out = String::new();
    out.push_str("# Отчёт qc batch\n\n");
    out.push_str("| Имя | Путь | Фич | Объём см³ | Масса г | Материал | Цена ₽ | Статус |\n");
    out.push_str("|---|---|---:|---:|---:|---|---:|---|\n");
    for row in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            markdown_escape(&row.name),
            markdown_escape(&row.path.display().to_string()),
            format_features(row.features),
            format_volume(row.volume_mm3),
            format_mass(row.mass_g),
            markdown_escape(format_material(row.material.as_deref())),
            format_cost(row.cost_rub),
            markdown_escape(&row.status_text())
        ));
    }
    out.push_str(&format!("\n{total} деталей, {errors} с ошибками\n"));

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CadError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    atomic::write_bytes(path, out.as_bytes()).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

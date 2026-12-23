//! `qc csv`: CSV-матрица параметров → N деталей `part.json`.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::expr::ParamValue;
use qubite_cad::materials;
use qubite_cad::part::Part;

use super::{EXIT_BATCH, print_json};
use crate::cli::Cli;

/// Параметры `qc csv`.
#[derive(Debug, Args)]
pub struct CsvArgs {
    /// Базовый part.json с параметрами.
    #[arg(value_name = "BASE.json")]
    pub base: PathBuf,

    /// CSV-таблица: заголовок — имена параметров, строки — варианты детали.
    #[arg(value_name = "PARAMS.csv")]
    pub params: PathBuf,

    /// Каталог для созданных part.json (по умолчанию out).
    #[arg(short, long, value_name = "DIR", default_value = "out")]
    pub out: PathBuf,

    /// Колонка с именем файла (по умолчанию name, если она есть).
    #[arg(long = "name-col", value_name = "COL")]
    pub name_col: Option<String>,
}

/// Одна запись CSV с номером строки для сообщений об ошибках.
struct CsvRecord {
    line: usize,
    fields: Vec<String>,
}

/// Результат обработки одной строки CSV.
struct CsvRow {
    row: usize,
    name: String,
    material: Option<String>,
    out_path: Option<PathBuf>,
    volume_mm3: Option<f64>,
    mass_g: Option<f64>,
    status: &'static str,
    error: Option<String>,
}

impl CsvRow {
    fn error(row: usize, name: String, error: String) -> Self {
        Self {
            row,
            name,
            material: None,
            out_path: None,
            volume_mm3: None,
            mass_g: None,
            status: "error",
            error: Some(error),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "row": self.row,
            "name": self.name,
            "material": self.material,
            "out_path": self.out_path.as_ref().map(|path| path.display().to_string()),
            "volume_mm3": self.volume_mm3,
            "mass_g": self.mass_g,
            "status": self.status,
            "error": self.error,
        })
    }

    fn status_text(&self) -> String {
        match self.status {
            "error" => format!(
                "ошибка: {}",
                self.error.as_deref().unwrap_or("неизвестная причина")
            ),
            _ => "ok".to_string(),
        }
    }
}

/// `qc csv`: строки CSV × базовый part.json → набор деталей и отчёт.
pub fn run(cli: &Cli, args: &CsvArgs) -> Result<ExitCode, CadError> {
    let base = Part::from_file(&args.base)?;
    let text = fs::read_to_string(&args.params).map_err(|source| CadError::Io {
        path: args.params.clone(),
        source,
    })?;
    let records = parse_csv(&text)?;
    let Some(header_record) = records.first() else {
        return Err(CadError::InvalidParameter(
            "CSV: файл пуст, нет строки заголовка".to_string(),
        ));
    };

    let header: Vec<String> = header_record
        .fields
        .iter()
        .map(|field| field.trim().to_string())
        .collect();
    let mut seen = BTreeSet::new();
    for (index, column) in header.iter().enumerate() {
        if column.is_empty() {
            return Err(CadError::InvalidParameter(format!(
                "CSV, строка {}: пустое имя колонки №{}",
                header_record.line,
                index + 1
            )));
        }
        if !seen.insert(column.clone()) {
            return Err(CadError::InvalidParameter(format!(
                "CSV, строка {}: колонка «{column}» повторяется",
                header_record.line
            )));
        }
    }

    let name_index = match &args.name_col {
        Some(requested) => {
            let requested = requested.trim();
            let index = header.iter().position(|column| column == requested);
            Some(index.ok_or_else(|| {
                CadError::InvalidParameter(format!(
                    "CSV: нет колонки имени «{requested}»; в заголовке: {}",
                    header.join(", ")
                ))
            })?)
        }
        None => header.iter().position(|column| column == "name"),
    };
    let parameter_columns: Vec<(usize, String)> = header
        .iter()
        .enumerate()
        .filter(|(index, _)| Some(*index) != name_index)
        .map(|(index, column)| (index, column.clone()))
        .collect();

    fs::create_dir_all(&args.out).map_err(|source| CadError::Io {
        path: args.out.clone(),
        source,
    })?;

    let mut results = Vec::new();
    let mut used_names = BTreeSet::new();
    for (offset, record) in records.iter().skip(1).enumerate() {
        let row = offset + 1;
        if record.fields.len() != header.len() {
            return Err(CadError::InvalidParameter(format!(
                "CSV, строка {}: колонок {}, а в заголовке {} (нет колонки)",
                record.line,
                record.fields.len(),
                header.len()
            )));
        }
        let field = |index: usize| record.fields[index].trim();
        let mut name = name_index
            .map(|index| field(index).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            name = format!("row-{row}");
        }
        if let Err(error) = validate_file_name(&name) {
            results.push(CsvRow::error(row, name, error));
            continue;
        }
        if !used_names.insert(name.clone()) {
            results.push(CsvRow::error(
                row,
                name,
                "имя уже использовано в другой строке".to_string(),
            ));
            continue;
        }

        let mut parameters = base.parameters.clone();
        let mut row_error = None;
        for (index, column) in &parameter_columns {
            let raw = field(*index);
            if raw.is_empty() {
                row_error = Some(format!("пустое значение параметра «{column}»"));
                break;
            }
            match raw.parse::<f64>() {
                Ok(number) if number.is_finite() => {
                    parameters.insert(column.clone(), ParamValue::Number(number));
                }
                Ok(_) => {
                    row_error = Some(format!(
                        "E032: значение параметра «{column}» не является конечным числом"
                    ));
                    break;
                }
                Err(_) => {
                    // Строка может быть выражением (`width/2`) — его проверит Part.
                    parameters.insert(column.clone(), ParamValue::Text(raw.to_string()));
                }
            }
        }
        if let Some(error) = row_error {
            results.push(CsvRow::error(row, name, error));
            continue;
        }

        let out_path = args.out.join(format!("{name}.json"));
        let mut part = base.clone();
        if let Err(error) = part.set_parameters(parameters) {
            results.push(CsvRow::error(row, name, error.to_string()));
            continue;
        }
        let material = match materials::resolve_part_material(part.material.as_ref(), None, None) {
            Ok(material) => material,
            Err(error) => {
                results.push(CsvRow::error(row, name, error.to_string()));
                continue;
            }
        };
        part.rebase_step_paths(&args.out);
        let json = match part.to_json() {
            Ok(json) => json,
            Err(error) => {
                results.push(CsvRow::error(row, name, error.to_string()));
                continue;
            }
        };
        // A live support may cease to exist for this row. Verify the exact
        // serialized variant in its destination context *before* replacing
        // the file; reuse the solid for reporting. Legacy rows keep their
        // existing write-then-evaluate behavior, including the rollback suffix.
        let validated = if super::active_face_boss(&part) {
            match Part::from_json(&json).and_then(|mut candidate| {
                candidate.base_dir = part.base_dir.clone();
                candidate.evaluate()
            }) {
                Ok(solid) => Some(solid),
                Err(error) => {
                    results.push(CsvRow::error(row, name, error.to_string()));
                    continue;
                }
            }
        } else {
            None
        };
        atomic::write_bytes(&out_path, format!("{json}\n").as_bytes()).map_err(|source| {
            CadError::Io {
                path: out_path.clone(),
                source,
            }
        })?;

        let evaluated = match validated {
            Some(solid) => Ok(solid),
            None => Part::from_file(&out_path).and_then(|written| written.evaluate()),
        };
        match evaluated {
            Ok(solid) => {
                let volume = solid.volume();
                results.push(CsvRow {
                    row,
                    name,
                    material: Some(material.id.to_string()),
                    out_path: Some(out_path),
                    volume_mm3: Some(volume),
                    mass_g: Some(volume / 1000.0 * material.density_g_cm3),
                    status: "ok",
                    error: None,
                });
            }
            Err(error) => results.push(CsvRow {
                row,
                name,
                material: Some(material.id.to_string()),
                out_path: Some(out_path),
                volume_mm3: None,
                mass_g: None,
                status: "error",
                error: Some(error.to_string()),
            }),
        }
    }

    let errors = results.iter().filter(|row| row.status == "error").count();
    if cli.json {
        let values: Vec<Value> = results.iter().map(CsvRow::to_json).collect();
        print_json(&Value::Array(values))?;
    } else if !cli.quiet {
        println!(
            "{:<6} {:<24} {:<8} {:>11} {:>9}  Статус",
            "Строка", "Имя", "Материал", "Объём см³", "Масса г"
        );
        for row in &results {
            let volume = row
                .volume_mm3
                .map(|value| format!("{:.3}", value / 1000.0))
                .unwrap_or_else(|| "—".to_string());
            let mass = row
                .mass_g
                .map(|value| format!("{value:.2}"))
                .unwrap_or_else(|| "—".to_string());
            let material = row.material.as_deref().unwrap_or("—");
            println!(
                "{:<6} {:<24} {:<8} {:>11} {:>9}  {}",
                row.row,
                row.name,
                material,
                volume,
                mass,
                row.status_text()
            );
        }
        println!("{} деталей, {errors} с ошибками", results.len());
    }

    Ok(if errors > 0 {
        ExitCode::from(EXIT_BATCH)
    } else {
        ExitCode::SUCCESS
    })
}

/// Проверяет, что из имени получится безопасное имя файла в `--out`.
fn validate_file_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(format!("недопустимое имя файла «{name}»"));
    }
    if name
        .chars()
        .any(|ch| ch == '/' || ch == '\\' || ch == '\0' || ch.is_control())
    {
        return Err(format!(
            "недопустимое имя файла «{name}»: нельзя использовать / \\ и управляющие символы"
        ));
    }
    Ok(())
}

/// Разбирает CSV с кавычками (`""` внутри поля) и переводами строк CRLF/LF.
fn parse_csv(text: &str) -> Result<Vec<CsvRecord>, CadError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut field_started = false;
    let mut in_quotes = false;
    let mut line = 1usize;
    let mut record_line = 1usize;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                if ch == '\n' {
                    line += 1;
                }
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() && !field_started => {
                in_quotes = true;
                field_started = true;
            }
            ',' => {
                record.push(std::mem::take(&mut field));
                field_started = false;
            }
            '\r' | '\n' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                finish_record(
                    &mut records,
                    &mut record,
                    &mut field,
                    &mut field_started,
                    record_line,
                );
                line += 1;
                record_line = line;
            }
            other => {
                field.push(other);
                field_started = true;
            }
        }
    }
    if in_quotes {
        return Err(CadError::InvalidParameter(format!(
            "CSV, строка {record_line}: незакрытая кавычка"
        )));
    }
    finish_record(
        &mut records,
        &mut record,
        &mut field,
        &mut field_started,
        record_line,
    );
    Ok(records)
}

fn finish_record(
    records: &mut Vec<CsvRecord>,
    record: &mut Vec<String>,
    field: &mut String,
    field_started: &mut bool,
    line: usize,
) {
    if !*field_started && field.is_empty() && record.is_empty() {
        return;
    }
    record.push(std::mem::take(field));
    *field_started = false;
    let fields = std::mem::take(record);
    if fields.iter().any(|value| !value.trim().is_empty()) {
        records.push(CsvRecord { line, fields });
    }
}

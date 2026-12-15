//! `qc report`: итоговый отчёт о детали в Markdown или JSON.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::io::tessellate_mesh;
use qubite_cad::materials::ResolvedMaterial;
use qubite_cad::template::{self, PRINT_OVERHEAD_MIN, SLICE_RATE_MM3_S, sha256_hex};

use super::measure::{GeometryMetrics, evaluate_through, units_json};
use super::{DEFAULT_STL_TOLERANCE, print_json, read_part_with_material};
use crate::cli::Cli;

/// Диаметр прутка для оценки длины расхода пластика, мм.
const FILAMENT_DIAMETER_MM: f64 = 1.75;

/// Параметры отчёта о детали.
#[derive(Debug, Args)]
pub struct ReportArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Материал из таблицы `qc materials` (по умолчанию — из part.json или PLA).
    #[arg(long, value_name = "ID")]
    pub material: Option<String>,

    /// Плотность материала, г/см³ (переопределяет материал).
    #[arg(long, value_name = "Г/СМ3")]
    pub density: Option<f64>,

    /// Куда записать отчёт: файл (`.md`/`.json`) или `-` для stdout.
    #[arg(long, short = 'o', value_name = "FILE.md|-")]
    pub out: Option<PathBuf>,
}

/// Единый отчёт о детали: JSON и Markdown строятся из одних чисел.
#[derive(Debug, Clone)]
pub(crate) struct Report {
    /// Имя детали.
    pub name: String,
    /// Путь к `part.json` в том виде, как его передали.
    pub file: String,
    /// SHA-256 содержимого `part.json` (lowercase hex).
    pub sha256: String,
    /// Материал с итоговыми плотностью и ценой.
    pub material: ResolvedMaterial,
    /// Геометрические метрики.
    pub metrics: GeometryMetrics,
    /// Масса, г.
    pub mass_g: f64,
    /// Стоимость материала (справочно), ₽.
    pub cost_rub: f64,
    /// Оценка времени печати, мин.
    pub time_estimate_min: f64,
    /// Оценка длины прутка Ø1.75 мм при 100 % заполнении, м.
    pub filament_m: f64,
    /// Число треугольников тесселяции (допуск STL по умолчанию).
    pub triangles: usize,
    /// Число фич в истории.
    pub features: usize,
}

impl Report {
    /// JSON-представление отчёта.
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "command": "report",
            "name": self.name,
            "file": self.file,
            "sha256": self.sha256,
            "material": self.material.to_json(),
            "density_g_cm3": self.material.density_g_cm3,
            "mass_g": self.mass_g,
            "cost_rub": self.cost_rub,
            "time_estimate_min": self.time_estimate_min,
            "filament_m": self.filament_m,
            "triangles": self.triangles,
            "features": self.features,
            "estimate": true,
            "formula": {
                "slice_rate_mm3_s": SLICE_RATE_MM3_S,
                "print_overhead_min": PRINT_OVERHEAD_MIN,
                "layer_mm": 0.2,
                "time": "V / 8.5 мм³/с / 60 + 8 мин",
                "filament_diameter_mm": FILAMENT_DIAMETER_MM,
                "filament_infill": 1.0,
                "price_note": "цены справочные",
            },
        });
        self.metrics.write_json(&mut value);
        value["units"] = units_json();
        value
    }

    /// Markdown-таблица с итогами детали.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# Отчёт о детали «{}»\n\n", self.name));
        out.push_str("| Параметр | Значение |\n|---|---|\n");
        out.push_str(&format!("| Имя | {} |\n", self.name));
        out.push_str(&format!("| Файл | `{}` |\n", self.file));
        out.push_str(&format!("| SHA-256 | `{}` |\n", self.sha256));
        out.push_str(&format!(
            "| Материал | {} (`{}`) |\n",
            self.material.name, self.material.id
        ));
        out.push_str(&format!(
            "| Плотность | {:.2} г/см³ |\n",
            self.material.density_g_cm3
        ));
        out.push_str(&format!(
            "| Цена материала (справочная) | {:.0} ₽/кг |\n",
            self.material.price_per_kg_rub
        ));
        out.push_str(&format!(
            "| Объём | {:.3} см³ ({:.3} мм³) |\n",
            self.metrics.volume_mm3 / 1000.0,
            self.metrics.volume_mm3
        ));
        out.push_str(&format!(
            "| Площадь поверхности | {:.3} см² ({:.3} мм²) |\n",
            self.metrics.area_mm2 / 100.0,
            self.metrics.area_mm2
        ));
        out.push_str(&format!("| Масса | {:.3} г |\n", self.mass_g));
        out.push_str(&format!(
            "| Стоимость материала (оценка) | {:.2} ₽ |\n",
            self.cost_rub
        ));
        out.push_str(&format!(
            "| Габариты | {:.2} × {:.2} × {:.2} мм |\n",
            self.metrics.size_mm[0], self.metrics.size_mm[1], self.metrics.size_mm[2]
        ));
        out.push_str(&format!("| Граней | {} |\n", self.metrics.faces));
        out.push_str(&format!("| Рёбер | {} |\n", self.metrics.edges));
        out.push_str(&format!(
            "| Треугольников (тесселяция, допуск {:.2} мм) | {} |\n",
            DEFAULT_STL_TOLERANCE, self.triangles
        ));
        out.push_str(&format!("| Фич в истории | {} |\n", self.features));
        out.push_str(&format!(
            "| Оценка времени печати | ≈ {:.0} мин |\n",
            self.time_estimate_min
        ));
        out.push_str(&format!(
            "| Оценка длины прутка Ø{:.2} мм (100 % заполнение) | ≈ {:.2} м |\n",
            FILAMENT_DIAMETER_MM, self.filament_m
        ));
        out.push('\n');
        out.push_str(&format!(
            "Оценка времени печати: `V / {SLICE_RATE_MM3_S} мм³/с + {PRINT_OVERHEAD_MIN} мин` \
             при слое 0.2 мм — грубая верхняя оценка по объёму `V = {:.3} мм³`, \
             без учёта поддержек и периметров.\n\n",
            self.metrics.volume_mm3
        ));
        out.push_str(
            "Цена материала — справочная; стоимость = масса / 1000 × цена за кг. \
             Длина прутка — оценка при 100 % заполнении.\n",
        );
        out
    }
}

/// Строит отчёт по файлу детали.
fn build_report(
    part_path: &Path,
    material_override: Option<&str>,
    density_override: Option<f64>,
) -> Result<Report, CadError> {
    let (part, material_value, bytes) = read_part_with_material(part_path)?;
    let solid = evaluate_through(&part, None)?;
    let metrics = GeometryMetrics::from_solid(&solid);
    let material = qubite_cad::materials::resolve(
        material_value.as_ref(),
        material_override,
        density_override,
    )?;
    let mass_g = metrics.mass_g(material.density_g_cm3);
    let cost_rub = material.cost_rub(mass_g);
    let time_estimate_min = template::estimate_time_min(metrics.volume_mm3);
    let filament_area_mm2 = std::f64::consts::PI * (FILAMENT_DIAMETER_MM / 2.0).powi(2);
    let filament_m = metrics.volume_mm3 / filament_area_mm2 / 1000.0;
    let triangles = tessellate_mesh(&solid, DEFAULT_STL_TOLERANCE)?.triangle_count();
    Ok(Report {
        name: part.name,
        file: part_path.display().to_string(),
        sha256: sha256_hex(&bytes),
        material,
        metrics,
        mass_g,
        cost_rub,
        time_estimate_min,
        filament_m,
        triangles,
        features: part.features.len(),
    })
}

/// `qc report <part.json> [--material] [--density] [--out] [--json]`.
pub fn run(cli: &Cli, args: &ReportArgs) -> Result<ExitCode, CadError> {
    let report = build_report(&args.part, args.material.as_deref(), args.density)?;
    let out_path = args.out.as_deref().filter(|path| path.as_os_str() != "-");
    // Явный --json или расширение .json у --out выбирают JSON.
    let json_output = cli.json
        || out_path
            .and_then(|path| path.extension())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
    let content = if json_output {
        serde_json::to_string(&report.to_json())?
    } else {
        report.to_markdown()
    };

    match out_path {
        Some(path) => {
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                fs::create_dir_all(parent).map_err(|source| CadError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            atomic::write_bytes(path, content.as_bytes()).map_err(|source| CadError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            if cli.json {
                print_json(&json!({
                    "command": "report",
                    "written": true,
                    "path": path.display().to_string(),
                    "bytes": content.len(),
                    "format": if json_output { "json" } else { "markdown" },
                }))?;
            } else if !cli.quiet {
                println!(
                    "Отчёт записан: {} ({} байт, {})",
                    path.display(),
                    content.len(),
                    if json_output { "JSON" } else { "Markdown" }
                );
            }
        }
        None => {
            if json_output {
                print!("{content}");
                if !content.ends_with('\n') {
                    println!();
                }
            } else if !cli.quiet {
                print!("{content}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

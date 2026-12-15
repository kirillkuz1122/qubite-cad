//! `qc measure`: объём, площадь поверхности, центр масс, масса и габариты.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::Solid;
use qubite_cad::document::{Document, DocumentError, is_project_path};
use qubite_cad::error::CadError;
use qubite_cad::materials;
use qubite_cad::part::Part;

use super::{print_json, read_part_with_material};
use crate::cli::Cli;

/// Параметры измерения детали.
#[derive(Debug, Args)]
pub struct MeasureArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Материал из таблицы `qc materials` (переопределяет part.json).
    #[arg(long, value_name = "ID")]
    pub material: Option<String>,

    /// Плотность материала, г/см³ (переопределяет материал из part.json).
    #[arg(long, value_name = "Г/СМ3")]
    pub density: Option<f64>,

    /// Последняя активная фича (0-based включительно); без флага — по rollback.
    #[arg(long, value_name = "N")]
    pub through: Option<usize>,
}

/// Геометрические метрики тела в единицах `part.json` (мм).
#[derive(Debug, Clone)]
pub(crate) struct GeometryMetrics {
    /// Объём, мм³.
    pub volume_mm3: f64,
    /// Площадь поверхности, мм².
    pub area_mm2: f64,
    /// Центр масс, мм (OCCT `GProp_GProps`, точный объёмный центроид).
    pub center_of_mass_mm: [f64; 3],
    /// Минимум габарита, мм.
    pub bbox_min: [f64; 3],
    /// Максимум габарита, мм.
    pub bbox_max: [f64; 3],
    /// Размеры габарита (max − min), мм.
    pub size_mm: [f64; 3],
    /// Число граней B-rep.
    pub faces: usize,
    /// Число рёбер B-rep.
    pub edges: usize,
}

impl GeometryMetrics {
    /// Снимает метрики с построенного тела.
    pub(crate) fn from_solid(solid: &Solid) -> Self {
        let [min, max] = solid.bounding_box();
        let center = solid.center();
        Self {
            volume_mm3: solid.volume(),
            area_mm2: solid.area(),
            center_of_mass_mm: [center.x, center.y, center.z],
            bbox_min: [min.x, min.y, min.z],
            bbox_max: [max.x, max.y, max.z],
            size_mm: [max.x - min.x, max.y - min.y, max.z - min.z],
            faces: solid.iter_face().count(),
            edges: solid.iter_edge().count(),
        }
    }

    /// Масса при данной плотности, г.
    pub(crate) fn mass_g(&self, density_g_cm3: f64) -> f64 {
        self.volume_mm3 / 1000.0 * density_g_cm3
    }

    /// Добавляет метрики в JSON-объект (поля с единицами в именах).
    pub(crate) fn write_json(&self, value: &mut Value) {
        value["volume_mm3"] = json!(self.volume_mm3);
        value["volume_cm3"] = json!(self.volume_mm3 / 1000.0);
        value["area_mm2"] = json!(self.area_mm2);
        value["area_cm2"] = json!(self.area_mm2 / 100.0);
        value["center_of_mass_mm"] = json!(self.center_of_mass_mm);
        value["bbox"] = json!({
            "min": self.bbox_min,
            "max": self.bbox_max,
        });
        value["size_mm"] = json!(self.size_mm);
        value["faces"] = json!(self.faces);
        value["edges"] = json!(self.edges);
    }
}

/// Единицы измерения для машинного вывода.
pub(crate) fn units_json() -> Value {
    json!({
        "length": "mm",
        "volume": "mm3",
        "area": "mm2",
        "mass": "g",
        "density": "g/cm3",
        "price": "rub/kg",
    })
}

/// Строит твердое тело с учётом `--through` (уважая `enabled`).
///
/// Без `--through` работает обычный `Part::evaluate` (с rollback). С флагом
/// строится префикс из первых `through + 1` фич — как в MCP `through`.
pub(crate) fn evaluate_through(part: &Part, through: Option<usize>) -> Result<Solid, CadError> {
    match through {
        Some(last) => {
            let len = part.features.len();
            if last >= len {
                return Err(CadError::InvalidParameter(format!(
                    "through: индекс {last} вне диапазона фич (всего {len})"
                )));
            }
            // `evaluate_prefix` отдаёт последнее удачное тело даже при сбое
            // следующей фичи. CLI-отчёт/печать должны оценивать весь выбранный
            // диапазон строго, а не выдавать предыдущий результат за итог.
            let mut selected = part.clone();
            selected.rollback = Some(last + 1);
            selected.evaluate()
        }
        None => part.evaluate(),
    }
}

fn project_error(error: DocumentError) -> CadError {
    match error {
        DocumentError::Io { path, source } => CadError::Io { path, source },
        other => CadError::InvalidParameter(other.to_string()),
    }
}

/// `qc measure <part.json> [--material] [--density] [--through N] [--json]`.
pub fn run(cli: &Cli, args: &MeasureArgs) -> Result<ExitCode, CadError> {
    let (part, material_value) = if is_project_path(&args.part) {
        let (doc, _) = Document::open_project(&args.part).map_err(project_error)?;
        let part = doc.editable_root_part().map_err(project_error)?;
        let material = part
            .material
            .as_ref()
            .map(qubite_cad::part::PartMaterial::to_value);
        (part, material)
    } else {
        let (part, material, _) = read_part_with_material(&args.part)?;
        (part, material)
    };
    let solid = evaluate_through(&part, args.through)?;
    let metrics = GeometryMetrics::from_solid(&solid);
    let material = materials::resolve(
        material_value.as_ref(),
        args.material.as_deref(),
        args.density,
    )?;
    let mass_g = metrics.mass_g(material.density_g_cm3);

    if cli.json {
        let mut value = json!({
            "command": "measure",
            "name": part.name,
            "file": args.part.display().to_string(),
            "material": material.to_json(),
            "density_g_cm3": material.density_g_cm3,
            "mass_g": mass_g,
            "through": args.through,
        });
        metrics.write_json(&mut value);
        value["units"] = units_json();
        print_json(&value)?;
    } else if !cli.quiet {
        println!(
            "Деталь «{}»: материал {} (плотность {:.2} г/см³)",
            part.name, material.name, material.density_g_cm3
        );
        println!(
            "Объём: {:.3} мм³ ({:.3} см³)",
            metrics.volume_mm3,
            metrics.volume_mm3 / 1000.0
        );
        println!(
            "Площадь поверхности: {:.3} мм² ({:.3} см²)",
            metrics.area_mm2,
            metrics.area_mm2 / 100.0
        );
        println!("Масса: {mass_g:.3} г");
        println!(
            "Центр масс: [{:.3}, {:.3}, {:.3}] мм",
            metrics.center_of_mass_mm[0],
            metrics.center_of_mass_mm[1],
            metrics.center_of_mass_mm[2]
        );
        println!(
            "Габариты: [{:.2}, {:.2}, {:.2}] … [{:.2}, {:.2}, {:.2}] мм ({:.2} × {:.2} × {:.2} мм)",
            metrics.bbox_min[0],
            metrics.bbox_min[1],
            metrics.bbox_min[2],
            metrics.bbox_max[0],
            metrics.bbox_max[1],
            metrics.bbox_max[2],
            metrics.size_mm[0],
            metrics.size_mm[1],
            metrics.size_mm[2]
        );
        println!("Граней: {}, рёбер: {}", metrics.faces, metrics.edges);
    }

    Ok(ExitCode::SUCCESS)
}

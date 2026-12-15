//! `qc diff`: сравнение двух деталей `part.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::error::CadError;
use qubite_cad::materials::{self, ResolvedMaterial};
use qubite_cad::part::{Feature, Part};

use super::measure::GeometryMetrics;
use super::{print_json, read_part_with_material};
use crate::cli::Cli;

/// Относительный допуск сравнения чисел (0.1 %).
const TOLERANCE: f64 = 1e-3;
/// Порог предупреждения об изменении объёма, %.
const VOLUME_WARNING_PERCENT: f64 = 5.0;

/// Параметры сравнения двух деталей.
#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Старая деталь (PART.json).
    #[arg(value_name = "A.json")]
    pub a: PathBuf,

    /// Новая деталь (PART.json).
    #[arg(value_name = "B.json")]
    pub b: PathBuf,

    /// Вернуть код 1, если детали различаются (по умолчанию код 0).
    #[arg(long)]
    pub exit_code: bool,
}

/// Числа равны в пределах относительного допуска [`TOLERANCE`].
fn approx_eq(left: f64, right: f64) -> bool {
    (left - right).abs() <= TOLERANCE * left.abs().max(right.abs()).max(1e-12)
}

/// `{"old", "new", "delta", "delta_pct"}` для скалярной величины.
fn scalar_delta(old: f64, new: f64) -> Value {
    let delta = new - old;
    let pct = if old.abs() > 1e-12 {
        Some(delta / old * 100.0)
    } else if delta.abs() <= 1e-12 {
        Some(0.0)
    } else {
        None
    };
    json!({
        "old": old,
        "new": new,
        "delta": delta,
        "delta_pct": pct,
    })
}

/// Краткое описание фичи для JSON.
fn feature_brief(feature: &Feature) -> Value {
    json!({
        "id": feature.id,
        "type": feature.kind.type_name(),
        "name": feature.name,
    })
}

/// Ключи фичи (кроме `id`), значения которых различаются.
fn changed_feature_keys(left: &Value, right: &Value) -> Vec<String> {
    let mut keys = BTreeSet::new();
    let (Some(left), Some(right)) = (left.as_object(), right.as_object()) else {
        return keys.into_iter().collect();
    };
    for key in left.keys().chain(right.keys()) {
        if key == "id" {
            continue;
        }
        if left.get(key) != right.get(key) {
            keys.insert(key.clone());
        }
    }
    keys.into_iter().collect()
}

/// Результат сравнения признаков детали.
struct FeatureDiff {
    added: Vec<Value>,
    removed: Vec<Value>,
    changed: Vec<Value>,
}

fn diff_features(part_a: &Part, part_b: &Part) -> Result<FeatureDiff, CadError> {
    let mut map_a: BTreeMap<u32, &Feature> = BTreeMap::new();
    for feature in &part_a.features {
        map_a.insert(feature.id, feature);
    }
    let mut map_b: BTreeMap<u32, &Feature> = BTreeMap::new();
    for feature in &part_b.features {
        map_b.insert(feature.id, feature);
    }
    let mut diff = FeatureDiff {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    for (id, feature) in &map_a {
        match map_b.get(id) {
            None => diff.removed.push(feature_brief(feature)),
            Some(other) => {
                let value_a = serde_json::to_value(feature)?;
                let value_b = serde_json::to_value(other)?;
                let keys = changed_feature_keys(&value_a, &value_b);
                if !keys.is_empty() {
                    let mut item = feature_brief(other);
                    item["keys"] = json!(keys);
                    diff.changed.push(item);
                }
            }
        }
    }
    for (id, feature) in &map_b {
        if !map_a.contains_key(id) {
            diff.added.push(feature_brief(feature));
        }
    }
    Ok(diff)
}

/// Изменения именованных параметров (по вычисленным значениям).
struct ParameterDiff {
    added: Vec<Value>,
    removed: Vec<Value>,
    changed: Vec<Value>,
}

fn diff_parameters(part_a: &Part, part_b: &Part) -> Result<ParameterDiff, CadError> {
    let params_a = part_a.resolved_parameters()?;
    let params_b = part_b.resolved_parameters()?;
    let names: BTreeSet<&String> = params_a.keys().chain(params_b.keys()).collect();
    let mut diff = ParameterDiff {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    for name in names {
        match (params_a.get(name), params_b.get(name)) {
            (Some(value), None) => diff.removed.push(json!({ "name": name, "value": value })),
            (None, Some(value)) => diff.added.push(json!({ "name": name, "value": value })),
            (Some(old), Some(new)) if !approx_eq(*old, *new) => {
                diff.changed
                    .push(json!({ "name": name, "old": old, "new": new }));
            }
            _ => {}
        }
    }
    Ok(diff)
}

fn material_changed(left: &ResolvedMaterial, right: &ResolvedMaterial) -> bool {
    left.id != right.id
        || !approx_eq(left.density_g_cm3, right.density_g_cm3)
        || !approx_eq(left.price_per_kg_rub, right.price_per_kg_rub)
}

struct DiffResult {
    name_a: String,
    name_b: String,
    volume: Value,
    area: Value,
    mass: Value,
    dims: Value,
    material: Value,
    material_changed: bool,
    features: FeatureDiff,
    parameters: ParameterDiff,
    geometry_same: bool,
    same: bool,
    verdict: &'static str,
    volume_delta_pct: Option<f64>,
}

fn compute_diff(path_a: &Path, path_b: &Path) -> Result<DiffResult, CadError> {
    let (part_a, material_a_value, _) = read_part_with_material(path_a)?;
    let (part_b, material_b_value, _) = read_part_with_material(path_b)?;
    let solid_a = part_a.evaluate()?;
    let solid_b = part_b.evaluate()?;
    let metrics_a = GeometryMetrics::from_solid(&solid_a);
    let metrics_b = GeometryMetrics::from_solid(&solid_b);
    let material_a = materials::resolve(material_a_value.as_ref(), None, None)?;
    let material_b = materials::resolve(material_b_value.as_ref(), None, None)?;
    let mass_a = metrics_a.mass_g(material_a.density_g_cm3);
    let mass_b = metrics_b.mass_g(material_b.density_g_cm3);

    let volume = scalar_delta(metrics_a.volume_mm3, metrics_b.volume_mm3);
    let area = scalar_delta(metrics_a.area_mm2, metrics_b.area_mm2);
    let mass = scalar_delta(mass_a, mass_b);
    let dims_delta: Vec<f64> = (0..3)
        .map(|axis| metrics_b.size_mm[axis] - metrics_a.size_mm[axis])
        .collect();
    let dims = json!({
        "old": metrics_a.size_mm,
        "new": metrics_b.size_mm,
        "delta": dims_delta,
    });

    let features = diff_features(&part_a, &part_b)?;
    let parameters = diff_parameters(&part_a, &part_b)?;
    let material_was_changed = material_changed(&material_a, &material_b);
    let material = json!({
        "old": material_a.to_json(),
        "new": material_b.to_json(),
        "changed": material_was_changed,
    });

    let geometry_same = approx_eq(metrics_a.volume_mm3, metrics_b.volume_mm3)
        && approx_eq(metrics_a.area_mm2, metrics_b.area_mm2)
        && approx_eq(mass_a, mass_b)
        && (0..3).all(|axis| approx_eq(metrics_a.size_mm[axis], metrics_b.size_mm[axis]));
    let same = geometry_same
        && !material_was_changed
        && features.added.is_empty()
        && features.removed.is_empty()
        && features.changed.is_empty()
        && parameters.added.is_empty()
        && parameters.removed.is_empty()
        && parameters.changed.is_empty();

    let volume_delta_pct = volume["delta_pct"].as_f64();
    let verdict = if volume_delta_pct.is_some_and(|pct| pct.abs() > VOLUME_WARNING_PERCENT) {
        "warning"
    } else if material_was_changed {
        "info"
    } else {
        "ok"
    };

    Ok(DiffResult {
        name_a: part_a.name,
        name_b: part_b.name,
        volume,
        area,
        mass,
        dims,
        material,
        material_changed: material_was_changed,
        features,
        parameters,
        geometry_same,
        same,
        verdict,
        volume_delta_pct,
    })
}

fn format_dims(dims: &Value) -> String {
    let format_vec = |value: &Value| -> String {
        let values = value.as_array().cloned().unwrap_or_default();
        values
            .iter()
            .map(|value| format!("{:.2}", value.as_f64().unwrap_or(0.0)))
            .collect::<Vec<_>>()
            .join(" × ")
    };
    format!(
        "{} → {} мм",
        format_vec(&dims["old"]),
        format_vec(&dims["new"])
    )
}

fn format_scalar(label: &str, unit: &str, value: &Value) -> String {
    let old = value["old"].as_f64().unwrap_or(0.0);
    let new = value["new"].as_f64().unwrap_or(0.0);
    let delta = value["delta"].as_f64().unwrap_or(0.0);
    let pct = match value["delta_pct"].as_f64() {
        Some(pct) => format!(", {pct:+.2} %"),
        None => String::new(),
    };
    format!("{label}: {old:.3} → {new:.3} {unit} ({delta:+.3}{pct})")
}

fn feature_line(feature: &Value) -> String {
    let id = feature["id"].as_u64().unwrap_or(0);
    let kind = feature["type"].as_str().unwrap_or("?");
    let name = feature["name"]
        .as_str()
        .map(|name| format!(" «{name}»"))
        .unwrap_or_default();
    format!("#{id} {kind}{name}")
}

fn write_text(result: &DiffResult, path_a: &Path, path_b: &Path) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Сравнение: {} («{}») → {} («{}»)\n",
        path_a.display(),
        result.name_a,
        path_b.display(),
        result.name_b
    ));
    if result.same {
        out.push_str("Изменений нет: детали идентичны (без изменений).\n");
        return out;
    }
    out.push_str(&format_scalar("Объём", "мм³", &result.volume));
    out.push('\n');
    out.push_str(&format_scalar("Площадь", "мм²", &result.area));
    out.push('\n');
    out.push_str(&format_scalar("Масса", "г", &result.mass));
    out.push('\n');
    out.push_str(&format!("Габариты: {}\n", format_dims(&result.dims)));

    let material_old = &result.material["old"]["name"];
    let material_new = &result.material["new"]["name"];
    out.push_str(&format!(
        "Материал: {} → {} ({})\n",
        material_old.as_str().unwrap_or("?"),
        material_new.as_str().unwrap_or("?"),
        if result.material_changed {
            "изменён"
        } else {
            "без изменений"
        }
    ));

    if result.features.added.is_empty()
        && result.features.removed.is_empty()
        && result.features.changed.is_empty()
    {
        out.push_str("Фичи: без изменений\n");
    } else {
        out.push_str("Фичи:\n");
        if !result.features.added.is_empty() {
            let items: Vec<String> = result.features.added.iter().map(feature_line).collect();
            out.push_str(&format!("  добавлены: {}\n", items.join(", ")));
        }
        if !result.features.removed.is_empty() {
            let items: Vec<String> = result.features.removed.iter().map(feature_line).collect();
            out.push_str(&format!("  удалены: {}\n", items.join(", ")));
        }
        if !result.features.changed.is_empty() {
            let items: Vec<String> = result
                .features
                .changed
                .iter()
                .map(|feature| {
                    let keys = feature["keys"]
                        .as_array()
                        .map(|keys| {
                            keys.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    format!("{}: {keys}", feature_line(feature))
                })
                .collect();
            out.push_str(&format!("  изменены: {}\n", items.join("; ")));
        }
    }

    if result.parameters.added.is_empty()
        && result.parameters.removed.is_empty()
        && result.parameters.changed.is_empty()
    {
        out.push_str("Параметры: без изменений\n");
    } else {
        out.push_str("Параметры:\n");
        if !result.parameters.added.is_empty() {
            let items: Vec<String> = result
                .parameters
                .added
                .iter()
                .map(|item| {
                    format!(
                        "{} = {}",
                        item["name"].as_str().unwrap_or("?"),
                        item["value"].as_f64().unwrap_or(0.0)
                    )
                })
                .collect();
            out.push_str(&format!("  добавлены: {}\n", items.join(", ")));
        }
        if !result.parameters.removed.is_empty() {
            let items: Vec<String> = result
                .parameters
                .removed
                .iter()
                .map(|item| {
                    format!(
                        "{} = {}",
                        item["name"].as_str().unwrap_or("?"),
                        item["value"].as_f64().unwrap_or(0.0)
                    )
                })
                .collect();
            out.push_str(&format!("  удалены: {}\n", items.join(", ")));
        }
        if !result.parameters.changed.is_empty() {
            let items: Vec<String> = result
                .parameters
                .changed
                .iter()
                .map(|item| {
                    format!(
                        "{}: {} → {}",
                        item["name"].as_str().unwrap_or("?"),
                        item["old"].as_f64().unwrap_or(0.0),
                        item["new"].as_f64().unwrap_or(0.0)
                    )
                })
                .collect();
            out.push_str(&format!("  изменены: {}\n", items.join(", ")));
        }
    }

    let verdict_note = match result.verdict {
        "warning" => format!(
            "warning — объём изменился на {:+.2} % (> {VOLUME_WARNING_PERCENT:.0} %)",
            result.volume_delta_pct.unwrap_or(0.0)
        ),
        "info" => "info — изменился материал".to_string(),
        _ => "ok".to_string(),
    };
    out.push_str(&format!("Вердикт: {verdict_note}\n"));
    out
}

fn result_json(result: &DiffResult, path_a: &Path, path_b: &Path) -> Value {
    json!({
        "command": "diff",
        "a": path_a.display().to_string(),
        "b": path_b.display().to_string(),
        "name_a": result.name_a,
        "name_b": result.name_b,
        "same": result.same,
        "geometry_same": result.geometry_same,
        "verdict": result.verdict,
        "volume": result.volume,
        "area": result.area,
        "mass": result.mass,
        "dims": result.dims,
        "material": result.material,
        "features": {
            "added": result.features.added,
            "removed": result.features.removed,
            "changed": result.features.changed,
        },
        "parameters": {
            "added": result.parameters.added,
            "removed": result.parameters.removed,
            "changed": result.parameters.changed,
        },
    })
}

/// `qc diff <a.json> <b.json> [--exit-code] [--json]`.
///
/// По умолчанию возвращает код 0 даже при различиях (удобно для отчётов);
/// с `--exit-code` — код 1, если детали различаются.
pub fn run(cli: &Cli, args: &DiffArgs) -> Result<ExitCode, CadError> {
    let result = compute_diff(&args.a, &args.b)?;
    if cli.json {
        print_json(&result_json(&result, &args.a, &args.b))?;
    } else if !cli.quiet {
        print!("{}", write_text(&result, &args.a, &args.b));
    }
    if args.exit_code && !result.same {
        Ok(ExitCode::from(1))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

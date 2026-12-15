//! `qc drawing`: 2D-чертёж детали в SVG (ортографические виды, рамка A4, штамп).

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::atomic;
use qubite_cad::drawing::{
    self, DrawingMeta, DrawingOptions, METHOD_NOTE, SHEET_HEIGHT_MM, SHEET_WIDTH_MM, ViewKind,
};
use qubite_cad::error::CadError;
use qubite_cad::materials;

use super::{default_output, file_len, print_json, read_part_with_material};
use crate::cli::Cli;

/// Параметры чертежа.
#[derive(Debug, Args)]
pub struct DrawingArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Куда записать SVG (по умолчанию `<имя>.svg`).
    #[arg(short, long, value_name = "FILE.svg")]
    pub out: Option<PathBuf>,

    /// Виды через запятую: `front`, `top`, `right`, `iso` или `all`.
    #[arg(
        long,
        value_delimiter = ',',
        default_value = "front,top,right",
        value_name = "front,top,right|iso"
    )]
    pub views: Vec<String>,

    /// Масштаб чертежа (мм листа на мм детали); по умолчанию 1:1 или подбор под A4.
    #[arg(long, value_name = "N")]
    pub scale: Option<f64>,

    /// Рисовать скрытые линии штриховыми.
    #[arg(long)]
    pub hidden: bool,
}

/// Разбирает список видов; `all` — все четыре вида.
fn parse_views(tokens: &[String]) -> Result<Vec<ViewKind>, CadError> {
    let mut front = false;
    let mut top = false;
    let mut right = false;
    let mut iso = false;
    for token in tokens {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if token.eq_ignore_ascii_case("all") {
            front = true;
            top = true;
            right = true;
            iso = true;
            continue;
        }
        match ViewKind::parse(token) {
            Some(ViewKind::Front) => front = true,
            Some(ViewKind::Top) => top = true,
            Some(ViewKind::Right) => right = true,
            Some(ViewKind::Iso) => iso = true,
            None => {
                return Err(CadError::InvalidParameter(format!(
                    "--views: неизвестный вид «{token}» (доступны: front, top, right, iso, all)"
                )));
            }
        }
    }
    let mut views = Vec::new();
    if front {
        views.push(ViewKind::Front);
    }
    if top {
        views.push(ViewKind::Top);
    }
    if right {
        views.push(ViewKind::Right);
    }
    if iso {
        views.push(ViewKind::Iso);
    }
    if views.is_empty() {
        return Err(CadError::InvalidParameter(
            "--views: не выбран ни один вид (front, top, right, iso или all)".to_string(),
        ));
    }
    Ok(views)
}

/// `qc drawing <part.json> [-o FILE.svg] [--views ...] [--scale N] [--hidden] [--json]`.
pub fn run(cli: &Cli, args: &DrawingArgs) -> Result<ExitCode, CadError> {
    let (part, material_value, _bytes) = read_part_with_material(&args.part)?;
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| default_output(&args.part, "svg"));
    part.check_output_path(Some(&args.part), &out)?;
    let solid = part.evaluate()?;
    let material = materials::resolve(material_value.as_ref(), None, None)?;
    if let Some(scale) = args.scale
        && (!scale.is_finite() || scale <= 0.0)
    {
        return Err(CadError::InvalidParameter(format!(
            "--scale: ожидается положительное конечное число, получено {scale}"
        )));
    }
    let views = parse_views(&args.views)?;
    let options = DrawingOptions {
        views,
        scale: args.scale,
        hidden: args.hidden,
    };
    let mass_g = solid.volume() / 1000.0 * material.density_g_cm3;
    let meta = DrawingMeta {
        name: part.name.clone(),
        material_name: material.name.to_string(),
        material_id: material.id.to_string(),
        mass_g,
    };
    let (svg, stats) = drawing::render_svg(&solid, &meta, &options)?;
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CadError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    atomic::write_bytes(&out, svg.as_bytes()).map_err(|source| CadError::Io {
        path: out.clone(),
        source,
    })?;
    let bytes = file_len(&out)?;

    if cli.json {
        let views_json: Vec<Value> = stats
            .views
            .iter()
            .map(|view| {
                json!({
                    "name": view.name,
                    "visible_lines": view.visible_lines,
                    "hidden_lines": view.hidden_lines,
                    "lines": view.visible_lines + view.hidden_lines,
                })
            })
            .collect();
        let value = json!({
            "command": "drawing",
            "part": args.part.display().to_string(),
            "name": part.name,
            "file": out.display().to_string(),
            "output": { "path": out.display().to_string(), "bytes": bytes },
            "format": "svg",
            "method": stats.method,
            "method_note": METHOD_NOTE,
            "sheet": {
                "size": "A4",
                "orientation": "landscape",
                "width_mm": SHEET_WIDTH_MM,
                "height_mm": SHEET_HEIGHT_MM,
            },
            "scale": stats.scale,
            "scale_label": stats.scale_label,
            "hidden": args.hidden,
            "views": views_json,
            "visible_lines": stats.visible_lines,
            "hidden_lines": stats.hidden_lines,
            "lines": stats.visible_lines + stats.hidden_lines,
            "triangles": stats.triangles,
            "bbox": { "min": stats.bbox_min, "max": stats.bbox_max },
            "size_mm": stats.size_mm,
            "mass_g": mass_g,
            "material": { "id": material.id, "name": material.name },
        });
        print_json(&value)?;
    } else if !cli.quiet {
        println!(
            "Чертёж «{}»: {} — {bytes} байт, масштаб {}, видов {}, линий {} (скрытых {})",
            part.name,
            out.display(),
            stats.scale_label,
            stats.views.len(),
            stats.visible_lines + stats.hidden_lines,
            stats.hidden_lines
        );
        println!("Метод: сетка ({METHOD_NOTE})");
    }

    Ok(ExitCode::SUCCESS)
}

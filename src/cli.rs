//! Командный интерфейс `qc`: демо, сборка детали из JSON, экспорт, справка и
//! проверка модели.
//!
//! Команды:
//! - `demo` — куб со сквозным отверстием → `demo.stp`/`demo.stl`;
//! - `build` — `Part` из JSON → STEP (и опционально STL);
//! - `export` — то же, но формат задаётся явно;
//! - `info` — метаданные детали и, если геометрия строится, габариты и грани;
//! - `validate` — только разбор JSON и построение тела, без файлов.
//!
//! Без подкоманды выполняется `demo` с параметрами по умолчанию.
//!
//! Коды возврата: 0 — успех, 2 — ошибка модели/JSON, 3 — ошибка ядра
//! (булевы операции, валидация STEP), 4 — ошибка ввода-вывода, 1 — прочее.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

use qubite_cad::Solid;
use qubite_cad::boolean::difference;
use qubite_cad::error::CadError;
use qubite_cad::io::{export_step, export_stl};
use qubite_cad::kernel::{make_box, make_cylinder};
use qubite_cad::part::Part;

/// Допуск булевой операции демо (валидируется, но OpenCASCADE его не использует).
const BOOLEAN_TOL: f64 = 1.0e-6;

/// Допуск тесселяции STL по умолчанию, мм.
const DEFAULT_STL_TOLERANCE: f64 = 0.05;

/// Ошибка модели или JSON.
const EXIT_MODEL: u8 = 2;
/// Ошибка ядра: булева операция или валидация STEP.
const EXIT_KERNEL: u8 = 3;
/// Ошибка файлового ввода-вывода.
const EXIT_IO: u8 = 4;
/// Прочие ошибки.
const EXIT_OTHER: u8 = 1;

/// Qubite CAD: параметрические детали из JSON в STEP/STL.
#[derive(Debug, Parser)]
#[command(
    name = "qc",
    bin_name = "qc",
    version,
    about = "Qubite CAD: параметрические детали из JSON в STEP/STL",
    long_about = None,
)]
pub struct Cli {
    /// Не печатать обычные сообщения (ошибки остаются).
    #[arg(long, global = true)]
    pub quiet: bool,

    /// Машинный вывод: JSON в stdout, ошибки — JSON в stderr.
    #[arg(long, global = true)]
    pub json: bool,

    /// Команда; без неё выполняется demo.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Подкоманды `qc`.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Демо: куб со сквозным отверстием → demo.stp/demo.stl.
    Demo(DemoArgs),
    /// Собрать деталь из JSON и экспортировать в STEP (и опционально STL).
    Build(BuildArgs),
    /// Экспортировать деталь в явно заданном формате.
    Export(ExportArgs),
    /// Показать метаданные детали, габариты и число граней.
    Info(InfoArgs),
    /// Проверить деталь: разбор JSON и построение тела без записи файлов.
    Validate(ValidateArgs),
}

/// Параметры демо.
#[derive(Debug, Clone, Args)]
pub struct DemoArgs {
    /// Каталог для demo.stp и demo.stl.
    #[arg(long, value_name = "DIR", default_value = "examples_output")]
    pub out_dir: PathBuf,

    /// Ребро куба, мм.
    #[arg(long, default_value_t = 20.0)]
    pub size: f64,

    /// Радиус сквозного отверстия, мм.
    #[arg(long, default_value_t = 5.0)]
    pub hole_radius: f64,

    /// Допуск триангуляции STL (отклонение от поверхности), мм.
    #[arg(long, default_value_t = DEFAULT_STL_TOLERANCE)]
    pub stl_tolerance: f64,
}

impl Default for DemoArgs {
    fn default() -> Self {
        Self {
            out_dir: PathBuf::from("examples_output"),
            size: 20.0,
            hole_radius: 5.0,
            stl_tolerance: DEFAULT_STL_TOLERANCE,
        }
    }
}

/// Параметры сборки.
#[derive(Debug, Args)]
pub struct BuildArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Куда писать STEP (по умолчанию — <имя файла>.stp в текущем каталоге).
    #[arg(short, long, value_name = "OUT.stp")]
    pub out: Option<PathBuf>,

    /// Дополнительно записать STL.
    #[arg(long, value_name = "OUT.stl")]
    pub stl: Option<PathBuf>,

    /// Допуск триангуляции STL, мм.
    #[arg(long, default_value_t = DEFAULT_STL_TOLERANCE)]
    pub stl_tolerance: f64,
}

/// Параметры экспорта.
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Формат выходного файла.
    #[arg(long, value_enum, value_name = "step|stl")]
    pub format: Format,

    /// Куда писать результат.
    #[arg(short, long, value_name = "OUT")]
    pub out: PathBuf,

    /// Допуск триангуляции STL, мм.
    #[arg(long, default_value_t = DEFAULT_STL_TOLERANCE)]
    pub stl_tolerance: f64,
}

/// Параметры справки о детали.
#[derive(Debug, Args)]
pub struct InfoArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
}

/// Параметры проверки детали.
#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
}

/// Формат экспорта.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// STEP (ISO-10303-21).
    Step,
    /// Бинарный STL.
    Stl,
}

impl Format {
    /// Имя формата для машинного вывода.
    fn as_str(self) -> &'static str {
        match self {
            Format::Step => "step",
            Format::Stl => "stl",
        }
    }
}

/// Точка входа бинаря: разбор аргументов, выполнение команды, код возврата.
pub fn run_from_env() -> ExitCode {
    let cli = Cli::parse();
    match dispatch(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            report_error(&cli, &err);
            ExitCode::from(exit_code(&err))
        }
    }
}

/// Выполняет выбранную команду; без команды — демо по умолчанию.
fn dispatch(cli: &Cli) -> Result<(), CadError> {
    match &cli.command {
        Some(Command::Demo(args)) => cmd_demo(cli, args),
        Some(Command::Build(args)) => cmd_build(cli, args),
        Some(Command::Export(args)) => cmd_export(cli, args),
        Some(Command::Info(args)) => cmd_info(cli, args),
        Some(Command::Validate(args)) => cmd_validate(cli, args),
        None => cmd_demo(cli, &DemoArgs::default()),
    }
}

/// `qc demo`: куб со сквозным отверстием и экспорт в STEP/STL.
fn cmd_demo(cli: &Cli, args: &DemoArgs) -> Result<(), CadError> {
    let total = Instant::now();

    if !cli.quiet && !cli.json {
        println!(
            "Qubite CAD: куб {s}×{s}×{s} мм, сквозное отверстие r={r} мм",
            s = args.size,
            r = args.hole_radius
        );
    }

    // 1. Куб по центру в начале координат.
    let t = Instant::now();
    let cube = make_box([args.size; 3], [0.0; 3])?;
    let cube_time = t.elapsed();

    // 2. Цилиндр-вычитатель: выше куба на 2×margin, чтобы отверстие было сквозным.
    let t = Instant::now();
    let margin = args.size.max(1.0) * 0.25;
    let cutter = make_cylinder(
        args.hole_radius,
        args.size + 2.0 * margin,
        64,
        [0.0, 0.0, -args.size / 2.0 - margin],
    )?;
    let cutter_time = t.elapsed();

    // 3. Булева разность: куб минус цилиндр.
    let t = Instant::now();
    let solid = difference(&cube, &cutter, BOOLEAN_TOL)?;
    let boolean_time = t.elapsed();

    // 4. Экспорт STEP и STL.
    let step_path = args.out_dir.join("demo.stp");
    let stl_path = args.out_dir.join("demo.stl");

    let t = Instant::now();
    export_step(&solid, &step_path)?;
    let step_time = t.elapsed();

    let t = Instant::now();
    export_stl(&solid, &stl_path, args.stl_tolerance)?;
    let stl_time = t.elapsed();

    let step_bytes = file_len(&step_path)?;
    let stl_bytes = file_len(&stl_path)?;

    if cli.json {
        let mut value = json!({
            "command": "demo",
            "out_dir": args.out_dir.display().to_string(),
            "size": args.size,
            "hole_radius": args.hole_radius,
            "step": file_json(&step_path, step_bytes),
            "stl": file_json(&stl_path, stl_bytes),
        });
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!(
            "Геометрия: куб {cube_time:?}, цилиндр {cutter_time:?}, разность {boolean_time:?}"
        );
        println!("Объём детали: {:.3} мм³", solid.volume());
        println!("{}", bbox_line(&solid));
        println!(
            "STEP: {} — {} байт (запись + обратный разбор {:?})",
            step_path.display(),
            step_bytes,
            step_time
        );
        println!(
            "STL:  {} — {} байт (тесселяция + запись {:?})",
            stl_path.display(),
            stl_bytes,
            stl_time
        );
        println!("Готово за {:?}", total.elapsed());
    }

    Ok(())
}

/// `qc build`: деталь из JSON → STEP (и опционально STL).
fn cmd_build(cli: &Cli, args: &BuildArgs) -> Result<(), CadError> {
    let part = read_part(&args.part)?;
    let solid = part.evaluate()?;

    let step_path = args
        .out
        .clone()
        .unwrap_or_else(|| default_output(&args.part, "stp"));
    export_step(&solid, &step_path)?;
    let step_bytes = file_len(&step_path)?;

    let stl = match &args.stl {
        Some(path) => {
            export_stl(&solid, path, args.stl_tolerance)?;
            Some((path.clone(), file_len(path)?))
        }
        None => None,
    };

    if cli.json {
        let mut value = json!({
            "command": "build",
            "part": args.part.display().to_string(),
            "name": part.name,
            "features": part.features.len(),
            "step": file_json(&step_path, step_bytes),
        });
        if let Some((path, bytes)) = &stl {
            value["stl"] = file_json(path, *bytes);
        }
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!("{}", part_line(&part, &solid));
        println!("STEP: {} — {} байт", step_path.display(), step_bytes);
        if let Some((path, bytes)) = &stl {
            println!("STL:  {} — {} байт", path.display(), bytes);
        }
    }

    Ok(())
}

/// `qc export`: деталь из JSON → файл явно заданного формата.
fn cmd_export(cli: &Cli, args: &ExportArgs) -> Result<(), CadError> {
    let part = read_part(&args.part)?;
    let solid = part.evaluate()?;

    match args.format {
        Format::Step => export_step(&solid, &args.out)?,
        Format::Stl => export_stl(&solid, &args.out, args.stl_tolerance)?,
    }
    let bytes = file_len(&args.out)?;

    if cli.json {
        let mut value = json!({
            "command": "export",
            "part": args.part.display().to_string(),
            "name": part.name,
            "features": part.features.len(),
            "format": args.format.as_str(),
            "output": file_json(&args.out, bytes),
        });
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!("{}", part_line(&part, &solid));
        println!(
            "{}: {} — {} байт",
            args.format.as_str().to_uppercase(),
            args.out.display(),
            bytes
        );
    }

    Ok(())
}

/// `qc info`: метаданные детали и, если геометрия строится, габариты и грани.
///
/// Ошибка построения тела не делает команду неуспешной: `info` показывает всё,
/// что удалось узнать, и сообщает, почему геометрия не построена.
fn cmd_info(cli: &Cli, args: &InfoArgs) -> Result<(), CadError> {
    let part = read_part(&args.part)?;
    let features = part.features.len();
    let evaluation = part.evaluate();

    if cli.json {
        let mut value = json!({
            "command": "info",
            "name": part.name,
            "units": part.units,
            "schema_version": part.schema_version,
            "features": features,
            "evaluated": evaluation.is_ok(),
        });
        match &evaluation {
            Ok(solid) => merge_geometry(&mut value, solid),
            Err(err) => value["error"] = json!(err.to_string()),
        }
        print_json(&value)?;
    } else if !cli.quiet {
        println!("Имя: {}", part.name);
        println!("Единицы: {}", part.units);
        println!("Фич: {features}");
        match &evaluation {
            Ok(solid) => {
                println!("{}", bbox_line(solid));
                println!("Граней: {}", solid.iter_face().count());
                println!("Объём: {:.3} мм³", solid.volume());
            }
            Err(err) => println!("Геометрия: не построена — {err}"),
        }
    }

    Ok(())
}

/// `qc validate`: разбор JSON и построение тела без записи файлов.
fn cmd_validate(cli: &Cli, args: &ValidateArgs) -> Result<(), CadError> {
    let part = read_part(&args.part)?;
    let solid = part.evaluate()?;
    let faces = solid.iter_face().count();

    if cli.json {
        print_json(&json!({
            "command": "validate",
            "valid": true,
            "name": part.name,
            "units": part.units,
            "features": part.features.len(),
            "faces": faces,
        }))?;
    } else if !cli.quiet {
        println!(
            "OK: {} — фич {}, граней {}",
            part.name,
            part.features.len(),
            faces
        );
    }

    Ok(())
}

/// Читает и разбирает JSON-описание детали.
fn read_part(path: &Path) -> Result<Part, CadError> {
    let text = fs::read_to_string(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Part::from_json(&text)
}

/// Путь вывода по умолчанию: имя входного файла с расширением формата.
fn default_output(part_path: &Path, extension: &str) -> PathBuf {
    let stem = part_path
        .file_stem()
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| std::ffi::OsStr::new("part"));
    PathBuf::from(stem).with_extension(extension)
}

/// Размер файла с маппингом ошибки ввода-вывода в [`CadError::Io`].
fn file_len(path: &Path) -> Result<u64, CadError> {
    fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })
}

/// JSON-описание записанного файла.
fn file_json(path: &Path, bytes: u64) -> Value {
    json!({ "path": path.display().to_string(), "bytes": bytes })
}

/// Добавляет в JSON-объект объём, габариты и число граней тела.
fn merge_geometry(value: &mut Value, solid: &Solid) {
    value["volume"] = json!(solid.volume());
    value["bounding_box"] = bbox_json(solid);
    value["faces"] = json!(solid.iter_face().count());
}

/// Габариты тела в виде `{"min":[x,y,z],"max":[x,y,z]}`.
fn bbox_json(solid: &Solid) -> Value {
    let [min, max] = solid.bounding_box();
    json!({
        "min": [min.x, min.y, min.z],
        "max": [max.x, max.y, max.z],
    })
}

/// Человекочитаемая строка габаритов.
fn bbox_line(solid: &Solid) -> String {
    let [min, max] = solid.bounding_box();
    format!(
        "Габариты: [{:.2}, {:.2}, {:.2}] … [{:.2}, {:.2}, {:.2}] мм",
        min.x, min.y, min.z, max.x, max.y, max.z
    )
}

/// Человекочитаемая строка о детали и построенном теле.
fn part_line(part: &Part, solid: &Solid) -> String {
    format!(
        "Деталь \"{}\": фич {}, граней {}, объём {:.3} мм³",
        part.name,
        part.features.len(),
        solid.iter_face().count(),
        solid.volume()
    )
}

/// Печатает JSON-значение одной строкой в stdout.
fn print_json(value: &Value) -> Result<(), CadError> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

/// Код возврата для ошибки.
fn exit_code(err: &CadError) -> u8 {
    match err {
        CadError::Json(_) | CadError::InvalidParameter(_) => EXIT_MODEL,
        CadError::BooleanFailed | CadError::StepValidation(_) => EXIT_KERNEL,
        CadError::Io { .. } => EXIT_IO,
        CadError::SketchUnsatisfied(_) | CadError::Viewport(_) => EXIT_OTHER,
    }
}

/// Категория ошибки для машинного вывода.
fn error_kind(err: &CadError) -> &'static str {
    match err {
        CadError::Json(_) | CadError::InvalidParameter(_) => "model",
        CadError::BooleanFailed | CadError::StepValidation(_) => "kernel",
        CadError::Io { .. } => "io",
        CadError::SketchUnsatisfied(_) | CadError::Viewport(_) => "other",
    }
}

/// Печатает ошибку в stderr: текстом или JSON при `--json`.
fn report_error(cli: &Cli, err: &CadError) {
    if cli.json {
        let value = json!({
            "error": { "kind": error_kind(err), "message": err.to_string() },
            "code": exit_code(err),
        });
        match serde_json::to_string(&value) {
            Ok(text) => eprintln!("{text}"),
            Err(_) => eprintln!("qc: {err}"),
        }
    } else {
        eprintln!("qc: {err}");
    }
}

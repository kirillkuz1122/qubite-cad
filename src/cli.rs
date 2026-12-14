//! Командный интерфейс `qc`: демо, сборка детали из JSON, экспорт, справка и
//! проверка модели.
//!
//! Команды:
//! - `demo` — куб со сквозным отверстием → `demo.stp`/`demo.stl`;
//! - `build` — `Part` из JSON → STEP (и опционально STL);
//! - `export` — то же, но формат задаётся явно (`step|stl|3mf`);
//! - `info` — метаданные детали и, если геометрия строится, габариты и грани;
//! - `validate` — только разбор JSON и построение тела, без файлов;
//! - `check-print` — проверка сетки перед печатью (манифолд, габариты, объём);
//! - `slice` — нарезка детали в G-code через OrcaSlicer CLI;
//! - `gcode-info` — сводка по G-code (слои, время, пластик, цена).
//!
//! Без подкоманды выполняется `demo` с параметрами по умолчанию.
//!
//! Коды возврата: 0 — успех, 2 — ошибка модели/JSON (включая не заданные
//! профили нарезки), 3 — ошибка ядра (булевы операции, валидация STEP),
//! 4 — ошибка ввода-вывода, 5 — провал проверки `check-print`, 6 — ошибка
//! слайсера (OrcaSlicer не найден, вернул ошибку или таймаут), 1 — прочее.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

use qubite_cad::Solid;
use qubite_cad::atomic;
use qubite_cad::boolean::difference;
use qubite_cad::check::{check_mesh, mesh_bounds};
use qubite_cad::error::CadError;
use qubite_cad::gcode::{self, GcodeOptions};
use qubite_cad::history::{self, HistoryCommand, default_kind};
use qubite_cad::io::{
    TriMesh, export_step, export_stl, export_stl_ascii, export_stl_named, tessellate_mesh,
};
use qubite_cad::kernel::{make_box, make_cylinder};
use qubite_cad::part::{EvalReport, FeatureKind, FeatureStatus, Part};
use qubite_cad::slicer::{self, SliceRequest, SlicerError};
use qubite_cad::template::{self, Catalog, TemplateDef};
use qubite_cad::threemf::{PlateStats, export_3mf_meshes, export_3mf_parts};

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
/// Проверка перед печатью не пройдена (`qc check-print`, вердикт `fail`).
const EXIT_PRINT_CHECK: u8 = 5;
/// Ошибка слайсера: OrcaSlicer не найден, вернул ошибку или таймаут.
const EXIT_SLICER: u8 = 6;
/// Прочие ошибки.
const EXIT_OTHER: u8 = 1;

/// Qubite CAD: параметрические детали из JSON в STEP/STL/3MF.
#[derive(Debug, Parser)]
#[command(
    name = "qc",
    bin_name = "qc",
    version,
    about = "Qubite CAD: параметрические детали из JSON в STEP/STL/3MF",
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
    /// Показать историю построения (таймлайн) и статусы фич.
    Timeline(TimelineArgs),
    /// Изменить историю: добавить/править/удалить/переставить фичу.
    Feature(FeatureArgs),
    /// Построить первые N фич или снять маркер конца истории.
    Rollback(RollbackArgs),
    /// Проверить сетку перед печатью: манифолд, габариты, объём, треугольники.
    CheckPrint(CheckPrintArgs),
    /// Нарезать деталь в G-code через OrcaSlicer CLI.
    Slice(SliceArgs),
    /// Показать сводку по G-code: слои, время, пластик, цена.
    GcodeInfo(GcodeInfoArgs),
    /// Посмотреть каталог шаблонов печати и раскрыть шаблон в part.json.
    Template(TemplateArgs),
    /// Собрать несколько разных деталей в один 3MF на столе.
    Plate(PlateArgs),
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
    #[arg(short = 'f', long, value_enum, value_name = "step|stl|3mf")]
    pub format: Format,

    /// Куда писать результат.
    #[arg(short, long, value_name = "OUT")]
    pub out: PathBuf,

    /// Допуск триангуляции STL/3MF, мм.
    #[arg(long, alias = "tolerance", default_value_t = DEFAULT_STL_TOLERANCE)]
    pub stl_tolerance: f64,

    /// Число копий в 3MF (раскладка сеткой по X/Y).
    #[arg(long, default_value_t = 1)]
    pub parts: usize,

    /// Зазор между копиями в 3MF, мм.
    #[arg(long, default_value_t = 5.0)]
    pub spacing: f64,

    /// Поставить копии на стол (min_z = 0).
    #[arg(long)]
    pub place_on_bed: bool,

    /// Писать STL в текстовом (ASCII) виде.
    #[arg(long = "stl-ascii", alias = "ascii")]
    pub stl_ascii: bool,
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

/// Параметры `qc timeline`.
#[derive(Debug, Args)]
pub struct TimelineArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,
}

/// Параметры `qc rollback`.
#[derive(Debug, Args)]
pub struct RollbackArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Сколько первых фич строить (0..=len).
    #[arg(value_name = "N", conflicts_with = "end")]
    pub n: Option<usize>,

    /// Снять маркер — строить всю историю.
    #[arg(long = "end")]
    pub end: bool,
}

/// Параметры проверки перед печатью.
#[derive(Debug, Args)]
pub struct CheckPrintArgs {
    /// JSON-описание детали.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Допуск тесселяции, мм.
    #[arg(long, alias = "stl-tolerance", default_value_t = DEFAULT_STL_TOLERANCE)]
    pub tolerance: f64,

    /// Порог тонкой стенки, мм (P1; пока только информативно).
    #[arg(long, value_name = "MM")]
    pub min_wall: Option<f64>,

    /// Размер стола XxYxZ, мм.
    #[arg(long, value_name = "XxYxZ", default_value = "250x210x210")]
    pub bed: String,

    /// Порог числа треугольников (предупреждение при превышении).
    #[arg(long, default_value_t = 2_000_000)]
    pub max_triangles: usize,
}

/// Параметры `qc slice`.
#[derive(Debug, Args)]
pub struct SliceArgs {
    /// JSON-описание детали, готовый .3mf или .stl.
    #[arg(value_name = "PART.json")]
    pub part: PathBuf,

    /// Куда писать G-code (по умолчанию — <имя>.gcode в текущем каталоге).
    #[arg(short, long, value_name = "OUT.gcode")]
    pub out: Option<PathBuf>,

    /// Профиль принтера (machine JSON).
    #[arg(long, value_name = "P.json")]
    pub printer: Option<PathBuf>,

    /// Профиль процесса (process JSON).
    #[arg(long, value_name = "P.json")]
    pub process: Option<PathBuf>,

    /// Профиль филамента (filament JSON).
    #[arg(long, value_name = "F.json")]
    pub filament: Option<PathBuf>,

    /// Путь к OrcaSlicer (приоритет выше env и конфига).
    #[arg(long, value_name = "PATH")]
    pub orca: Option<PathBuf>,

    /// Таймаут нарезки, секунды.
    #[arg(long, default_value_t = 300)]
    pub timeout: u64,
}

/// Параметры `qc gcode-info`.
#[derive(Debug, Args)]
pub struct GcodeInfoArgs {
    /// Файл G-code.
    #[arg(value_name = "FILE.gcode")]
    pub file: PathBuf,

    /// Плотность пластика, г/см³ (по умолчанию из заголовка или 1.24).
    #[arg(long, value_name = "G_CM3")]
    pub density: Option<f64>,

    /// Цена пластика, ₽/кг (по умолчанию из заголовка или 1500).
    #[arg(long, value_name = "RUB_KG")]
    pub price: Option<f64>,
}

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

    /// Тип фичи: box, cylinder, sphere, cone, extrude, revolve, fillet_all,
    /// chamfer_all, hole, shell, fillet_edges, chamfer_edges, linear_pattern, mirror.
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

/// Параметры `qc plate`: разные детали в один 3MF.
#[derive(Debug, Args)]
pub struct PlateArgs {
    /// JSON-описания деталей (каждая — одно тело).
    #[arg(value_name = "PART.json", required = true)]
    pub parts: Vec<PathBuf>,

    /// Куда писать 3MF.
    #[arg(short, long, value_name = "OUT.3mf")]
    pub out: PathBuf,

    /// Зазор между деталями на столе, мм.
    #[arg(long, alias = "gap", default_value_t = 5.0)]
    pub spacing: f64,

    /// Размер стола XxYxZ, мм.
    #[arg(long, value_name = "XxYxZ", default_value = "250x210x210")]
    pub bed: String,

    /// Число копий всего набора.
    #[arg(long, default_value_t = 1)]
    pub copies: usize,

    /// Допуск тесселяции, мм.
    #[arg(long, alias = "stl-tolerance", default_value_t = DEFAULT_STL_TOLERANCE)]
    pub tolerance: f64,

    /// Поставить детали на стол (min_z = 0).
    #[arg(long)]
    pub place_on_bed: bool,
}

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

/// Формат экспорта.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// STEP (ISO-10303-21).
    Step,
    /// Бинарный STL.
    Stl,
    /// 3MF (OPC/ZIP, ядро 2015/02).
    #[value(name = "3mf")]
    ThreeMf,
}

impl Format {
    /// Имя формата для машинного вывода.
    fn as_str(self) -> &'static str {
        match self {
            Format::Step => "step",
            Format::Stl => "stl",
            Format::ThreeMf => "3mf",
        }
    }
}

/// Точка входа бинаря: разбор аргументов, выполнение команды, код возврата.
pub fn run_from_env() -> ExitCode {
    let cli = Cli::parse();
    match dispatch(&cli) {
        Ok(code) => code,
        Err(err) => {
            report_error(&cli, &err);
            ExitCode::from(exit_code(&err))
        }
    }
}

/// Выполняет выбранную команду; без команды — демо по умолчанию.
/// Выполняет выбранную команду; без команды — демо по умолчанию.
///
/// Возвращает код возврата: обычно `0`, у `check-print` — `5` при вердикте
/// `fail`, у `timeline`/`feature`/`rollback` — `3` при геометрической ошибке.
fn dispatch(cli: &Cli) -> Result<ExitCode, CadError> {
    match &cli.command {
        Some(Command::Demo(args)) => {
            cmd_demo(cli, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Build(args)) => {
            cmd_build(cli, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Export(args)) => {
            cmd_export(cli, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Info(args)) => {
            cmd_info(cli, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Validate(args)) => {
            cmd_validate(cli, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Timeline(args)) => cmd_timeline(cli, args).map(ExitCode::from),
        Some(Command::Feature(args)) => cmd_feature(cli, args).map(ExitCode::from),
        Some(Command::Rollback(args)) => cmd_rollback(cli, args).map(ExitCode::from),
        Some(Command::CheckPrint(args)) => cmd_check_print(cli, args),
        Some(Command::Slice(args)) => cmd_slice(cli, args),
        Some(Command::GcodeInfo(args)) => cmd_gcode_info(cli, args),
        Some(Command::Template(args)) => cmd_template(cli, args),
        Some(Command::Plate(args)) => cmd_plate(cli, args),
        None => {
            cmd_demo(cli, &DemoArgs::default())?;
            Ok(ExitCode::SUCCESS)
        }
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

    let mut objects = 1usize;
    let mut place_on_bed = false;

    match args.format {
        Format::Step => {
            reject_parts(args, "STEP")?;
            export_step(&solid, &args.out)?;
        }
        Format::Stl => {
            reject_parts(args, "STL")?;
            if args.stl_ascii {
                export_stl_ascii(&solid, &part.name, &args.out, args.stl_tolerance)?;
            } else {
                export_stl_named(&solid, &part.name, &args.out, args.stl_tolerance)?;
            }
        }
        Format::ThreeMf => {
            let stats = export_3mf_parts(
                &solid,
                &part.name,
                &args.out,
                args.stl_tolerance,
                args.parts,
                args.spacing,
                args.place_on_bed,
            )?;
            objects = stats.objects;
            place_on_bed = args.place_on_bed;
        }
    }
    let bytes = file_len(&args.out)?;

    if cli.json {
        let mut value = json!({
            "command": "export",
            "part": args.part.display().to_string(),
            "name": part.name,
            "features": part.features.len(),
            "format": args.format.as_str(),
            "objects": objects,
            "place_on_bed": place_on_bed,
            "output": file_json(&args.out, bytes),
        });
        merge_geometry(&mut value, &solid);
        print_json(&value)?;
    } else if !cli.quiet {
        println!("{}", part_line(&part, &solid));
        if objects > 1 {
            println!("Объектов: {objects}");
        }
        println!(
            "{}: {} — {} байт",
            args.format.as_str().to_uppercase(),
            args.out.display(),
            bytes
        );
    }

    Ok(())
}

/// `--parts` имеет смысл только для 3MF: остальные форматы — один объект.
fn reject_parts(args: &ExportArgs, format: &str) -> Result<(), CadError> {
    if args.parts > 1 {
        return Err(CadError::InvalidParameter(format!(
            "{format} — один объект, несколько копий поддерживает только 3MF (--parts)"
        )));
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

/// `qc timeline`: показать историю и статусы, ничего не меняя.
///
/// Код выхода: 0 без ошибок, 3 при геометрической ошибке.
fn cmd_timeline(cli: &Cli, args: &TimelineArgs) -> Result<u8, CadError> {
    let part = read_part(&args.part)?;
    let report = part.evaluate_report();

    if cli.json {
        let mut value = timeline_json(&part, &report);
        value["command"] = json!("timeline");
        print_json(&value)?;
    } else if !cli.quiet {
        print!("{}", timeline_text(&part, &report));
    }

    Ok(if report.failed_at.is_some() {
        EXIT_KERNEL
    } else {
        0
    })
}

/// `qc feature ...`: мутации истории с атомарной записью.
fn cmd_feature(cli: &Cli, args: &FeatureArgs) -> Result<u8, CadError> {
    // Lock берётся до чтения файла: read-modify-write целиком сериализуется,
    // поэтому параллельные мутации не теряют фичи друг друга.
    let lock_path = feature_path(&args.command).to_path_buf();
    let _lock = acquire_part_lock(&lock_path)?;
    let (part_path, command, name) = build_feature_command(&args.command)?;
    mutate_and_report_locked(cli, &part_path, command, name, "feature")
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

/// `qc rollback`: поставить/снять маркер конца истории.
fn cmd_rollback(cli: &Cli, args: &RollbackArgs) -> Result<u8, CadError> {
    let _lock = acquire_part_lock(&args.part)?;
    let part = read_part(&args.part)?;
    let built = if args.end {
        part.features.len()
    } else {
        args.n.ok_or_else(|| {
            CadError::InvalidParameter("rollback: укажите N или --end".to_string())
        })?
    };
    mutate_and_report_locked(
        cli,
        &args.part,
        HistoryCommand::SetRollback { built },
        None,
        "rollback",
    )
}

/// Разбирает [`FeatureCommand`] в путь, [`HistoryCommand`] и опциональное
/// имя (для `add`/`edit`, применяется как `Rename` после основной команды).
fn build_feature_command(
    command: &FeatureCommand,
) -> Result<(PathBuf, HistoryCommand, Option<String>), CadError> {
    match command {
        FeatureCommand::Add(args) => {
            let part = read_part(&args.part)?;
            let mut kind = if let Some(json_text) = &args.feature_json {
                serde_json::from_str::<FeatureKind>(json_text)?
            } else {
                let type_name = args.kind_type.as_deref().ok_or_else(|| {
                    CadError::InvalidParameter("add: укажите --type или --feature-json".to_string())
                })?;
                default_kind(type_name)?
            };
            if let Some(mode) = &args.mode {
                kind_set_mode(&mut kind, parse_mode(mode)?);
            }
            apply_params(&mut kind, &args.params)?;
            let at = match args.before {
                Some(k) => before_to_at(&part, k)?,
                None => part.rollback.unwrap_or(part.features.len()),
            };
            Ok((
                args.part.clone(),
                HistoryCommand::Add { kind, at },
                args.name.clone(),
            ))
        }
        FeatureCommand::Edit(args) => {
            let part = read_part(&args.part)?;
            let position = resolve_selector(&part, &args.selector)?;
            let current = part.features[position].kind.clone();
            let mut kind = if let Some(json_text) = &args.feature_json {
                serde_json::from_str::<FeatureKind>(json_text)?
            } else {
                current
            };
            if let Some(mode) = &args.mode {
                kind_set_mode(&mut kind, parse_mode(mode)?);
            }
            apply_params(&mut kind, &args.params)?;
            Ok((
                args.part.clone(),
                HistoryCommand::Update { position, kind },
                args.name.clone(),
            ))
        }
        FeatureCommand::Remove(args) => {
            let part = read_part(&args.part)?;
            let position = resolve_selector(&part, &args.selector)?;
            Ok((args.part.clone(), HistoryCommand::Delete { position }, None))
        }
        FeatureCommand::Move(args) => {
            let part = read_part(&args.part)?;
            let from = resolve_selector(&part, &args.selector)?;
            let to = args.to_index.checked_sub(1).ok_or_else(|| {
                CadError::InvalidParameter("--to-index: позиции нумеруются с 1".to_string())
            })?;
            Ok((args.part.clone(), HistoryCommand::Move { from, to }, None))
        }
        FeatureCommand::Enable(args) => {
            let part = read_part(&args.part)?;
            let position = resolve_selector(&part, &args.selector)?;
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
            let part = read_part(&args.part)?;
            let position = resolve_selector(&part, &args.selector)?;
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
            let part = read_part(&args.part)?;
            let position = resolve_selector(&part, &args.selector)?;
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
            let part = read_part(&args.part)?;
            let position = resolve_selector(&part, &args.selector)?;
            Ok((
                args.part.clone(),
                HistoryCommand::Duplicate { position },
                None,
            ))
        }
    }
}

/// Читает деталь, применяет команду, пишет файл атомарно и печатает отчёт.
/// Caller обязан держать [`PartLockGuard`] на `path`.
fn mutate_and_report_locked(
    cli: &Cli,
    path: &Path,
    command: HistoryCommand,
    name: Option<String>,
    label: &str,
) -> Result<u8, CadError> {
    let mut part = read_part(path)?;
    let mut change = history::apply(&mut part, command)?;
    if let (Some(name), Some(id)) = (name, change.focus_id)
        && let Some(position) = part.position_of(id)
    {
        let renamed = HistoryCommand::Rename {
            position,
            name: Some(name),
        };
        change = history::apply(&mut part, renamed)?;
    }
    write_part_atomic(path, &part)?;

    let failed = change.report.failed_at.is_some();
    if cli.json {
        let mut value = timeline_json(&part, &change.report);
        value["command"] = json!(label);
        value["written"] = json!(true);
        value["file"] = json!(path.display().to_string());
        if let Some(id) = change.focus_id {
            value["id"] = json!(id);
        }
        print_json(&value)?;
    } else if !cli.quiet {
        print!("{}", timeline_text(&part, &change.report));
        if let Some(id) = change.focus_id {
            println!("Фокус: #{id}");
        }
    }

    Ok(if failed { EXIT_KERNEL } else { 0 })
}

/// Устанавливает режим у «тела» фичи (для CLI до мутации).
fn kind_set_mode(kind: &mut FeatureKind, mode: qubite_cad::part::Mode) {
    let mut feature = qubite_cad::part::Feature::with_kind(
        std::mem::replace(kind, FeatureKind::FilletAll { radius: 1.0 }),
        0,
    );
    feature.set_mode(mode);
    *kind = feature.kind;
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

/// Максимальное ожидание занятия lock-файла part.json, прежде чем вернуть ошибку.
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
/// Интервал опроса занятого lock-файла.
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Возраст пустого lock-файла, после которого он считается осиротевшим.
const LOCK_EMPTY_STALE_AGE: Duration = Duration::from_secs(60);

/// Держит эксклюзивный lock-файл `part.json.lock`; удаляет его на Drop.
struct PartLockGuard {
    path: PathBuf,
    pid: u32,
}

impl Drop for PartLockGuard {
    fn drop(&mut self) {
        if read_lock_pid(&self.path) == Some(self.pid) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// PID владельца lock-файла, если файл уже содержит число.
fn read_lock_pid(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    text.trim().parse::<u32>().ok()
}

/// Жив ли процесс с данным PID (на Linux — наличие `/proc/<pid>`).
fn pid_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        true
    }
}

/// Пустой/нечитаемый lock-файл создан достаточно давно.
fn lock_is_stale(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > LOCK_EMPTY_STALE_AGE)
}

/// Захватывает эксклюзивный lock-файл для мутаций part.json.
///
/// `create_new(true)` гарантирует ровно одного владельца; занятый lock
/// ожидается с опросом до [`LOCK_WAIT_TIMEOUT`]. Осиротевший lock от
/// умершего процесса (PID отсутствует в `/proc`) удаляется и берётся заново.
fn acquire_part_lock(path: &Path) -> Result<PartLockGuard, CadError> {
    let lock_path = PathBuf::from(format!("{}.lock", path.display()));
    let pid = std::process::id();
    let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
    loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "{pid}");
                let _ = file.sync_all();
                return Ok(PartLockGuard {
                    path: lock_path,
                    pid,
                });
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                match read_lock_pid(&lock_path) {
                    Some(owner) if pid_alive(owner) => {}
                    Some(_) => {
                        // Владелец умер — убираем осиротевший lock и пробуем снова.
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                    None => {
                        if lock_is_stale(&lock_path) {
                            let _ = fs::remove_file(&lock_path);
                            continue;
                        }
                    }
                }
                if Instant::now() >= deadline {
                    let owner = read_lock_pid(&lock_path)
                        .map(|owner| format!(" (pid {owner})"))
                        .unwrap_or_default();
                    return Err(CadError::Io {
                        path: lock_path,
                        source: io::Error::new(
                            io::ErrorKind::WouldBlock,
                            format!(
                                "файл занят другим процессом{owner}: блокировка не получена за {} с",
                                LOCK_WAIT_TIMEOUT.as_secs()
                            ),
                        ),
                    });
                }
                thread::sleep(LOCK_POLL_INTERVAL);
            }
            Err(source) => {
                return Err(CadError::Io {
                    path: lock_path,
                    source,
                });
            }
        }
    }
}

/// Записывает part.json атомарно: уникальный temp (`create_new`) в той же
/// директории, `fsync` и `rename`. Caller держит [`PartLockGuard`].
fn write_part_atomic(path: &Path, part: &Part) -> Result<(), CadError> {
    let json = part.to_json()?;
    atomic::write_bytes(path, json.as_bytes()).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Человекочитаемый статус фичи для текстового таймлайна.
fn status_text(status: &FeatureStatus) -> String {
    match status {
        FeatureStatus::Ok => "ok".to_string(),
        FeatureStatus::Disabled => "подавлена".to_string(),
        FeatureStatus::Error { message } => format!("ОШИБКА: {message}"),
        FeatureStatus::Blocked => "заблокирована ошибкой выше".to_string(),
        FeatureStatus::AfterRollback => "за маркером".to_string(),
    }
}

/// Текстовое представление таймлайна.
fn timeline_text(part: &Part, report: &EvalReport) -> String {
    let mut out = String::new();
    let built = report
        .statuses
        .iter()
        .filter(|status| matches!(status, FeatureStatus::Ok | FeatureStatus::Disabled))
        .count();
    let marker = part
        .rollback
        .map(|rollback| format!(", маркер после {rollback}"))
        .unwrap_or_default();
    out.push_str(&format!(
        "Таймлайн «{}»: {} фич, построено {built}{marker}\n",
        part.name,
        part.features.len()
    ));
    for (position, feature) in part.features.iter().enumerate() {
        let status = status_text(&report.statuses[position]);
        let name = feature.name.clone().unwrap_or_else(|| "—".to_string());
        let mode = feature
            .kind
            .mode()
            .map(|mode| match mode {
                qubite_cad::part::Mode::Add => "add",
                qubite_cad::part::Mode::Cut => "cut",
                qubite_cad::part::Mode::Intersect => "intersect",
            })
            .unwrap_or("—");
        let enabled = if feature.enabled { "" } else { " [off]" };
        out.push_str(&format!(
            "  {}  #{}  {}  «{}»{enabled}  {}  {status}\n",
            position + 1,
            feature.id,
            feature.kind.type_name(),
            name,
            mode,
        ));
        if part.rollback == Some(position + 1) {
            out.push_str(&format!(
                "── конец истории (rollback {}) ─────────────────────────────\n",
                position + 1
            ));
        }
    }
    out
}

/// JSON-отчёт таймлайна (общий для `timeline` и мутаций).
fn timeline_json(part: &Part, report: &EvalReport) -> Value {
    let built = report
        .statuses
        .iter()
        .filter(|status| matches!(status, FeatureStatus::Ok | FeatureStatus::Disabled))
        .count();
    let features: Vec<Value> = part
        .features
        .iter()
        .enumerate()
        .map(|(position, feature)| {
            let status = &report.statuses[position];
            let (status_name, error) = match status {
                FeatureStatus::Ok => ("ok", Value::Null),
                FeatureStatus::Disabled => ("disabled", Value::Null),
                FeatureStatus::Error { message } => ("error", json!(message)),
                FeatureStatus::Blocked => ("blocked", Value::Null),
                FeatureStatus::AfterRollback => ("after_rollback", Value::Null),
            };
            json!({
                "position": position,
                "id": feature.id,
                "name": feature.name,
                "type": feature.kind.type_name(),
                "enabled": feature.enabled,
                "folder": feature.folder,
                "status": status_name,
                "error": error,
            })
        })
        .collect();

    let geometry = match &report.solid {
        Some(solid) => json!({
            "valid": true,
            "volume": solid.volume(),
            "bbox": bbox_json(solid),
        }),
        None => json!({ "valid": false, "volume": Value::Null, "bbox": Value::Null }),
    };

    json!({
        "ok": report.failed_at.is_none(),
        "schema_version": part.schema_version,
        "name": part.name,
        "rollback": part.rollback,
        "built": built,
        "last_applied": report.last_applied,
        "features": features,
        "geometry": geometry,
    })
}

/// `qc check-print`: проверка сетки перед печатью без записи файлов.
///
/// Собирает тело, тесселирует тем же допуском, что экспорт, и проверяет
/// манифолд, габариты и объём. Вердикт `fail` (манифолд/не влезает в стол/
/// пустая сетка) даёт код возврата 5; ошибка модели — 2.
fn cmd_check_print(cli: &Cli, args: &CheckPrintArgs) -> Result<ExitCode, CadError> {
    let part = read_part(&args.part)?;
    let solid = part.evaluate()?;

    let mesh = match tessellate_mesh(&solid, args.tolerance) {
        Ok(mesh) => mesh,
        // Пустая/битая тесселяция — это провал проверки (exit 5), не сбой ядра.
        Err(CadError::BooleanFailed) => TriMesh::default(),
        Err(err) => return Err(err),
    };
    let report = check_mesh(&mesh.positions, &mesh.indices, Some(solid.volume()));

    let (min, max) = if mesh.positions.is_empty() {
        ([0.0; 3], [0.0; 3])
    } else {
        mesh_bounds(&mesh.positions)
    };
    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    let size_in = [size[0] / 25.4, size[1] / 25.4, size[2] / 25.4];
    let bed = parse_bed(&args.bed)?;
    let fits_bed = size[0] <= bed[0] + 1e-6 && size[1] <= bed[1] + 1e-6 && size[2] <= bed[2] + 1e-6;
    let on_bed = min[2] >= -1e-6;
    let below_bed_mm = (-min[2]).max(0.0);

    let mut errors = report.problems();
    let mut warnings = Vec::new();
    if !fits_bed {
        errors.push(format!(
            "не помещается в стол {}×{}×{} мм: габарит {:.1}×{:.1}×{:.1} мм",
            bed[0], bed[1], bed[2], size[0], size[1], size[2]
        ));
    }
    if !on_bed {
        warnings.push(format!(
            "min_z = {:.3}: деталь под столом (ниже на {:.3} мм)",
            min[2], below_bed_mm
        ));
    }
    if report.triangles > args.max_triangles {
        warnings.push(format!(
            "треугольников {} больше порога {} — подготовка в слайсере будет медленной",
            report.triangles, args.max_triangles
        ));
    }
    if let Some(min_wall) = args.min_wall {
        warnings.push(format!(
            "--min-wall {min_wall} мм: проверка толщины стенки — P1, не реализована"
        ));
    }

    let verdict = if !errors.is_empty() {
        "fail"
    } else if !warnings.is_empty() {
        "warning"
    } else {
        "ok"
    };
    let ok = verdict != "fail";

    if cli.json {
        let mut checks = json!({
            "mesh": report,
            "size": {
                "min_mm": [min[0], min[1], min[2]],
                "max_mm": [max[0], max[1], max[2]],
                "size_mm": [size[0], size[1], size[2]],
                "size_in": [size_in[0], size_in[1], size_in[2]],
                "bed_mm": [bed[0], bed[1], bed[2]],
                "fits_bed": fits_bed,
                "on_bed": on_bed,
                "below_bed_mm": below_bed_mm,
            },
        });
        if let Some(min_wall) = args.min_wall {
            checks["walls"] = json!({
                "threshold_mm": min_wall,
                "implemented": false,
                "note": "P1: проверка толщины стенки не реализована",
            });
        }
        print_json(&json!({
            "command": "check-print",
            "name": part.name,
            "verdict": verdict,
            "ok": ok,
            "units": "mm",
            "checks": checks,
            "warnings": warnings,
            "errors": errors,
        }))?;
    } else if !cli.quiet {
        let title = match verdict {
            "ok" => "OK",
            "warning" => "OK (с замечаниями)",
            _ => "FAIL",
        };
        println!("{}: {title}", part.name);
        if report.ok {
            println!(
                "  сетка: {} треугольников, манифолд, объём {:.3} мм³ сходится ({:.2} %)",
                report.triangles,
                report.mesh_volume_mm3,
                report.volume_error_percent.unwrap_or(0.0)
            );
        } else {
            println!(
                "  сетка: {} треугольников, ПРОБЛЕМЫ (см. ниже)",
                report.triangles
            );
        }
        println!(
            "  габарит: {:.2} × {:.2} × {:.2} мм ({:.2} × {:.2} × {:.2}″), в стол {}×{}×{} {}",
            size[0],
            size[1],
            size[2],
            size_in[0],
            size_in[1],
            size_in[2],
            bed[0],
            bed[1],
            bed[2],
            if fits_bed {
                "помещается"
            } else {
                "НЕ помещается"
            }
        );
        for warning in &warnings {
            println!("  предупреждение: {warning}");
        }
        for error in &errors {
            println!("  ошибка: {error}");
        }
    }

    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_PRINT_CHECK)
    })
}

/// `qc slice`: нарезка детали в G-code через OrcaSlicer CLI.
///
/// Ошибки слайсера (OrcaSlicer не найден, ненулевой код, таймаут) дают код
/// возврата 6; не заданные/не найденные профили — 2; I/O — 4.
fn cmd_slice(cli: &Cli, args: &SliceArgs) -> Result<ExitCode, CadError> {
    let started = Instant::now();
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| default_output(&args.part, "gcode"));
    let request = SliceRequest {
        printer: args.printer.clone(),
        process: args.process.clone(),
        filament: args.filament.clone(),
        orca: args.orca.clone(),
        timeout_s: Some(args.timeout),
        ..Default::default()
    };
    let result = match slicer::slice_path(&args.part, &out, &request) {
        Ok(result) => result,
        Err(err) => {
            let code = slicer_exit_code(&err);
            report_slicer_error(cli, &err, code);
            return Ok(ExitCode::from(code));
        }
    };
    let info = gcode::gcode_info_file(&result.gcode_path).ok();

    if cli.json {
        let mut value = json!({
            "command": "slice",
            "input": args.part.display().to_string(),
            "output": result.gcode_path.display().to_string(),
            "bytes": result.bytes,
            "lines": result.lines,
            "slicer": {
                "path": result.slicer_path.display().to_string(),
                "version": result.slicer_version,
            },
            "duration_ms": result.duration_ms,
            "stdout_tail": result.stdout_tail,
            "warnings": [],
        });
        if let Some(info) = &info {
            value["layers"] = json!(info.layers);
            value["print_time_s"] = json!(info.print_time_s);
            value["filament_mm"] = json!(info.filament_mm);
            value["filament_g"] = json!(info.filament_g);
            value["cost"] = json!(info.cost);
        }
        print_json(&value)?;
    } else if !cli.quiet {
        let mut slicer_label = result.slicer_path.display().to_string();
        if let Some(version) = &result.slicer_version {
            slicer_label.push_str(&format!(" ({version})"));
        }
        println!(
            "Нарезано OrcaSlicer: {} — {} строк, {} байт ({} мс)",
            result.gcode_path.display(),
            result.lines,
            result.bytes,
            started.elapsed().as_millis()
        );
        println!("Слайсер: {slicer_label}");
        if let Some(info) = &info {
            println!(
                "Слои: {}, время: {}, пластик: {:.2} г, цена: {:.2} ₽",
                info.layers,
                info.print_time_s
                    .map(format_seconds)
                    .unwrap_or_else(|| "—".to_string()),
                info.filament_g,
                info.cost
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `qc gcode-info`: сводка по G-code (слои, время, пластик, цена).
fn cmd_gcode_info(cli: &Cli, args: &GcodeInfoArgs) -> Result<ExitCode, CadError> {
    let options = GcodeOptions {
        density_g_cm3: args.density,
        price_per_kg: args.price,
        diameter_mm: None,
    };
    let info = gcode::gcode_info_file_with(&args.file, options).map_err(|source| CadError::Io {
        path: args.file.clone(),
        source,
    })?;

    if cli.json {
        print_json(&json!({
            "command": "gcode-info",
            "file": args.file.display().to_string(),
            "layers": info.layers,
            "layer_height_mm": info.layer_height_mm,
            "print_time_s": info.print_time_s,
            "time_source": info.time_source,
            "filament_mm": info.filament_mm,
            "filament_cm3": info.filament_cm3,
            "filament_g": info.filament_g,
            "cost": info.cost,
            "density_g_cm3": info.density_g_cm3,
            "diameter_mm": info.diameter_mm,
            "price_per_kg": info.price_per_kg,
            "lines": info.lines,
            "features": info.features,
        }))?;
    } else if !cli.quiet {
        println!("Файл: {} — {} строк", args.file.display(), info.lines);
        let height = info
            .layer_height_mm
            .map(|value| format!("{value:.2} мм"))
            .unwrap_or_else(|| "—".to_string());
        println!("Слои: {}, высота слоя: {height}", info.layers);
        let time = info
            .print_time_s
            .map(|value| {
                format!(
                    "{} ({:.0} с, {})",
                    format_seconds(value),
                    value,
                    info.time_source.clone().unwrap_or_else(|| "—".to_string())
                )
            })
            .unwrap_or_else(|| "—".to_string());
        println!("Время: {time}");
        println!(
            "Пластик: {:.1} мм, {:.3} см³, {:.2} г; цена: {:.2} ₽ ({:.0} ₽/кг)",
            info.filament_mm, info.filament_cm3, info.filament_g, info.cost, info.price_per_kg
        );
        if !info.features.is_empty() {
            let features: Vec<String> = info
                .features
                .iter()
                .map(|(name, mm)| format!("{name}: {mm:.2} мм"))
                .collect();
            println!("Фичи: {}", features.join(", "));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Код возврата для ошибки слайсера.
fn slicer_exit_code(err: &SlicerError) -> u8 {
    match err {
        SlicerError::SlicerNotFound(_) | SlicerError::Timeout { .. } | SlicerError::Failed(_) => {
            EXIT_SLICER
        }
        SlicerError::BadInput(_) => EXIT_MODEL,
        SlicerError::Io { .. } => EXIT_IO,
    }
}

/// Печатает ошибку слайсера текстом или JSON при `--json`.
fn report_slicer_error(cli: &Cli, err: &SlicerError, code: u8) {
    if cli.json {
        let value = json!({
            "error": { "kind": "slicer", "message": err.to_string() },
            "code": code,
        });
        match serde_json::to_string(&value) {
            Ok(text) => eprintln!("{text}"),
            Err(_) => eprintln!("qc: {err}"),
        }
    } else {
        eprintln!("qc: {err}");
    }
}

/// «1ч 2м 3с» / «2м 5с» / «45с».
fn format_seconds(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}ч {minutes}м {secs}с")
    } else if minutes > 0 {
        format!("{minutes}м {secs}с")
    } else {
        format!("{secs}с")
    }
}

/// `qc template list|info|expand|check`: каталог шаблонов печати.
fn cmd_template(cli: &Cli, args: &TemplateArgs) -> Result<ExitCode, CadError> {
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

/// `qc plate`: несколько разных деталей в один 3MF на столе.
///
/// Детали собираются, раскладываются полками с зазором `--spacing` и
/// проверяются по `--bed`. Если стол мал — exit 5, файл не пишется.
fn cmd_plate(cli: &Cli, args: &PlateArgs) -> Result<ExitCode, CadError> {
    let bed = parse_plate_bed(&args.bed)?;

    let mut items: Vec<(String, Solid)> = Vec::with_capacity(args.parts.len());
    for path in &args.parts {
        let part = read_part(path)?;
        let solid = part.evaluate()?;
        let mut name = part.name.clone();
        let mut suffix = 2;
        while items.iter().any(|(existing, _)| existing == &name) {
            name = format!("{}_{}", part.name, suffix);
            suffix += 1;
        }
        items.push((name, solid));
    }

    let refs: Vec<(&str, &Solid)> = items
        .iter()
        .map(|(name, solid)| (name.as_str(), solid))
        .collect();
    let stats = export_3mf_meshes(
        &refs,
        &args.out,
        args.tolerance,
        args.spacing,
        args.place_on_bed,
        Some(bed),
        args.copies,
    )?;

    let mass_g = stats.volume_mm3 / 1000.0 * template::PLA_DENSITY;
    let time_min = template::estimate_time_min(stats.volume_mm3);

    if !stats.fits_bed {
        let size = [
            stats.bbox_max[0] - stats.bbox_min[0],
            stats.bbox_max[1] - stats.bbox_min[1],
            stats.bbox_max[2] - stats.bbox_min[2],
        ];
        let message = format!(
            "детали не помещаются в стол {}×{}×{} мм: габарит {:.1}×{:.1}×{:.1} мм ({} объектов, зазор {:.1})",
            bed[0], bed[1], bed[2], size[0], size[1], size[2], stats.objects, args.spacing
        );
        if cli.json {
            let value = json!({
                "error": { "kind": "bed", "message": message, "fits_bed": false },
                "code": EXIT_PRINT_CHECK,
            });
            eprintln!("{}", serde_json::to_string(&value)?);
        } else {
            eprintln!("qc: {message}");
        }
        return Ok(ExitCode::from(EXIT_PRINT_CHECK));
    }

    if cli.json {
        print_json(&plate_json(args, &stats, bed, mass_g, time_min))?;
    } else if !cli.quiet {
        let size = [
            stats.bbox_max[0] - stats.bbox_min[0],
            stats.bbox_max[1] - stats.bbox_min[1],
            stats.bbox_max[2] - stats.bbox_min[2],
        ];
        println!(
            "Стол: {} объектов, {:.1}×{:.1}×{:.1} мм, объём {:.2} см³, масса ≈{:.1} г, время ≈{:.0} мин",
            stats.objects,
            size[0],
            size[1],
            size[2],
            stats.volume_mm3 / 1000.0,
            mass_g,
            time_min
        );
        for placement in &stats.placements {
            println!(
                "  {:<20} x={:.1} y={:.1}  {:.1}×{:.1}×{:.1} мм",
                placement.name,
                placement.x,
                placement.y,
                placement.size[0],
                placement.size[1],
                placement.size[2]
            );
        }
        println!(
            "3MF: {} — {} байт ({} треугольников)",
            args.out.display(),
            stats.bytes,
            stats.triangles
        );
    }

    Ok(ExitCode::SUCCESS)
}

/// JSON-отчёт `qc plate`.
fn plate_json(
    args: &PlateArgs,
    stats: &PlateStats,
    bed: [f64; 3],
    mass_g: f64,
    time_min: f64,
) -> Value {
    let placements: Vec<Value> = stats
        .placements
        .iter()
        .map(|placement| {
            json!({
                "name": placement.name,
                "x": placement.x,
                "y": placement.y,
                "z_shift": placement.z_shift,
                "size_mm": placement.size,
                "volume_mm3": placement.volume_mm3,
            })
        })
        .collect();
    json!({
        "command": "plate",
        "output": {"path": args.out.display().to_string(), "bytes": stats.bytes},
        "objects": stats.objects,
        "copies": args.copies,
        "spacing": args.spacing,
        "bed_mm": bed,
        "fits_bed": stats.fits_bed,
        "written": stats.written,
        "triangles": stats.triangles,
        "vertices": stats.vertices,
        "volume_mm3": stats.volume_mm3,
        "mass_g": mass_g,
        "time_min": time_min,
        "bbox": {"min": stats.bbox_min, "max": stats.bbox_max},
        "placements": placements,
    })
}

/// Разбирает стол для `qc plate`: `XxY` (Z = 210) или `XxYxZ`.
fn parse_plate_bed(text: &str) -> Result<[f64; 3], CadError> {
    let parts: Vec<&str> = text.split(['x', 'X', '*']).map(str::trim).collect();
    if parts.len() != 2 && parts.len() != 3 {
        return Err(CadError::InvalidParameter(format!(
            "--bed: ожидается XxY или XxYxZ (например 250x210 или 250x210x210), получено \"{text}\""
        )));
    }
    let mut bed = [0.0; 3];
    for (index, part) in parts.iter().enumerate() {
        let value: f64 = part.parse().map_err(|_| {
            CadError::InvalidParameter(format!(
                "--bed: не число \"{part}\" в \"{text}\" (ожидается XxY или XxYxZ)"
            ))
        })?;
        if !value.is_finite() || value <= 0.0 {
            return Err(CadError::InvalidParameter(format!(
                "--bed: размеры стола должны быть положительными, получено {value}"
            )));
        }
        bed[index] = value;
    }
    if parts.len() == 2 {
        bed[2] = 210.0;
    }
    Ok(bed)
}

/// Разбирает размер стола `250x210x210` в миллиметры.
fn parse_bed(text: &str) -> Result<[f64; 3], CadError> {
    let parts: Vec<&str> = text.split(['x', 'X', '*']).map(str::trim).collect();
    if parts.len() != 3 {
        return Err(CadError::InvalidParameter(format!(
            "--bed: ожидается XxYxZ (например 250x210x210), получено \"{text}\""
        )));
    }
    let mut bed = [0.0; 3];
    for (index, part) in parts.iter().enumerate() {
        let value: f64 = part.parse().map_err(|_| {
            CadError::InvalidParameter(format!(
                "--bed: не число \"{part}\" в \"{text}\" (ожидается XxYxZ)"
            ))
        })?;
        if !value.is_finite() || value <= 0.0 {
            return Err(CadError::InvalidParameter(format!(
                "--bed: размеры стола должны быть положительными, получено {value}"
            )));
        }
        bed[index] = value;
    }
    Ok(bed)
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

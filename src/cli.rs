//! Командный интерфейс `qc`: демо, сборка детали из JSON, экспорт, справка и
//! проверка модели.
//!
//! Команды:
//! - `demo` — куб со сквозным отверстием → `demo.stp`/`demo.stl`;
//! - `build` — `Part` из JSON → STEP (и опционально STL);
//! - `export` — то же, но формат задаётся явно (`step|stl|3mf`);
//! - `info` — метаданные детали и, если геометрия строится, габариты и грани;
//! - `import` — импорт STEP как готового тела без истории → `part.json`;
//! - `validate` — только разбор JSON и построение тела, без файлов;
//! - `check-print` — проверка сетки перед печатью (манифолд, габариты, объём);
//! - `slice` — нарезка детали в G-code через OrcaSlicer CLI (с preflight);
//! - `print` — печатный пакет одной командой: 3MF + G-code + report.json;
//! - `profile` — список профилей OrcaSlicer и выбор их в `slicer.json`;
//! - `gcode-info` — сводка по G-code (слои, время, пластик, цена);
//! - `measure` — объём, площадь, центр масс, масса и габариты;
//! - `materials` — справочная таблица материалов;
//! - `set-material` — задать/сменить/убрать материал детали в `part.json`;
//! - `report` — отчёт о детали в Markdown или JSON;
//! - `drawing` — 2D-чертёж детали в SVG (виды, рамка A4, штамп);
//! - `diff` — сравнение двух деталей;
//! - `doctor` — диагностика окружения и установки;
//! - `repair` — диагностика и безопасная починка `part.json`.
//!
//! Без подкоманды выполняется `demo` с параметрами по умолчанию.
//!
//! Коды возврата: 0 — успех, 2 — ошибка модели/JSON (включая не заданные
//! профили нарезки), 3 — ошибка ядра (булевы операции, валидация STEP),
//! 4 — ошибка ввода-вывода, 5 — провал проверки (`check-print`, preflight
//! перед `slice`/`print`), есть ошибки в `batch`/`csv`, проваленная проверка
//! `doctor` или `print --strict` без слайсера, 6 — ошибка слайсера (OrcaSlicer
//! не найден, вернул ошибку или таймаут), 1 — прочее.

mod assembly;

use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};

use qubite_cad::command_catalog::{CommandId, catalog};
use qubite_cad::error::CadError;
use qubite_cad::part::{eval_timing, reset_eval_timing};

use crate::commands;
use crate::commands::{exit_code, report_error};

// Реэкспорт типов аргументов сохраняет прежние пути `cli::*` для бинаря.
#[allow(unused_imports)]
pub use crate::commands::{
    batch::BatchArgs,
    build::BuildArgs,
    check_print::CheckPrintArgs,
    csv::CsvArgs,
    demo::DemoArgs,
    diff::DiffArgs,
    doctor::DoctorArgs,
    drawing::DrawingArgs,
    export::{ExportArgs, Format},
    feature::{
        FeatureAddArgs, FeatureArgs, FeatureCommand, FeatureEditArgs, FeatureMoveArgs,
        FeatureRenameArgs, FeatureSelectArgs, Selector,
    },
    gcode_info::GcodeInfoArgs,
    import::ImportArgs,
    info::InfoArgs,
    materials::MaterialsArgs,
    measure::MeasureArgs,
    params::{ParamsArgs, ParamsCommand},
    plate::PlateArgs,
    print::PrintArgs,
    profile::{ProfileArgs, ProfileCommand, ProfileListArgs, ProfileSetArgs},
    repair::RepairArgs,
    report::ReportArgs,
    rollback::RollbackArgs,
    set_material::SetMaterialArgs,
    slice::SliceArgs,
    template::{TemplateArgs, TemplateCommand, TemplateExpandArgs, TemplateInfoArgs},
    timeline::TimelineArgs,
    validate::ValidateArgs,
};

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

    /// Печатать в stderr тайминги команды (время всего запуска и evaluate).
    #[arg(long, global = true)]
    pub verbose: bool,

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
    /// Импортировать STEP как готовое тело (без истории) и создать part.json.
    Import(ImportArgs),
    /// Проверить деталь: разбор JSON и построение тела без записи файлов.
    Validate(ValidateArgs),
    /// Показать историю построения (таймлайн) и статусы фич.
    Timeline(TimelineArgs),
    /// Именованные параметры: список, правка и вычисленные значения.
    Params(ParamsArgs),
    /// Изменить историю: добавить/править/удалить/переставить фичу.
    Feature(FeatureArgs),
    /// Построить первые N фич или снять маркер конца истории.
    Rollback(RollbackArgs),
    /// Проверить сетку перед печатью: манифолд, габариты, объём, треугольники.
    CheckPrint(CheckPrintArgs),
    /// Нарезать деталь в G-code через OrcaSlicer CLI.
    Slice(SliceArgs),
    /// Печатный пакет одной командой: 3MF + нарезка + gcode-info + report.json.
    Print(PrintArgs),
    /// Профили OrcaSlicer: список и выбор принтера/процесса/филамента в slicer.json.
    Profile(ProfileArgs),
    /// Показать сводку по G-code: слои, время, пластик, цена.
    GcodeInfo(GcodeInfoArgs),
    /// Посмотреть каталог шаблонов печати и раскрыть шаблон в part.json.
    Template(TemplateArgs),
    /// Собрать несколько разных деталей в один 3MF на столе.
    Plate(PlateArgs),
    /// Пакетно проверить каталог или список part.json: таблица, JSON или CSV.
    Batch(BatchArgs),
    /// Сделать N деталей из базового part.json и CSV-таблицы параметров.
    Csv(CsvArgs),
    /// Измерить деталь: объём, площадь, центр масс, масса, габариты.
    Measure(MeasureArgs),
    /// Показать справочную таблицу материалов: плотность и цена за кг.
    Materials(MaterialsArgs),
    /// Задать/сменить/убрать материал детали в part.json.
    SetMaterial(SetMaterialArgs),
    /// Сформировать отчёт о детали в Markdown или JSON.
    Report(ReportArgs),
    /// Построить 2D-чертёж детали в SVG: ортографические виды на A4 со штампом.
    Drawing(DrawingArgs),
    /// Сравнить две детали: объём, массу, габариты, фичи и параметры.
    Diff(DiffArgs),
    /// Диагностика окружения и установки: версия, права, конфиг, glibc, диск.
    Doctor(DoctorArgs),
    /// Диагностика и безопасная починка part.json (id, rollback, schema, выражения, step.path).
    Repair(RepairArgs),
    /// Показать стабильные команды моделирования и их привязки.
    Catalog(CatalogArgs),
    /// Инспекция и пакетное редактирование размещений сборки.
    Assembly(assembly::AssemblyArgs),
}

/// Аргументы чтения каталога.
#[derive(Debug, clap::Args)]
pub struct CatalogArgs {
    /// Необязательный ID команды, например solid.extrude.
    id: Option<String>,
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

/// Имя команды для `--verbose` и сообщений; без подкоманды — `demo`.
fn command_name(cli: &Cli) -> &'static str {
    match &cli.command {
        Some(Command::Demo(_)) | None => "demo",
        Some(Command::Build(_)) => "build",
        Some(Command::Export(_)) => "export",
        Some(Command::Info(_)) => "info",
        Some(Command::Import(_)) => "import",
        Some(Command::Validate(_)) => "validate",
        Some(Command::Timeline(_)) => "timeline",
        Some(Command::Params(_)) => "params",
        Some(Command::Feature(_)) => "feature",
        Some(Command::Rollback(_)) => "rollback",
        Some(Command::CheckPrint(_)) => "check-print",
        Some(Command::Slice(_)) => "slice",
        Some(Command::Print(_)) => "print",
        Some(Command::Profile(_)) => "profile",
        Some(Command::GcodeInfo(_)) => "gcode-info",
        Some(Command::Template(_)) => "template",
        Some(Command::Plate(_)) => "plate",
        Some(Command::Batch(_)) => "batch",
        Some(Command::Csv(_)) => "csv",
        Some(Command::Measure(_)) => "measure",
        Some(Command::Materials(_)) => "materials",
        Some(Command::SetMaterial(_)) => "set-material",
        Some(Command::Report(_)) => "report",
        Some(Command::Drawing(_)) => "drawing",
        Some(Command::Diff(_)) => "diff",
        Some(Command::Doctor(_)) => "doctor",
        Some(Command::Repair(_)) => "repair",
        Some(Command::Catalog(_)) => "catalog",
        Some(Command::Assembly(_)) => "assembly",
    }
}

/// Выполняет выбранную команду; без команды — демо по умолчанию.
///
/// Возвращает код возврата: обычно `0`, у `check-print` — `5` при вердикте
/// `fail`, у `timeline`/`feature`/`rollback` — `3` при геометрической ошибке.
fn dispatch(cli: &Cli) -> Result<ExitCode, CadError> {
    let name = command_name(cli);
    let started = std::time::Instant::now();
    reset_eval_timing();
    let result = match &cli.command {
        Some(Command::Demo(args)) => commands::demo::run(cli, args),
        Some(Command::Build(args)) => commands::build::run(cli, args),
        Some(Command::Export(args)) => commands::export::run(cli, args),
        Some(Command::Info(args)) => commands::info::run(cli, args),
        Some(Command::Import(args)) => commands::import::run(cli, args),
        Some(Command::Validate(args)) => commands::validate::run(cli, args),
        Some(Command::Timeline(args)) => commands::timeline::run(cli, args),
        Some(Command::Params(args)) => commands::params::run(cli, args),
        Some(Command::Feature(args)) => commands::feature::run(cli, args),
        Some(Command::Rollback(args)) => commands::rollback::run(cli, args),
        Some(Command::CheckPrint(args)) => commands::check_print::run(cli, args),
        Some(Command::Slice(args)) => commands::slice::run(cli, args),
        Some(Command::Print(args)) => commands::print::run(cli, args),
        Some(Command::Profile(args)) => commands::profile::run(cli, args),
        Some(Command::GcodeInfo(args)) => commands::gcode_info::run(cli, args),
        Some(Command::Template(args)) => commands::template::run(cli, args),
        Some(Command::Plate(args)) => commands::plate::run(cli, args),
        Some(Command::Batch(args)) => commands::batch::run(cli, args),
        Some(Command::Csv(args)) => commands::csv::run(cli, args),
        Some(Command::Measure(args)) => commands::measure::run(cli, args),
        Some(Command::Materials(args)) => commands::materials::run(cli, args),
        Some(Command::SetMaterial(args)) => commands::set_material::run(cli, args),
        Some(Command::Report(args)) => commands::report::run(cli, args),
        Some(Command::Drawing(args)) => commands::drawing::run(cli, args),
        Some(Command::Diff(args)) => commands::diff::run(cli, args),
        Some(Command::Doctor(args)) => commands::doctor::run(cli, args),
        Some(Command::Repair(args)) => commands::repair::run(cli, args),
        Some(Command::Catalog(args)) => run_catalog(cli, args.id.as_deref()),
        Some(Command::Assembly(args)) => assembly::run(args, cli.quiet, cli.json),
        None => commands::demo::run(cli, &DemoArgs::default()),
    };
    if cli.verbose {
        let total_ms = started.elapsed().as_secs_f64() * 1000.0;
        let eval = eval_timing();
        if eval > Duration::ZERO {
            eprintln!(
                "[qc] команда {name}: {total_ms:.1} мс (evaluate {:.1} мс)",
                eval.as_secs_f64() * 1000.0
            );
        } else {
            eprintln!("[qc] команда {name}: {total_ms:.1} мс");
        }
    }
    result
}

fn run_catalog(cli: &Cli, raw: Option<&str>) -> Result<ExitCode, CadError> {
    let id = raw
        .map(str::parse::<CommandId>)
        .transpose()
        .map_err(|error| CadError::InvalidParameter(error.to_string()))?;
    let result = catalog(id);
    if cli.json {
        println!("{}", serde_json::to_string(&result)?);
    } else if !cli.quiet {
        for cmd in result.commands {
            println!("{}\t{}", cmd.id, cmd.title);
        }
    }
    Ok(ExitCode::SUCCESS)
}

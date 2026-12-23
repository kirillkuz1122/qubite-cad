//! Подкоманды `qc` и общие хелперы CLI.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use qubite_cad::Solid;
use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::history::{self, HistoryCommand};
use qubite_cad::part::{EvalReport, FeatureStatus, Part, PartMaterial};

use crate::cli::Cli;

pub mod batch;
pub mod build;
pub mod check_print;
pub mod csv;
pub mod demo;
pub mod diff;
pub mod doctor;
pub mod drawing;
pub mod export;
pub mod feature;
pub mod gcode_info;
pub mod import;
pub mod info;
pub mod materials;
pub mod measure;
pub mod params;
pub mod plate;
pub mod print;
pub mod profile;
pub mod repair;
pub mod report;
pub mod rollback;
pub mod set_material;
pub mod slice;
pub mod template;
pub mod timeline;
pub mod validate;

/// Допуск тесселяции STL по умолчанию, мм. 0.02 мм вместе с угловым допуском
/// 0.15 рад даёт сходимость объёма < 0.5% на криволинейных деталях (coil).
const DEFAULT_STL_TOLERANCE: f64 = 0.02;

/// Ошибка модели или JSON.
const EXIT_MODEL: u8 = 2;
/// Ошибка ядра: булева операция или валидация STEP.
const EXIT_KERNEL: u8 = 3;
/// Ошибка файлового ввода-вывода.
const EXIT_IO: u8 = 4;
/// Проверка перед печатью не пройдена (`qc check-print`, вердикт `fail`).
const EXIT_PRINT_CHECK: u8 = 5;
/// В пакете (`qc batch` / `qc csv`) есть детали с ошибками.
const EXIT_BATCH: u8 = 5;
/// Ошибка слайсера: OrcaSlicer не найден, вернул ошибку или таймаут.
const EXIT_SLICER: u8 = 6;
/// Проверка окружения не пройдена (`qc doctor`, есть `fail`).
const EXIT_DOCTOR: u8 = 5;
/// Прочие ошибки.
const EXIT_OTHER: u8 = 1;

/// Читает и разбирает JSON-описание детали.
fn read_part(path: &Path) -> Result<Part, CadError> {
    Part::from_file(path)
}

/// Читает деталь вместе с материалом и байтами файла (для SHA-256).
///
/// `material` берётся из типизированного поля [`Part`]; `bytes` нужны для
/// хеша в `qc report`.
fn read_part_with_material(path: &Path) -> Result<(Part, Option<Value>, Vec<u8>), CadError> {
    let bytes = fs::read(path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let part = Part::from_file(path)?;
    let material = part.material.as_ref().map(PartMaterial::to_value);
    Ok((part, material, bytes))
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
pub(crate) fn exit_code(err: &CadError) -> u8 {
    match err {
        CadError::Json(_) | CadError::InvalidParameter(_) => EXIT_MODEL,
        CadError::BooleanFailed | CadError::StepValidation(_) | CadError::StepImport(_) => {
            EXIT_KERNEL
        }
        CadError::Io { .. } => EXIT_IO,
        CadError::SketchUnsatisfied(_) | CadError::Viewport(_) => EXIT_OTHER,
    }
}

/// Категория ошибки для машинного вывода.
fn error_kind(err: &CadError) -> &'static str {
    match err {
        CadError::Json(_) | CadError::InvalidParameter(_) => "model",
        CadError::BooleanFailed | CadError::StepValidation(_) | CadError::StepImport(_) => "kernel",
        CadError::Io { .. } => "io",
        CadError::SketchUnsatisfied(_) | CadError::Viewport(_) => "other",
    }
}

/// Печатает ошибку в stderr: текстом или JSON при `--json`.
pub(crate) fn report_error(cli: &Cli, err: &CadError) {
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

/// A live face attachment must never be persisted with missing geometry.
fn active_face_boss(part: &Part) -> bool {
    part.features[..part.built_count()]
        .iter()
        .any(|f| f.enabled && matches!(f.kind, qubite_cad::part::FeatureKind::FaceSketchBoss(_)))
}

/// Читает деталь, применяет команду, пишет файл атомарно и печатает отчёт.
/// Caller обязан держать [`PartLockGuard`] на `path`.
fn mutate_and_report_locked(
    cli: &Cli,
    path: &Path,
    mut part: Part,
    command: HistoryCommand,
    name: Option<String>,
    preserved_source: Option<Value>,
    label: &str,
) -> Result<ExitCode, CadError> {
    let mut change = history::apply(&mut part, command)?;
    if let (Some(id), Some(source)) = (change.focus_id, preserved_source) {
        part.set_feature_expression_source(id, source);
    }
    if let (Some(name), Some(id)) = (name, change.focus_id)
        && let Some(position) = part.position_of(id)
    {
        let renamed = HistoryCommand::Rename {
            position,
            name: Some(name),
        };
        change = history::apply(&mut part, renamed)?;
    }
    // Unlike finite legacy operations, an adaptive cut has no valid cached
    // length to keep. Never persist a failed, active through-all operation.
    // Keep the established failed-history/rollback contract for other steps.
    if let Some(i) = change.report.failed_at
        && (active_face_boss(&part)
            || matches!(
                part.features[i].kind,
                qubite_cad::part::FeatureKind::ThroughAllCut(_)
            ))
        && let FeatureStatus::Error { message } = &change.report.statuses[i]
    {
        return Err(CadError::InvalidParameter(message.clone()));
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

    Ok(if failed {
        ExitCode::from(EXIT_KERNEL)
    } else {
        ExitCode::SUCCESS
    })
}

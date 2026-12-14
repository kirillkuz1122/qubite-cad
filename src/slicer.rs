//! Интеграция с OrcaSlicer CLI: обнаружение бинаря, конфиг и нарезка.
//!
//! OrcaSlicer — отдельная программа под AGPL-3.0; мы запускаем её внешним
//! процессом (`std::process::Command`, без shell) и читаем полученный G-code.
//! Наш код остаётся MIT.
//!
//! # Порядок обнаружения
//! 1. явный путь (`--orca`), затем env `QC_ORCA_SLICER` (и совместимые
//!    `QUBITE_SLICER_PATH` / `ORCASLICER_PATH`);
//! 2. `orca_path` из `~/.config/qubite-cad/slicer.json` (файл можно задать
//!    через `QC_SLICER_CONFIG` или каталог через `QUBITE_CAD_CONFIG_DIR`);
//! 3. `PATH`: `orca-slicer`, `OrcaSlicer`, `orca-slicer-cli`;
//! 4. типовые места установки (включая AppImage в `~/Applications` и
//!    Flatpak-экспорты).
//!
//! Каждый кандидат проверяется запуском `--help` с таймаутом 5 с; версия
//! ищется в баннере `OrcaSlicer <версия>`.
//!
//! # Нарезка
//! `part.json` (или готовая геометрия из GUI) экспортируется во временный
//! 3MF, затем запускается `orca-slicer model.3mf --load-settings
//! "machine;process" --load-filaments filament --slice 0 --outputdir ...`.
//! Рабочий каталог — под `$HOME` (Flatpak может не видеть `/tmp`). Таймаут
//! по умолчанию 300 с, процесс запускается в отдельной группе и по таймауту
//! убивается вместе с потомками.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::part::Part;
use crate::threemf::export_3mf_parts;

/// Таймаут нарезки по умолчанию, секунды.
pub const DEFAULT_TIMEOUT_S: u64 = 300;
/// Допуск тесселяции 3MF по умолчанию, мм.
pub const DEFAULT_TOLERANCE: f64 = 0.05;
/// Таймаут проверки бинаря (`--help`), секунды.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Максимальный хвост stdout/stderr, байт.
const TAIL_LIMIT: usize = 64 * 1024;
/// Версия схемы `slicer.json`.
const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Ошибка интеграции с OrcaSlicer.
#[derive(Debug, Error)]
pub enum SlicerError {
    /// OrcaSlicer не найден или указанный путь не подходит.
    #[error(
        "OrcaSlicer не найден: {0}. Установите OrcaSlicer (например, flatpak install flathub com.orcaslicer.OrcaSlicer) или укажите путь: --orca, QC_ORCA_SLICER или ~/.config/qubite-cad/slicer.json."
    )]
    SlicerNotFound(String),

    /// Неверный вход или не заданы/не найдены профили.
    #[error("{0}")]
    BadInput(String),

    /// Ошибка файловой системы.
    #[error("i/o error at {path}: {source}")]
    Io {
        /// Путь, на котором произошла ошибка.
        path: PathBuf,
        /// Исходная ошибка.
        source: io::Error,
    },

    /// OrcaSlicer не закончил нарезку за отведённое время.
    #[error("OrcaSlicer не завершил нарезку за {secs} с (таймаут)")]
    Timeout {
        /// Таймаут, секунды.
        secs: u64,
    },

    /// OrcaSlicer вернул ошибку или не создал G-code.
    #[error("OrcaSlicer завершился с ошибкой: {0}")]
    Failed(String),
}

/// Откуда запускается OrcaSlicer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlicerKind {
    /// Обычный бинарник/скрипт.
    Native,
    /// AppImage.
    AppImage,
    /// Flatpak-экспорт.
    Flatpak,
}

impl SlicerKind {
    /// Машинное имя вида установки.
    pub fn as_str(self) -> &'static str {
        match self {
            SlicerKind::Native => "native",
            SlicerKind::AppImage => "appimage",
            SlicerKind::Flatpak => "flatpak",
        }
    }
}

/// Найденный OrcaSlicer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedSlicer {
    /// Путь к программе (для Flatpak — путь к `flatpak`).
    pub path: PathBuf,
    /// Аргументы перед аргументами Orca (например, `run <app-id>`).
    pub prefix_args: Vec<OsString>,
    /// Версия из `--help`, если распарсилась.
    pub version: Option<String>,
    /// Вид установки.
    pub kind: SlicerKind,
}

/// Конфиг `~/.config/qubite-cad/slicer.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlicerConfig {
    /// Версия схемы конфига.
    pub schema_version: u32,
    /// Явный путь к OrcaSlicer; `None` — автопоиск. Поле `binary` из раннего
    /// описания тоже принимается.
    #[serde(alias = "binary", skip_serializing_if = "Option::is_none")]
    pub orca_path: Option<PathBuf>,
    /// Профиль принтера (machine JSON).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub printer_profile: Option<PathBuf>,
    /// Профиль процесса (process JSON).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_profile: Option<PathBuf>,
    /// Профиль филамента (filament JSON).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filament_profile: Option<PathBuf>,
    /// Размер стола (например, `250x210x210`), информативно.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bed: Option<String>,
    /// Таймаут нарезки, секунды; `None` — 300.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_sec: Option<u64>,
}

impl Default for SlicerConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            orca_path: None,
            printer_profile: None,
            process_profile: None,
            filament_profile: None,
            bed: None,
            timeout_sec: None,
        }
    }
}

/// Параметры запуска нарезки.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceRequest {
    /// Профиль принтера (machine JSON); иначе из `slicer.json`.
    pub printer: Option<PathBuf>,
    /// Профиль процесса (process JSON); иначе из `slicer.json`.
    pub process: Option<PathBuf>,
    /// Профиль филамента (filament JSON); иначе из `slicer.json`.
    pub filament: Option<PathBuf>,
    /// Явный путь к OrcaSlicer (приоритет выше env/конфига/PATH).
    pub orca: Option<PathBuf>,
    /// Таймаут, секунды; `None` — из конфига или 300.
    pub timeout_s: Option<u64>,
    /// Допуск тесселяции при экспорте `part.json` в 3MF, мм.
    pub tolerance: f64,
}

impl Default for SliceRequest {
    fn default() -> Self {
        Self {
            printer: None,
            process: None,
            filament: None,
            orca: None,
            timeout_s: None,
            tolerance: DEFAULT_TOLERANCE,
        }
    }
}

/// Результат успешной нарезки.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceResult {
    /// Путь к записанному G-code.
    pub gcode_path: PathBuf,
    /// Размер G-code, байт.
    pub bytes: u64,
    /// Число строк G-code.
    pub lines: usize,
    /// Хвост stdout+stderr OrcaSlicer (≤ 64 КБ).
    pub stdout_tail: String,
    /// Путь к использованному OrcaSlicer.
    pub slicer_path: PathBuf,
    /// Версия OrcaSlicer, если известна.
    pub slicer_version: Option<String>,
    /// Сколько заняла нарезка, мс.
    pub duration_ms: u64,
}

/// Путь к `slicer.json`: `QC_SLICER_CONFIG`, иначе каталог конфига Qubite CAD.
pub fn config_path() -> PathBuf {
    if let Some(path) = env::var_os("QC_SLICER_CONFIG")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    let base = if let Some(dir) = env::var_os("QUBITE_CAD_CONFIG_DIR")
        && !dir.is_empty()
    {
        PathBuf::from(dir)
    } else if let Some(dir) = env::var_os("XDG_CONFIG_HOME")
        && !dir.is_empty()
    {
        PathBuf::from(dir).join("qubite-cad")
    } else {
        home_dir().join(".config").join("qubite-cad")
    };
    base.join("slicer.json")
}

/// Читает конфиг; отсутствующий или битый файл даёт значения по умолчанию.
pub fn load_config() -> SlicerConfig {
    load_config_with_warning().0
}

/// Как [`load_config`], но возвращает предупреждение для битого файла.
pub fn load_config_with_warning() -> (SlicerConfig, Option<String>) {
    let path = config_path();
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<SlicerConfig>(&text) {
            Ok(config) => (config, None),
            Err(err) => (
                SlicerConfig::default(),
                Some(format!("{}: {err}", path.display())),
            ),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => (SlicerConfig::default(), None),
        Err(err) => (
            SlicerConfig::default(),
            Some(format!("{}: {err}", path.display())),
        ),
    }
}

/// Атомарно пишет конфиг (`slicer.json`).
///
/// # Errors
/// [`SlicerError::Io`] или [`SlicerError::BadInput`] при сериализации.
pub fn save_config(config: &SlicerConfig) -> Result<(), SlicerError> {
    let path = config_path();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| SlicerError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let text = serde_json::to_string_pretty(config)
        .map_err(|err| SlicerError::BadInput(format!("slicer.json: {err}")))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|source| SlicerError::Io {
        path: tmp.clone(),
        source,
    })?;
    fs::rename(&tmp, &path).map_err(|source| {
        let _ = fs::remove_file(&tmp);
        SlicerError::Io {
            path: path.clone(),
            source,
        }
    })
}

/// Обнаруживает OrcaSlicer (без явного пути) по env/конфигу/PATH/известным местам.
pub fn detect_slicer(explicit: Option<&Path>) -> Result<DetectedSlicer, SlicerError> {
    let config = load_config();
    detect_slicer_with_config(explicit, &config)
}

/// Обнаруживает OrcaSlicer с уже загруженным конфигом.
///
/// # Errors
/// [`SlicerError::SlicerNotFound`], если ни один кандидат не прошёл проверку.
pub fn detect_slicer_with_config(
    explicit: Option<&Path>,
    config: &SlicerConfig,
) -> Result<DetectedSlicer, SlicerError> {
    if let Some(path) = explicit {
        return probe_explicit(path).map_err(|reason| {
            SlicerError::SlicerNotFound(format!("{} — {reason}", path.display()))
        });
    }
    for var in ["QC_ORCA_SLICER", "QUBITE_SLICER_PATH", "ORCASLICER_PATH"] {
        if let Some(raw) = env::var_os(var)
            && !raw.is_empty()
        {
            let path = PathBuf::from(raw);
            return probe_explicit(&path).map_err(|reason| {
                SlicerError::SlicerNotFound(format!("{var}={} — {reason}", path.display()))
            });
        }
    }
    if let Some(path) = &config.orca_path {
        return probe_explicit(path).map_err(|reason| {
            SlicerError::SlicerNotFound(format!(
                "orca_path={} из {} — {reason}",
                path.display(),
                config_path().display()
            ))
        });
    }

    let mut tried: Vec<String> = Vec::new();
    let path_dirs: Vec<PathBuf> =
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
    for name in ["orca-slicer", "OrcaSlicer", "orca-slicer-cli"] {
        for dir in &path_dirs {
            let candidate = dir.join(name);
            if !candidate.is_file() {
                continue;
            }
            match probe_candidate(&candidate, kind_for_path(&candidate)) {
                Ok(found) => return Ok(found),
                Err(reason) => tried.push(reason),
            }
        }
    }

    let known = known_paths();
    for candidate in &known {
        if !candidate.is_file() {
            continue;
        }
        match probe_candidate(candidate, kind_for_path(candidate)) {
            Ok(found) => return Ok(found),
            Err(reason) => tried.push(reason),
        }
    }

    let mut detail = format!(
        "проверены PATH ({} каталогов) и известные пути ({})",
        path_dirs.len(),
        known.len()
    );
    if !tried.is_empty() {
        detail.push_str("; отклонено: ");
        detail.push_str(&tried.join("; "));
    }
    Err(SlicerError::SlicerNotFound(detail))
}

/// Нарезает `part.json` / `.3mf` / `.stl` в G-code через OrcaSlicer CLI.
///
/// # Errors
/// [`SlicerError`]: нет OrcaSlicer, не заданы профили, ошибка запуска,
/// таймаут или пустой/отсутствующий G-code.
pub fn slice_path(
    input: &Path,
    output: &Path,
    request: &SliceRequest,
) -> Result<SliceResult, SlicerError> {
    let config = load_config();
    let workdir = WorkDir::new()?;
    let extension = input
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let model_path = match extension.as_str() {
        "json" => {
            let text = fs::read_to_string(input).map_err(|source| SlicerError::Io {
                path: input.to_path_buf(),
                source,
            })?;
            let part = Part::from_json(&text)
                .map_err(|err| SlicerError::BadInput(format!("{}: {err}", input.display())))?;
            let solid = part
                .evaluate()
                .map_err(|err| SlicerError::BadInput(format!("{}: {err}", input.display())))?;
            export_model_3mf(&solid, &part.name, &workdir.path, request.tolerance)?
        }
        "3mf" | "stl" => {
            if !input.is_file() {
                return Err(SlicerError::Io {
                    path: input.to_path_buf(),
                    source: io::Error::new(io::ErrorKind::NotFound, "файл не найден"),
                });
            }
            fs::canonicalize(input).map_err(|source| SlicerError::Io {
                path: input.to_path_buf(),
                source,
            })?
        }
        other => {
            return Err(SlicerError::BadInput(format!(
                "{}: ожидается part.json, .3mf или .stl (получено .{other})",
                input.display()
            )));
        }
    };
    run_slice(&model_path, output, request, &config, &workdir.path)
}

/// Нарезает уже разобранную деталь (используется GUI): экспортирует её в
/// временный 3MF и запускает OrcaSlicer.
///
/// # Errors
/// [`SlicerError`] — см. [`slice_path`].
pub fn slice_part(
    part: &Part,
    output: &Path,
    request: &SliceRequest,
) -> Result<SliceResult, SlicerError> {
    let config = load_config();
    let workdir = WorkDir::new()?;
    let solid = part
        .evaluate()
        .map_err(|err| SlicerError::BadInput(format!("деталь «{}»: {err}", part.name)))?;
    let model_path = export_model_3mf(&solid, &part.name, &workdir.path, request.tolerance)?;
    run_slice(&model_path, output, request, &config, &workdir.path)
}

fn export_model_3mf(
    solid: &crate::Solid,
    name: &str,
    workdir: &Path,
    tolerance: f64,
) -> Result<PathBuf, SlicerError> {
    let tolerance = if tolerance.is_finite() && tolerance > 0.0 {
        tolerance
    } else {
        DEFAULT_TOLERANCE
    };
    let path = workdir.join("model.3mf");
    export_3mf_parts(solid, name, &path, tolerance, 1, 5.0, true)
        .map_err(|err| SlicerError::BadInput(format!("экспорт 3MF для нарезки: {err}")))?;
    Ok(path)
}

fn run_slice(
    model_path: &Path,
    output: &Path,
    request: &SliceRequest,
    config: &SlicerConfig,
    workdir: &Path,
) -> Result<SliceResult, SlicerError> {
    let started = Instant::now();
    let detected = detect_slicer_with_config(request.orca.as_deref(), config)?;

    let printer = resolve_profile(
        request.printer.as_deref(),
        config.printer_profile.as_deref(),
        "--printer",
        "printer_profile",
    )?;
    let process = resolve_profile(
        request.process.as_deref(),
        config.process_profile.as_deref(),
        "--process",
        "process_profile",
    )?;
    let filament = resolve_profile(
        request.filament.as_deref(),
        config.filament_profile.as_deref(),
        "--filament",
        "filament_profile",
    )?;

    let timeout_s = request
        .timeout_s
        .or(config.timeout_sec)
        .filter(|secs| *secs > 0)
        .unwrap_or(DEFAULT_TIMEOUT_S);

    let outdir = workdir.join("out");
    fs::create_dir_all(&outdir).map_err(|source| SlicerError::Io {
        path: outdir.clone(),
        source,
    })?;
    let model_abs = fs::canonicalize(model_path).map_err(|source| SlicerError::Io {
        path: model_path.to_path_buf(),
        source,
    })?;

    let mut args: Vec<OsString> = detected.prefix_args.clone();
    args.push(model_abs.into_os_string());
    args.push(OsString::from("--load-settings"));
    args.push(OsString::from(format!(
        "{};{}",
        printer.display(),
        process.display()
    )));
    args.push(OsString::from("--load-filaments"));
    args.push(filament.into_os_string());
    args.push(OsString::from("--slice"));
    args.push(OsString::from("0"));
    args.push(OsString::from("--outputdir"));
    args.push(outdir.clone().into_os_string());
    args.push(OsString::from("--debug"));
    args.push(OsString::from("2"));

    let captured =
        run_capture(&detected.path, &args, Duration::from_secs(timeout_s)).map_err(|source| {
            SlicerError::Failed(format!(
                "не удалось запустить {}: {source}",
                detected.path.display()
            ))
        })?;
    if captured.timed_out {
        return Err(SlicerError::Timeout { secs: timeout_s });
    }

    let output_tail = combine_tails(&captured.stdout_tail, &captured.stderr_tail);
    if !captured.success {
        let mut message = format!(
            "код выхода {}",
            captured
                .code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "?".to_string())
        );
        if let Some(detail) = read_orca_result_error(&outdir) {
            message.push_str("; ");
            message.push_str(&detail);
        }
        let tail = last_lines(&output_tail, 12);
        if !tail.is_empty() {
            message.push_str("; вывод: ");
            message.push_str(&tail);
        }
        return Err(SlicerError::Failed(message));
    }

    let gcode = find_gcode(&outdir)?;
    let bytes = fs::metadata(&gcode)
        .map_err(|source| SlicerError::Io {
            path: gcode.clone(),
            source,
        })?
        .len();
    let lines = count_lines(&gcode)?;
    copy_to_output(&gcode, output)?;
    let duration_ms = started.elapsed().as_millis() as u64;

    Ok(SliceResult {
        gcode_path: output.to_path_buf(),
        bytes,
        lines,
        stdout_tail: output_tail,
        slicer_path: detected.path,
        slicer_version: detected.version,
        duration_ms,
    })
}

fn resolve_profile(
    given: Option<&Path>,
    from_config: Option<&Path>,
    flag: &str,
    field: &str,
) -> Result<PathBuf, SlicerError> {
    let Some(path) = given.or(from_config) else {
        return Err(SlicerError::BadInput(format!(
            "не задан профиль ({flag} или {field} в {}). Укажите --printer/--process/--filament или поля в slicer.json",
            config_path().display()
        )));
    };
    if !path.is_file() {
        return Err(SlicerError::BadInput(format!(
            "файл профиля не найден: {}",
            path.display()
        )));
    }
    fs::canonicalize(path).map_err(|source| SlicerError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn find_gcode(outdir: &Path) -> Result<PathBuf, SlicerError> {
    let preferred = outdir.join("plate_1.gcode");
    if is_nonempty_file(&preferred) {
        return Ok(preferred);
    }
    let entries = fs::read_dir(outdir).map_err(|source| SlicerError::Io {
        path: outdir.to_path_buf(),
        source,
    })?;
    let mut found = Vec::new();
    let mut saw_empty = false;
    for entry in entries {
        let entry = entry.map_err(|source| SlicerError::Io {
            path: outdir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let is_gcode = path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gcode"));
        if !is_gcode {
            continue;
        }
        if is_nonempty_file(&path) {
            found.push(path);
        } else {
            saw_empty = true;
        }
    }
    found.sort();
    if let Some(path) = found.into_iter().next() {
        return Ok(path);
    }
    if saw_empty {
        Err(SlicerError::Failed(
            "OrcaSlicer создал пустой .gcode".to_string(),
        ))
    } else {
        Err(SlicerError::Failed(
            "OrcaSlicer завершился, но не создал .gcode в --outputdir".to_string(),
        ))
    }
}

fn is_nonempty_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

fn read_orca_result_error(outdir: &Path) -> Option<String> {
    let text = fs::read_to_string(outdir.join("result.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    if let Some(error) = value.get("error") {
        if let Some(text) = error.as_str() {
            if !text.trim().is_empty() {
                return Some(text.to_string());
            }
        } else if !error.is_null() {
            if let Some(text) = error.get("message").and_then(|v| v.as_str()) {
                return Some(text.to_string());
            }
            return Some(error.to_string());
        }
    }
    for key in ["message", "reason", "status"] {
        if let Some(text) = value.get(key).and_then(|v| v.as_str())
            && !text.trim().is_empty()
        {
            return Some(text.to_string());
        }
    }
    None
}

fn copy_to_output(source: &Path, output: &Path) -> Result<(), SlicerError> {
    let Some(file_name) = output.file_name() else {
        return Err(SlicerError::BadInput(format!(
            "некорректный путь вывода: {}",
            output.display()
        )));
    };
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source_err| SlicerError::Io {
        path: parent.to_path_buf(),
        source: source_err,
    })?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        file_name.to_string_lossy(),
        std::process::id()
    ));
    fs::copy(source, &tmp).map_err(|source_err| SlicerError::Io {
        path: tmp.clone(),
        source: source_err,
    })?;
    if let Err(source_err) = fs::rename(&tmp, output) {
        let _ = fs::remove_file(&tmp);
        return Err(SlicerError::Io {
            path: output.to_path_buf(),
            source: source_err,
        });
    }
    Ok(())
}

fn count_lines(path: &Path) -> Result<usize, SlicerError> {
    let file = fs::File::open(path).map_err(|source| SlicerError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut lines = 0usize;
    loop {
        buf.clear();
        let read = reader
            .read_until(b'\n', &mut buf)
            .map_err(|source| SlicerError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if read == 0 {
            break;
        }
        lines += 1;
    }
    Ok(lines)
}

struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn new() -> Result<Self, SlicerError> {
        let base = if let Some(dir) = env::var_os("QC_SLICE_CACHE_DIR")
            && !dir.is_empty()
        {
            PathBuf::from(dir)
        } else if let Some(dir) = env::var_os("XDG_CACHE_HOME")
            && !dir.is_empty()
        {
            PathBuf::from(dir).join("qubite-cad").join("slice")
        } else {
            home_dir().join(".cache").join("qubite-cad").join("slice")
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = base.join(format!("{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).map_err(|source| SlicerError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path })
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn known_paths() -> Vec<PathBuf> {
    let home = home_dir();
    let mut paths = vec![
        home.join(".local/bin/orca-slicer"),
        home.join(".local/bin/OrcaSlicer"),
        home.join(".local/bin/orca-slicer-cli"),
        PathBuf::from("/usr/bin/orca-slicer"),
        PathBuf::from("/usr/local/bin/orca-slicer"),
        PathBuf::from("/opt/orca-slicer/AppRun"),
        PathBuf::from("/opt/orca-slicer/orca-slicer"),
        PathBuf::from("/opt/OrcaSlicer/orca-slicer"),
        PathBuf::from("/opt/OrcaSlicer/AppRun"),
        home.join(".local/share/flatpak/exports/bin/com.orcaslicer.OrcaSlicer"),
        PathBuf::from("/var/lib/flatpak/exports/bin/com.orcaslicer.OrcaSlicer"),
    ];
    if let Ok(entries) = fs::read_dir(home.join("Applications")) {
        let mut appimages: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                let name = path
                    .file_name()
                    .and_then(OsStr::to_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                name.contains("orcaslicer") && name.ends_with(".appimage")
            })
            .collect();
        appimages.sort();
        paths.extend(appimages);
    }
    paths
}

fn kind_for_path(path: &Path) -> SlicerKind {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".appimage") {
        SlicerKind::AppImage
    } else if lower.contains("flatpak") {
        SlicerKind::Flatpak
    } else {
        SlicerKind::Native
    }
}

fn resolve_program_path(path: &Path) -> Option<PathBuf> {
    if path.is_absolute() || path.components().count() > 1 {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_value = env::var_os("PATH")?;
    let path_dirs = env::split_paths(&path_value);
    path_dirs
        .map(|dir| dir.join(path))
        .find(|candidate| candidate.is_file())
}

fn probe_explicit(path: &Path) -> Result<DetectedSlicer, String> {
    let resolved = resolve_program_path(path)
        .ok_or_else(|| format!("путь {} не найден или не файл", path.display()))?;
    probe_candidate(&resolved, kind_for_path(&resolved))
}

fn check_executable(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|err| format!("{}: {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} — не файл", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(format!(
                "{} не исполняемый (нужен chmod +x)",
                path.display()
            ));
        }
    }
    Ok(())
}

fn probe_candidate(path: &Path, kind: SlicerKind) -> Result<DetectedSlicer, String> {
    check_executable(path)?;
    let args = [OsString::from("--help")];
    let captured = run_capture(path, &args, PROBE_TIMEOUT)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    if captured.timed_out {
        return Err(format!("{}: --help не ответил за 5 с", path.display()));
    }
    let mut combined = captured.stdout_tail;
    if !captured.stderr_tail.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&captured.stderr_tail);
    }
    let version = parse_orca_version(&combined);
    let lower = combined.to_ascii_lowercase();
    let looks_like = lower.contains("orca") || lower.contains("usage");
    if !captured.success && version.is_none() {
        return Err(format!("{}: --help завершился с ошибкой", path.display()));
    }
    if version.is_none() && !looks_like {
        return Err(format!(
            "{}: --help не похож на OrcaSlicer (нет баннера/Usage)",
            path.display()
        ));
    }
    Ok(DetectedSlicer {
        path: path.to_path_buf(),
        prefix_args: Vec::new(),
        version,
        kind,
    })
}

/// Ищет версию вида `OrcaSlicer 2.5.3` / `OrcaSlicer-2.5.0` в выводе `--help`.
pub fn parse_orca_version(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut start = 0usize;
    while let Some(position) = lower[start..].find("orcaslicer") {
        let after = start + position + "orcaslicer".len();
        let rest = &text[after..];
        let window: String = rest
            .chars()
            .skip_while(|ch| ch.is_whitespace() || matches!(ch, '-' | '_' | ':' | '=' | 'v' | 'V'))
            .take(32)
            .collect();
        if let Some(version) = parse_leading_version(&window) {
            return Some(version);
        }
        start = after;
    }
    for line in text.lines() {
        if line.to_ascii_lowercase().contains("version")
            && let Some(position) = line.find(|ch: char| ch.is_ascii_digit())
            && let Some(version) = parse_leading_version(&line[position..])
        {
            return Some(version);
        }
    }
    None
}

fn parse_leading_version(text: &str) -> Option<String> {
    let mut version = String::new();
    let mut dots = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            version.push(ch);
        } else if ch == '.' && dots < 2 {
            dots += 1;
            version.push(ch);
        } else {
            break;
        }
    }
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() >= 2
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()))
    {
        Some(version)
    } else {
        None
    }
}

struct Captured {
    success: bool,
    code: Option<i32>,
    stdout_tail: String,
    stderr_tail: String,
    timed_out: bool,
}

fn run_capture(program: &Path, args: &[OsString], timeout: Duration) -> io::Result<Captured> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("нет pipe stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("нет pipe stderr"))?;
    let stdout_handle = spawn_tail_reader(stdout);
    let stderr_handle = spawn_tail_reader(stderr);

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break Some(status),
            None => {
                if started.elapsed() >= timeout {
                    timed_out = true;
                    terminate_process_group(&mut child);
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    };

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    let stdout_tail = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr_tail = String::from_utf8_lossy(&stderr_bytes).into_owned();
    Ok(Captured {
        success: status.is_some_and(|status| status.success()),
        code: status.and_then(|status| status.code()),
        stdout_tail,
        stderr_tail,
        timed_out,
    })
}

fn spawn_tail_reader<R: Read + Send + 'static>(mut reader: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut tail = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    tail.extend_from_slice(&chunk[..read]);
                    if tail.len() > TAIL_LIMIT {
                        let cut = tail.len() - TAIL_LIMIT;
                        tail.drain(..cut);
                    }
                }
                Err(_) => break,
            }
        }
        tail
    })
}

fn terminate_process_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        let kill_bin = if Path::new("/bin/kill").exists() {
            "/bin/kill"
        } else {
            "kill"
        };
        let _ = Command::new(kill_bin)
            .args(["-TERM", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = Instant::now() + Duration::from_millis(150);
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        let _ = Command::new(kill_bin)
            .args(["-KILL", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn combine_tails(stdout: &str, stderr: &str) -> String {
    let mut text = String::new();
    if !stdout.is_empty() {
        text.push_str(stdout);
    }
    if !stderr.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr);
    }
    if text.len() > TAIL_LIMIT {
        let mut cut = text.len() - TAIL_LIMIT;
        while cut < text.len() && !text.is_char_boundary(cut) {
            cut += 1;
        }
        text.drain(..cut);
    }
    text
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(count);
    lines[start..].join("\n")
}

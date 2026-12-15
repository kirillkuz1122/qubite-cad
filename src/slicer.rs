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
//!    через `QC_SLICER_CONFIG`, каталог — через `QUBITE_CAD_CONFIG_DIR` или
//!    `QC_CONFIG_DIR`);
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

/// Каталог конфига Qubite CAD.
///
/// Порядок: `QUBITE_CAD_CONFIG_DIR`, затем `QC_CONFIG_DIR` (короткий алиас),
/// затем `$XDG_CONFIG_HOME/qubite-cad`, иначе `~/.config/qubite-cad`.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = env::var_os("QUBITE_CAD_CONFIG_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Some(dir) = env::var_os("QC_CONFIG_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("qubite-cad");
    }
    home_dir().join(".config").join("qubite-cad")
}

/// Путь к `slicer.json`: `QC_SLICER_CONFIG`, иначе [`config_dir`].
pub fn config_path() -> PathBuf {
    if let Some(path) = env::var_os("QC_SLICER_CONFIG")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    config_dir().join("slicer.json")
}

/// Читает конфиг; отсутствующий или битый файл даёт значения по умолчанию.
pub fn load_config() -> SlicerConfig {
    load_config_with_warning().0
}

/// Как [`load_config`], но возвращает предупреждение для битого файла.
pub fn load_config_with_warning() -> (SlicerConfig, Option<String>) {
    load_config_at(&config_path())
}

/// Читает конфиг из конкретного пути `slicer.json`.
fn load_config_at(path: &Path) -> (SlicerConfig, Option<String>) {
    match fs::read_to_string(path) {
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
    save_config_at(&config_path(), config)
}

/// Атомарно пишет конфиг в конкретный путь `slicer.json`.
fn save_config_at(path: &Path, config: &SlicerConfig) -> Result<(), SlicerError> {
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
    crate::atomic::write_bytes(path, text.as_bytes()).map_err(|source| SlicerError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Размер профилей OrcaSlicer, больше которого JSON пропускается.
const PROFILE_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Предел глубины обхода каталога профилей.
const PROFILE_WALK_DEPTH: usize = 6;

/// Тип профиля печати OrcaSlicer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileKind {
    /// Профиль принтера (`"type": "machine"`).
    Printer,
    /// Профиль процесса печати (`"type": "process"`).
    Process,
    /// Профиль филамента (`"type": "filament"`).
    Filament,
}

impl ProfileKind {
    /// Человекочитаемое имя типа.
    pub fn as_str(self) -> &'static str {
        match self {
            ProfileKind::Printer => "принтер",
            ProfileKind::Process => "процесс",
            ProfileKind::Filament => "филамент",
        }
    }

    /// Машинное имя (`printer`/`process`/`filament`).
    pub fn code(self) -> &'static str {
        match self {
            ProfileKind::Printer => "printer",
            ProfileKind::Process => "process",
            ProfileKind::Filament => "filament",
        }
    }
}

/// Найденный профиль печати в каталоге OrcaSlicer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileEntry {
    /// Тип профиля.
    pub kind: ProfileKind,
    /// Имя из поля `name` JSON (или имя файла без расширения).
    pub name: String,
    /// Абсолютный/относительный путь к JSON-файлу внутри каталога.
    pub path: PathBuf,
    /// Вендор — первая подпапка относительно корня профилей.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Диаметр сопла (первое значение), если парсится.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nozzle: Option<f64>,
    /// Поле `inherits` (базовый профиль), если есть.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherits: Option<String>,
    /// Стол `WxDxH` мм, выведенный из `printable_area`/`bed_shape` +
    /// `max_print_height` (только для принтеров).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bed: Option<String>,
}

/// Выбранные профили для `qc profile set` / GUI.
#[derive(Debug, Clone, Default)]
pub struct ProfileSelection {
    /// Имя или путь профиля принтера.
    pub printer: Option<String>,
    /// Имя или путь профиля процесса.
    pub process: Option<String>,
    /// Имя или путь профиля филамента.
    pub filament: Option<String>,
}

impl ProfileSelection {
    /// Есть ли хотя бы один выбранный профиль.
    pub fn is_empty(&self) -> bool {
        self.printer.is_none() && self.process.is_none() && self.filament.is_none()
    }
}

/// Итог применения профилей к `slicer.json`.
#[derive(Debug, Clone)]
pub struct ProfileUpdate {
    /// Каталог профилей OrcaSlicer.
    pub dir: PathBuf,
    /// Путь записанного `slicer.json`.
    pub config_path: PathBuf,
    /// Выбранный (применённый) профиль принтера.
    pub printer: Option<ProfileEntry>,
    /// Выбранный (применённый) профиль процесса.
    pub process: Option<ProfileEntry>,
    /// Выбранный (применённый) профиль филамента.
    pub filament: Option<ProfileEntry>,
    /// Стол `WxDxH`, сохранённый в конфиг (если применимо).
    pub bed: Option<String>,
    /// Сохранённый конфиг.
    pub config: SlicerConfig,
    /// Предупреждения (стол не задан, битый старый конфиг и т.п.).
    pub warnings: Vec<String>,
}

/// Ищет каталог `resources/profiles` установленного OrcaSlicer.
///
/// Порядок: переменная `QC_PROFILES_DIR`, каталог рядом с бинарём Orca из
/// конфига `orca_path`/`QC_ORCA_SLICER`/PATH, затем типовые пути установки
/// (`/usr/share/OrcaSlicer`, `/opt/orcaslicer`, Flatpak) и каталог
/// пользовательских профилей `~/.config/OrcaSlicer/...`.
pub fn find_profiles_dir() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("QC_PROFILES_DIR").filter(|value| !value.is_empty()) {
        let dir = PathBuf::from(raw);
        if dir.is_dir() {
            return Some(dir);
        }
    }
    let config = load_config();
    let mut binary_candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = &config.orca_path {
        binary_candidates.push(path.clone());
    }
    for var in ["QC_ORCA_SLICER", "QUBITE_SLICER_PATH", "ORCASLICER_PATH"] {
        if let Some(raw) = env::var_os(var).filter(|value| !value.is_empty()) {
            binary_candidates.push(PathBuf::from(raw));
        }
    }
    for name in ["orca-slicer", "OrcaSlicer", "orca-slicer-cli"] {
        for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                binary_candidates.push(candidate);
            }
        }
    }
    binary_candidates.extend(known_paths());
    for binary in &binary_candidates {
        if let Some(dir) = profiles_dir_near_binary(binary) {
            return Some(dir);
        }
    }

    let home = home_dir();
    let standard = [
        PathBuf::from("/usr/share/OrcaSlicer/resources/profiles"),
        PathBuf::from("/usr/share/orcaslicer/resources/profiles"),
        PathBuf::from("/usr/local/share/OrcaSlicer/resources/profiles"),
        PathBuf::from("/usr/local/share/orcaslicer/resources/profiles"),
        PathBuf::from("/opt/orca-slicer/resources/profiles"),
        PathBuf::from("/opt/OrcaSlicer/resources/profiles"),
        PathBuf::from("/opt/orcaslicer/resources/profiles"),
        PathBuf::from("/app/share/OrcaSlicer/resources/profiles"),
        home.join(".local/share/OrcaSlicer/resources/profiles"),
        home.join(".local/share/orcaslicer/resources/profiles"),
        home.join(".config/OrcaSlicer/user/default"),
        home.join(".config/OrcaSlicer/profiles"),
        home.join(".var/app/com.orcaslicer.OrcaSlicer/config/OrcaSlicer/user/default"),
    ];
    standard
        .iter()
        .find(|candidate| candidate.is_dir())
        .cloned()
}

/// Каталог профилей рядом с бинарём OrcaSlicer (примеры установок).
fn profiles_dir_near_binary(binary: &Path) -> Option<PathBuf> {
    let resolved = fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
    let mut dirs: Vec<PathBuf> = Vec::new();
    for base in [binary.parent(), resolved.parent()] {
        let Some(base) = base else { continue };
        dirs.push(base.join("resources/profiles"));
        dirs.push(base.join("usr/share/OrcaSlicer/resources/profiles"));
        dirs.push(base.join("usr/share/orcaslicer/resources/profiles"));
        if let Some(parent) = base.parent() {
            dirs.push(parent.join("share/OrcaSlicer/resources/profiles"));
            dirs.push(parent.join("share/orcaslicer/resources/profiles"));
            dirs.push(parent.join("resources/profiles"));
        }
    }
    dirs.into_iter().find(|candidate| candidate.is_dir())
}

/// Список профилей OrcaSlicer в каталоге.
///
/// Рекурсивно ищет `*.json` (до [`PROFILE_WALK_DEPTH`] подуровней), каждый
/// классифицирует по полю `type` (`machine`/`process`/`filament`) или по имени
/// файла/подкаталога. Вендор-индексы (`"type": "vendor"`) и неразборчивые
/// файлы пропускаются. Порядок: принтеры, процессы, филаменты, внутри — по
/// имени. Абсолютные пути не накладываются: путь — как в каталоге `dir`.
///
/// # Errors
/// [`SlicerError::Io`] при ошибке чтения, [`SlicerError::BadInput`], если
/// `dir` не существует или не каталог.
pub fn list_profiles(dir: &Path) -> Result<Vec<ProfileEntry>, SlicerError> {
    if !dir.is_dir() {
        return Err(SlicerError::BadInput(format!(
            "каталог профилей не найден или не каталог: {}. Укажите --profiles-dir DIR, где DIR — каталог resources/profiles OrcaSlicer",
            dir.display()
        )));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    collect_profile_files(dir, 0, &mut files)?;
    files.sort();
    let mut entries: Vec<ProfileEntry> = Vec::new();
    for path in &files {
        if let Some(entry) = parse_profile_file(path, dir) {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| {
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(entries)
}

fn kind_rank(kind: ProfileKind) -> u8 {
    match kind {
        ProfileKind::Printer => 0,
        ProfileKind::Process => 1,
        ProfileKind::Filament => 2,
    }
}

/// Собирает пути `*.json` рекурсивно, не следуя симлинкам-каталогам.
fn collect_profile_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
) -> Result<(), SlicerError> {
    if depth > PROFILE_WALK_DEPTH {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|source| SlicerError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| SlicerError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let file_type = entry.file_type().map_err(|source| SlicerError::Io {
            path: entry.path(),
            source,
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            collect_profile_files(&path, depth + 1, out)?;
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Пытается разобрать один JSON-файл в профиль; `None`, если это не профиль.
fn parse_profile_file(path: &Path, root: &Path) -> Option<ProfileEntry> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > PROFILE_MAX_BYTES || meta.len() == 0 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    if value.is_null() || !value.is_object() {
        return None;
    }
    if value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|raw| raw.eq_ignore_ascii_case("vendor"))
    {
        return None;
    }
    let kind = json_profile_kind(&value).or_else(|| classify_kind_by_path(path, root))?;
    let name = value
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(OsStr::to_str)
                .filter(|stem| !stem.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "профиль".to_string())
        });
    Some(ProfileEntry {
        kind,
        name,
        path: path.to_path_buf(),
        vendor: vendor_for(path, root),
        nozzle: parse_nozzle_diameter(value.get("nozzle_diameter")),
        inherits: value
            .get("inherits")
            .and_then(serde_json::Value::as_str)
            .filter(|raw| !raw.is_empty())
            .map(str::to_string),
        bed: if kind == ProfileKind::Printer {
            profile_bed(&value)
        } else {
            None
        },
    })
}

/// Тип профиля из поля `type`.
fn json_profile_kind(value: &serde_json::Value) -> Option<ProfileKind> {
    let raw = value
        .get("type")
        .and_then(serde_json::Value::as_str)?
        .trim();
    match raw.to_ascii_lowercase().as_str() {
        "machine" | "printer" => Some(ProfileKind::Printer),
        "process" => Some(ProfileKind::Process),
        "filament" => Some(ProfileKind::Filament),
        _ => None,
    }
}

/// Тип профиля по имени файла и подкаталогов (fallback без поля `type`).
fn classify_kind_by_path(path: &Path, root: &Path) -> Option<ProfileKind> {
    let relative = path.strip_prefix(root).ok();
    let mut components: Vec<String> = relative
        .map(|part| {
            part.components()
                .filter_map(|component| match component {
                    std::path::Component::Normal(segment) => {
                        Some(segment.to_string_lossy().to_ascii_lowercase())
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(file_name) = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
    {
        components.push(file_name);
    }
    for component in components.iter().rev() {
        let kind = match component.as_str() {
            name if name.contains("machine") => Some(ProfileKind::Printer),
            name if name.contains("process") => Some(ProfileKind::Process),
            name if name.contains("filament") => Some(ProfileKind::Filament),
            _ => None,
        };
        if let Some(kind) = kind {
            return Some(kind);
        }
    }
    None
}

/// Вендор — первая подпапка относительно корня профилей.
fn vendor_for(path: &Path, root: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut components = relative.components();
    let first = components
        .next()?
        .as_os_str()
        .to_string_lossy()
        .into_owned();
    if first.eq_ignore_ascii_case("machine")
        || first.eq_ignore_ascii_case("process")
        || first.eq_ignore_ascii_case("filament")
    {
        return None;
    }
    Some(first)
}

/// Диаметр сопла: число, строка-число или первое значение массива.
fn parse_nozzle_diameter(value: Option<&serde_json::Value>) -> Option<f64> {
    let value = value?;
    match value {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text
            .split([';', ','])
            .next()?
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0.0),
        serde_json::Value::Array(items) => items
            .iter()
            .find_map(|item| parse_nozzle_diameter(Some(item))),
        _ => None,
    }
}

/// Стол `WxDxH` мм из `printable_area`/`bed_shape` + `max_print_height`.
fn profile_bed(value: &serde_json::Value) -> Option<String> {
    let area = value
        .get("printable_area")
        .or_else(|| value.get("bed_shape"))?;
    let points = area.as_array()?;
    if points.len() < 3 {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for point in points {
        let (x, y) = parse_bed_point(point)?;
        if x < min_x {
            min_x = x;
        }
        if y < min_y {
            min_y = y;
        }
        if x > max_x {
            max_x = x;
        }
        if y > max_y {
            max_y = y;
        }
    }
    let width = max_x - min_x;
    let depth = max_y - min_y;
    if !(width.is_finite() && depth.is_finite() && width > 0.0 && depth > 0.0) {
        return None;
    }
    let height = parse_positive_number(value.get("max_print_height"))
        .or_else(|| parse_positive_number(value.get("height")))?;
    Some(format!(
        "{}x{}x{}",
        format_dimen(width),
        format_dimen(depth),
        format_dimen(height)
    ))
}

fn parse_bed_point(value: &serde_json::Value) -> Option<(f64, f64)> {
    match value {
        serde_json::Value::String(text) => {
            let text = text.trim();
            let (x_raw, y_raw) = text.split_once(['x', 'X', ',']).or_else(|| {
                let index = text.find(' ')?;
                Some((&text[..index], &text[index..]))
            })?;
            let x = x_raw.trim().parse::<f64>().ok()?;
            let y = y_raw.trim().parse::<f64>().ok()?;
            Some((x, y))
        }
        serde_json::Value::Array(items) if items.len() >= 2 => {
            let x = items[0].as_f64()?;
            let y = items[1].as_f64()?;
            Some((x, y))
        }
        _ => None,
    }
}

fn parse_positive_number(value: Option<&serde_json::Value>) -> Option<f64> {
    let value = value?;
    match value {
        serde_json::Value::Number(number) => number.as_f64().filter(|n| n.is_finite() && *n > 0.0),
        serde_json::Value::String(text) => {
            let candidate = text.split([';', ',']).next()?;
            if candidate.trim().is_empty() {
                return None;
            }
            candidate
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.0)
        }
        serde_json::Value::Array(items) => items
            .iter()
            .find_map(|item| parse_positive_number(Some(item))),
        _ => None,
    }
}

/// Число без лишних нулей после запятой (250 → «250», 200.5 → «200.5»).
fn format_dimen(value: f64) -> String {
    if (value - value.round()).abs() < 1e-6 {
        format!("{}", value.round() as i64)
    } else {
        let text = format!("{value:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Находит профиль заданного типа по имени или пути.
///
/// Правило выбора: если `query` — существующий путь к JSON-файлу, берётся он
/// (тип обязан совпасть); иначе — точное совпадение (без учёта регистра) с
/// `name` или именем файла; если точных совпадений нет — по подстроке.
/// Неоднозначность (несколько кандидатов) — [`SlicerError::BadInput`] со
/// списком подходящих имён; ничего не найдено — ошибка с подсказкой.
pub fn resolve_profile_entry(
    entries: &[ProfileEntry],
    kind: ProfileKind,
    query: &str,
) -> Result<ProfileEntry, SlicerError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(SlicerError::BadInput(format!(
            "профиль {} не задан: пустое имя/путь",
            kind.as_str()
        )));
    }
    let query_path = Path::new(query);
    if query_path.is_file() {
        let entry = parse_profile_file(query_path, query_path.parent().unwrap_or(Path::new(".")))
            .ok_or_else(|| {
            SlicerError::BadInput(format!(
                "файл профиля не разобран или не профиль: {}",
                query_path.display(),
            ))
        })?;
        if entry.kind != kind {
            return Err(SlicerError::BadInput(format!(
                "файл {} — профиль {}, а не {}",
                query_path.display(),
                entry.kind.code(),
                kind.code()
            )));
        }
        return Ok(entry);
    }
    let matching: Vec<&ProfileEntry> = entries.iter().filter(|entry| entry.kind == kind).collect();
    if matching.is_empty() {
        return Err(SlicerError::BadInput(format!(
            "профилей {} в каталоге не найдено — список пуст (см. qc profile list)",
            kind.as_str()
        )));
    }
    let lower = query.to_lowercase();
    let stem_of = |entry: &&ProfileEntry| {
        entry
            .path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let exact: Vec<&ProfileEntry> = matching
        .iter()
        .copied()
        .filter(|entry| entry.name.to_lowercase() == lower || stem_of(entry) == lower)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0].clone());
    }
    if exact.len() > 1 {
        return Err(ambiguous_error(kind, query, &exact));
    }
    let fuzzy: Vec<&ProfileEntry> = matching
        .iter()
        .copied()
        .filter(|entry| {
            entry.name.to_lowercase().contains(&lower) || stem_of(entry).contains(&lower)
        })
        .collect();
    if fuzzy.len() == 1 {
        return Ok(fuzzy[0].clone());
    }
    if fuzzy.len() > 1 {
        return Err(ambiguous_error(kind, query, &fuzzy));
    }
    let mut names: Vec<String> = matching.iter().map(|entry| entry.name.clone()).collect();
    names.sort_by_key(|a| a.to_lowercase());
    names.dedup();
    let preview = names
        .iter()
        .take(12)
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<String>>()
        .join(", ");
    Err(SlicerError::BadInput(format!(
        "профиль {} «{query}» не найден среди {} профилей в каталоге. Доступные (первые): {preview}. Проверьте имя или укажите путь к JSON (см. qc profile list)",
        kind.as_str(),
        matching.len(),
    )))
}

/// Ошибка неоднозначного выбора профиля со списком кандидатов.
fn ambiguous_error(kind: ProfileKind, query: &str, candidates: &[&ProfileEntry]) -> SlicerError {
    let list = candidates
        .iter()
        .map(|entry| format!("\"{}\" ({})", entry.name, entry.path.display()))
        .collect::<Vec<String>>()
        .join(", ");
    SlicerError::BadInput(format!(
        "неоднозначное имя профиля {} «{query}»: подходят несколько — {list}. Уточните имя или укажите путь к JSON",
        kind.as_str()
    ))
}

/// Применяет выбранные профили к `slicer.json` по умолчанию (`config_path()`).
pub fn apply_profile_selection(
    dir: &Path,
    selection: &ProfileSelection,
) -> Result<ProfileUpdate, SlicerError> {
    apply_profile_selection_to(&config_path(), dir, selection)
}

/// Применяет выбранные профили к конкретному пути `slicer.json`.
pub fn apply_profile_selection_to(
    config_path_target: &Path,
    dir: &Path,
    selection: &ProfileSelection,
) -> Result<ProfileUpdate, SlicerError> {
    if selection.is_empty() {
        return Err(SlicerError::BadInput(
            "не выбран ни один профиль: укажите --printer, --process и/или --filament".to_string(),
        ));
    }
    let entries = list_profiles(dir)?;
    let printer = selection
        .printer
        .as_deref()
        .map(|query| resolve_profile_entry(&entries, ProfileKind::Printer, query))
        .transpose()?;
    let process = selection
        .process
        .as_deref()
        .map(|query| resolve_profile_entry(&entries, ProfileKind::Process, query))
        .transpose()?;
    let filament = selection
        .filament
        .as_deref()
        .map(|query| resolve_profile_entry(&entries, ProfileKind::Filament, query))
        .transpose()?;

    let (mut config, warning) = load_config_at(config_path_target);
    let mut warnings: Vec<String> = Vec::new();
    if let Some(warning) = warning {
        warnings.push(format!(
            "slicer.json повреждён и будет перезаписан: {warning}"
        ));
        config = SlicerConfig::default();
    }
    if let Some(entry) = &printer {
        config.printer_profile = Some(canonicalize_entry(entry)?);
        match &entry.bed {
            Some(bed) => config.bed = Some(bed.clone()),
            None => {
                config.bed = None;
                warnings.push(
                    "в профиле принтера нет printable_area/максимальной высоты — стол не задан в slicer.json, проверка габаритов в preflight пропущена".to_string(),
                );
            }
        }
    }
    if let Some(entry) = &process {
        config.process_profile = Some(canonicalize_entry(entry)?);
    }
    if let Some(entry) = &filament {
        config.filament_profile = Some(canonicalize_entry(entry)?);
    }
    if config.bed.is_none()
        && printer.is_none()
        && !warnings
            .iter()
            .any(|warning| warning.contains("стол не задан"))
    {
        warnings.push(
            "стол не задан в slicer.json (поле bed) — проверка габаритов в preflight пропущена"
                .to_string(),
        );
    }
    save_config_at(config_path_target, &config)?;
    Ok(ProfileUpdate {
        dir: dir.to_path_buf(),
        config_path: config_path_target.to_path_buf(),
        printer,
        process,
        filament,
        bed: config.bed.clone(),
        config,
        warnings,
    })
}

/// Абсолютный путь выбранного профиля для записи в конфиг.
fn canonicalize_entry(entry: &ProfileEntry) -> Result<PathBuf, SlicerError> {
    fs::canonicalize(&entry.path).map_err(|source| SlicerError::Io {
        path: entry.path.clone(),
        source,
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
    if crate::atomic::same_path(input, output) {
        return Err(SlicerError::BadInput(
            "G-code не должен заменять исходный файл".to_string(),
        ));
    }
    let config = load_config();
    let workdir = WorkDir::new()?;
    let extension = input
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let model_path = match extension.as_str() {
        "json" => {
            let part = Part::from_file(input)
                .map_err(|err| SlicerError::BadInput(format!("{}: {err}", input.display())))?;
            part.check_output_path(None, output)
                .map_err(|err| SlicerError::BadInput(err.to_string()))?;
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
    part.check_output_path(None, output)
        .map_err(|err| SlicerError::BadInput(err.to_string()))?;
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
    if output.file_name().is_none() {
        return Err(SlicerError::BadInput(format!(
            "некорректный путь вывода: {}",
            output.display()
        )));
    }
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source_err| SlicerError::Io {
        path: parent.to_path_buf(),
        source: source_err,
    })?;
    let temp = crate::atomic::TempFile::create(output).map_err(|source_err| SlicerError::Io {
        path: output.to_path_buf(),
        source: source_err,
    })?;
    fs::copy(source, temp.path()).map_err(|source_err| SlicerError::Io {
        path: temp.path().to_path_buf(),
        source: source_err,
    })?;
    temp.commit(output).map_err(|source_err| SlicerError::Io {
        path: output.to_path_buf(),
        source: source_err,
    })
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

//! `qc doctor`: самодиагностика окружения и установки.
//!
//! Проверки дешёвые и не трогают сеть: версия `qc`, чтение/запись в текущий
//! каталог, наличие `examples/parts` и `examples/templates`, каталог и файл
//! `slicer.json`, поиск OrcaSlicer, версия glibc, свободное место на диске и
//! `qc` в `PATH`.
//! `--json` печатает массив `{id, status, title, detail, hint}`; код возврата
//! `0`, если нет `fail`, и `5`, если есть хотя бы один `fail`.
//!
//! `--fix` выполняет только безопасные починки: создаёт каталог конфига
//! с правами 700 (если его нет) и убирает осиротевший/устаревший
//! `part.json.lock` в текущем каталоге, если процесс-владелец не жив.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::Args;
use serde_json::{Value, json};

use qubite_cad::atomic;
use qubite_cad::error::CadError;
use qubite_cad::slicer;

use super::{EXIT_DOCTOR, lock_is_stale, pid_alive, print_json, read_lock_pid};
use crate::cli::Cli;

/// Минимальная поддерживаемая версия glibc (Ubuntu 22.04 / Debian 12).
pub const MIN_GLIBC: (u32, u32) = (2, 35);
/// Минимальный запас свободного места на диске, МБ.
pub const MIN_DISK_MB: u64 = 500;

/// Параметры `qc doctor`.
#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Безопасные автопочинки: каталог конфига 700 и устаревший part.json.lock.
    #[arg(long)]
    pub fix: bool,
}

/// Статус отдельной проверки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    /// Всё в порядке.
    Ok,
    /// Есть замечание, но работа возможна.
    Warn,
    /// Проверка не пройдена.
    Fail,
}

impl CheckStatus {
    /// Строковое имя для JSON и текстового вывода.
    pub fn as_str(self) -> &'static str {
        match self {
            CheckStatus::Ok => "ok",
            CheckStatus::Warn => "warn",
            CheckStatus::Fail => "fail",
        }
    }
}

/// Результат одной проверки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// Стабильный идентификатор проверки.
    pub id: &'static str,
    /// Статус.
    pub status: CheckStatus,
    /// Короткий заголовок.
    pub title: String,
    /// Подробность для пользователя.
    pub detail: String,
    /// Подсказка, что сделать (если нужна).
    pub hint: Option<String>,
}

impl Check {
    /// Создаёт проверку без подсказки.
    pub fn new(
        id: &'static str,
        status: CheckStatus,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            id,
            status,
            title: title.into(),
            detail: detail.into(),
            hint: None,
        }
    }

    /// Добавляет подсказку.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// JSON-представление `{id, status, title, detail, hint}`.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "status": self.status.as_str(),
            "title": self.title,
            "detail": self.detail,
            "hint": self.hint,
        })
    }
}

/// `qc doctor`: проверки окружения, опционально `--fix`, вывод и код возврата.
pub fn run(cli: &Cli, args: &DoctorArgs) -> Result<ExitCode, CadError> {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if args.fix {
        let actions = apply_fixes(&cwd);
        if cli.json {
            for action in &actions {
                eprintln!("doctor: {action}");
            }
        } else if !cli.quiet {
            if actions.is_empty() {
                println!("Починка: ничего делать не нужно");
            } else {
                println!("Починка:");
                for action in &actions {
                    println!("  — {action}");
                }
            }
        }
    }

    let checks = run_checks(&cwd);
    if cli.json {
        let values: Vec<Value> = checks.iter().map(Check::to_json).collect();
        print_json(&Value::Array(values))?;
    } else if !cli.quiet {
        print!("{}", render_text(&checks));
    }

    if checks.iter().any(|check| check.status == CheckStatus::Fail) {
        Ok(ExitCode::from(EXIT_DOCTOR))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

/// Выполняет все проверки для каталога `cwd`.
pub fn run_checks(cwd: &Path) -> Vec<Check> {
    vec![
        check_version(),
        check_cwd_read(cwd),
        check_cwd_write(cwd),
        check_examples(cwd),
        check_templates(cwd),
        check_config_dir(),
        check_config_file(),
        check_slicer(),
        check_glibc(),
        check_disk(cwd),
        check_path(),
    ]
}

/// Текстовый вывод таблицы проверок с итогом.
pub fn render_text(checks: &[Check]) -> String {
    let mut out = String::new();
    let (mut ok, mut warn, mut fail) = (0usize, 0usize, 0usize);
    for check in checks {
        let tag = match check.status {
            CheckStatus::Ok => {
                ok += 1;
                "OK"
            }
            CheckStatus::Warn => {
                warn += 1;
                "WARN"
            }
            CheckStatus::Fail => {
                fail += 1;
                "FAIL"
            }
        };
        out.push_str(&format!("[{tag}] {}: {}\n", check.title, check.detail));
        if let Some(hint) = &check.hint {
            out.push_str(&format!("       подсказка: {hint}\n"));
        }
    }
    out.push_str(&format!(
        "\nИтог: {} проверок, OK {ok}, WARN {warn}, FAIL {fail}\n",
        checks.len()
    ));
    out
}

/// Безопасные автопочинки. Ничего пользовательского не удаляет.
///
/// Возвращает список выполненных (или неудавшихся) действий.
pub fn apply_fixes(cwd: &Path) -> Vec<String> {
    let mut actions = Vec::new();

    let dir = slicer::config_dir();
    if !dir.exists() {
        match fs::create_dir_all(&dir)
            .and_then(|()| fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)))
        {
            Ok(()) => actions.push(format!(
                "создан каталог конфига {} (права 700)",
                dir.display()
            )),
            Err(err) => actions.push(format!(
                "не удалось создать каталог конфига {}: {err}",
                dir.display()
            )),
        }
    }

    let lock_path = cwd.join("part.json.lock");
    if lock_path.exists() {
        match read_lock_pid(&lock_path) {
            Some(pid) if pid_alive(pid) => {}
            Some(pid) => remove_lock(
                &lock_path,
                &format!("осиротевший part.json.lock (pid {pid} не жив)"),
                &mut actions,
            ),
            None if lock_is_stale(&lock_path) => {
                remove_lock(&lock_path, "устаревший пустой part.json.lock", &mut actions)
            }
            None => {}
        }
    }

    actions
}

/// Удаляет lock-файл и записывает действие в отчёт.
fn remove_lock(path: &Path, label: &str, actions: &mut Vec<String>) {
    match fs::remove_file(path) {
        Ok(()) => actions.push(format!("удалён {label}")),
        Err(err) => actions.push(format!("не удалось удалить {label}: {err}")),
    }
}

/// Версия `qc`.
fn check_version() -> Check {
    let version = env!("CARGO_PKG_VERSION");
    let detail = match env::current_exe() {
        Ok(exe) => format!("qc {version} ({})", exe.display()),
        Err(_) => format!("qc {version}"),
    };
    Check::new("version", CheckStatus::Ok, "Версия qc", detail)
}

/// Чтение текущего каталога.
fn check_cwd_read(cwd: &Path) -> Check {
    match fs::read_dir(cwd) {
        Ok(_) => Check::new(
            "cwd-read",
            CheckStatus::Ok,
            "Чтение текущего каталога",
            format!("каталог {} читается", cwd.display()),
        ),
        Err(err) => Check::new(
            "cwd-read",
            CheckStatus::Fail,
            "Чтение текущего каталога",
            format!("не удалось прочитать {}: {err}", cwd.display()),
        )
        .with_hint("проверьте права и что текущий каталог существует"),
    }
}

/// Запись и удаление временного файла в текущем каталоге.
fn check_cwd_write(cwd: &Path) -> Check {
    match write_probe(cwd) {
        Ok(()) => Check::new(
            "cwd-write",
            CheckStatus::Ok,
            "Запись в текущий каталог",
            format!("создание и удаление файла в {} работают", cwd.display()),
        ),
        Err(err) => Check::new(
            "cwd-write",
            CheckStatus::Fail,
            "Запись в текущий каталог",
            format!("нет записи в {}: {err}", cwd.display()),
        )
        .with_hint("запустите qc из каталога с правами на запись"),
    }
}

/// Создаёт и удаляет пробный файл в каталоге.
fn write_probe(cwd: &Path) -> io::Result<()> {
    let path = atomic::unique_temp_path(&cwd.join("qc-doctor-probe"));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(b"ok")?;
        file.sync_all()
    })();
    let _ = fs::remove_file(&path);
    result
}

/// Поиск `examples/parts` рядом с бинарём или в текущем каталоге.
fn check_examples(cwd: &Path) -> Check {
    match find_examples(cwd) {
        Some((path, count)) if count > 0 => Check::new(
            "examples",
            CheckStatus::Ok,
            "Примеры examples/parts",
            format!("найдено примеров: {count} ({})", path.display()),
        ),
        Some((path, _)) => Check::new(
            "examples",
            CheckStatus::Warn,
            "Примеры examples/parts",
            format!("каталог найден, но JSON-примеров нет: {}", path.display()),
        )
        .with_hint("переустановите пакет или скопируйте examples из репозитория"),
        None => Check::new(
            "examples",
            CheckStatus::Warn,
            "Примеры examples/parts",
            "каталог examples/parts не найден",
        )
        .with_hint(
            "запустите qc из каталога проекта, установите .deb (примеры в /usr/share/qubite-cad/examples/parts) или скопируйте examples рядом с qc",
        ),
    }
}

/// Ищет каталог с примерами; возвращает путь и число JSON-файлов.
pub fn find_examples(cwd: &Path) -> Option<(PathBuf, usize)> {
    let mut candidates = Vec::new();
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("examples").join("parts"));
        candidates.push(dir.join("..").join("examples").join("parts"));
        candidates.push(dir.join("..").join("..").join("examples").join("parts"));
        candidates.push(
            dir.join("..")
                .join("share")
                .join("qubite-cad")
                .join("examples")
                .join("parts"),
        );
    }
    candidates.push(cwd.join("examples").join("parts"));

    for candidate in candidates {
        if candidate.is_dir() {
            let count = fs::read_dir(&candidate)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter(|entry| {
                            entry.path().extension().and_then(|ext| ext.to_str()) == Some("json")
                        })
                        .count()
                })
                .unwrap_or(0);
            return Some((candidate, count));
        }
    }
    None
}

/// Поиск `examples/templates` рядом с бинарём, в `/usr/share/qubite-cad` или
/// в текущем каталоге.
fn check_templates(cwd: &Path) -> Check {
    match find_templates(cwd) {
        Some((path, count)) if count > 0 => Check::new(
            "templates",
            CheckStatus::Ok,
            "Шаблоны печати examples/templates",
            format!("найдено шаблонов: {count} ({})", path.display()),
        ),
        Some((path, _)) => Check::new(
            "templates",
            CheckStatus::Warn,
            "Шаблоны печати examples/templates",
            format!("каталог найден, но шаблонов нет: {}", path.display()),
        )
        .with_hint("переустановите пакет или скопируйте examples из репозитория"),
        None => Check::new(
            "templates",
            CheckStatus::Warn,
            "Шаблоны печати examples/templates",
            "каталог examples/templates не найден",
        )
        .with_hint(
            "запустите qc из каталога проекта, установите .deb (шаблоны в /usr/share/qubite-cad/examples/templates) или скопируйте examples рядом с qc",
        ),
    }
}

/// Ищет каталог с шаблонами; возвращает путь и число шаблонов
/// (`<каталог>/template.json`).
pub fn find_templates(cwd: &Path) -> Option<(PathBuf, usize)> {
    let mut candidates = Vec::new();
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("examples").join("templates"));
        candidates.push(dir.join("..").join("examples").join("templates"));
        candidates.push(
            dir.join("..")
                .join("share")
                .join("qubite-cad")
                .join("examples")
                .join("templates"),
        );
    }
    candidates.push(PathBuf::from("/usr/share/qubite-cad/examples/templates"));
    candidates.push(cwd.join("examples").join("templates"));

    for candidate in candidates {
        if candidate.is_dir() {
            let count = fs::read_dir(&candidate)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter(|entry| entry.path().join("template.json").is_file())
                        .count()
                })
                .unwrap_or(0);
            return Some((candidate, count));
        }
    }
    None
}

/// Каталог конфига: существует и доступен ли на запись.
fn check_config_dir() -> Check {
    let dir = slicer::config_dir();
    match fs::metadata(&dir) {
        Ok(meta) if !meta.is_dir() => Check::new(
            "config-dir",
            CheckStatus::Fail,
            "Каталог конфига",
            format!("{} — не каталог", dir.display()),
        )
        .with_hint(
            "уберите файл или задайте другой каталог через QUBITE_CAD_CONFIG_DIR/QC_CONFIG_DIR",
        ),
        Ok(meta) => {
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o200 != 0 {
                Check::new(
                    "config-dir",
                    CheckStatus::Ok,
                    "Каталог конфига",
                    format!("{} (права {mode:o})", dir.display()),
                )
            } else {
                Check::new(
                    "config-dir",
                    CheckStatus::Fail,
                    "Каталог конфига",
                    format!("{} недоступен для записи (права {mode:o})", dir.display()),
                )
                .with_hint("chmod u+w на каталог конфига или задайте другой через QC_CONFIG_DIR")
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Check::new(
            "config-dir",
            CheckStatus::Warn,
            "Каталог конфига",
            format!("каталог не создан: {}", dir.display()),
        )
        .with_hint("qc doctor --fix создаст его с правами 700"),
        Err(err) => Check::new(
            "config-dir",
            CheckStatus::Warn,
            "Каталог конфига",
            format!("не удалось проверить {}: {err}", dir.display()),
        ),
    }
}

/// Файл `slicer.json`: есть/нет/валиден.
fn check_config_file() -> Check {
    let path = slicer::config_path();
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<slicer::SlicerConfig>(&text) {
            Ok(_) => Check::new(
                "config",
                CheckStatus::Ok,
                "Конфиг slicer.json",
                format!("файл корректен: {}", path.display()),
            ),
            Err(err) => Check::new(
                "config",
                CheckStatus::Warn,
                "Конфиг slicer.json",
                format!("файл повреждён: {}: {err}", path.display()),
            )
            .with_hint("исправьте JSON или удалите файл — qc использует значения по умолчанию"),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => Check::new(
            "config",
            CheckStatus::Warn,
            "Конфиг slicer.json",
            format!("файл не найден: {}", path.display()),
        )
        .with_hint(
            "необязателен: путь к OrcaSlicer и профили можно задать вручную или запустить qc doctor --fix для создания каталога",
        ),
        Err(err) => Check::new(
            "config",
            CheckStatus::Warn,
            "Конфиг slicer.json",
            format!("не удалось прочитать {}: {err}", path.display()),
        )
        .with_hint("проверьте права на файл"),
    }
}

/// Поиск OrcaSlicer через публичный `slicer::detect_slicer`.
fn check_slicer() -> Check {
    match slicer::detect_slicer(None) {
        Ok(found) => {
            let version = found
                .version
                .clone()
                .unwrap_or_else(|| "версия неизвестна".to_string());
            Check::new(
                "slicer",
                CheckStatus::Ok,
                "OrcaSlicer",
                format!(
                    "{} — {version} ({})",
                    found.path.display(),
                    found.kind.as_str()
                ),
            )
        }
        Err(_) => Check::new(
            "slicer",
            CheckStatus::Warn,
            "OrcaSlicer",
            "OrcaSlicer не найден — нарезка недоступна",
        )
        .with_hint(
            "установите OrcaSlicer или укажите путь: --orca, QC_ORCA_SLICER или orca_path в ~/.config/qubite-cad/slicer.json",
        ),
    }
}

/// Разбирает версию glibc из вывода `ldd --version`.
pub fn parse_glibc_version(text: &str) -> Option<(u32, u32)> {
    let line = text.lines().find(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("glibc") || lower.contains("gnu libc")
    })?;
    let token = line
        .split_whitespace()
        .rev()
        .find(|token| token.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let core = token
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor))
}

/// Версия glibc через `ldd --version`.
fn check_glibc() -> Check {
    match Command::new("ldd").arg("--version").output() {
        Ok(output) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if text.to_ascii_lowercase().contains("musl") {
                return Check::new(
                    "glibc",
                    CheckStatus::Warn,
                    "Версия glibc",
                    "обнаружена musl libc; Qubite CAD требует glibc ≥ 2.35",
                )
                .with_hint("нужна система с glibc: Ubuntu 22.04+ или Debian 12+");
            }
            match parse_glibc_version(&text) {
                Some((major, minor)) => {
                    if (major, minor) >= MIN_GLIBC {
                        Check::new(
                            "glibc",
                            CheckStatus::Ok,
                            "Версия glibc",
                            format!(
                                "glibc {major}.{minor} (требуется ≥ {}.{})",
                                MIN_GLIBC.0, MIN_GLIBC.1
                            ),
                        )
                    } else {
                        Check::new(
                            "glibc",
                            CheckStatus::Fail,
                            "Версия glibc",
                            format!(
                                "glibc {major}.{minor} ниже минимальной {}.{}",
                                MIN_GLIBC.0, MIN_GLIBC.1
                            ),
                        )
                        .with_hint("нужна Ubuntu 22.04+ / Debian 12+ (glibc ≥ 2.35)")
                    }
                }
                None => Check::new(
                    "glibc",
                    CheckStatus::Warn,
                    "Версия glibc",
                    "не удалось разобрать версию glibc из `ldd --version`",
                )
                .with_hint("проверьте вывод `ldd --version` вручную"),
            }
        }
        Err(err) => Check::new(
            "glibc",
            CheckStatus::Warn,
            "Версия glibc",
            format!("не удалось запустить ldd: {err}"),
        )
        .with_hint("установите libc-bin или проверьте ldd --version вручную"),
    }
}

/// Свободное место на диске с текущим каталогом (через `df -Pk`).
pub fn free_disk_kb(cwd: &Path) -> Option<u64> {
    let output = Command::new("df").arg("-Pk").arg(cwd).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    let field = line.split_whitespace().nth(3)?;
    field.parse::<u64>().ok()
}

/// Свободное место на диске: ≥ 500 МБ — ok, меньше — warn.
fn check_disk(cwd: &Path) -> Check {
    match free_disk_kb(cwd) {
        Some(kb) if kb >= MIN_DISK_MB * 1024 => Check::new(
            "disk",
            CheckStatus::Ok,
            "Свободное место на диске",
            format!(
                "{:.1} ГБ свободно для {} (нужно ≥ {MIN_DISK_MB} МБ)",
                kb as f64 / 1024.0 / 1024.0,
                cwd.display()
            ),
        ),
        Some(kb) => Check::new(
            "disk",
            CheckStatus::Warn,
            "Свободное место на диске",
            format!(
                "{:.0} МБ свободно (< {MIN_DISK_MB} МБ) в {}",
                kb as f64 / 1024.0,
                cwd.display()
            ),
        )
        .with_hint("освободите место на диске с текущим каталогом"),
        None => Check::new(
            "disk",
            CheckStatus::Warn,
            "Свободное место на диске",
            "не удалось определить свободное место (df)",
        )
        .with_hint("проверьте `df -h .` вручную"),
    }
}

/// Поиск `qc`/`qubite-cad` в `PATH`.
fn check_path() -> Check {
    match find_in_path(&["qc", "qubite-cad"]) {
        Some(path) => Check::new(
            "path",
            CheckStatus::Ok,
            "Команда qc в PATH",
            format!("найден {}", path.display()),
        ),
        None => Check::new(
            "path",
            CheckStatus::Warn,
            "Команда qc в PATH",
            "qc/qubite-cad не найден в PATH",
        )
        .with_hint("добавьте каталог с бинарём в PATH или установите .deb (usr/bin/qc)"),
    }
}

/// Ищет первый исполняемый файл с одним из имён в `PATH`.
fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file()
                && fs::metadata(&candidate)
                    .map(|meta| meta.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_glibc_versions_from_ldd_output() {
        assert_eq!(
            parse_glibc_version("ldd (Ubuntu GLIBC 2.35-0ubuntu3.1) 2.35\n"),
            Some((2, 35))
        );
        assert_eq!(
            parse_glibc_version("ldd (Debian GLIBC 2.36-9+deb12u4) 2.36"),
            Some((2, 36))
        );
        assert_eq!(
            parse_glibc_version("ldd (GNU libc) 2.39\nCopyright (C) 2024"),
            Some((2, 39))
        );
    }

    #[test]
    fn rejects_non_glibc_and_garbage() {
        assert_eq!(parse_glibc_version(""), None);
        assert_eq!(
            parse_glibc_version("musl libc (x86_64) Version 1.2.3"),
            None
        );
        assert_eq!(parse_glibc_version("ldd (Ubuntu GLIBC) неизвестно"), None);
    }

    #[test]
    fn check_json_has_stable_fields() {
        let check =
            Check::new("version", CheckStatus::Ok, "Версия qc", "qc 0.8.0").with_hint("hint");
        let value = check.to_json();
        assert_eq!(value["id"], "version");
        assert_eq!(value["status"], "ok");
        assert_eq!(value["title"], "Версия qc");
        assert_eq!(value["detail"], "qc 0.8.0");
        assert_eq!(value["hint"], "hint");
        assert_eq!(value.as_object().unwrap().len(), 5);
    }

    #[test]
    fn render_text_contains_tags_and_summary() {
        let checks = vec![
            Check::new("a", CheckStatus::Ok, "A", "ok"),
            Check::new("b", CheckStatus::Warn, "B", "warn").with_hint("h"),
            Check::new("c", CheckStatus::Fail, "C", "fail"),
        ];
        let text = render_text(&checks);
        assert!(text.contains("[OK] A: ok"));
        assert!(text.contains("[WARN] B: warn"));
        assert!(text.contains("подсказка: h"));
        assert!(text.contains("[FAIL] C: fail"));
        assert!(text.contains("3 проверок, OK 1, WARN 1, FAIL 1"));
    }

    #[test]
    fn finds_examples_in_cwd() {
        let dir = env::temp_dir().join(format!(
            "qc-doctor-find-examples-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let parts = dir.join("examples").join("parts");
        fs::create_dir_all(&parts).expect("создать примеры");
        fs::write(parts.join("cube.json"), "{}").expect("записать пример");
        let (found, count) = find_examples(&dir).expect("каталог найден");
        assert_eq!(found, parts);
        assert_eq!(count, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_templates_in_cwd() {
        let dir = env::temp_dir().join(format!(
            "qc-doctor-find-templates-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let template = dir.join("examples").join("templates").join("sample");
        fs::create_dir_all(&template).expect("создать шаблон");
        fs::write(template.join("template.json"), "{}").expect("записать шаблон");
        let (found, count) = find_templates(&dir).expect("каталог найден");
        assert_eq!(found, dir.join("examples").join("templates"));
        assert_eq!(count, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}

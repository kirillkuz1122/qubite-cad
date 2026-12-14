//! Sandbox путей MCP-сервера: всё только внутри `--root`.
//!
//! Запрещены абсолютные пути, `..`, `~`, NUL и симлинки, ведущие за пределы
//! корня; запись — атомарная (`.tmp` + `rename`).

use std::fs;
use std::path::{Component, Path, PathBuf};

use super::model::{E_ARG, E_IO, E_LIMIT, E_NOT_FOUND, E_PATH, E_STATE, ToolError};

/// Максимальная длина пути (символов), см. §7 ТЗ.
pub const MAX_PATH_LEN: usize = 512;
/// Максимальный размер `part.json`, байт.
pub const MAX_MODEL_BYTES: u64 = 4 * 1024 * 1024;

/// Корневой каталог sandbox.
pub struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    /// Создаёт каталог (если нужно) и канонизирует его.
    pub fn new(path: &Path) -> Result<Self, ToolError> {
        fs::create_dir_all(path).map_err(|source| {
            ToolError::new(
                E_IO,
                format!("не удалось создать каталог {}: {source}", path.display()),
            )
        })?;
        let root = fs::canonicalize(path).map_err(|source| {
            ToolError::new(
                E_IO,
                format!("не удалось канонизировать {}: {source}", path.display()),
            )
        })?;
        Ok(Self { root })
    }

    /// Канонизированный корень.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Путь внутри root из пользовательского относительного пути.
    ///
    /// Возвращает абсолютный путь и нормализованную относительную строку.
    pub fn resolve(&self, raw: &str) -> Result<(PathBuf, String), ToolError> {
        let rel = clean_relative(raw)?;
        let abs = self.root.join(&rel);
        self.ensure_inside(&abs)?;
        let rel_text = rel
            .components()
            .filter_map(|component| match component {
                Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        Ok((abs, rel_text))
    }

    /// Читает текстовый файл внутри root с лимитом размера.
    pub fn read_text(
        &self,
        raw: &str,
        max_bytes: u64,
    ) -> Result<(PathBuf, String, String), ToolError> {
        let (abs, rel) = self.resolve(raw)?;
        let meta = fs::metadata(&abs).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                ToolError::new(E_NOT_FOUND, format!("файл не найден: {rel}"))
                    .with_hint("путь указывается относительно --root")
            } else {
                ToolError::new(E_IO, format!("не удалось прочитать {rel}: {source}"))
            }
        })?;
        if !meta.is_file() {
            return Err(ToolError::new(
                E_PATH,
                format!("{rel}: ожидается обычный файл"),
            ));
        }
        if meta.len() > max_bytes {
            return Err(ToolError::new(
                E_LIMIT,
                format!(
                    "{rel}: файл больше предела {max_bytes} байт ({} байт)",
                    meta.len()
                ),
            ));
        }
        let text = fs::read_to_string(&abs).map_err(|source| {
            ToolError::new(E_IO, format!("не удалось прочитать {rel}: {source}"))
        })?;
        Ok((abs, rel, text))
    }

    /// Проверяет, что в путь можно писать (не симлинк/каталог, overwrite).
    pub fn check_writable(
        &self,
        abs: &Path,
        rel: &str,
        overwrite: bool,
        own: Option<&Path>,
    ) -> Result<(), ToolError> {
        match fs::symlink_metadata(abs) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ToolError::new(
                        E_PATH,
                        format!("{rel}: запись в симлинк запрещена"),
                    ));
                }
                if meta.is_dir() {
                    return Err(ToolError::new(
                        E_PATH,
                        format!("{rel}: цель является каталогом"),
                    ));
                }
                if !meta.is_file() {
                    return Err(ToolError::new(
                        E_PATH,
                        format!("{rel}: цель не является обычным файлом"),
                    ));
                }
                if !overwrite && own != Some(abs) {
                    return Err(
                        ToolError::new(E_STATE, format!("{rel}: файл уже существует"))
                            .with_hint("укажите overwrite:true, чтобы перезаписать")
                            .with_retryable(false),
                    );
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ToolError::new(
                    E_IO,
                    format!("не удалось проверить {rel}: {source}"),
                ));
            }
        }
        Ok(())
    }

    /// Атомарная запись через `.tmp` + `rename`.
    pub fn write_atomic(
        &self,
        abs: &Path,
        rel: &str,
        bytes: &[u8],
        overwrite: bool,
        own: Option<&Path>,
    ) -> Result<(), ToolError> {
        self.check_writable(abs, rel, overwrite, own)?;
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).map_err(|source| {
                ToolError::new(
                    E_IO,
                    format!("не удалось создать каталог для {rel}: {source}"),
                )
            })?;
        }
        let file_name = abs
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "part".to_string());
        let tmp = abs.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
        if let Err(source) = fs::write(&tmp, bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(ToolError::new(
                E_IO,
                format!("не удалось записать {rel}: {source}"),
            ));
        }
        if let Err(source) = fs::rename(&tmp, abs) {
            let _ = fs::remove_file(&tmp);
            return Err(ToolError::new(
                E_IO,
                format!("не удалось переименовать {rel}: {source}"),
            ));
        }
        Ok(())
    }

    /// Проверяет, что существующие компоненты пути не выводят из root.
    fn ensure_inside(&self, abs: &Path) -> Result<(), ToolError> {
        let Ok(stripped) = abs.strip_prefix(&self.root) else {
            return Err(ToolError::new(E_PATH, "путь выходит за пределы sandbox"));
        };
        let mut current = self.root.clone();
        for component in stripped.components() {
            current.push(component);
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        let target = fs::canonicalize(&current).map_err(|source| {
                            ToolError::new(
                                E_PATH,
                                format!(
                                    "{}: не удалось проверить симлинк: {source}",
                                    current.display()
                                ),
                            )
                        })?;
                        if !target.starts_with(&self.root) {
                            return Err(ToolError::new(E_PATH, "симлинк ведёт за пределы sandbox")
                                .with_hint("используйте путь внутри --root без симлинков наружу"));
                        }
                    }
                }
                Err(_) => break,
            }
        }
        // Если путь уже существует (или существует его родитель) — канонизируем.
        let check = if abs.exists() {
            fs::canonicalize(abs)
        } else if let Some(parent) = abs.parent() {
            fs::canonicalize(parent)
                .map(|dir| abs.file_name().map(|name| dir.join(name)).unwrap_or(dir))
        } else {
            Ok(abs.to_path_buf())
        };
        match check {
            Ok(canonical) if canonical.starts_with(&self.root) => Ok(()),
            Ok(_) => Err(ToolError::new(E_PATH, "путь выходит за пределы sandbox")),
            // Родителя ещё нет — он будет создан внутри root.
            Err(_) => Ok(()),
        }
    }
}

/// Нормализует относительный путь, отклоняя абсолютные, `..`, `~`, NUL.
fn clean_relative(raw: &str) -> Result<PathBuf, ToolError> {
    if raw.trim().is_empty() {
        return Err(ToolError::new(E_ARG, "путь не должен быть пустым").with_path("/path"));
    }
    if raw.len() > MAX_PATH_LEN {
        return Err(ToolError::new(
            E_LIMIT,
            format!("путь длиннее предела {MAX_PATH_LEN} символов"),
        )
        .with_path("/path"));
    }
    if raw.contains('\0') {
        return Err(ToolError::new(E_PATH, "путь содержит NUL-символ").with_path("/path"));
    }
    if raw.starts_with('~') {
        return Err(ToolError::new(
            E_PATH,
            "путь с «~» запрещён: указывайте путь относительно --root",
        )
        .with_path("/path"));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(ToolError::new(
            E_PATH,
            "абсолютные пути запрещены: указывайте путь относительно --root",
        )
        .with_path("/path"));
    }
    let mut rel = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(ToolError::new(E_PATH, "сегмент «..» запрещён").with_path("/path"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ToolError::new(
                    E_PATH,
                    "абсолютные пути запрещены: указывайте путь относительно --root",
                )
                .with_path("/path"));
            }
        }
    }
    if rel.as_os_str().is_empty() {
        return Err(ToolError::new(E_PATH, "путь не указывает на файл").with_path("/path"));
    }
    Ok(rel)
}

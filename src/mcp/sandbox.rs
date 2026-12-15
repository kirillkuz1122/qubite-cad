//! Sandbox путей MCP-сервера: всё только внутри `--root`.
//!
//! Запрещены абсолютные пути, `..`, `~`, NUL и симлинки, ведущие за пределы
//! корня; запись — атомарная (уникальный `O_EXCL`-temp + `fsync` + `rename`).

use std::fs;
use std::io::Write;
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

    /// Путь внутри root из относительного пути `raw`, отсчитываемого от
    /// каталога `base_dir` внутри sandbox (например, каталога `part.json`).
    ///
    /// В отличие от [`Sandbox::resolve`], допускает `..` в пределах root: так
    /// хранятся относительные пути STEP после переноса `part.json` в
    /// подкаталог. Абсолютные пути, `~`, NUL, выход за root и симлинки наружу
    /// запрещены.
    pub fn resolve_from(&self, base_dir: &Path, raw: &str) -> Result<(PathBuf, String), ToolError> {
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
        let raw_path = Path::new(raw);
        if raw_path.is_absolute() {
            return Err(ToolError::new(
                E_PATH,
                "абсолютные пути запрещены: указывайте путь относительно --root",
            )
            .with_path("/path"));
        }
        let base_canonical = fs::canonicalize(base_dir).map_err(|_| {
            ToolError::new(E_PATH, "путь выходит за пределы sandbox").with_path("/path")
        })?;
        let Ok(base_rel) = base_canonical.strip_prefix(&self.root) else {
            return Err(
                ToolError::new(E_PATH, "путь выходит за пределы sandbox").with_path("/path")
            );
        };
        let mut rel = base_rel.to_path_buf();
        for component in raw_path.components() {
            match component {
                Component::Normal(part) => rel.push(part),
                Component::CurDir => {}
                Component::ParentDir => {
                    if !rel.pop() {
                        return Err(ToolError::new(E_PATH, "путь выходит за пределы sandbox")
                            .with_path("/path"));
                    }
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

    /// Создаёт родительский каталог цели внутри sandbox (если нужно).
    fn ensure_parent(&self, abs: &Path, rel: &str) -> Result<(), ToolError> {
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).map_err(|source| {
                ToolError::new(
                    E_IO,
                    format!("не удалось создать каталог для {rel}: {source}"),
                )
            })?;
        }
        Ok(())
    }

    /// Атомарная запись через уникальный temp (`create_new`), `fsync` и `rename`.
    ///
    /// Временный файл создаётся в каталоге цели с непредсказуемым именем и
    /// удаляется при любой ошибке; `check_writable` повторяется прямо перед
    /// `rename`, чтобы не перезаписать появившуюся цель при `overwrite:false`.
    pub fn write_atomic(
        &self,
        abs: &Path,
        rel: &str,
        bytes: &[u8],
        overwrite: bool,
        own: Option<&Path>,
    ) -> Result<(), ToolError> {
        self.check_writable(abs, rel, overwrite, own)?;
        self.ensure_parent(abs, rel)?;
        let mut temp = qubite_cad::atomic::TempFile::create(abs).map_err(|source| {
            ToolError::new(
                E_IO,
                format!("не удалось создать временный файл для {rel}: {source}"),
            )
        })?;
        temp.file_mut().write_all(bytes).map_err(|source| {
            ToolError::new(E_IO, format!("не удалось записать {rel}: {source}"))
        })?;
        self.check_writable(abs, rel, overwrite, own)?;
        temp.commit(abs)
            .map_err(|source| ToolError::new(E_IO, format!("не удалось записать {rel}: {source}")))
    }

    /// Атомарно публикует файл, который `write` создаёт по временному пути
    /// рядом с `abs`: проверка overwrite, запись, повторная проверка перед
    /// `rename`, очистка temp при ошибке. Используется экспортом MCP
    /// (`export_step`/`export_stl`/`export_3mf`), где запись делает `io`/3MF.
    pub fn write_with<R, F>(
        &self,
        abs: &Path,
        rel: &str,
        overwrite: bool,
        own: Option<&Path>,
        write: F,
    ) -> Result<R, ToolError>
    where
        F: FnOnce(&Path) -> Result<R, ToolError>,
    {
        self.check_writable(abs, rel, overwrite, own)?;
        self.ensure_parent(abs, rel)?;
        let tmp = qubite_cad::atomic::unique_temp_path(abs);
        let result = match write(&tmp) {
            Ok(result) => result,
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
        };
        if let Err(err) = self.check_writable(abs, rel, overwrite, own) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(source) = fs::rename(&tmp, abs) {
            let _ = fs::remove_file(&tmp);
            return Err(ToolError::new(
                E_IO,
                format!("не удалось переименовать {rel}: {source}"),
            ));
        }
        Ok(result)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::model::E_MODEL;
    use std::sync::Arc;
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("qc-sandbox-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("создать временный каталог");
        dir
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read_dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn write_atomic_respects_overwrite_and_cleans_temp() {
        let dir = scratch_dir("overwrite");
        let sandbox = Sandbox::new(&dir).expect("sandbox");
        let (abs, rel) = sandbox.resolve("out/part.json").expect("resolve");
        sandbox
            .write_atomic(&abs, &rel, b"one", false, None)
            .expect("первая запись");
        assert_eq!(fs::read(&abs).unwrap(), b"one");

        let err = sandbox
            .write_atomic(&abs, &rel, b"two", false, None)
            .expect_err("overwrite:false обязан упасть");
        assert_eq!(err.code, E_STATE);
        assert_eq!(fs::read(&abs).unwrap(), b"one", "цель не должна меняться");

        sandbox
            .write_atomic(&abs, &rel, b"three", true, None)
            .expect("overwrite:true");
        assert_eq!(fs::read(&abs).unwrap(), b"three");
        assert_eq!(
            entries(abs.parent().unwrap()),
            vec!["part.json".to_string()],
            "temp не должен остаться"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_concurrent_uses_unique_temps() {
        let dir = scratch_dir("concurrent");
        let sandbox = Arc::new(Sandbox::new(&dir).expect("sandbox"));
        let (abs, rel) = sandbox.resolve("part.json").expect("resolve");
        let mut handles = Vec::new();
        for writer in 0..8u32 {
            let sandbox = Arc::clone(&sandbox);
            let abs = abs.clone();
            let rel = rel.clone();
            handles.push(thread::spawn(move || {
                for round in 0..20u32 {
                    let payload = format!("writer-{writer}-round-{round}");
                    sandbox
                        .write_atomic(&abs, &rel, payload.as_bytes(), true, None)
                        .unwrap_or_else(|err| {
                            panic!("writer {writer}/{round}: {}: {}", err.code, err.message)
                        });
                }
            }));
        }
        for handle in handles {
            handle.join().expect("поток записи не должен паниковать");
        }
        let content = fs::read_to_string(&abs).expect("прочитать итог");
        assert!(
            content.starts_with("writer-"),
            "неожиданное содержимое: {content}"
        );
        assert_eq!(
            entries(&dir),
            vec!["part.json".to_string()],
            "после параллельных записей не должно остаться temp-файлов"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_with_publishes_atomically_and_cleans_on_error() {
        let dir = scratch_dir("with");
        let sandbox = Sandbox::new(&dir).expect("sandbox");
        let (abs, rel) = sandbox.resolve("out/file.bin").expect("resolve");
        let value = sandbox
            .write_with(&abs, &rel, false, None, |tmp| {
                fs::write(tmp, b"payload")
                    .map_err(|err| ToolError::new(E_IO, format!("запись: {err}")))?;
                Ok(7_u32)
            })
            .expect("write_with");
        assert_eq!(value, 7);
        assert_eq!(fs::read(&abs).unwrap(), b"payload");
        assert_eq!(
            entries(abs.parent().unwrap()),
            vec!["file.bin".to_string()],
            "temp не должен остаться"
        );

        // Ошибка записи: целевой файл не меняется, temp удаляется.
        let err = sandbox
            .write_with(&abs, &rel, true, None, |tmp| {
                fs::write(tmp, b"partial").expect("записать temp");
                Err::<u32, ToolError>(ToolError::new(E_MODEL, "сбой записи"))
            })
            .expect_err("ошибка должна вернуться");
        assert_eq!(err.code, E_MODEL);
        assert_eq!(fs::read(&abs).unwrap(), b"payload");
        assert_eq!(
            entries(abs.parent().unwrap()),
            vec!["file.bin".to_string()],
            "temp должен удалиться при ошибке"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

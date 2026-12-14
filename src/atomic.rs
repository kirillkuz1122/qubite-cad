//! Атомарная запись файлов без внешних зависимостей.
//!
//! Временный файл создаётся в том же каталоге, что и целевой, через
//! `OpenOptions::create_new(true)` (`O_EXCL`) с уникальным именем
//! `.{name}.tmp-<pid>-<nanos>-<counter>`; после записи выполняется
//! `flush` + `sync_all` (`fsync`) и атомарный `rename`. При любой ошибке
//! временный файл удаляется, а целевой остаётся прежним (не частичным).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Счётчик для имён временных файлов внутри одного процесса (защита от
/// совпадения `nanos` у параллельных вызовов).
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Уникальное имя временного файла в каталоге целевого `target`.
///
/// Формат: `.{name}.tmp-<pid>-<nanos>-<counter>`. Имя не предсказуемо для
/// другого процесса и каждый вызов отличается от предыдущего.
pub fn unique_temp_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{name}.tmp-{pid}-{nanos}-{counter}"))
}

/// Временный файл рядом с целевым. Пока не вызван [`TempFile::commit`],
/// при `Drop` файл удаляется — частичных/осиротевших temp не остаётся.
pub struct TempFile {
    path: PathBuf,
    file: Option<fs::File>,
    committed: bool,
}

impl TempFile {
    /// Создаёт уникальный временный файл в каталоге `target` через `O_EXCL`.
    ///
    /// # Errors
    /// Ошибка файловой системы, если не удалось создать файл (например, нет
    /// каталога или нет прав).
    pub fn create(target: &Path) -> io::Result<Self> {
        for _ in 0..128 {
            let path = unique_temp_path(target);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                        committed: false,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "не удалось создать уникальный временный файл",
        ))
    }

    /// Путь временного файла.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Открытый дескриптор временного файла.
    pub fn file_mut(&mut self) -> &mut fs::File {
        self.file
            .as_mut()
            .expect("temp file handle is open until commit")
    }

    /// Записывает `bytes`, делает `fsync` и `rename` в `target`.
    ///
    /// # Errors
    /// Ошибка записи/синхронизации/переименования; временный файл удаляется.
    pub fn write_bytes(mut self, target: &Path, bytes: &[u8]) -> io::Result<()> {
        self.file_mut().write_all(bytes)?;
        self.commit(target)
    }

    /// `flush` + `sync_all` и атомарный `rename` в `target`.
    ///
    /// # Errors
    /// Ошибка синхронизации или переименования; временный файл удаляется.
    pub fn commit(mut self, target: &Path) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
            file.sync_all()?;
        }
        fs::rename(&self.path, target)?;
        self.committed = true;
        Ok(())
    }
}

impl Write for TempFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file_mut().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file_mut().flush()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Атомарно пишет `bytes` в `path`: уникальный temp через `create_new`,
/// `sync_all` и `rename`. При ошибке temp удаляется.
///
/// # Errors
/// Ошибка файловой системы (создание temp, запись, `fsync`, `rename`).
pub fn write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    TempFile::create(path)?.write_bytes(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("qc-atomic-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("создать временный каталог");
        dir
    }

    #[test]
    fn unique_temp_paths_differ() {
        let dir = scratch_dir("names");
        let target = dir.join("part.json");
        let mut names = HashSet::new();
        for _ in 0..100 {
            let path = unique_temp_path(&target);
            assert_eq!(path.parent(), Some(dir.as_path()));
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with(".part.json.tmp-"), "{name}");
            assert!(names.insert(path), "имя temp повторилось: {name}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_bytes_replaces_content_and_leaves_no_temp() {
        let dir = scratch_dir("write");
        let target = dir.join("part.json");
        write_bytes(&target, b"first").expect("первая запись");
        write_bytes(&target, b"second").expect("вторая запись");
        assert_eq!(fs::read(&target).expect("прочитать"), b"second");
        let entries: Vec<String> = fs::read_dir(&dir)
            .expect("read_dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["part.json".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_file_is_removed_on_drop_and_on_failed_commit() {
        let dir = scratch_dir("drop");
        let target = dir.join("part.json");
        {
            let mut temp = TempFile::create(&target).expect("создать temp");
            temp.write_all(b"partial").expect("записать");
            assert!(temp.path().exists());
        }
        assert!(!target.exists());
        assert!(
            fs::read_dir(&dir).unwrap().next().is_none(),
            "temp должен удаляться при drop"
        );

        // Коммит в занятый каталог (rename файла поверх каталога — ошибка).
        let blocked = dir.join("blocked");
        fs::create_dir(&blocked).expect("каталог-цель");
        let mut temp = TempFile::create(&blocked).expect("создать temp");
        temp.write_all(b"data").expect("записать");
        temp.commit(&blocked)
            .expect_err("rename в каталог должен упасть");
        assert!(blocked.is_dir());
        let entries: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            entries,
            vec!["blocked".to_string()],
            "temp не должен остаться"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_new_refuses_existing_temp_name() {
        let dir = scratch_dir("excl");
        let target = dir.join("file.bin");
        let mut temp = TempFile::create(&target).expect("создать temp");
        temp.write_all(b"x").expect("записать");
        let first = temp.path().to_path_buf();
        // Повторное create_new по тому же пути обязано упасть.
        let second = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&first)
            .expect_err("O_EXCL должен отвергать существующий temp");
        assert_eq!(second.kind(), io::ErrorKind::AlreadyExists);
        drop(temp);
        assert!(!first.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}

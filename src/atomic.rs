//! Атомарная запись файлов без внешних зависимостей.
//!
//! Временный файл создаётся в том же каталоге, что и целевой, через
//! `OpenOptions::create_new(true)` (`O_EXCL`) с уникальным именем
//! `.{name}.tmp-<pid>-<nanos>-<counter>`; после записи выполняется
//! `flush` + `sync_all` (`fsync`) и атомарный `rename`. При любой ошибке
//! временный файл удаляется, а целевой остаётся прежним (не частичным).

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Счётчик для имён временных файлов внутри одного процесса (защита от
/// совпадения `nanos` у параллельных вызовов).
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Совпадают ли пути к данным, включая ссылки и ещё не созданные файлы
/// в одном каталоге. Это проверка от случайной перезаписи, не блокировка.
pub fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(unix)]
    if let (Ok(left), Ok(right)) = (fs::metadata(a), fs::metadata(b)) {
        use std::os::unix::fs::MetadataExt;
        return left.dev() == right.dev() && left.ino() == right.ino();
    }
    #[cfg(not(unix))]
    if let (Ok(left), Ok(right)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return left == right;
    }
    let directory = |path: &Path| {
        fs::canonicalize(
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )
    };
    a.file_name() == b.file_name()
        && matches!((directory(a), directory(b)), (Ok(left), Ok(right)) if left == right)
}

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

    /// Атомарно публикует **новый** файл без перезаписи даже при гонке
    /// с чужим сохранением. После link временное имя удаляет Drop.
    ///
    /// # Errors
    /// Ошибка синхронизации/создания ссылки или уже существующая цель.
    pub fn commit_new(mut self, target: &Path) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
            file.sync_all()?;
        }
        fs::hard_link(&self.path, target)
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

/// Аналог [`write_bytes`], но отказывается заменять существующий файл.
///
/// # Errors
/// Ошибки [`TempFile::create`], записи или [`TempFile::commit_new`].
pub fn write_new_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temp = TempFile::create(path)?;
    temp.write_all(bytes)?;
    temp.commit_new(path)
}

// ==================== Блокировка part.json.lock ====================
//
// CLI, GUI и MCP используют одну блокировку: рядом с
// `part.json` создаётся `part.json.lock` через `O_EXCL`, внутрь пишется PID
// владельца. Живой владелец — блокировка занята; PID, которого нет в `/proc`
// (или пустой lock старше 60 с), считается осиротевшим и удаляется.

/// Возраст пустого/нечитаемого lock-файла, после которого он считается
/// осиротевшим.
pub const LOCK_EMPTY_STALE_AGE: Duration = Duration::from_secs(60);
/// Интервал опроса занятого lock-файла при ожидании.
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Ошибка захвата [`PartLock`].
#[derive(Debug)]
pub enum LockError {
    /// Блокировка занята живым процессом (или свежим пустым lock-файлом).
    Busy {
        /// Путь lock-файла.
        path: PathBuf,
        /// PID владельца, если его удалось прочитать.
        pid: Option<u32>,
    },
    /// Ошибка файловой системы.
    Io {
        /// Путь lock-файла.
        path: PathBuf,
        /// Причина.
        source: io::Error,
    },
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy { path, pid } => match pid {
                Some(pid) => write!(
                    f,
                    "файл занят другим процессом (pid {pid}): блокировка {} не получена",
                    path.display()
                ),
                None => write!(
                    f,
                    "файл занят другим процессом: блокировка {} существует (владелец не определён)",
                    path.display()
                ),
            },
            Self::Io { path, source } => {
                write!(
                    f,
                    "не удалось взять блокировку {}: {source}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for LockError {}

impl From<LockError> for crate::error::CadError {
    fn from(error: LockError) -> Self {
        match error {
            LockError::Io { path, source } => Self::Io { path, source },
            LockError::Busy { ref path, .. } => Self::Io {
                path: path.clone(),
                source: io::Error::new(io::ErrorKind::WouldBlock, error),
            },
        }
    }
}

/// Эксклюзивный lock-файл `<part>.lock`; удаляется на `Drop`, если PID в нём
/// всё ещё наш.
pub struct PartLock {
    path: PathBuf,
    pid: u32,
}

impl PartLock {
    /// Путь lock-файла для `part_path` (`<part_path>.lock`).
    pub fn path_for(part_path: &Path) -> PathBuf {
        let mut name = part_path.as_os_str().to_owned();
        name.push(".lock");
        PathBuf::from(name)
    }

    /// Для существующего lock-файла возвращает PID и признак устаревания.
    /// Свежий пустой файл может ещё заполняться владельцем.
    pub fn inspect(lock_path: &Path) -> (Option<u32>, bool) {
        let pid = read_lock_pid(lock_path);
        let stale = match pid {
            Some(owner) => !pid_alive(owner),
            None => lock_is_stale(lock_path),
        };
        (pid, stale)
    }

    /// Захватывает блокировку без ожидания.
    ///
    /// Осиротевший lock (PID не жив, либо пустой lock старше
    /// [`LOCK_EMPTY_STALE_AGE`]) удаляется, после чего захват повторяется.
    ///
    /// # Errors
    /// [`LockError::Busy`], если lock держит живой процесс или свежий пустой
    /// файл; [`LockError::Io`] — ошибка файловой системы.
    pub fn acquire(part_path: &Path) -> Result<Self, LockError> {
        Self::acquire_with_timeout(part_path, Duration::ZERO)
    }

    /// Захватывает блокировку, ожидая занятый lock до `timeout`.
    ///
    /// # Errors
    /// Как у [`PartLock::acquire`].
    pub fn acquire_with_timeout(part_path: &Path, timeout: Duration) -> Result<Self, LockError> {
        let lock_path = Self::path_for(part_path);
        let pid = std::process::id();
        let deadline = Instant::now() + timeout;
        let mut orphan_retries = 0u32;
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    if let Err(source) = writeln!(file, "{pid}").and_then(|_| file.sync_all()) {
                        let _ = fs::remove_file(&lock_path);
                        return Err(LockError::Io {
                            path: lock_path,
                            source,
                        });
                    }
                    return Ok(Self {
                        path: lock_path,
                        pid,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    let (owner, stale) = Self::inspect(&lock_path);
                    if stale {
                        orphan_retries += 1;
                        if orphan_retries > 16 {
                            return Err(LockError::Busy {
                                path: lock_path,
                                pid: owner,
                            });
                        }
                        match fs::remove_file(&lock_path) {
                            Ok(()) => {}
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                            Err(source) => {
                                return Err(LockError::Io {
                                    path: lock_path,
                                    source,
                                });
                            }
                        }
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(LockError::Busy {
                            path: lock_path,
                            pid: owner,
                        });
                    }
                    thread::sleep(LOCK_POLL_INTERVAL);
                }
                Err(source) => {
                    return Err(LockError::Io {
                        path: lock_path,
                        source,
                    });
                }
            }
        }
    }

    /// Путь lock-файла.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PartLock {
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

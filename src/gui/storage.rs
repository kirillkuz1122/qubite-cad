//! Автосохранение, список недавних файлов, защита несохранённых правок
//! и методы `QcApp` для этих подсистем.

use super::*;

/// Каталог автосохранений несохранённых деталей:
/// `$XDG_CACHE_HOME/qubite-cad/autosave` или `~/.cache/qubite-cad/autosave`.
pub fn autosave_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("qubite-cad").join("autosave")
}

/// Путь файла автосохранения для детали из `part_path`.
///
/// Для сохранённого файла — сосед `<stem>.autosave.json` (рядом с `part.json`).
/// Для пустого пути (деталь ещё не сохранялась в файл) — фиксированный слот
/// `untitled.autosave.json` в [`autosave_cache_dir`].
pub fn autosave_path_for(part_path: &Path) -> PathBuf {
    if part_path.as_os_str().is_empty() {
        return autosave_cache_dir().join("untitled.autosave.json");
    }
    let stem = part_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("part");
    let dir = part_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    dir.join(format!("{stem}.autosave.json"))
}

/// Нужно ли предлагать восстановление из автосохранения.
///
/// `true`, если `autosave_path` существует и либо новее файла детали
/// `part_path` (сравнение mtime), либо самого файла детали ещё нет. Пустой
/// `part_path` означает несохранённую деталь из кэша. Автосохранение с mtime
/// из будущего (часы сбиты больше чем на минуту) игнорируется.
pub fn should_restore(part_path: &Path, autosave_path: &Path, now: SystemTime) -> bool {
    let Ok(autosave_meta) = fs::metadata(autosave_path) else {
        return false;
    };
    if !autosave_meta.is_file() {
        return false;
    }
    let Ok(autosave_mtime) = autosave_meta.modified() else {
        return false;
    };
    if autosave_mtime > now + Duration::from_secs(60) {
        return false;
    }
    if part_path.as_os_str().is_empty() {
        return true;
    }
    match fs::metadata(part_path) {
        Ok(part_meta) if part_meta.is_file() => match part_meta.modified() {
            Ok(part_mtime) => autosave_mtime > part_mtime,
            Err(_) => true,
        },
        Ok(_) => false,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// Пора ли писать автосохранение.
///
/// Первый аргумент — время последнего изменения (или текущее время проверки),
/// второй — время прошлого автосохранения. Нужны изменения после прошлого
/// автосохранения (`last_change_time > last_autosave_time`) и прошедший
/// интервал не меньше `interval` секунд (значения в секундах от одного начала
/// отсчёта).
pub fn needs_autosave(last_change_time: f64, last_autosave_time: f64, interval: f64) -> bool {
    if !last_change_time.is_finite()
        || !last_autosave_time.is_finite()
        || !interval.is_finite()
        || interval <= 0.0
    {
        return false;
    }
    last_change_time > last_autosave_time && last_change_time - last_autosave_time >= interval
}

fn has_active_face_boss(part: &Part) -> bool {
    part.features[..part.built_count()]
        .iter()
        .any(|f| f.enabled && matches!(f.kind, FeatureKind::FaceSketchBoss(_)))
}

fn has_relative_step(part: &Part) -> bool {
    part.features
        .iter()
        .any(|f| matches!(&f.kind, FeatureKind::Step { path, .. } if Path::new(path).is_relative()))
}

/// Ordinary parts with a broken legacy timeline can still be saved for repair.
/// An active semantic face support, however, must never be published as if
/// the partial inspection mesh were the result. Respect the current rollback.
fn validate_part_for_save(cache: &mut EvalCache, part: &Part) -> Result<(), CadError> {
    if has_active_face_boss(part) {
        cache.evaluate(part).map_err(|error| CadError::InvalidParameter(format!(
            "Файл не изменён: активная история с выступом на грани не построена полностью. Исправьте ошибку или откатите историю. {error}"
        )))?;
    }
    Ok(())
}

/// Rebase all STEP links (including suppressed/future features and their
/// expressions), then check the active model exactly as it will reopen.
pub(super) fn rebase_part_for_save(
    cache: &mut EvalCache,
    part: &mut Part,
    parent: &Path,
) -> Result<(), CadError> {
    if has_active_face_boss(part) && has_relative_step(part) && !parent.is_dir() {
        // A rebased `../original/pad.step` cannot be opened through a directory
        // that does not exist yet. Don't create it for an already-broken model.
        validate_part_for_save(cache, part)?;
        fs::create_dir_all(parent).map_err(|source| CadError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    part.rebase_step_paths(parent);
    validate_part_for_save(cache, part)
}

/// Атомарно пишет деталь в файл автосохранения (JSON, `tmp + fsync + rename`).
/// В детали с выступом на грани относительные STEP-ссылки сохраняют источник,
/// даже если каталог восстановления отличается от каталога модели.
///
/// # Errors
/// [`CadError::InvalidParameter`] — деталь с активным выступом на грани
/// не построена полностью; [`CadError::Json`] — ошибка сериализации;
/// [`CadError::Io`] — ошибка создания каталога или записи файла.
pub fn write_autosave(part: &Part, path: &Path) -> Result<(), CadError> {
    write_autosave_cached(&mut EvalCache::new(), part, path)
}

fn write_autosave_cached(cache: &mut EvalCache, part: &Part, path: &Path) -> Result<(), CadError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut relocated;
    let doc = if part.base_dir.as_deref().unwrap_or_else(|| Path::new(".")) != parent
        && part
            .features
            .iter()
            .any(|f| matches!(f.kind, FeatureKind::FaceSketchBoss(_)))
        && has_relative_step(part)
    {
        relocated = part.clone();
        rebase_part_for_save(cache, &mut relocated, parent)?;
        &relocated
    } else {
        validate_part_for_save(cache, part)?;
        part
    };
    let json = doc.to_json()?;
    fs::create_dir_all(parent).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    atomic::write_bytes(path, json.as_bytes()).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Читает деталь из файла автосохранения.
///
/// # Errors
/// Ошибки чтения/разбора JSON, как у [`Part::from_file`].
pub fn load_autosave(path: &Path) -> Result<Part, CadError> {
    Part::from_file(path)
}

/// Удаляет файл автосохранения; возвращает `true`, если файл действительно
/// был удалён.
pub fn remove_autosave(autosave_path: &Path) -> bool {
    match fs::remove_file(autosave_path) {
        Ok(()) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => false,
    }
}

/// Максимум файлов в списке недавних.
pub const RECENT_FILES_LIMIT: usize = 10;

/// Путь к списку недавних файлов: `~/.config/qubite-cad/recent.json`
/// (с учётом `QUBITE_CAD_CONFIG_DIR`/`QC_CONFIG_DIR`/`XDG_CONFIG_HOME`).
pub fn recent_files_path() -> PathBuf {
    slicer::config_dir().join("recent.json")
}

/// Список недавно открытых/сохранённых файлов (до [`RECENT_FILES_LIMIT`],
/// новые сверху, без дублей). Хранится в JSON `{"version":1,"files":[...]}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFiles {
    path: PathBuf,
    files: Vec<PathBuf>,
}

impl RecentFiles {
    /// Загружает список из `path`; отсутствующий или битый файл — пустой
    /// список. Дубли и лишние записи сверх лимита отбрасываются.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let files = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .map(|value| {
                let array = value.as_array().cloned().or_else(|| {
                    value
                        .get("files")
                        .and_then(serde_json::Value::as_array)
                        .cloned()
                });
                array
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| {
                        item.as_str()
                            .filter(|text| !text.is_empty())
                            .map(PathBuf::from)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut unique = Vec::new();
        for file in files {
            if !unique.contains(&file) {
                unique.push(file);
            }
            if unique.len() == RECENT_FILES_LIMIT {
                break;
            }
        }
        Self {
            path,
            files: unique,
        }
    }

    /// Загружает список из пути по умолчанию [`recent_files_path`].
    pub fn open_default() -> Self {
        Self::load(recent_files_path())
    }

    /// Путь файла списка.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Все сохранённые записи (включая отсутствующие на диске файлы).
    pub fn entries(&self) -> &[PathBuf] {
        &self.files
    }

    /// Только существующие на диске файлы — для показа в меню и на стартовом
    /// экране.
    pub fn existing(&self) -> Vec<PathBuf> {
        self.files
            .iter()
            .filter(|path| path.is_file())
            .cloned()
            .collect()
    }

    /// Добавляет путь в начало списка (дубль переносится наверх, лишние
    /// записи сверх лимита отбрасываются). Возвращает `true`, если путь
    /// непустой.
    pub fn add(&mut self, path: &Path) -> bool {
        if path.as_os_str().is_empty() {
            return false;
        }
        let normalized = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.files.retain(|entry| entry != &normalized);
        self.files.insert(0, normalized);
        self.files.truncate(RECENT_FILES_LIMIT);
        true
    }

    /// Атомарно пишет список в JSON.
    ///
    /// # Errors
    /// [`CadError::Io`] — ошибка каталога/записи; [`CadError::Json`] —
    /// сериализация.
    pub fn save(&self) -> Result<(), CadError> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| CadError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let files: Vec<String> = self
            .files
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        let text = serde_json::to_string_pretty(&serde_json::json!({
            "version": 1,
            "files": files,
        }))
        .map_err(CadError::Json)?;
        atomic::write_bytes(&self.path, text.as_bytes()).map_err(|source| CadError::Io {
            path: self.path.clone(),
            source,
        })
    }
}

/// Добавляет путь в список недавних по умолчанию и сохраняет его.
///
/// # Errors
/// Ошибки записи `recent.json` (см. [`RecentFiles::save`]).
pub fn recent_files_add(path: &Path) -> Result<(), CadError> {
    let mut recent = RecentFiles::open_default();
    recent.add(path);
    recent.save()
}

/// Существующие файлы из списка недавних по умолчанию (новые сверху).
pub fn recent_files_get() -> Vec<PathBuf> {
    RecentFiles::open_default().existing()
}

/// Человекочитаемое время автосохранения (UTC): `YYYY-MM-DD HH:MM UTC`.
pub(crate) fn format_autosave_time(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

/// Гражданская дата по числу дней от 1970-01-01 (алгоритм Говарда Хиннанта).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}
/// Решение пользователя в диалоге несохранённых изменений.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedDecision {
    /// Сохранить текущую деталь и выполнить отложенное действие.
    Save,
    /// Не сохранять и выполнить отложенное действие.
    Discard,
    /// Отменить действие, оставить всё как есть.
    Cancel,
}

/// Отложенное действие, которое ждёт решения о несохранённых правках.
#[derive(Debug, Clone)]
enum PendingAction {
    Open(PathBuf),
    Reload(PathBuf),
    ImportStep(PathBuf),
    CreateTemplate {
        id: String,
        params: BTreeMap<String, f64>,
        variants: BTreeMap<String, String>,
    },
    OpenExample(String),
    NewPart,
    NewEmptyProject,
    NewAssembly,
    Close,
}

impl PendingAction {
    fn verb(&self) -> &'static str {
        match self {
            Self::Open(_) | Self::OpenExample(_) => "открыть",
            Self::Reload(_) => "перезагрузить",
            Self::ImportStep(_) => "импортировать",
            Self::CreateTemplate { .. }
            | Self::NewPart
            | Self::NewEmptyProject
            | Self::NewAssembly => "создать",
            Self::Close => "выйти",
        }
    }
}

/// Запрос действия при наличии несохранённых правок.
#[derive(Debug, Clone)]
pub(crate) struct PendingUnsaved {
    action: PendingAction,
    label: String,
}

/// Предложение восстановления из автосохранения (баннер сверху окна).
#[derive(Debug, Clone)]
pub(crate) struct PendingRestore {
    /// Найденный файл автосохранения.
    autosave_path: PathBuf,
    /// Основной файл детали; `None` — деталь ещё не сохранялась.
    pub(crate) target_path: Option<PathBuf>,
    /// Время записи автосохранения для показа в баннере.
    pub(crate) modified: SystemTime,
}
impl QcApp {
    /// Заголовок окна: имя файла и пометка несохранённых правок.
    pub fn window_title(&self) -> String {
        if self.part.is_none() && self.assembly.is_none() {
            return WINDOW_TITLE.to_string();
        }
        let name = self
            .part_path
            .as_deref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Без имени");
        if self.has_unsaved_changes() {
            format!("Qubite CAD — {name} * (не сохранено)")
        } else {
            format!("Qubite CAD — {name}")
        }
    }

    /// Есть ли несохранённые правки текущей детали.
    pub fn has_unsaved_changes(&self) -> bool {
        (self.part.is_some() || self.assembly.is_some()) && self.unsaved
    }

    /// Описание отложенного действия, ждущего подтверждения из-за
    /// несохранённых правок (`None`, если диалог не показан).
    pub fn pending_unsaved(&self) -> Option<&str> {
        self.pending_unsaved
            .as_ref()
            .map(|pending| pending.label.as_str())
    }

    /// Запрос открыть файл: при несохранённых правках действие откладывается
    /// до [`QcApp::confirm_unsaved`], иначе файл открывается сразу.
    ///
    /// # Errors
    /// Ошибки [`QcApp::load_part`], если открытие выполняется сразу.
    pub fn request_open(&mut self, path: &Path) -> Result<(), CadError> {
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(
                PendingAction::Open(path.to_path_buf()),
                format!("открытие файла «{}»", path.display()),
            );
            return Ok(());
        }
        self.load_part(path)
    }

    pub(super) fn request_reload(&mut self) -> Result<(), CadError> {
        let Some(path) = self.part_path.clone() else {
            return self.fail(CadError::InvalidParameter(
                "сначала сохраните документ перед перечитыванием с диска".into(),
            ));
        };
        let label = format!("перезагрузка файла «{}»", path.display());
        self.request_replacement(PendingAction::Reload(path), label)
    }

    pub(super) fn request_import_step(&mut self, path: PathBuf) -> Result<(), CadError> {
        let label = format!("импорт STEP «{}»", path.display());
        self.request_replacement(PendingAction::ImportStep(path), label)
    }

    pub(super) fn request_template_create(
        &mut self,
        id: String,
        params: BTreeMap<String, f64>,
        variants: BTreeMap<String, String>,
    ) {
        let label = format!("создание из шаблона «{id}»");
        let _ = self.request_replacement(
            PendingAction::CreateTemplate {
                id,
                params,
                variants,
            },
            label,
        );
    }

    fn request_replacement(
        &mut self,
        action: PendingAction,
        label: String,
    ) -> Result<(), CadError> {
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(action, label);
            Ok(())
        } else {
            self.execute_pending(action)
        }
    }

    /// Запрос открыть встроенный пример с той же защитой несохранённого.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] для неизвестного/отсутствующего
    /// примера; иначе — ошибки загрузки файла.
    pub fn request_open_example(&mut self, name: &str) -> Result<(), CadError> {
        if !EXAMPLE_PARTS.contains(&name) {
            return self.fail(CadError::InvalidParameter(format!(
                "неизвестный встроенный пример «{name}»"
            )));
        }
        let Some(path) = example_path(name) else {
            return self.fail(CadError::InvalidParameter(format!(
                "пример «{name}» не найден: нет examples/parts/{name}.json"
            )));
        };
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(
                PendingAction::OpenExample(name.to_string()),
                format!("открытие примера «{name}»"),
            );
            return Ok(());
        }
        self.load_part(&path)
    }

    /// Запрос создать новую деталь: при несохранённых правках ждёт решения.
    ///
    /// # Errors
    /// Ошибки [`QcApp::new_part`], если создание выполняется сразу.
    pub fn request_new_part(&mut self) -> Result<(), CadError> {
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(PendingAction::NewPart, "создание новой детали".to_string());
            return Ok(());
        }
        self.new_part()
    }

    pub(super) fn request_new_assembly(&mut self) -> Result<(), CadError> {
        self.request_replacement(PendingAction::NewAssembly, "создание новой сборки".into())
    }

    pub(super) fn request_new_studio_project(&mut self) {
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(
                PendingAction::NewEmptyProject,
                "создание пустого проекта".into(),
            );
        } else {
            self.clear_studio_project();
        }
    }

    pub(super) fn clear_studio_project(&mut self) {
        self.assembly = None;
        self.part_document = None;
        self.cancel_studio_operation();
        self.part = None;
        self.part_path = None;
        self.last_report = None;
        self.statuses.clear();
        self.failed_at = None;
        self.mesh = None;
        self.face_probe = None;
        self.stats = None;
        self.section_enabled = false;
        self.section_mesh = None;
        self.sketch = None;
        self.plate_clear();
        self.undo_stack.clear();
        self.eval_cache.clear();
        self.camera = Camera::new();
        self.frame_camera = None;
        self.studio.tab = StudioTab::Model;
        self.studio.view = Some(ViewPreset::Iso);
        self.studio.body_selected = false;
        self.studio.picked_point = None;
        self.editor = FeatureEditor::new();
        self.rename_edit = None;
        self.confirm_delete = None;
        self.pending_restore = None;
        self.path_input = "part.json".into();
        self.save_path = "part.json".into();
        self.step_path = "part.step".into();
        self.stl_path = "part.stl".into();
        self.threemf_path = "part.3mf".into();
        self.slice_output = "part.gcode".into();
        self.dialog = Dialog::None;
        self.reset_edit_baseline();
        self.dirty = true;
        self.status = Status::Empty;
    }

    /// Запрос закрыть окно: при несохранённых правках ставит диалог
    /// подтверждения, иначе разрешает выход.
    pub fn request_close(&mut self) {
        if self.close_approved {
            return;
        }
        if self.has_unsaved_changes() {
            self.set_pending_unsaved(PendingAction::Close, "закрытие окна".to_string());
        } else {
            self.close_approved = true;
        }
    }

    /// Выход подтверждён (можно слать `ViewportCommand::Close`).
    pub fn close_approved(&self) -> bool {
        self.close_approved
    }

    fn set_pending_unsaved(&mut self, action: PendingAction, label: String) {
        self.pending_unsaved = Some(PendingUnsaved { action, label });
    }

    /// Принимает решение в диалоге несохранённых изменений. При выборе
    /// сохранения у документа без имени сначала запрашивается путь.
    ///
    /// # Errors
    /// Ошибка сохранения текущей детали или отложенного действия.
    pub fn confirm_unsaved(&mut self, decision: UnsavedDecision) -> Result<(), CadError> {
        let Some(pending) = self.pending_unsaved.take() else {
            return Ok(());
        };
        match decision {
            UnsavedDecision::Cancel => Ok(()),
            UnsavedDecision::Discard => self.execute_pending(pending.action),
            UnsavedDecision::Save => {
                if self.assembly.is_some() {
                    self.pending_unsaved = Some(pending);
                    self.open_save_as();
                    return Ok(());
                }
                let Some(target) = self.part_path.clone() else {
                    self.pending_unsaved = Some(pending);
                    self.open_save_as();
                    return Ok(());
                };
                if let Err(err) = self.save_part(&target) {
                    self.pending_unsaved = Some(pending);
                    return self.fail(err);
                }
                self.execute_pending(pending.action)
            }
        }
    }

    fn execute_pending(&mut self, action: PendingAction) -> Result<(), CadError> {
        match action {
            PendingAction::Open(path) | PendingAction::Reload(path) => self.load_part(&path),
            PendingAction::ImportStep(path) => {
                if let Err(err) = self.import_step_file(&path) {
                    return self.fail(err);
                }
                self.dialog = Dialog::None;
                Ok(())
            }
            PendingAction::CreateTemplate {
                id,
                params,
                variants,
            } => match self.template_create_confirmed(&id, &params, &variants) {
                Ok(paths) => {
                    self.templates.message =
                        Some(format!("Шаблон «{id}» создан: {} частей", paths.len()));
                    self.templates.error = None;
                    self.dialog = Dialog::None;
                    Ok(())
                }
                Err(err) => {
                    self.templates.message = None;
                    self.templates.error = Some(err.clone());
                    self.fail(CadError::InvalidParameter(err))
                }
            },
            PendingAction::OpenExample(name) => {
                let Some(path) = example_path(&name) else {
                    return self.fail(CadError::InvalidParameter(format!(
                        "пример «{name}» не найден: нет examples/parts/{name}.json"
                    )));
                };
                self.load_part(&path)
            }
            PendingAction::NewPart => self.new_part(),
            PendingAction::NewAssembly => self.new_assembly_document(),
            PendingAction::NewEmptyProject => {
                self.clear_studio_project();
                Ok(())
            }
            PendingAction::Close => {
                self.close_approved = true;
                Ok(())
            }
        }
    }

    pub(super) fn open_save_as(&mut self) {
        self.save_as_path = if self.assembly.is_some() || self.part_document.is_some() {
            self.part_path
                .as_deref()
                .unwrap_or_else(|| Path::new("assembly.qcad.json"))
                .with_file_name(if self.assembly.is_some() {
                    "assembly-copy.qcad.json"
                } else {
                    "part-copy.qcad.json"
                })
                .display()
                .to_string()
        } else {
            self.part_path
                .as_ref()
                .map_or_else(|| self.save_path.clone(), |path| path.display().to_string())
        };
        self.save_as_error = None;
        self.overwrite_save_as = None;
        self.dialog = Dialog::SaveAs;
    }

    pub(super) fn save_as_open(&self) -> bool {
        matches!(self.dialog, Dialog::SaveAs | Dialog::OverwriteSaveAs)
    }

    pub(super) fn save_default(&mut self) {
        if self.assembly.is_some() {
            self.open_save_as();
            return;
        }
        if let Some(path) = self.part_path.clone() {
            if let Err(err) = self.save_part(&path) {
                let _ = self.fail(err);
            }
        } else {
            self.open_save_as();
        }
    }

    pub(super) fn submit_save_as(&mut self, overwrite: bool) {
        let target = if overwrite {
            let Some(path) = self.overwrite_save_as.take() else {
                return;
            };
            path
        } else {
            PathBuf::from(self.save_as_path.trim())
        };
        let outcome = if self.assembly.is_some() {
            self.save_assembly_copy(&target).map(|()| true)
        } else if self.part_document.is_some() {
            self.save_project_part(&target).map(|()| true)
        } else {
            self.try_save_as(&target, overwrite)
        };
        match outcome {
            Ok(false) => {} // Для другого существующего файла спрашиваем явно.
            Ok(true) => {
                self.dialog = Dialog::None;
                self.save_as_error = None;
                if let Some(pending) = self.pending_unsaved.take() {
                    let _ = self.execute_pending(pending.action);
                }
            }
            Err(err) => {
                self.save_as_error = Some(err.to_string());
                self.status = Status::Error(err.to_string());
                self.dialog = Dialog::SaveAs;
            }
        }
    }

    fn try_save_as(&mut self, target: &Path, overwrite: bool) -> Result<bool, CadError> {
        if target.as_os_str().is_empty() {
            return Err(CadError::InvalidParameter(
                "путь сохранения part.json пуст".into(),
            ));
        }
        let same_target = self.part_path.clone().filter(|current| {
            current == target
                || (fs::canonicalize(current)
                    .ok()
                    .zip(fs::canonicalize(target).ok())
                    .is_some_and(|(a, b)| a == b))
        });
        if let Some(current) = same_target {
            self.save_part(&current)?;
        } else {
            match fs::symlink_metadata(target) {
                Ok(metadata) if !metadata.file_type().is_file() => {
                    return Err(CadError::InvalidParameter(format!(
                        "путь «{}» не является обычным файлом",
                        target.display()
                    )));
                }
                Ok(_) if !overwrite => {
                    self.overwrite_save_as = Some(target.to_path_buf());
                    self.dialog = Dialog::OverwriteSaveAs;
                    return Ok(false);
                }
                Ok(_) => self.save_part(target)?,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    self.write_saved_part(target, false)?;
                }
                Err(source) => {
                    return Err(CadError::Io {
                        path: target.to_path_buf(),
                        source,
                    });
                }
            }
        }
        Ok(true)
    }

    /// Существующие файлы из списка недавних (новые сверху).
    pub fn recent_files(&self) -> Vec<PathBuf> {
        self.recent.existing()
    }

    /// Все записи списка недавних (включая отсутствующие файлы).
    pub fn recent_files_all(&self) -> &[PathBuf] {
        self.recent.entries()
    }

    /// Подменяет путь хранения списка недавних (для тестов/изоляции).
    pub fn set_recent_path(&mut self, path: PathBuf) {
        self.recent = RecentFiles::load(path);
    }

    /// Запоминает путь в списке недавних и сохраняет его (ошибки не ломают
    /// открытие/сохранение детали).
    pub(crate) fn remember_recent(&mut self, path: &Path) {
        if self.recent.add(path) {
            let _ = self.recent.save();
        }
    }

    /// Заполняет пути экспорта/сохранения по пути `part.json`.
    pub(crate) fn set_paths_for(&mut self, path: &Path) {
        self.path_input = path.display().to_string();
        self.save_path = path.display().to_string();
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("part");
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        self.step_path = dir.join(format!("{stem}.step")).display().to_string();
        self.stl_path = dir.join(format!("{stem}.stl")).display().to_string();
        self.threemf_path = dir.join(format!("{stem}.3mf")).display().to_string();
        self.slice_output = dir.join(format!("{stem}.gcode")).display().to_string();
    }

    /// Проверяет автосохранение рядом с открытым файлом и ставит баннер.
    pub(crate) fn check_restore_for(&mut self, part_path: &Path) {
        let autosave_path = autosave_path_for(part_path);
        if !should_restore(part_path, &autosave_path, SystemTime::now()) {
            return;
        }
        if let Ok(meta) = fs::metadata(&autosave_path)
            && let Ok(modified) = meta.modified()
        {
            self.pending_restore = Some(PendingRestore {
                autosave_path,
                target_path: Some(part_path.to_path_buf()),
                modified,
            });
        }
    }

    /// Проверяет автосохранение несохранённой детали в кэше (при старте).
    pub(crate) fn check_untitled_autosave(&mut self) {
        let autosave_path = autosave_path_for(Path::new(""));
        if !should_restore(Path::new(""), &autosave_path, SystemTime::now()) {
            return;
        }
        if let Ok(meta) = fs::metadata(&autosave_path)
            && let Ok(modified) = meta.modified()
        {
            self.pending_restore = Some(PendingRestore {
                autosave_path,
                target_path: None,
                modified,
            });
        }
    }
}

impl QcApp {
    /// Синхронизирует заголовок нативного окна с [`QcApp::window_title`].
    pub(crate) fn sync_window_title(&mut self, ctx: &egui::Context) {
        let title = self.window_title();
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    /// Перехватывает запрос закрытия окна при несохранённых правках.
    pub(crate) fn handle_close_request(&mut self, ctx: &egui::Context) {
        if self.close_approved {
            return;
        }
        let requested = ctx.input(|input| input.viewport().close_requested());
        if !requested {
            return;
        }
        if self.pending_unsaved.is_some() || self.has_unsaved_changes() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.pending_unsaved.is_none() {
                self.request_close();
            }
        }
    }

    /// Отправляет `Close`, когда выход подтверждён, ровно один раз.
    pub(crate) fn flush_close(&mut self, ctx: &egui::Context) {
        if self.close_approved && !self.close_sent {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            self.close_sent = true;
        }
    }

    /// Модальное окно подтверждения несохранённых изменений.
    pub(crate) fn unsaved_dialog_ui(&mut self, ctx: &egui::Context) -> Option<UnsavedDecision> {
        let pending = self.pending_unsaved.as_ref()?;
        let label = pending.label.clone();
        let verb = pending.action.verb();
        let part_name = self
            .part
            .as_ref()
            .map(|part| part.name.clone())
            .or_else(|| {
                self.assembly
                    .as_ref()
                    .map(|assembly| assembly.document().name().to_string())
            })
            .unwrap_or_else(|| "Деталь".to_string());
        let mut decision = None;
        egui::Window::new("Несохранённые изменения")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(440.0);
                ui.label(format!("Документ «{part_name}» изменён."));
                ui.label(format!("Сохранить изменения перед действием «{label}»?"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(format!("Сохранить и {verb}")).clicked() {
                        decision = Some(UnsavedDecision::Save);
                    }
                    if ui.button("Не сохранять").clicked() {
                        decision = Some(UnsavedDecision::Discard);
                    }
                    if ui.button("Отмена").clicked() {
                        decision = Some(UnsavedDecision::Cancel);
                    }
                });
            });
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            decision = Some(UnsavedDecision::Cancel);
        }
        decision
    }
}

impl QcApp {
    /// Проверяет, не пора ли записать автосохранение текущей детали.
    pub(crate) fn poll_autosave(&mut self) {
        if self.part.is_none()
            || self.part_document.is_some()
            || self.change_seq == self.autosaved_seq
        {
            return;
        }
        let now = self.now_secs();
        let check_time = now.max(self.last_change_time);
        if !needs_autosave(check_time, self.last_autosave_time, AUTOSAVE_INTERVAL_SECS) {
            return;
        }
        let path = match &self.part_path {
            Some(part_path) => autosave_path_for(part_path),
            None => autosave_path_for(Path::new("")),
        };
        let result = match self.part.as_ref() {
            Some(part) => write_autosave_cached(&mut self.eval_cache, part, &path),
            None => return,
        };
        self.last_autosave_time = now;
        match result {
            Ok(()) => {
                self.autosaved_seq = self.change_seq;
            }
            Err(err) => {
                self.status = Status::Error(format!("автосохранение не удалось: {err}"));
            }
        }
    }

    /// Восстанавливает деталь из найденного автосохранения: путь остаётся
    /// основным файлом, деталь помечается изменённой.
    pub(crate) fn restore_pending_autosave(&mut self) {
        let Some(banner) = self.pending_restore.take() else {
            return;
        };
        let part = match load_autosave(&banner.autosave_path) {
            Ok(part) => part,
            Err(err) => {
                self.status =
                    Status::Error(format!("не удалось восстановить автосохранение: {err}"));
                self.pending_restore = Some(banner);
                return;
            }
        };
        if let Err(err) = self.load_part_with(part) {
            self.status = Status::Error(err.to_string());
            return;
        }
        if let Some(target) = &banner.target_path {
            self.set_paths_for(target);
            self.part_path = Some(target.clone());
        } else {
            self.part_path = None;
        }
        self.mark_changed();
        let note = banner
            .target_path
            .as_ref()
            .map(|path| format!("; Ctrl+S сохранит в {}", path.display()))
            .unwrap_or_default();
        self.status = Status::Ok(format!(
            "Восстановлено из автосохранения от {}{note}",
            format_autosave_time(banner.modified)
        ));
    }

    /// Удаляет найденное автосохранение и закрывает баннер.
    pub(crate) fn discard_pending_autosave(&mut self) {
        let Some(banner) = self.pending_restore.take() else {
            return;
        };
        let removed = remove_autosave(&banner.autosave_path);
        self.status = Status::Ok(if removed {
            "Автосохранение удалено".to_string()
        } else {
            "Автосохранение уже отсутствует".to_string()
        });
    }
}

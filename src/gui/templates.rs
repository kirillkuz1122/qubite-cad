//! Окно «Шаблоны»: карточки шаблонов, параметры/переключатели,
//! создание и отправка шаблона на плиту.

use super::*;

/// Поле числового параметра шаблона на карточке окна «Шаблоны».
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateParamField {
    /// Имя параметра в `template.json` (`length`, `wall`, …).
    pub name: String,
    /// Подпись для человека из `param_specs` (может быть пустой).
    pub label: String,
    /// Значение по умолчанию из `template.json`.
    pub default: f64,
    /// Минимальное допустимое значение (`None` — без границы).
    pub min: Option<f64>,
    /// Максимальное допустимое значение (`None` — без границы).
    pub max: Option<f64>,
    /// Шаг для поля ввода.
    pub step: f64,
    /// Требуется целое значение.
    pub integer: bool,
}

/// Переключатель шаблона (`variant`) на карточке окна «Шаблоны».
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateVariantField {
    /// Имя переключателя (`variant`).
    pub name: String,
    /// Допустимые значения (`magnet`, `plain`, `screw`).
    pub options: Vec<String>,
    /// Значение по умолчанию.
    pub default: String,
}

/// Карточка шаблона печати для окна «Шаблоны».
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateCard {
    /// Машинное имя шаблона (`enclosure`, `gridfinity-box`).
    pub name: String,
    /// Название для человека (`title`).
    pub title: String,
    /// Тип генератора (`enclosure`, `gridfinity`).
    pub kind: String,
    /// Краткое описание: `title` и описания частей (`parts[].note`).
    pub description: String,
    /// Выходные файлы частей (`body.json`, `lid.json`, …).
    pub parts: Vec<String>,
    /// Числовые параметры с дефолтами и диапазонами.
    pub params: Vec<TemplateParamField>,
    /// Строковые переключатели.
    pub variants: Vec<TemplateVariantField>,
}

impl TemplateCard {
    /// Собирает карточку из разобранного `template.json`.
    fn from_def(def: &template::TemplateDef) -> Self {
        let parts_text = def
            .parts
            .iter()
            .map(|part| {
                if part.note.is_empty() {
                    part.file.clone()
                } else {
                    format!("{} — {}", part.file, part.note)
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        let description = if parts_text.is_empty() {
            def.title.clone()
        } else {
            format!("{}: {}", def.title, parts_text)
        };
        let params = def
            .parameters
            .iter()
            .map(|(name, default)| {
                let spec = def.param_specs.get(name);
                TemplateParamField {
                    name: name.clone(),
                    label: spec.map(|spec| spec.label.clone()).unwrap_or_default(),
                    default: *default,
                    min: spec.map(|spec| spec.min),
                    max: spec.map(|spec| spec.max),
                    step: spec
                        .map(|spec| if spec.step > 0.0 { spec.step } else { 1.0 })
                        .unwrap_or(1.0),
                    integer: spec.map(|spec| spec.integer).unwrap_or(false),
                }
            })
            .collect();
        let variants = def
            .variants
            .iter()
            .map(|(name, spec)| TemplateVariantField {
                name: name.clone(),
                options: spec.options.clone(),
                default: spec.default.clone(),
            })
            .collect();
        Self {
            name: def.name.clone(),
            title: def.title.clone(),
            kind: def.kind.as_str().to_string(),
            description,
            parts: def.parts.iter().map(|part| part.file.clone()).collect(),
            params,
            variants,
        }
    }
}

/// Запрос из карточки шаблона: имя, параметры и переключатели.
pub(crate) type TemplateRequest = (String, BTreeMap<String, f64>, BTreeMap<String, String>);

/// Состояние окна «Шаблоны»: карточки и введённые значения полей.
#[derive(Debug, Default)]
pub(crate) struct TemplatesPanelState {
    pub(crate) cards: Vec<TemplateCard>,
    /// Значения числовых полей по имени шаблона и имени параметра.
    pub(crate) values: BTreeMap<String, BTreeMap<String, f64>>,
    /// Выбранные переключатели по имени шаблона и имени переключателя.
    pub(crate) variant_pick: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) loaded: bool,
    pub(crate) error: Option<String>,
    pub(crate) message: Option<String>,
}
impl QcApp {
    // ---- Шаблоны печати: карточки, создание, отправка на плиту ----

    /// Каталог шаблонов: переопределённый или `examples/templates` как `qc template`.
    fn resolve_templates_root(&self) -> Result<PathBuf, String> {
        match &self.templates_dir {
            Some(dir) => Ok(dir.clone()),
            None => template::resolve_catalog_dir(None).map_err(|err| err.to_string()),
        }
    }

    /// Переопределяет каталог шаблонов (для тестов).
    pub fn set_templates_directory(&mut self, dir: PathBuf) {
        self.templates_dir = Some(dir);
        self.templates.loaded = false;
        self.templates.cards.clear();
    }

    /// Переопределяет корневой каталог раскрытия шаблонов (по умолчанию temp).
    pub fn set_template_output_dir(&mut self, dir: PathBuf) {
        self.template_output_dir = dir;
    }

    /// Показывает окно «Шаблоны» (для тестов: загружает каталог и открывает окно).
    pub fn open_templates_dialog(&mut self) {
        let _ = self.templates_list();
        self.templates.message = None;
        self.dialog = Dialog::Templates;
    }

    /// Список карточек шаблонов из каталога (окно «Шаблоны» и тесты).
    ///
    /// Значения полей ввода инициализируются дефолтами из `template.json`.
    pub fn templates_list(&mut self) -> Result<Vec<TemplateCard>, String> {
        let root = self.resolve_templates_root()?;
        let catalog = Catalog::load(&root).map_err(|err| err.to_string())?;
        let cards: Vec<TemplateCard> = catalog
            .entries()
            .iter()
            .map(|entry| TemplateCard::from_def(&entry.def))
            .collect();
        if cards.is_empty() && !catalog.warnings.is_empty() {
            self.templates.error = Some(format!(
                "каталог шаблонов пуст: {}",
                catalog.warnings.join("; ")
            ));
        }
        let mut values: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        let mut variant_pick: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for card in &cards {
            let entry = values.entry(card.name.clone()).or_default();
            for param in &card.params {
                entry.entry(param.name.clone()).or_insert(param.default);
            }
            let picks = variant_pick.entry(card.name.clone()).or_default();
            for variant in &card.variants {
                picks
                    .entry(variant.name.clone())
                    .or_insert_with(|| variant.default.clone());
            }
        }
        self.templates.cards = cards.clone();
        self.templates.values = values;
        self.templates.variant_pick = variant_pick;
        self.templates.loaded = true;
        self.templates.error = None;
        Ok(cards)
    }

    /// Раскрывает шаблон в отдельный каталог под `template_output_dir`.
    ///
    /// # Errors
    /// Каталог шаблонов не найден, шаблона с именем `id` нет, параметр вне
    /// диапазона или часть не строится — `Err` без изменения детали и плиты.
    fn expand_template_to_temp(
        &self,
        id: &str,
        params: &BTreeMap<String, f64>,
        variants: &BTreeMap<String, String>,
    ) -> Result<Vec<PathBuf>, String> {
        let root = self.resolve_templates_root()?;
        let catalog = Catalog::load(&root).map_err(|err| err.to_string())?;
        let entry = catalog.get(id).ok_or_else(|| {
            let known = catalog
                .entries()
                .iter()
                .map(|entry| entry.def.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "шаблон «{id}» не найден; известные: {}",
                if known.is_empty() {
                    "—".to_string()
                } else {
                    known
                }
            )
        })?;
        let out = self.fresh_template_dir(&entry.def.name);
        let expanded = template::expand_to_dir(&entry.def, params, variants, &out)
            .map_err(|err| err.to_string())?;
        Ok(expanded
            .parts
            .iter()
            .map(|part| part.path.clone())
            .collect())
    }

    /// Уникальный подкаталог раскрытия: `<имя>-<pid>-<счётчик>-<наносек>`.
    fn fresh_template_dir(&self, name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = self
            .template_output_dir
            .join(format!("{name}-{}-{counter}-{nanos}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// Раскрывает шаблон в temp-каталог и открывает первую часть (body) как
    /// текущую деталь. Возвращает пути всех созданных частей.
    ///
    /// # Errors
    /// Несохранённые правки, неизвестный шаблон, параметр вне диапазона
    /// или нестроящаяся часть — `Err`; состояние детали и плиты не меняется.
    pub fn template_create(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
    ) -> Result<Vec<PathBuf>, String> {
        self.template_create_with(id, params, &BTreeMap::new())
    }

    /// [template_create] с явными переключателями (`variant`).
    pub fn template_create_with(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
        variants: &BTreeMap<String, String>,
    ) -> Result<Vec<PathBuf>, String> {
        if self.has_unsaved_changes() {
            return Err("сначала сохраните текущую деталь".into());
        }
        self.template_create_confirmed(id, params, variants)
    }

    pub(super) fn template_create_confirmed(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
        variants: &BTreeMap<String, String>,
    ) -> Result<Vec<PathBuf>, String> {
        let paths = self.expand_template_to_temp(id, params, variants)?;
        if let Some(first) = paths.first() {
            self.load_part(first).map_err(|err| err.to_string())?;
        }
        Ok(paths)
    }

    /// Раскрывает шаблон и кладёт все его части на плиту
    /// (`plate_add` + автораскладка). Текущая деталь не меняется.
    ///
    /// # Errors
    /// Неизвестный шаблон или параметр вне диапазона — `Err` без изменения
    /// детали и плиты.
    pub fn template_plate_add(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
    ) -> Result<Vec<PathBuf>, String> {
        self.template_plate_add_with(id, params, &BTreeMap::new())
    }

    /// [template_plate_add] с явными переключателями (`variant`).
    pub fn template_plate_add_with(
        &mut self,
        id: &str,
        params: &BTreeMap<String, f64>,
        variants: &BTreeMap<String, String>,
    ) -> Result<Vec<PathBuf>, String> {
        let paths = self.expand_template_to_temp(id, params, variants)?;
        for path in &paths {
            self.plate_add(path)?;
        }
        self.plate_auto_layout()?;
        Ok(paths)
    }
}

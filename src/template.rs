//! Каталог параметрических шаблонов для печати и раскрытие их в `part.json`.
//!
//! Шаблон — каталог `examples/templates/<name>/` с `template.json`
//! (параметры, диапазоны, переключатели, части, профиль печати, эталонные
//! объёмы) и `README.md`. Генераторы геометрии живут в этом модуле
//! ([`TemplateKind::Enclosure`], [`TemplateKind::Gridfinity`]): в
//! `template.json` нет исполняемого кода, только числа и допустимые границы,
//! поэтому раскрытие детерминировано — одинаковые параметры дают побайтово
//! одинаковые `part.json`.
//!
//! Части — обычные `Part` схемы v2 (`schema_version: 2`, `id` фич `1..n`),
//! поэтому после раскрытия их понимают `qc build`, `qc info`, `qc plate`, GUI
//! и MCP. Изделие из двух деталей (корпус + крышка) — это два `part.json`, а
//! не одно тело с двумя оболочками.
//!
//! # Ограничения доступных фич
//!
//! В схеме v2 нет `loft`, поэтому профиль ножки Gridfinity (две фаски 45°)
//! приближается набором ступеней-выдавливаний по 0.2–0.54 мм; боковые
//! поверхности ступеней дают объём в пределах ~1 % от точного усечённого
//! профиля. Юбка-стек (`lip`) Gridfinity не строится: без `loft` её профиль
//! (0.7 + 1.8 + 1.9 мм) не выразить, поэтому высота бокса — ровно `7·u` мм.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::CadError;
use crate::part::{Feature, FeatureKind, Mode, Part, Profile, SCHEMA_VERSION, UNITS_MM};

/// Версия схемы `template.json`, которую понимает этот модуль.
pub const TEMPLATE_VERSION: u32 = 1;

/// Плотность PLA по умолчанию, г/см³.
pub const PLA_DENSITY: f64 = 1.24;

/// Грубая производительность слайсера для оценки времени, мм³/с.
pub const SLICE_RATE_MM3_S: f64 = 8.5;

/// Постоянная добавка на подготовку печати, мин.
pub const PRINT_OVERHEAD_MIN: f64 = 8.0;

/// Допуск проверки эталонных объёмов в `template check` и тестах, %.
pub const VOLUME_TOLERANCE_PERCENT: f64 = 5.0;

/// Тип генератора геометрии шаблона.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateKind {
    /// Корпус электроники и крышка под винты M2/M3.
    Enclosure,
    /// Бокс Gridfinity `nx × ny` ячеек, высота `units_z` юнитов по 7 мм.
    Gridfinity,
}

impl TemplateKind {
    /// Машинное имя типа.
    pub fn as_str(self) -> &'static str {
        match self {
            TemplateKind::Enclosure => "enclosure",
            TemplateKind::Gridfinity => "gridfinity",
        }
    }
}

/// Спецификация числового параметра: границы, шаг и подпись.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    /// Минимальное допустимое значение.
    pub min: f64,
    /// Максимальное допустимое значение.
    pub max: f64,
    /// Шаг для GUI (0 — не проверять).
    #[serde(default)]
    pub step: f64,
    /// Подпись для человека.
    #[serde(default)]
    pub label: String,
    /// Требуется целое значение.
    #[serde(default)]
    pub integer: bool,
}

/// Строковый переключатель шаблона (`variant`: `magnet|plain|screw`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariantSpec {
    /// Допустимые значения.
    pub options: Vec<String>,
    /// Значение по умолчанию.
    pub default: String,
}

/// Профиль печати шаблона.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrintProfile {
    /// Материал (`PLA`, `PETG`).
    #[serde(default = "default_material")]
    pub material: String,
    /// Плотность материала, г/см³.
    #[serde(default = "default_density")]
    pub density_g_cm3: f64,
    /// Диаметр сопла, мм.
    #[serde(default = "default_nozzle")]
    pub nozzle: f64,
    /// Высота слоя, мм.
    #[serde(default = "default_layer")]
    pub layer: f64,
    /// Число периметров.
    #[serde(default = "default_perimeters")]
    pub perimeters: u32,
    /// Заполнение, доля 0..1.
    #[serde(default = "default_infill")]
    pub infill: f64,
    /// Нужны ли поддержки.
    #[serde(default)]
    pub supports: bool,
    /// Размер стола `[X, Y, Z]`, мм.
    #[serde(default = "default_bed")]
    pub bed: [f64; 3],
    /// Зазор между частями на столе, мм.
    #[serde(default = "default_gap")]
    pub gap: f64,
}

fn default_material() -> String {
    "PLA".to_string()
}

fn default_density() -> f64 {
    PLA_DENSITY
}

fn default_nozzle() -> f64 {
    0.4
}

fn default_layer() -> f64 {
    0.2
}

fn default_perimeters() -> u32 {
    3
}

fn default_infill() -> f64 {
    0.15
}

fn default_bed() -> [f64; 3] {
    [250.0, 210.0, 210.0]
}

fn default_gap() -> f64 {
    5.0
}

impl Default for PrintProfile {
    fn default() -> Self {
        Self {
            material: default_material(),
            density_g_cm3: default_density(),
            nozzle: default_nozzle(),
            layer: default_layer(),
            perimeters: default_perimeters(),
            infill: default_infill(),
            supports: false,
            bed: default_bed(),
            gap: default_gap(),
        }
    }
}

/// Ожидаемые объёмы частей при параметрах по умолчанию, мм³.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// Объёмы по `id` части (`body`, `lid`, `box`).
    #[serde(default)]
    pub volumes_mm3: BTreeMap<String, f64>,
}

/// Описание одной печатной части шаблона.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartSpec {
    /// Уникальный `id` части в рамках шаблона.
    pub id: String,
    /// Имя выходного файла (`body.json`, `lid.json`, `box.json`).
    pub file: String,
    /// Краткое описание для человека.
    #[serde(default)]
    pub note: String,
}

/// Содержимое `template.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateDef {
    /// Версия схемы шаблона (1).
    pub template_version: u32,
    /// Машинное имя (`enclosure`, `gridfinity-box`).
    pub name: String,
    /// Название для человека.
    #[serde(default)]
    pub title: String,
    /// Тип генератора геометрии.
    pub kind: TemplateKind,
    /// Единицы измерения (только `mm`).
    #[serde(default = "default_units_field")]
    pub units: String,
    /// Значения параметров по умолчанию.
    #[serde(default)]
    pub parameters: BTreeMap<String, f64>,
    /// Допустимые диапазоны параметров.
    #[serde(default)]
    pub param_specs: BTreeMap<String, ParamSpec>,
    /// Строковые переключатели (`variant`).
    #[serde(default)]
    pub variants: BTreeMap<String, VariantSpec>,
    /// Печатные части в порядке вывода.
    #[serde(default)]
    pub parts: Vec<PartSpec>,
    /// Профиль печати по умолчанию.
    #[serde(default)]
    pub print: PrintProfile,
    /// Эталонные объёмы частей при параметрах по умолчанию.
    #[serde(default)]
    pub expect: Expect,
    /// Теги для поиска (`enclosure`, `gridfinity`, `box`).
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_units_field() -> String {
    UNITS_MM.to_string()
}

/// Ошибка разбора/раскрытия шаблона с путём к полю (`parameters.length`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    /// Путь к параметру/полю.
    pub path: String,
    /// Человекочитаемое сообщение.
    pub message: String,
}

impl std::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for TemplateError {}

fn err(path: impl Into<String>, message: impl Into<String>) -> TemplateError {
    TemplateError {
        path: path.into(),
        message: message.into(),
    }
}

/// Итоговые параметры и выбранные переключатели после подстановки.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// Числовые параметры (default + переопределения).
    pub params: BTreeMap<String, f64>,
    /// Строковые переключатели (default + переопределения).
    pub variants: BTreeMap<String, String>,
}

impl Resolved {
    /// Число параметров.
    pub fn get(&self, key: &str) -> f64 {
        self.params[key]
    }
}

/// Обязательные числовые параметры каждого генератора.
fn required_params(kind: TemplateKind) -> &'static [&'static str] {
    match kind {
        TemplateKind::Enclosure => &[
            "length",
            "width",
            "height",
            "wall",
            "base_thickness",
            "corner_radius",
            "lid_thickness",
            "lip_height",
            "lid_clearance",
            "screw_diameter",
            "boss_inset",
            "board_length",
            "board_width",
            "board_thickness",
            "standoff_height",
            "standoffs",
            "board_screw_diameter",
            "usb_slot",
            "usb_width",
            "usb_height",
            "usb_z",
            "dc_jack",
            "dc_diameter",
            "dc_z",
            "vent_holes",
            "vent_diameter",
            "vent_pitch",
            "vent_rows",
            "vent_cols",
        ],
        TemplateKind::Gridfinity => &[
            "nx",
            "ny",
            "units_z",
            "wall",
            "floor",
            "magnet_diameter",
            "magnet_depth",
            "magnet_offset",
            "screw_diameter",
            "screw_depth",
        ],
    }
}

/// Подставляет параметры и переключатели, проверяет границы и ограничения.
///
/// # Errors
/// [`TemplateError`] с путём `parameters.<name>` или `variants.<name>`.
pub fn resolve(
    def: &TemplateDef,
    param_overrides: &BTreeMap<String, f64>,
    variant_overrides: &BTreeMap<String, String>,
) -> Result<Resolved, TemplateError> {
    if def.template_version != TEMPLATE_VERSION {
        return Err(err(
            "template_version",
            format!(
                "поддерживается версия {TEMPLATE_VERSION}, получено {}",
                def.template_version
            ),
        ));
    }
    if def.units != UNITS_MM {
        return Err(err(
            "units",
            format!(
                "поддерживаются только «{UNITS_MM}», получено «{}»",
                def.units
            ),
        ));
    }

    let mut params = def.parameters.clone();
    for key in param_overrides.keys() {
        if !params.contains_key(key) {
            return Err(err(
                format!("parameters.{key}"),
                format!(
                    "неизвестный параметр; известные: {}",
                    params.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
            ));
        }
    }

    let mut variants = BTreeMap::new();
    for (key, spec) in &def.variants {
        if !spec.options.contains(&spec.default) {
            return Err(err(
                format!("variants.{key}.default"),
                format!(
                    "значение по умолчанию «{}» не входит в options {:?}",
                    spec.default, spec.options
                ),
            ));
        }
        variants.insert(key.clone(), spec.default.clone());
    }
    for (key, value) in variant_overrides {
        let Some(spec) = def.variants.get(key) else {
            return Err(err(
                format!("variants.{key}"),
                format!(
                    "неизвестный переключатель; известные: {}",
                    def.variants.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
            ));
        };
        if !spec.options.contains(value) {
            return Err(err(
                format!("variants.{key}"),
                format!(
                    "значение «{value}» не поддерживается (допустимо: {})",
                    spec.options.join(", ")
                ),
            ));
        }
        variants.insert(key.clone(), value.clone());
    }

    for (key, value) in param_overrides {
        params.insert(key.clone(), *value);
    }

    for key in required_params(def.kind) {
        if !params.contains_key(*key) {
            return Err(err(
                format!("parameters.{key}"),
                "обязательный параметр отсутствует в template.json",
            ));
        }
    }

    for (key, value) in &params {
        if !value.is_finite() {
            return Err(err(
                format!("parameters.{key}"),
                format!("ожидается конечное число, получено {value}"),
            ));
        }
        if let Some(spec) = def.param_specs.get(key) {
            if *value < spec.min - 1e-9 || *value > spec.max + 1e-9 {
                return Err(err(
                    format!("parameters.{key}"),
                    format!("значение {value} вне диапазона {}..={}", spec.min, spec.max),
                ));
            }
            if spec.integer && (value.fract().abs() > 1e-9) {
                return Err(err(
                    format!("parameters.{key}"),
                    format!("ожидается целое число, получено {value}"),
                ));
            }
        }
    }

    match def.kind {
        TemplateKind::Enclosure => validate_enclosure(&params)?,
        TemplateKind::Gridfinity => validate_gridfinity(&params, &variants)?,
    }

    Ok(Resolved { params, variants })
}

fn validate_enclosure(p: &BTreeMap<String, f64>) -> Result<(), TemplateError> {
    let g = |k: &str| p[k];
    let length = g("length");
    let width = g("width");
    let height = g("height");
    let wall = g("wall");
    let bottom = g("base_thickness");
    let corner = g("corner_radius");
    let lid_t = g("lid_thickness");
    let lip_h = g("lip_height");
    let clear = g("lid_clearance");
    let screw = g("screw_diameter");
    let inset = g("boss_inset");
    let board_l = g("board_length");
    let board_w = g("board_width");
    let board_t = g("board_thickness");
    let standoff_h = g("standoff_height");
    let standoffs = g("standoffs");
    let board_screw = g("board_screw_diameter");
    let usb_slot = g("usb_slot");
    let usb_w = g("usb_width");
    let usb_h = g("usb_height");
    let usb_z = g("usb_z");
    let dc_jack = g("dc_jack");
    let dc_d = g("dc_diameter");
    let dc_z = g("dc_z");
    let vent_on = g("vent_holes");
    let vent_d = g("vent_diameter");
    let vent_pitch = g("vent_pitch");
    let vent_rows = g("vent_rows");
    let vent_cols = g("vent_cols");

    if !(screw == 2.0 || screw == 3.0) {
        return Err(err(
            "parameters.screw_diameter",
            format!("поддерживаются винты M2 (2.0) и M3 (3.0), получено {screw}"),
        ));
    }
    if !(board_screw == 2.0 || board_screw == 3.0) {
        return Err(err(
            "parameters.board_screw_diameter",
            format!("поддерживаются винты платы M2 и M3, получено {board_screw}"),
        ));
    }
    if !(standoffs == 0.0 || standoffs == 4.0) {
        return Err(err(
            "parameters.standoffs",
            format!("число стоек платы: 0 (без стоек) или 4 (по углам), получено {standoffs}"),
        ));
    }
    if !(usb_slot == 0.0 || usb_slot == 1.0) {
        return Err(err(
            "parameters.usb_slot",
            format!("паз USB: 0 (нет) или 1 (есть), получено {usb_slot}"),
        ));
    }
    if !(dc_jack == 0.0 || dc_jack == 1.0) {
        return Err(err(
            "parameters.dc_jack",
            format!("гнездо DC: 0 (нет) или 1 (есть), получено {dc_jack}"),
        ));
    }
    if !(vent_on == 0.0 || vent_on == 1.0) {
        return Err(err(
            "parameters.vent_holes",
            format!("вентиляция: 0 (нет) или 1 (сетка), получено {vent_on}"),
        ));
    }
    if !(0.15..=0.35).contains(&clear) {
        return Err(err(
            "parameters.lid_clearance",
            format!("зазор юбки должен быть 0.15..=0.35 мм, получено {clear}"),
        ));
    }
    let min_lw = length.min(width);
    if 2.0 * (wall + clear) >= min_lw {
        return Err(err(
            "parameters.wall",
            format!("стенка {wall} не оставляет места внутри габарита {length}×{width}"),
        ));
    }
    if corner >= min_lw / 4.0 {
        return Err(err(
            "parameters.corner_radius",
            format!(
                "радиус угла {corner} должен быть меньше min(length,width)/4 = {}",
                min_lw / 4.0
            ),
        ));
    }
    if bottom + 2.0 >= height {
        return Err(err(
            "parameters.base_thickness",
            format!("дно {bottom} не оставляет высоты в корпусе {height}"),
        ));
    }
    let clear_r = (screw + 0.4) / 2.0;
    if inset <= 2.0 * wall + clear + clear_r + 0.2 {
        return Err(err(
            "parameters.boss_inset",
            format!(
                "отступ бобы {inset} слишком мал: проход под винт упирается в юбку крышки (нужно > {:.2})",
                2.0 * wall + clear + clear_r + 0.2
            ),
        ));
    }

    let boss_d = 2.0 * screw + 1.0;
    let boss_r = boss_d / 2.0;
    let boss_x = length / 2.0 - inset;
    let boss_y = width / 2.0 - inset;
    if boss_x <= boss_r || boss_y <= boss_r {
        return Err(err(
            "parameters.boss_inset",
            "бобы под винты крышки не помещаются в корпус",
        ));
    }

    if standoffs == 4.0 {
        if standoff_h + board_t + 1.0 >= height - bottom {
            return Err(err(
                "parameters.standoff_height",
                format!(
                    "стойка {standoff_h} с платой {board_t} не помещается в корпус высотой {height}"
                ),
            ));
        }
        let hole_dx = board_l - 8.0;
        let hole_dy = board_w - 8.0;
        if hole_dx <= 0.0 || hole_dy <= 0.0 {
            return Err(err(
                "parameters.board_length",
                "плата слишком мала: межцентровые расстояния стоек должны быть > 0",
            ));
        }
        if hole_dx + 2.0 * board_screw >= length - 2.0 * wall
            || hole_dy + 2.0 * board_screw >= width - 2.0 * wall
        {
            return Err(err(
                "parameters.board_length",
                format!(
                    "стойки платы {hole_dx}×{hole_dy} не помещаются во внутренний габарит {}×{}",
                    length - 2.0 * wall,
                    width - 2.0 * wall
                ),
            ));
        }
        let dx = boss_x - hole_dx / 2.0;
        let dy = boss_y - hole_dy / 2.0;
        let distance = dx.hypot(dy);
        let need = boss_r + board_screw + 0.6;
        if distance < need {
            return Err(err(
                "parameters.board_length",
                format!(
                    "стойка платы и боба винта крышки пересекаются: между осями {distance:.2} мм < {need:.2}"
                ),
            ));
        }
    }

    if vent_on == 1.0 && vent_rows > 0.0 && vent_cols > 0.0 {
        let inner_half_x = (length / 2.0 - wall).max(0.0);
        let inner_half_y = (width / 2.0 - wall).max(0.0);
        let half_x = (vent_cols - 1.0) / 2.0 * vent_pitch + vent_d / 2.0;
        let half_y = (vent_rows - 1.0) / 2.0 * vent_pitch + vent_d / 2.0;
        if half_x >= inner_half_x - 0.4 || half_y >= inner_half_y - 0.4 {
            return Err(err(
                "parameters.vent_cols",
                "сетка вентиляции выходит за внутреннюю полость дна",
            ));
        }
        if standoffs == 4.0 {
            let hole_dx = board_l - 8.0;
            let hole_dy = board_w - 8.0;
            let vent_r = vent_d / 2.0;
            for i in 0..vent_cols as usize {
                for j in 0..vent_rows as usize {
                    let x = (i as f64 - (vent_cols - 1.0) / 2.0) * vent_pitch;
                    let y = (j as f64 - (vent_rows - 1.0) / 2.0) * vent_pitch;
                    for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        let dx = x - sx * hole_dx / 2.0;
                        let dy = y - sy * hole_dy / 2.0;
                        if dx.hypot(dy) < vent_r + board_screw + 0.5 {
                            return Err(err(
                                "parameters.vent_cols",
                                "сетка вентиляции пересекает стойки платы",
                            ));
                        }
                    }
                }
            }
        }
    }

    if usb_slot == 1.0 {
        if usb_w >= length - 2.0 * wall - 1.0 {
            return Err(err(
                "parameters.usb_width",
                "паз USB шире внутренней полости корпуса",
            ));
        }
        if usb_z < bottom + 1.0 || usb_z + usb_h + 1.0 > height {
            return Err(err(
                "parameters.usb_z",
                format!(
                    "паз USB (z {usb_z}..{}) выходит за стенку 0..{height}",
                    usb_z + usb_h
                ),
            ));
        }
    }
    if dc_jack == 1.0 {
        if dc_d >= width - 2.0 * wall - 1.0 {
            return Err(err(
                "parameters.dc_diameter",
                "гнездо DC шире внутренней полости корпуса",
            ));
        }
        if dc_z - dc_d / 2.0 < bottom || dc_z + dc_d / 2.0 + 1.0 > height {
            return Err(err(
                "parameters.dc_z",
                format!("гнездо DC Ø{dc_d} на высоте {dc_z} выходит за стенку 0..{height}"),
            ));
        }
    }

    if lid_t <= 0.0 || lip_h <= 0.0 || wall <= 0.0 {
        return Err(err(
            "parameters.lid_thickness",
            "толщины должны быть положительными",
        ));
    }

    Ok(())
}

fn validate_gridfinity(
    p: &BTreeMap<String, f64>,
    v: &BTreeMap<String, String>,
) -> Result<(), TemplateError> {
    let g = |k: &str| p[k];
    let nx = g("nx");
    let ny = g("ny");
    let units = g("units_z");
    let wall = g("wall");
    let floor = g("floor");
    let magnet_d = g("magnet_diameter");
    let magnet_depth = g("magnet_depth");
    let magnet_offset = g("magnet_offset");
    let screw_d = g("screw_diameter");
    let screw_depth = g("screw_depth");

    if !(1.0..=8.0).contains(&nx) || !(1.0..=8.0).contains(&ny) {
        return Err(err(
            "parameters.nx",
            format!("nx/ny должны быть 1..=8, получено {nx}×{ny}"),
        ));
    }
    if !(2.0..=12.0).contains(&units) {
        return Err(err(
            "parameters.units_z",
            format!("высота в юнитах должна быть 2..=12, получено {units}"),
        ));
    }
    if wall < 1.2 || wall > 2.4 {
        return Err(err(
            "parameters.wall",
            format!("стенка Gridfinity должна быть 1.2..=2.4 мм, получено {wall}"),
        ));
    }
    if floor < 0.8 || floor > 2.0 {
        return Err(err(
            "parameters.floor",
            format!("дно Gridfinity должно быть 0.8..=2.0 мм, получено {floor}"),
        ));
    }
    let inner_height = 7.0 * units - 4.75 - floor;
    if inner_height < 4.0 {
        return Err(err(
            "parameters.units_z",
            format!("внутренняя высота {inner_height:.2} мм слишком мала"),
        ));
    }
    if magnet_offset <= magnet_d / 2.0 {
        return Err(err(
            "parameters.magnet_offset",
            format!(
                "отступ магнита {magnet_offset} должен быть больше его радиуса {}",
                magnet_d / 2.0
            ),
        ));
    }
    if magnet_offset + magnet_d / 2.0 > 18.5 {
        return Err(err(
            "parameters.magnet_offset",
            format!(
                "магнит Ø{magnet_d} на отступе {magnet_offset} выходит за ножку (нужно ≤ 18.5)"
            ),
        ));
    }
    if magnet_depth > 2.6 {
        return Err(err(
            "parameters.magnet_depth",
            format!("глубина магнита {magnet_depth} больше высоты ножки"),
        ));
    }
    if screw_d < 2.0 || screw_d > 3.0 {
        return Err(err(
            "parameters.screw_diameter",
            format!("винт Gridfinity: M2..M3, получено {screw_d}"),
        ));
    }
    if screw_depth > 6.0 {
        return Err(err(
            "parameters.screw_depth",
            format!("глубина винта {screw_depth} больше 6.0 мм"),
        ));
    }
    if let Some(choice) = v.get("variant")
        && !["magnet", "plain", "screw"].contains(&choice.as_str())
    {
        return Err(err(
            "variants.variant",
            format!("вариант «{choice}» неизвестен (magnet, plain, screw)"),
        ));
    }
    Ok(())
}

/// Скруглённый прямоугольник `lx × ly` с радиусом `r` в локальной плоскости
/// `XY` (центр в начале координат), обход против часовой стрелки.
///
/// Дуги углов приближаются 8 хордами; при `r <= 0` получается обычный
/// прямоугольник. Площадь отличается от точной не более чем на 0.01 %.
pub fn rounded_rect_profile(lx: f64, ly: f64, r: f64) -> Profile {
    if r <= 1e-9 {
        return Profile::Polygon {
            points: vec![
                [-lx / 2.0, -ly / 2.0],
                [lx / 2.0, -ly / 2.0],
                [lx / 2.0, ly / 2.0],
                [-lx / 2.0, ly / 2.0],
            ],
        };
    }
    let r = r.min(lx / 2.0 - 1e-6).min(ly / 2.0 - 1e-6).max(0.0);
    let steps = 8usize;
    let centers = [
        (lx / 2.0 - r, -ly / 2.0 + r, -std::f64::consts::FRAC_PI_2),
        (lx / 2.0 - r, ly / 2.0 - r, 0.0),
        (-lx / 2.0 + r, ly / 2.0 - r, std::f64::consts::FRAC_PI_2),
        (-lx / 2.0 + r, -ly / 2.0 + r, std::f64::consts::PI),
    ];
    let mut points = Vec::with_capacity(4 * (steps + 1));
    for (cx, cy, start) in centers {
        for i in 0..=steps {
            let angle = start + std::f64::consts::FRAC_PI_2 * (i as f64 / steps as f64);
            points.push([cx + r * angle.cos(), cy + r * angle.sin()]);
        }
    }
    Profile::Polygon { points }
}

/// Плита со скруглёнными углами: выдавливание контура от `z` вверх на `height`.
fn rounded_plate(lx: f64, ly: f64, r: f64, z: f64, height: f64, mode: Mode) -> FeatureKind {
    FeatureKind::Extrude {
        profile: rounded_rect_profile(lx, ly, r),
        height,
        symmetric: false,
        on_plane: None,
        at: [0.0, 0.0, z],
        mode,
    }
}

/// Цилиндр-инструмент по оси `Z` (обычно `Mode::Cut`) с основанием в `z0`.
fn cylinder_at(radius: f64, z0: f64, height: f64, x: f64, y: f64, mode: Mode) -> FeatureKind {
    FeatureKind::Cylinder {
        radius,
        height,
        segments: 64,
        at: [x, y, z0],
        mode,
    }
}

/// Собирает [`Part`] из тел фич, присваивая стабильные `id = 1..n`.
pub fn build_part(name: &str, features: Vec<FeatureKind>) -> Part {
    let entries: Vec<Feature> = features
        .into_iter()
        .enumerate()
        .map(|(index, kind)| Feature::with_kind(kind, index as u32 + 1))
        .collect();
    Part {
        schema_version: SCHEMA_VERSION,
        name: name.to_string(),
        units: UNITS_MM.to_string(),
        parameters: std::collections::BTreeMap::new(),
        material: None,
        rollback: None,
        next_feature_id: entries.len() as u32 + 1,
        features: entries,
        expression_sources: std::collections::BTreeMap::new(),
        base_dir: None,
    }
}

/// Раскрывает шаблон в части (`Part`) при заданных переопределениях.
///
/// # Errors
/// [`CadError::InvalidParameter`] — параметры вне диапазона или нарушены
/// геометрические ограничения (сообщение содержит путь параметра).
pub fn expand(
    def: &TemplateDef,
    param_overrides: &BTreeMap<String, f64>,
    variant_overrides: &BTreeMap<String, String>,
) -> Result<Vec<Part>, CadError> {
    let resolved = resolve(def, param_overrides, variant_overrides)
        .map_err(|e| CadError::InvalidParameter(format!("{}: {}", e.path, e.message)))?;
    let parts = match def.kind {
        TemplateKind::Enclosure => expand_enclosure(&resolved.params),
        TemplateKind::Gridfinity => expand_gridfinity(&resolved.params, &resolved.variants),
    };
    if def.parts.len() != parts.len() {
        return Err(CadError::InvalidParameter(format!(
            "template.json: parts = {}, а генератор {} даёт {} частей",
            def.parts.len(),
            def.kind.as_str(),
            parts.len()
        )));
    }
    Ok(parts)
}

// ==================== Enclosure ====================

/// Корпус и крышка enclosure: две отдельные детали (`Part`).
fn expand_enclosure(p: &BTreeMap<String, f64>) -> Vec<Part> {
    let g = |k: &str| p[k];
    let length = g("length");
    let width = g("width");
    let height = g("height");
    let wall = g("wall");
    let bottom = g("base_thickness");
    let corner = g("corner_radius");
    let lid_t = g("lid_thickness");
    let lip_h = g("lip_height");
    let clear = g("lid_clearance");
    let screw = g("screw_diameter");
    let inset = g("boss_inset");
    let board_l = g("board_length");
    let board_w = g("board_width");
    let standoff_h = g("standoff_height");
    let standoffs = g("standoffs");
    let board_screw = g("board_screw_diameter");
    let usb_on = g("usb_slot") > 0.5;
    let usb_w = g("usb_width");
    let usb_h = g("usb_height");
    let usb_z = g("usb_z");
    let dc_on = g("dc_jack") > 0.5;
    let dc_d = g("dc_diameter");
    let dc_z = g("dc_z");
    let vent_on = g("vent_holes") > 0.5;
    let vent_d = g("vent_diameter");
    let vent_pitch = g("vent_pitch");
    let vent_rows = g("vent_rows") as usize;
    let vent_cols = g("vent_cols") as usize;

    let boss_d = 2.0 * screw + 1.0;
    let boss_r = boss_d / 2.0;
    let pilot_r = (screw - 0.4) / 2.0;
    let clear_r = (screw + 0.4) / 2.0;
    let head_r = screw; // head_d / 2 = screw
    let head_depth = 0.6 * screw;
    let boss_x = length / 2.0 - inset;
    let boss_y = width / 2.0 - inset;
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];

    // ---------- Корпус ----------
    let mut body: Vec<FeatureKind> = Vec::new();
    // Внешний скруглённый параллелепипед length × width × height.
    body.push(rounded_plate(length, width, corner, 0.0, height, Mode::Add));
    // Внутренняя полость от дна до верха (+2 мм запаса сверху).
    let inner_l = length - 2.0 * wall;
    let inner_w = width - 2.0 * wall;
    let inner_r = (corner - wall).max(0.0);
    body.push(rounded_plate(
        inner_l,
        inner_w,
        inner_r,
        bottom,
        height - bottom + 2.0,
        Mode::Cut,
    ));

    // Бобы под винты крышки (4 шт.), от дна с заглублением 0.5 мм в дно.
    for (sx, sy) in corners {
        body.push(cylinder_at(
            boss_r,
            bottom - 0.5,
            height - bottom + 0.5,
            sx * boss_x,
            sy * boss_y,
            Mode::Add,
        ));
    }
    // Пилотные отверстия под саморез сверху боб: глубина min(10, height − bottom).
    let pilot_depth = 10.0_f64.min(height - bottom);
    for (sx, sy) in corners {
        body.push(cylinder_at(
            pilot_r,
            height - pilot_depth,
            pilot_depth + 1.0,
            sx * boss_x,
            sy * boss_y,
            Mode::Cut,
        ));
    }

    // Стойки платы (0 или 4) и их пилоты.
    if standoffs > 0.5 {
        let hole_x = board_l / 2.0 - 4.0;
        let hole_y = board_w / 2.0 - 4.0;
        for (sx, sy) in corners {
            body.push(cylinder_at(
                board_screw,
                bottom - 0.5,
                standoff_h + 0.5,
                sx * hole_x,
                sy * hole_y,
                Mode::Add,
            ));
        }
        for (sx, sy) in corners {
            body.push(cylinder_at(
                (board_screw - 0.4) / 2.0,
                bottom + 0.5,
                standoff_h + 0.5,
                sx * hole_x,
                sy * hole_y,
                Mode::Cut,
            ));
        }
    }

    // Паз USB на передней стенке (y = −width/2), по центру X.
    if usb_on {
        body.push(FeatureKind::Box {
            size: [usb_w, wall + 2.0, usb_h],
            at: [0.0, -width / 2.0 + wall / 2.0, usb_z + usb_h / 2.0],
            mode: Mode::Cut,
        });
    }
    // Гнездо DC на правой стенке (x = +length/2): цилиндр вдоль X через
    // выдавливание круга на плоскости yz (нормаль +X).
    if dc_on {
        body.push(FeatureKind::Extrude {
            profile: Profile::Circle { radius: dc_d / 2.0 },
            height: wall + 2.0,
            symmetric: false,
            on_plane: Some("yz".to_string()),
            at: [length / 2.0 - wall - 1.0, 0.0, dc_z],
            mode: Mode::Cut,
        });
    }
    // Вентиляция в дне: сетка vent_cols × vent_rows, центр — центр дна.
    if vent_on && vent_rows > 0 && vent_cols > 0 {
        for i in 0..vent_cols {
            for j in 0..vent_rows {
                let x = (i as f64 - (vent_cols as f64 - 1.0) / 2.0) * vent_pitch;
                let y = (j as f64 - (vent_rows as f64 - 1.0) / 2.0) * vent_pitch;
                body.push(cylinder_at(
                    vent_d / 2.0,
                    -1.0,
                    bottom + 2.0,
                    x,
                    y,
                    Mode::Cut,
                ));
            }
        }
    }

    // ---------- Крышка ----------
    // Печать наружной стороной вниз: плита z 0..lid_t, юбка вверх z lid_t..lid_t+lip_h.
    let lip_outer_l = length - 2.0 * wall - 2.0 * clear;
    let lip_outer_w = width - 2.0 * wall - 2.0 * clear;
    let lip_inner_l = lip_outer_l - 2.0 * wall;
    let lip_inner_w = lip_outer_w - 2.0 * wall;
    let lip_r_outer = (corner - wall - clear).max(0.0);
    let lip_r_inner = (corner - 2.0 * wall - clear).max(0.0);

    let mut lid: Vec<FeatureKind> = Vec::new();
    lid.push(rounded_plate(length, width, corner, 0.0, lid_t, Mode::Add));
    // Юбка с заглублением 0.25 мм в плиту для надёжного объединения.
    lid.push(rounded_plate(
        lip_outer_l,
        lip_outer_w,
        lip_r_outer,
        lid_t - 0.25,
        lip_h + 0.25,
        Mode::Add,
    ));
    // Внутренняя полость юбки — от верха плиты вверх.
    lid.push(rounded_plate(
        lip_inner_l,
        lip_inner_w,
        lip_r_inner,
        lid_t,
        lip_h + 1.0,
        Mode::Cut,
    ));
    // Проходы и цековки под винты с наружной (нижней при печати) стороны.
    for (sx, sy) in corners {
        let (x, y) = (sx * boss_x, sy * boss_y);
        lid.push(cylinder_at(clear_r, -1.0, lid_t + 2.0, x, y, Mode::Cut));
        lid.push(cylinder_at(head_r, -1.0, head_depth + 1.0, x, y, Mode::Cut));
    }

    vec![
        build_part("enclosure_body", body),
        build_part("enclosure_lid", lid),
    ]
}

// ==================== Gridfinity ====================

/// Бокс Gridfinity `nx × ny` ячеек, высота `units_z × 7` мм.
///
/// Ножка approximated ступенями: z 0–0.8 (35.6→37.2), 0.8–2.6 (37.2),
/// 2.6–4.75 (37.2→41.5). Внешний габарит `42·n − 0.5`, стенка `wall`, дно
/// `floor`. Вариант `magnet`/`plain`/`screw` режет 4 отверстия на ячейку.
fn expand_gridfinity(p: &BTreeMap<String, f64>, v: &BTreeMap<String, String>) -> Vec<Part> {
    let g = |k: &str| p[k];
    let nx = g("nx") as usize;
    let ny = g("ny") as usize;
    let units = g("units_z");
    let wall = g("wall");
    let floor = g("floor");
    let magnet_d = g("magnet_diameter");
    let magnet_depth = g("magnet_depth");
    let magnet_offset = g("magnet_offset");
    let screw_d = g("screw_diameter");
    let screw_depth = g("screw_depth");
    let variant = v.get("variant").map(String::as_str).unwrap_or("magnet");

    const PITCH: f64 = 42.0;
    const GAP: f64 = 0.5;
    const LEG_H: f64 = 4.75;
    let lx = PITCH * nx as f64 - GAP;
    let ly = PITCH * ny as f64 - GAP;
    let total_h = 7.0 * units;

    let mut features: Vec<FeatureKind> = Vec::new();

    // Плита-корпус (стенки + дно) от z = 4.75 до полной высоты.
    features.push(rounded_plate(
        lx,
        ly,
        3.75,
        LEG_H,
        total_h - LEG_H,
        Mode::Add,
    ));

    let cx0 = -(nx as f64 - 1.0) / 2.0 * PITCH;
    let cy0 = -(ny as f64 - 1.0) / 2.0 * PITCH;

    // Ножки: 4 ступени нижней фаски, вертикаль, 4 ступени верхней фаски.
    // Ступени добавляются СВЕРХУ ВНИЗ, каждая с перекрытием 0.05 мм в
    // соседнюю: так любая новая ступень пересекает уже построенное тело, и
    // объединение остаётся одним связным solid (снизу вверх ступени
    // касались бы друг друга только гранью).
    let bottom_slabs = 4usize;
    let bottom_h = 0.8 / bottom_slabs as f64;
    let taper_slabs = 4usize;
    let taper_h = (LEG_H - 2.6) / taper_slabs as f64;
    let overlap = 0.05;

    for i in 0..nx {
        for j in 0..ny {
            let cx = cx0 + i as f64 * PITCH;
            let cy = cy0 + j as f64 * PITCH;

            // Верхняя фаска 2.6..4.75: ступени k = 3, 2, 1, 0. Верхняя ступень
            // (41.5) заходит на 0.25 мм в плиту-корпус и надёжно с ней сливается.
            for k in (0..taper_slabs).rev() {
                let step = (k + 1) as f64;
                let size = 37.2 + 1.075 * step;
                let radius = 1.6 + (3.75 - 1.6) / taper_slabs as f64 * step;
                let z0 = 2.6 + taper_h * k as f64;
                let h = if k + 1 == taper_slabs {
                    taper_h + 0.25
                } else {
                    taper_h + overlap
                };
                features.push(FeatureKind::Extrude {
                    profile: rounded_rect_profile(size, size, radius),
                    height: h,
                    symmetric: false,
                    on_plane: None,
                    at: [cx, cy, z0],
                    mode: Mode::Add,
                });
            }
            // Вертикальная часть ножки 0.8..2.6 (заходит на 0.05 в верхнюю фаску).
            features.push(FeatureKind::Extrude {
                profile: rounded_rect_profile(37.2, 37.2, 1.6),
                height: 1.8 + overlap,
                symmetric: false,
                on_plane: None,
                at: [cx, cy, 0.8],
                mode: Mode::Add,
            });
            // Нижняя фаска 0..0.8: ступени k = 3, 2, 1, 0.
            for k in (0..bottom_slabs).rev() {
                let size = 35.6 + 0.4 * k as f64;
                let radius = 0.8 + 0.2 * k as f64;
                let z0 = bottom_h * k as f64;
                let h = bottom_h + overlap;
                features.push(FeatureKind::Extrude {
                    profile: rounded_rect_profile(size, size, radius),
                    height: h,
                    symmetric: false,
                    on_plane: None,
                    at: [cx, cy, z0],
                    mode: Mode::Add,
                });
            }
        }
    }

    // Внутренняя полость: от верха дна до полной высоты (+1 мм запаса).
    let inner_l = lx - 2.0 * wall;
    let inner_w = ly - 2.0 * wall;
    let inner_r = (3.75 - wall).max(0.0);
    features.push(rounded_plate(
        inner_l,
        inner_w,
        inner_r,
        LEG_H + floor,
        total_h - (LEG_H + floor) + 1.0,
        Mode::Cut,
    ));

    // Отверстия под магниты / винты M3: по 4 на ячейку, снизу.
    let (hole_r, hole_depth) = match variant {
        "screw" => (screw_d / 2.0, screw_depth),
        "plain" => (0.0, 0.0),
        _ => (magnet_d / 2.0, magnet_depth),
    };
    if hole_r > 0.0 {
        for i in 0..nx {
            for j in 0..ny {
                let cx = cx0 + i as f64 * PITCH;
                let cy = cy0 + j as f64 * PITCH;
                for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    features.push(cylinder_at(
                        hole_r,
                        -1.0,
                        hole_depth + 1.0,
                        cx + sx * magnet_offset,
                        cy + sy * magnet_offset,
                        Mode::Cut,
                    ));
                }
            }
        }
    }

    vec![build_part("gridfinity_box", features)]
}

// ==================== Каталог ====================

/// Запись каталога шаблонов.
#[derive(Debug, Clone)]
pub struct CatalogEntry {
    /// Разобранный `template.json`.
    pub def: TemplateDef,
    /// Путь к `template.json`.
    pub path: PathBuf,
}

/// Каталог шаблонов: каталог с подкаталогами `*/template.json`.
#[derive(Debug, Clone)]
pub struct Catalog {
    /// Корень каталога (`examples/templates`).
    pub root: PathBuf,
    /// Успешно загруженные шаблоны (в порядке имён каталогов).
    entries: Vec<CatalogEntry>,
    /// Проблемы сканирования: битый шаблон — предупреждение, не падение.
    pub warnings: Vec<String>,
}

impl Catalog {
    /// Сканирует `<root>/*/template.json`.
    ///
    /// # Errors
    /// [`CadError::Io`] — корень не читается.
    pub fn load(root: &Path) -> Result<Catalog, CadError> {
        let read_dir = fs::read_dir(root).map_err(|source| CadError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let mut dirs: Vec<PathBuf> = read_dir
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        dirs.sort();

        let mut entries = Vec::new();
        let mut warnings = Vec::new();
        for dir in dirs {
            let json_path = dir.join("template.json");
            if !json_path.is_file() {
                continue;
            }
            let text = match fs::read_to_string(&json_path) {
                Ok(text) => text,
                Err(source) => {
                    warnings.push(format!("{}: {source}", json_path.display()));
                    continue;
                }
            };
            match TemplateDef::from_json(&text) {
                Ok(def) => {
                    if def.template_version != TEMPLATE_VERSION {
                        warnings.push(format!(
                            "{}: template_version {} не поддерживается",
                            json_path.display(),
                            def.template_version
                        ));
                        continue;
                    }
                    if !dir.join("README.md").is_file() {
                        warnings.push(format!("{}: нет README.md", dir.display()));
                    }
                    entries.push(CatalogEntry {
                        def,
                        path: json_path,
                    });
                }
                Err(source) => warnings.push(format!("{}: {source}", json_path.display())),
            }
        }
        Ok(Catalog {
            root: root.to_path_buf(),
            entries,
            warnings,
        })
    }

    /// Все шаблоны.
    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    /// Находит шаблон по имени.
    pub fn get(&self, name: &str) -> Option<&CatalogEntry> {
        self.entries.iter().find(|entry| entry.def.name == name)
    }

    /// JSON для `qc template list --json`.
    pub fn list_json(&self) -> Value {
        let templates: Vec<Value> = self
            .entries
            .iter()
            .map(|entry| {
                let def = &entry.def;
                json!({
                    "name": def.name,
                    "title": def.title,
                    "kind": def.kind.as_str(),
                    "template_version": def.template_version,
                    "parts": def.parts.iter().map(|p| json!({"id": p.id, "file": p.file, "note": p.note})).collect::<Vec<_>>(),
                    "tags": def.tags,
                    "path": entry.path.display().to_string(),
                    "expect_volumes_mm3": def.expect.volumes_mm3,
                })
            })
            .collect();
        json!({
            "command": "template-list",
            "root": self.root.display().to_string(),
            "templates": templates,
            "warnings": self.warnings,
        })
    }

    /// JSON для `qc template info <name> --json`.
    pub fn info_json(&self, entry: &CatalogEntry) -> Value {
        let def = &entry.def;
        let params: Value = def
            .parameters
            .iter()
            .map(|(name, default)| {
                let spec = def.param_specs.get(name);
                (
                    name.clone(),
                    json!({
                        "default": default,
                        "min": spec.map(|s| s.min),
                        "max": spec.map(|s| s.max),
                        "step": spec.map(|s| s.step),
                        "integer": spec.map(|s| s.integer).unwrap_or(false),
                        "label": spec.map(|s| s.label.clone()).unwrap_or_default(),
                    }),
                )
            })
            .collect::<serde_json::Map<String, Value>>()
            .into();
        let variants: Value = def
            .variants
            .iter()
            .map(|(name, spec)| {
                (
                    name.clone(),
                    json!({ "options": spec.options, "default": spec.default }),
                )
            })
            .collect::<serde_json::Map<String, Value>>()
            .into();
        json!({
            "command": "template-info",
            "name": def.name,
            "title": def.title,
            "kind": def.kind.as_str(),
            "template_version": def.template_version,
            "units": def.units,
            "parameters": params,
            "variants": variants,
            "parts": def.parts.iter().map(|p| json!({"id": p.id, "file": p.file, "note": p.note})).collect::<Vec<_>>(),
            "print": def.print,
            "expect": def.expect,
            "tags": def.tags,
            "path": entry.path.display().to_string(),
        })
    }
}

impl TemplateDef {
    /// Разбирает `template.json`.
    ///
    /// # Errors
    /// [`CadError::Json`] — синтаксическая или структурная ошибка JSON.
    pub fn from_json(text: &str) -> Result<TemplateDef, CadError> {
        Ok(serde_json::from_str(text)?)
    }

    /// Читает `template.json` из файла.
    ///
    /// # Errors
    /// [`CadError::Io`] или [`CadError::Json`].
    pub fn read(path: &Path) -> Result<TemplateDef, CadError> {
        let text = fs::read_to_string(path).map_err(|source| CadError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        TemplateDef::from_json(&text)
    }
}

/// Ищет каталог шаблонов: `--dir`, затем `examples/templates` в рабочем
/// каталоге, рядом с бинарём (`<exe_dir>/examples/templates` и
/// `<exe_dir>/../share/qubite-cad/examples/templates`) и в
/// `/usr/share/qubite-cad/examples/templates`.
///
/// Абсолютный путь машины сборки (`CARGO_MANIFEST_DIR`) в продакшн-код не
/// попадает: релизный бинарь должен работать из любого каталога и из `.deb`.
///
/// # Errors
/// [`CadError::InvalidParameter`], если каталог не найден.
pub fn resolve_catalog_dir(explicit: Option<&Path>) -> Result<PathBuf, CadError> {
    if let Some(dir) = explicit {
        return Ok(dir.to_path_buf());
    }
    let mut candidates: Vec<PathBuf> = vec![PathBuf::from("examples/templates")];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("examples").join("templates"));
        candidates.push(
            dir.join("..")
                .join("share")
                .join("qubite-cad")
                .join("examples")
                .join("templates"),
        );
    }
    candidates.push(PathBuf::from("/usr/share/qubite-cad/examples/templates"));

    for candidate in &candidates {
        if candidate.is_dir() {
            return Ok(candidate.clone());
        }
    }
    let checked = candidates
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(CadError::InvalidParameter(format!(
        "каталог шаблонов не найден: нет examples/templates (проверено: {checked})"
    )))
}

// ==================== Раскрытие в файлы ====================

/// Результат раскрытия одной части.
#[derive(Debug, Clone)]
pub struct ExpandedPart {
    /// `id` части (`body`, `lid`, `box`).
    pub id: String,
    /// Имя файла (`body.json`).
    pub file: String,
    /// Имя детали внутри `part.json`.
    pub part_name: String,
    /// Абсолютный/относительный путь записанного файла.
    pub path: PathBuf,
    /// Объём тела, мм³.
    pub volume_mm3: f64,
    /// Масса монолита (`ρ·V`), г — верхняя оценка.
    pub mass_mono_g: f64,
    /// Грубая оценка времени печати, мин.
    pub time_est_min: f64,
    /// Габарит `min`.
    pub bbox_min: [f64; 3],
    /// Габарит `max`.
    pub bbox_max: [f64; 3],
    /// SHA-256 записанного `part.json`.
    pub sha256: String,
}

/// Результат `expand_to_dir`.
#[derive(Debug, Clone)]
pub struct Expanded {
    /// Итоговые параметры.
    pub params: BTreeMap<String, f64>,
    /// Итоговые переключатели.
    pub variants: BTreeMap<String, String>,
    /// Части в порядке `template.json`.
    pub parts: Vec<ExpandedPart>,
    /// Путь `manifest.json`.
    pub manifest_path: PathBuf,
}

/// Оценка времени печати по объёму, мин: `V / 8.5 мм³/с + 8 мин` (верхняя
/// оценка: не учитывает разную долю периметров у тонкой крышки).
pub fn estimate_time_min(volume_mm3: f64) -> f64 {
    volume_mm3 / SLICE_RATE_MM3_S / 60.0 + PRINT_OVERHEAD_MIN
}

/// Раскрывает шаблон, строит каждую часть, пишет `<file>` и `manifest.json`.
///
/// # Errors
/// [`CadError::InvalidParameter`] — параметры/ограничения/имя файла;
/// [`CadError::BooleanFailed`] — часть не строится; [`CadError::Io`] — запись.
pub fn expand_to_dir(
    def: &TemplateDef,
    param_overrides: &BTreeMap<String, f64>,
    variant_overrides: &BTreeMap<String, String>,
    out_dir: &Path,
) -> Result<Expanded, CadError> {
    let resolved = resolve(def, param_overrides, variant_overrides)
        .map_err(|e| CadError::InvalidParameter(format!("{}: {}", e.path, e.message)))?;
    let parts = expand(def, param_overrides, variant_overrides)?;

    let density = def.print.density_g_cm3.max(0.1);
    let mut expanded_parts = Vec::with_capacity(parts.len());
    let mut manifest_parts = Vec::with_capacity(parts.len());
    let mut written_bytes: Vec<(PathBuf, Vec<u8>, String)> = Vec::new();

    for (index, (spec, part)) in def.parts.iter().zip(parts.iter()).enumerate() {
        let file = spec.file.as_str();
        if file.is_empty() || file.contains('/') || file.contains('\\') || file.contains("..") {
            return Err(CadError::InvalidParameter(format!(
                "parts[{index}].file «{file}»: имя файла не должно содержать путь"
            )));
        }
        let solid = part.evaluate()?;
        let volume = solid.volume();
        if !volume.is_finite() || volume <= 0.0 {
            return Err(CadError::BooleanFailed);
        }
        let [min, max] = solid.bounding_box();
        let text = part.to_json()?;
        let bytes = text.into_bytes();
        let digest = sha256_hex(&bytes);
        let path = out_dir.join(file);
        let mass_mono = volume / 1000.0 * density;
        let time_est = estimate_time_min(volume);

        manifest_parts.push(json!({
            "id": spec.id,
            "file": file,
            "part": part.name,
            "volume_mm3": volume,
            "volume_cm3": volume / 1000.0,
            "mass_mono_g": mass_mono,
            "time_est_min": time_est,
            "bbox": {
                "min": [min.x, min.y, min.z],
                "max": [max.x, max.y, max.z],
            },
            "sha256": digest,
        }));
        expanded_parts.push(ExpandedPart {
            id: spec.id.clone(),
            file: file.to_string(),
            part_name: part.name.clone(),
            path: path.clone(),
            volume_mm3: volume,
            mass_mono_g: mass_mono,
            time_est_min: time_est,
            bbox_min: [min.x, min.y, min.z],
            bbox_max: [max.x, max.y, max.z],
            sha256: digest.clone(),
        });
        written_bytes.push((path, bytes, digest));
    }

    let manifest = json!({
        "template": def.name,
        "template_version": def.template_version,
        "title": def.title,
        "kind": def.kind.as_str(),
        "units": def.units,
        "variant": resolved.variants,
        "params": resolved.params,
        "print": def.print,
        "parts": manifest_parts,
    });
    let manifest_text = format!(
        "{}\n",
        serde_json::to_string_pretty(&manifest).map_err(CadError::Json)?
    );

    fs::create_dir_all(out_dir).map_err(|source| CadError::Io {
        path: out_dir.to_path_buf(),
        source,
    })?;
    for (path, bytes, _) in &written_bytes {
        write_bytes_atomic(path, bytes)?;
    }
    let manifest_path = out_dir.join("manifest.json");
    write_bytes_atomic(&manifest_path, manifest_text.as_bytes())?;

    Ok(Expanded {
        params: resolved.params,
        variants: resolved.variants,
        parts: expanded_parts,
        manifest_path,
    })
}

/// Пишет файл через временный файл рядом и `rename`.
fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), CadError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|source| CadError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".to_string());
    let tmp = path.with_file_name(format!(".{file_name}.tmp"));
    fs::write(&tmp, bytes).map_err(|source| CadError::Io {
        path: tmp.clone(),
        source,
    })?;
    fs::rename(&tmp, path).map_err(|source| CadError::Io {
        path: path.to_path_buf(),
        source,
    })
}

// ==================== Проверка шаблонов ====================

/// Проверка одной части в `template check`.
#[derive(Debug, Clone)]
pub struct PartCheck {
    /// `id` части.
    pub id: String,
    /// Имя файла.
    pub file: String,
    /// Построенный объём, мм³.
    pub volume_mm3: f64,
    /// Ожидаемый объём из `expect`, мм³.
    pub expect_mm3: Option<f64>,
    /// Отклонение от ожидаемого, %.
    pub deviation_percent: Option<f64>,
    /// Габарит `min`.
    pub bbox_min: [f64; 3],
    /// Габарит `max`.
    pub bbox_max: [f64; 3],
    /// Помещается ли часть в стол профиля печати.
    pub fits_bed: bool,
}

/// Результат проверки шаблона при параметрах по умолчанию.
#[derive(Debug, Clone)]
pub struct TemplateCheck {
    /// Имя шаблона.
    pub name: String,
    /// Все части построены, объёмы и стол в допуске.
    pub ok: bool,
    /// Причина отказа (если есть).
    pub error: Option<String>,
    /// Проверенные части.
    pub parts: Vec<PartCheck>,
}

/// Строит шаблон с параметрами по умолчанию и сверяет объёмы/стол.
///
/// Порог объёма — [`VOLUME_TOLERANCE_PERCENT`] %; часть обязана помещаться
/// в `print.bed`. Отсутствие `expect` для части не ошибка.
pub fn check_template(def: &TemplateDef) -> TemplateCheck {
    let empty_params = BTreeMap::new();
    let empty_variants = BTreeMap::new();
    let parts = match expand(def, &empty_params, &empty_variants) {
        Ok(parts) => parts,
        Err(error) => {
            return TemplateCheck {
                name: def.name.clone(),
                ok: false,
                error: Some(error.to_string()),
                parts: Vec::new(),
            };
        }
    };

    let mut checks = Vec::with_capacity(parts.len());
    let mut ok = true;
    let mut error: Option<String> = None;
    let bed = def.print.bed;

    for (spec, part) in def.parts.iter().zip(parts.iter()) {
        let solid = match part.evaluate() {
            Ok(solid) => solid,
            Err(source) => {
                ok = false;
                error = Some(format!("{}: {source}", spec.id));
                break;
            }
        };
        let volume = solid.volume();
        let [min, max] = solid.bounding_box();
        let size = [max.x - min.x, max.y - min.y, max.z - min.z];
        let fits_bed = size[0] <= bed[0] + 1e-6
            && size[1] <= bed[1] + 1e-6
            && size[2] <= bed[2] + 1e-6
            && min.z >= -1e-6;
        if !fits_bed {
            ok = false;
            error = Some(format!(
                "{}: габарит {:.1}×{:.1}×{:.1} не помещается в стол {}×{}×{}",
                spec.id, size[0], size[1], size[2], bed[0], bed[1], bed[2]
            ));
        }
        let expect = def.expect.volumes_mm3.get(&spec.id).copied();
        let deviation = expect.and_then(|expected| {
            if expected > 0.0 {
                Some((volume - expected) / expected * 100.0)
            } else {
                None
            }
        });
        if let Some(dev) = deviation
            && dev.abs() > VOLUME_TOLERANCE_PERCENT
        {
            ok = false;
            error = Some(format!(
                "{}: объём {:.1} мм³ отличается от эталона {:.1} на {:.2} % (допуск {VOLUME_TOLERANCE_PERCENT} %)",
                spec.id,
                volume,
                expect.unwrap_or(0.0),
                dev
            ));
        }
        checks.push(PartCheck {
            id: spec.id.clone(),
            file: spec.file.clone(),
            volume_mm3: volume,
            expect_mm3: expect,
            deviation_percent: deviation,
            bbox_min: [min.x, min.y, min.z],
            bbox_max: [max.x, max.y, max.z],
            fits_bed,
        });
    }

    if checks.len() != def.parts.len() {
        ok = false;
    }

    TemplateCheck {
        name: def.name.clone(),
        ok,
        error,
        parts: checks,
    }
}

/// JSON для `qc template check --json`.
pub fn check_json(checks: &[TemplateCheck]) -> Value {
    json!({
        "command": "template-check",
        "ok": checks.iter().all(|check| check.ok),
        "templates": checks.iter().map(|check| json!({
            "name": check.name,
            "ok": check.ok,
            "error": check.error,
            "parts": check.parts.iter().map(|part| json!({
                "id": part.id,
                "file": part.file,
                "volume_mm3": part.volume_mm3,
                "volume_cm3": part.volume_mm3 / 1000.0,
                "mass_mono_g": part.volume_mm3 / 1000.0 * PLA_DENSITY,
                "time_est_min": estimate_time_min(part.volume_mm3),
                "expect_mm3": part.expect_mm3,
                "deviation_percent": part.deviation_percent,
                "bbox": {"min": part.bbox_min, "max": part.bbox_max},
                "fits_bed": part.fits_bed,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

// ==================== SHA-256 ====================

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// SHA-256 в lowercase hex (используется для `sha256` в `manifest.json`).
pub fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let base = i * 4;
            *word = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut out = String::with_capacity(64);
    for word in state {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn rounded_rectangle_clamps_radius() {
        let profile = rounded_rect_profile(20.0, 10.0, 50.0);
        let Profile::Polygon { points } = profile else {
            panic!("ожидался polygon");
        };
        assert!(points.len() >= 32);
        // Все точки внутри габарита.
        assert!(
            points
                .iter()
                .all(|p| p[0].abs() <= 10.0 + 1e-9 && p[1].abs() <= 5.0 + 1e-9)
        );
    }
}

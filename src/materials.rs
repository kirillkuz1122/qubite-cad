//! Библиотека материалов: плотность и справочная цена за килограмм.
//!
//! Таблица нужна массе (`qc measure`, `qc report`) и стоимости материала.
//! Цены — **справочные**, ориентировочные: они зависят от поставщика и
//! региона, поэтому в выводе всегда помечаются как оценка.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::CadError;

/// Материал из справочной таблицы.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Material {
    /// Машинный идентификатор (`pla`, `petg`, …).
    pub id: &'static str,
    /// Человекочитаемое название.
    pub name: &'static str,
    /// Плотность, г/см³.
    pub density_g_cm3: f64,
    /// Справочная цена, ₽/кг.
    pub price_per_kg_rub: f64,
}

/// Блок `material` из `part.json`.
///
/// Поля необязательны: поддерживаются `id`, явные переопределения
/// `density_g_cm3`/`price_per_kg_rub` и любые неизвестные ключи (сохраняются
/// как есть, чтобы не терять данные при перезаписи файла).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartMaterial {
    /// Идентификатор материала из [`MATERIALS`] (`pla`, `petg`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Плотность, г/см³ (переопределяет таблицу).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density_g_cm3: Option<f64>,
    /// Справочная цена, ₽/кг (переопределяет таблицу).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_per_kg_rub: Option<f64>,
    /// Неизвестные поля блока, сохраняются без изменений.
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl PartMaterial {
    /// JSON-значение блока `material` для `materials::resolve`.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Материал по умолчанию, если в `part.json` материал не задан.
pub const DEFAULT_MATERIAL_ID: &str = "pla";

/// Пометка о справочном характере цен.
pub const PRICE_NOTE: &str = "Цены справочные, ориентировочные (₽/кг).";

/// Справочная таблица материалов для печати.
pub const MATERIALS: &[Material] = &[
    Material {
        id: "pla",
        name: "PLA",
        density_g_cm3: 1.24,
        price_per_kg_rub: 1200.0,
    },
    Material {
        id: "petg",
        name: "PETG",
        density_g_cm3: 1.27,
        price_per_kg_rub: 1400.0,
    },
    Material {
        id: "abs",
        name: "ABS",
        density_g_cm3: 1.04,
        price_per_kg_rub: 1500.0,
    },
    Material {
        id: "asa",
        name: "ASA",
        density_g_cm3: 1.07,
        price_per_kg_rub: 1800.0,
    },
    Material {
        id: "tpu",
        name: "TPU",
        density_g_cm3: 1.21,
        price_per_kg_rub: 2500.0,
    },
    Material {
        id: "nylon",
        name: "Nylon/PA",
        density_g_cm3: 1.14,
        price_per_kg_rub: 3000.0,
    },
    Material {
        id: "pc",
        name: "PC",
        density_g_cm3: 1.20,
        price_per_kg_rub: 3200.0,
    },
    Material {
        id: "resin",
        name: "Resin",
        density_g_cm3: 1.10,
        price_per_kg_rub: 3000.0,
    },
];

/// Ищет материал по идентификатору или названию (регистр не важен).
///
/// Поддерживаются распространённые псевдонимы: `pa`/`pa6`/`pa12` → `nylon`.
pub fn find(id: &str) -> Option<&'static Material> {
    let normalized = id.trim().to_ascii_lowercase();
    let normalized = match normalized.as_str() {
        "pa" | "pa6" | "pa12" | "nylon" => "nylon",
        "polymer" => "pla",
        other => other,
    };
    MATERIALS.iter().find(|material| {
        material.id == normalized
            || material.name.eq_ignore_ascii_case(id.trim())
            || material.name.eq_ignore_ascii_case(normalized)
    })
}

/// Материал по умолчанию (PLA).
pub fn default_material() -> &'static Material {
    MATERIALS
        .iter()
        .find(|material| material.id == DEFAULT_MATERIAL_ID)
        .unwrap_or(&MATERIALS[0])
}

/// Разрешённый материал: плотность и цена с учётом переопределений.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedMaterial {
    /// Идентификатор материала из таблицы.
    pub id: &'static str,
    /// Название материала из таблицы.
    pub name: &'static str,
    /// Итоговая плотность, г/см³ (переопределяется `--density` / `part.json`).
    pub density_g_cm3: f64,
    /// Итоговая цена, ₽/кг.
    pub price_per_kg_rub: f64,
    /// Цена справочная (всегда `true` для таблицы).
    pub price_reference: bool,
}

impl ResolvedMaterial {
    /// Стоимость материала детали массой `mass_g`, ₽.
    pub fn cost_rub(&self, mass_g: f64) -> f64 {
        mass_g / 1000.0 * self.price_per_kg_rub
    }

    /// JSON-описание материала для отчётов и `--json`.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "density_g_cm3": self.density_g_cm3,
            "price_per_kg_rub": self.price_per_kg_rub,
            "price_reference": self.price_reference,
            "price_note": PRICE_NOTE,
        })
    }
}

/// Проверяет плотность/цену: конечное положительное число.
fn positive_finite(value: f64, field: &str) -> Result<f64, CadError> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(CadError::InvalidParameter(format!(
            "{field}: ожидается положительное конечное число, получено {value}"
        )))
    }
}

/// Проверяет положительное конечное значение из CLI (`--density`, `--price`).
///
/// # Errors
/// [`CadError::InvalidParameter`] — не число, `NaN`/`∞` или значение ≤ 0.
pub fn validate_positive(value: f64, field: &str) -> Result<f64, CadError> {
    positive_finite(value, field)
}

/// Идентификаторы материалов таблицы через запятую (`pla, petg, …`).
pub fn available_ids() -> String {
    MATERIALS
        .iter()
        .map(|material| material.id)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Ошибка «неизвестный материал» с подсказкой доступных идентификаторов.
pub fn unknown_material_error(id: &str) -> CadError {
    CadError::InvalidParameter(format!(
        "material: неизвестный материал «{id}» (доступны: {})",
        available_ids()
    ))
}

/// То же, что [`resolve`], но по типизированному блоку [`PartMaterial`].
///
/// # Errors
/// Как у [`resolve`].
pub fn resolve_part_material(
    part_material: Option<&PartMaterial>,
    material_override: Option<&str>,
    density_override: Option<f64>,
) -> Result<ResolvedMaterial, CadError> {
    let value = part_material.map(PartMaterial::to_value);
    resolve(value.as_ref(), material_override, density_override)
}

/// Разбирает число из поля материала `part.json`.
fn material_number(value: &Value, field: &str) -> Result<Option<f64>, CadError> {
    let Some(raw) = value.get(field) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let number = raw
        .as_f64()
        .ok_or_else(|| CadError::InvalidParameter(format!("material.{field}: ожидается число")))?;
    positive_finite(number, &format!("material.{field}")).map(Some)
}

/// Разрешает материал детали с учётом переопределений.
///
/// Приоритет:
/// 1. `--material` (явный id из CLI) выбирает материал и его плотность/цену;
/// 2. иначе `material.id` из `part.json`; неизвестный id — ошибка модели;
/// 3. иначе материал по умолчанию — PLA.
///
/// Плотность: `density_override` (`--density`) > `material.density_g_cm3`
/// из `part.json` (когда `--material` не задан) > плотность материала.
/// Старый формат `{"density_g_cm3": 7.85}` без `id` продолжает работать.
///
/// # Errors
/// [`CadError::InvalidParameter`] — неизвестный id, нечисловая или
/// неположительная плотность/цена.
pub fn resolve(
    part_material: Option<&Value>,
    material_override: Option<&str>,
    density_override: Option<f64>,
) -> Result<ResolvedMaterial, CadError> {
    if let Some(material) = part_material
        && !material.is_object()
    {
        return Err(CadError::InvalidParameter(
            "material: ожидается объект с id/density_g_cm3/price_per_kg_rub".to_string(),
        ));
    }
    let part_id = match part_material.and_then(|material| material.get("id")) {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => {
            return Err(CadError::InvalidParameter(
                "material.id: ожидается строка".to_string(),
            ));
        }
    };

    let base = if let Some(id) = material_override {
        find(id).ok_or_else(|| unknown_material_error(id))?
    } else if let Some(id) = part_id.as_deref() {
        find(id).ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "material: неизвестный id «{id}» (доступны: {})",
                available_ids()
            ))
        })?
    } else {
        default_material()
    };

    let mut density = base.density_g_cm3;
    let mut price = base.price_per_kg_rub;
    // Явные поля part.json переопределяют таблицу, если материал не выбран
    // флагом --material. Старая числовая плотность работает так же.
    if material_override.is_none()
        && let Some(material) = part_material
    {
        if let Some(value) = material_number(material, "density_g_cm3")? {
            density = value;
        }
        if let Some(value) = material_number(material, "price_per_kg_rub")? {
            price = value;
        }
    }
    if let Some(value) = density_override {
        density = positive_finite(value, "--density")?;
    }
    Ok(ResolvedMaterial {
        id: base.id,
        name: base.name,
        density_g_cm3: density,
        price_per_kg_rub: price,
        price_reference: true,
    })
}

/// Метаданные материала для 3MF: `[("Material", id), ("Density", плотность)]`.
///
/// Возвращает пустой список, если материал не задан явно (нет `material` в
/// `part.json` и не передан `--material`): тогда 3MF не меняется.
///
/// # Errors
/// Как у [`resolve`].
pub fn export_metadata(
    part_material: Option<&Value>,
    material_override: Option<&str>,
) -> Result<Vec<(String, String)>, CadError> {
    let explicit =
        material_override.is_some() || part_material.is_some_and(|material| !material.is_null());
    if !explicit {
        return Ok(Vec::new());
    }
    let resolved = resolve(part_material, material_override, None)?;
    Ok(vec![
        ("Material".to_string(), resolved.id.to_string()),
        ("Density".to_string(), format!("{}", resolved.density_g_cm3)),
    ])
}

/// Таблица материалов в JSON-виде (`qc materials --json`).
pub fn list_json() -> Value {
    let materials: Vec<Value> = MATERIALS
        .iter()
        .map(|material| {
            json!({
                "id": material.id,
                "name": material.name,
                "density_g_cm3": material.density_g_cm3,
                "price_per_kg_rub": material.price_per_kg_rub,
                "price_reference": true,
            })
        })
        .collect();
    json!({
        "materials": materials,
        "price_reference": true,
        "price_note": PRICE_NOTE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_eight_materials() {
        assert_eq!(MATERIALS.len(), 8);
        for material in MATERIALS {
            assert!(material.density_g_cm3 > 0.0, "{}", material.id);
            assert!(material.price_per_kg_rub > 0.0, "{}", material.id);
        }
    }

    #[test]
    fn find_supports_case_and_aliases() {
        assert_eq!(find("PLA").map(|material| material.id), Some("pla"));
        assert_eq!(find("pa").map(|material| material.id), Some("nylon"));
        assert!(find("unobtainium").is_none());
    }

    #[test]
    fn legacy_density_overrides_default() {
        let material = json!({ "density_g_cm3": 7.85 });
        let resolved = resolve(Some(&material), None, None).expect("материал");
        assert_eq!(resolved.id, "pla");
        assert!((resolved.density_g_cm3 - 7.85).abs() < 1e-12);
        assert!((resolved.price_per_kg_rub - 1200.0).abs() < 1e-12);
    }

    #[test]
    fn unknown_id_is_model_error() {
        let material = json!({ "id": "unobtainium" });
        let err = resolve(Some(&material), None, None).expect_err("ошибка");
        assert!(matches!(err, CadError::InvalidParameter(_)));
    }
}

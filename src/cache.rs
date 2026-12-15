//! Инкрементальный кэш префиксов построения детали (QP-107).
//!
//! Обычный `Part::evaluate` на каждой правке пересобирает всё тело с нуля.
//! `EvalCache` запоминает промежуточные тела (чекпоинты) после каждой фичи и
//! ключ — точное состояние истории до этого шага. Повторный `evaluate`
//! не меняет префикс: либо возвращает сохранённое тело (полное попадание),
//! либо пересчитывает только суффикс фич, изменившихся после ближайшего
//! чекпоинта.
//!
//! Ключ — FNV-1a-подобный накопительный хэш разрешённых `Feature` +
//! параметров + `base_dir` (для STEP-путей). При совпадении хэша состояние
//! дополнительно сверяется целиком (`Vec<Feature>` + параметры + `base_dir`),
//! поэтому коллизия не может отдать устаревшее тело.
//!
//! Кэш живёт в объекте и не глобальный: переживает между вызовами, но не
//! течёт между разными деталями (ключ частично зависит от состояния `Part`).
//!
//! # Тип `Solid`
//!
//! В `cadrum 0.9.3` `Solid` реализует `Clone` (глубокое копирование B-rep —
//! дорого) и дешёвый `Solid::shallow()` (общая геометрия, новый дескриптор).
//! Мы храним каждый чекпоинт как владельца `Solid`, а наружу отдаём
//! `shallow()`-копию — повторная выдача тела стоит почти ничего.
//!
//! `TopoDS_Solid` в кадруме помечен `unsafe impl Send` (без `Sync`), поэтому
//! `Solid: Send, !Sync`; `EvalCache: Send, !Sync`. `Part` не меняется и
//! остаётся `Send + Sync`. Кэш подключают те, кто уже работает в одном потоке
//! (GUI): `EvalCache::evaluate(&mut self, &part)`.
//!
//! # Как использовать
//!
//! ```ignore
//! use qubite_cad::cache::EvalCache;
//!
//! let mut cache = EvalCache::new();
//! let solid = cache.evaluate(&part)?;          // холодостроит, заполняет чекпоинты
//! let again = cache.evaluate(&part)?;          // повторно — почти мгновенно
//! assert_eq!(solid.volume(), again.volume());
//! ```
//!
//! GUI/CLI могут держать один `EvalCache` на документ и после каждой правки
//! вызывать `evaluate`/`evaluate_prefix`; тело строится только для суффикса
//! изменённых фич.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::path::PathBuf;

use cadrum::Solid;

use crate::error::CadError;
use crate::part::{EvalReport, Feature, FeatureStatus, ParamValue, Part, apply_kind};

/// Максимум тел-чекпоинтов в кэше по умолчанию.
///
/// Хранит историю префиксов (обычно конец-смежную), ограничение защищает от
/// неограниченного роста памяти. См. [`EvalCache::with_capacity`].
pub const DEFAULT_MAX_ENTRIES: usize = 8;

/// Статистика кэша префиксов ([`EvalCache::stats`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Сколько чекпоинтов хранится сейчас.
    pub entries: usize,
    /// Сколько вызовов полностью удовлетворились кэшем (`features_built == 0`).
    pub hits: u64,
    /// Сколько вызовов хоть что-то перестроили.
    pub misses: u64,
    /// Фич, реально применённых к телу в последнем вызове (без подавленных).
    pub features_built: usize,
    /// Фич префикса, взятых из кэша в последнем вызове (без подавленных).
    pub features_reused: usize,
}

/// Чекпоинт: точное состояние истории и тело после `prefix_len` фич.
struct Entry {
    /// Накопительный хэш состояния (`prefix_keys`).
    key: u64,
    /// Сколько фич включено в это состояние (`= последний индекс + 1`).
    prefix_len: usize,
    /// Точная копия `features[0..prefix_len]` для сверки при попадании.
    features: Vec<Feature>,
    /// Точная копия `parameters` на момент построения.
    parameters: BTreeMap<String, ParamValue>,
    /// `base_dir` для разрешения относительных STEP-путей.
    base_dir: Option<PathBuf>,
    /// Тело после `prefix_len` фич (владелец; наружу отдаются `shallow()`-копии).
    solid: Solid,
    /// Метка последнего использования (для вытеснения LRU).
    last_used: u64,
}

/// Инкрементальный кэш префиксов одной детали.
///
/// Не глобальный и не `Sync` (см. документацию модуля). Держите один экземпляр
/// на документ и переиспользуйте между правками.
pub struct EvalCache {
    entries: Vec<Entry>,
    max_entries: usize,
    /// Монотонный счётчик «использований» для LRU-вытеснения.
    clock: u64,
    hits: u64,
    misses: u64,
    last_built: usize,
    last_reused: usize,
}

impl Default for EvalCache {
    fn default() -> Self {
        Self::new()
    }
}

impl EvalCache {
    /// Кэш с лимитом [`DEFAULT_MAX_ENTRIES`] тел-чекпоинтов.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_ENTRIES)
    }

    /// Кэш с заданным максимальным числом тел-чекпоинтов (не меньше 1).
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            entries: Vec::new(),
            max_entries: max_entries.max(1),
            clock: 0,
            hits: 0,
            misses: 0,
            last_built: 0,
            last_reused: 0,
        }
    }

    /// Очищает кэш и сбрасывает счётчики попаданий/промахов.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.hits = 0;
        self.misses = 0;
        self.last_built = 0;
        self.last_reused = 0;
    }

    /// Число хранимых чекпоинтов.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true`, если чекпоинтов нет.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Статистика кэша (см. [`CacheStats`]).
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.entries.len(),
            hits: self.hits,
            misses: self.misses,
            features_built: self.last_built,
            features_reused: self.last_reused,
        }
    }

    /// Строит всю деталь (как `Part::evaluate`) с переиспользованием кэша.
    ///
    /// # Errors
    /// Как у [`EvalCache::evaluate_prefix`] с `prefix = features.len()`.
    pub fn evaluate(&mut self, part: &Part) -> Result<Solid, CadError> {
        self.evaluate_prefix(part, part.features.len())
    }

    /// Строит отчёт о детали (как [`Part::evaluate_report`]), переиспользуя
    /// кэш префиксов.
    ///
    /// Успешный случай (включая `rollback`) собирается из кэшированного тела:
    /// активные фичи — [`FeatureStatus::Ok`], подавленные — `Disabled`, за
    /// маркером `rollback` — `AfterRollback`, `failed_at = None`.
    ///
    /// Если тело построить не удалось (ошибка фичи, `rollback = 0` или все
    /// активные фичи подавлены), кэш очищается и отчёт строится заново без
    /// кэша через [`Part::evaluate_report`] — так статусы и сообщение об
    /// ошибке остаются точными.
    pub fn evaluate_report(&mut self, part: &Part) -> EvalReport {
        let n = part.features.len();
        let built = part.rollback.unwrap_or(n).min(n);
        if built > 0
            && let Ok(solid) = self.evaluate_prefix(part, built)
        {
            let mut statuses = vec![FeatureStatus::Ok; n];
            for (i, status) in statuses.iter_mut().enumerate().take(built) {
                if !part.features[i].enabled {
                    *status = FeatureStatus::Disabled;
                }
            }
            for status in statuses.iter_mut().skip(built) {
                *status = FeatureStatus::AfterRollback;
            }
            let last_applied = (0..built).rev().find(|&i| part.features[i].enabled);
            return EvalReport {
                solid: Some(solid),
                statuses,
                failed_at: None,
                last_applied,
            };
        }
        self.clear();
        part.evaluate_report()
    }

    /// Строит первые `prefix` фич (как `Part::evaluate_prefix`), переиспользуя
    /// кэшированные чекпоинты.
    ///
    /// Пересчитываются только фичи после ближайшего совпавшего чекпоинта;
    /// промежуточные тела снова запоминаются. Результат (объём/габариты)
    /// совпадает с холодным `Part::evaluate_prefix`.
    ///
    /// # Errors
    /// Как у `Part::evaluate_prefix`: при `prefix == 0` или когда ни одна
    /// фича до маркера не построилась — [`CadError::InvalidParameter`];
    /// геометрический сбой фичи — ошибка ядра.
    pub fn evaluate_prefix(&mut self, part: &Part, prefix: usize) -> Result<Solid, CadError> {
        let bound = prefix.min(part.features.len());
        let keys = prefix_keys(part, bound);

        // Ищем самый длинный совпавший чекпоинт: от конца префикса вниз.
        let mut reused = 0usize;
        let mut start = 0usize;
        let mut solid: Option<Solid> = None;
        for p in (0..bound).rev() {
            if let Some(index) = self.find_match(part, &keys, p) {
                self.clock += 1;
                self.entries[index].last_used = self.clock;
                let shallow = self.entries[index].solid.shallow();
                reused = p + 1;
                start = p + 1;
                solid = Some(shallow);
                break;
            }
        }

        let mut built = 0usize;
        let mut error: Option<CadError> = None;
        for (i, &key) in keys.iter().enumerate().take(bound).skip(start) {
            let feature = &part.features[i];
            if !feature.enabled {
                continue;
            }
            match apply_kind(solid.as_ref(), &part.features, i, part.base_dir.as_deref()) {
                Ok(next) => {
                    built += 1;
                    // Запоминаем чекпоинт после фичи `i`, продолжаем на владельце.
                    self.store_checkpoint(part, key, i, &next);
                    solid = Some(next);
                }
                Err(err) => {
                    error = Some(err);
                    break;
                }
            }
        }

        self.last_reused = reused;
        self.last_built = built;
        if built == 0 {
            self.hits += 1;
        } else {
            self.misses += 1;
        }

        if let Some(solid) = solid {
            return Ok(solid);
        }
        if let Some(error) = error {
            return Err(error);
        }
        Err(CadError::InvalidParameter(
            "ничего не построено: все фичи префикса подавлены".to_string(),
        ))
    }

    /// Ищет чекпоинт, точно совпадающий с состоянием `part` после `p` фич.
    fn find_match(&self, part: &Part, keys: &[u64], p: usize) -> Option<usize> {
        self.entries.iter().position(|entry| {
            entry.prefix_len == p + 1
                && entry.key == keys[p]
                && entry.parameters == part.parameters
                && entry.base_dir == part.base_dir
                && entry.features == part.features[..=p]
        })
    }

    /// Сохраняет/обновляет чекпоинт после фичи `i`; при переполнении
    /// вытесняет наименее использованный.
    fn store_checkpoint(&mut self, part: &Part, key: u64, i: usize, solid: &Solid) {
        let prefix_len = i + 1;
        if let Some(index) = self.entries.iter().position(|entry| {
            entry.prefix_len == prefix_len
                && entry.key == key
                && entry.parameters == part.parameters
                && entry.base_dir == part.base_dir
                && entry.features == part.features[..=i]
        }) {
            self.clock += 1;
            self.entries[index].last_used = self.clock;
            self.entries[index].solid = solid.shallow();
            return;
        }
        if self.entries.len() >= self.max_entries
            && let Some((position, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.last_used)
        {
            self.entries.remove(position);
        }
        self.clock += 1;
        self.entries.push(Entry {
            key,
            prefix_len,
            features: part.features[..=i].to_vec(),
            parameters: part.parameters.clone(),
            base_dir: part.base_dir.clone(),
            solid: solid.shallow(),
            last_used: self.clock,
        });
    }
}

/// Накопительные ключи состояния `features[0..bound]`: `keys[p]` — хэш
/// состояния до фичи `p` включительно.
fn prefix_keys(part: &Part, bound: usize) -> Vec<u64> {
    let seed = state_seed(part);
    let mut keys = Vec::with_capacity(bound.min(part.features.len()));
    let mut running = seed;
    for (index, feature) in part.features.iter().take(bound).enumerate() {
        let mut hasher = DefaultHasher::new();
        hasher.write_usize(index);
        hasher.write_u8(u8::from(feature.enabled));
        let kind = serde_json::to_vec(&feature.kind).unwrap_or_default();
        hasher.write(&kind);
        let feature_hash = hasher.finish();
        // FNV-1a-подобное смешивание с накопленным значением.
        running ^= feature_hash;
        running = running.wrapping_mul(0x0000_0100_0000_01b3);
        keys.push(running);
    }
    keys
}

/// Семя ключа: часть состояния, не входящая в фичи, но влияющая на геометрию —
/// таблица параметров и `base_dir` (относительные STEP-пути).
fn state_seed(part: &Part) -> u64 {
    let mut hasher = DefaultHasher::new();
    let parameters = serde_json::to_vec(&part.parameters).unwrap_or_default();
    hasher.write(&parameters);
    hasher.write_u8(0xff);
    if let Some(dir) = &part.base_dir {
        hasher.write(dir.as_os_str().as_encoded_bytes());
    }
    hasher.write_u8(0xfe);
    hasher.finish()
}

/// Compile-time проверка свойств потока, задокументированных модулем.
#[allow(dead_code)]
fn assert_is_send<T: Send + ?Sized>() {}
#[allow(dead_code)]
fn _assert() {
    // `Solid` помечен в кадруме как `Send` (без `Sync`), поэтому и `EvalCache`
    // переносится между потоками, но не используется из нескольких потоков.
    assert_is_send::<Solid>();
    assert_is_send::<EvalCache>();
}

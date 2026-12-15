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
//! Чекпоинты после первого чтения внешнего STEP не сохраняются: содержимое
//! файла может измениться без изменения истории детали.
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
use crate::part::{EvalReport, Feature, FeatureKind, FeatureStatus, ParamValue, Part, apply_kind};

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
    /// Сколько вызовов успешно переиспользовали тело без перестроения.
    pub hits: u64,
    /// Сколько вызовов не были попаданием в кэш.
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

/// Результат прохода; частичное тело и ошибка не взаимоисключающие.
struct Build {
    solid: Option<Solid>,
    last_applied: Option<usize>,
    failure: Option<(usize, CadError)>,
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

    /// Строгое построение как [`Part::evaluate`]: учитывает маркер отката,
    /// а ошибка активной фичи не превращается в успех с частичным телом.
    pub fn evaluate(&mut self, part: &Part) -> Result<Solid, CadError> {
        let build = self.build_prefix(part, part.built_count());
        if let Some((_, error)) = build.failure {
            return Err(error);
        }
        build.solid.ok_or_else(|| {
            CadError::InvalidParameter(
                "нет построенного тела: все фичи до маркера подавлены или rollback равен 0"
                    .to_string(),
            )
        })
    }

    /// Отчёт как [`Part::evaluate_report`]: сохраняет частичное тело для
    /// визуальной диагностики, но точно отмечает ошибку, блокировку следующих
    /// шагов и последнюю успешно применённую фичу.
    pub fn evaluate_report(&mut self, part: &Part) -> EvalReport {
        let bound = part.built_count();
        let build = self.build_prefix(part, bound);
        let failed_at = build.failure.as_ref().map(|(index, _)| *index);
        let statuses = part
            .features
            .iter()
            .enumerate()
            .map(|(i, feature)| {
                if i >= bound {
                    return FeatureStatus::AfterRollback;
                }
                if let Some((failed, err)) = &build.failure {
                    if i == *failed {
                        // Same canonical diagnostic as Part::evaluate_report.
                        let kind = feature.kind.type_name();
                        let name = feature.name.as_deref().unwrap_or(kind);
                        return FeatureStatus::Error {
                            message: format!(
                                "features[{i}] (id={}, «{name}», {kind}): {err}",
                                feature.id
                            ),
                        };
                    }
                    if i > *failed {
                        return FeatureStatus::Blocked;
                    }
                }
                if feature.enabled {
                    FeatureStatus::Ok
                } else {
                    FeatureStatus::Disabled
                }
            })
            .collect();

        EvalReport {
            solid: build.solid,
            statuses,
            failed_at,
            last_applied: build.last_applied,
        }
    }

    /// Показ первых `prefix` шагов независимо от отката, с теми же
    /// частичными результатами, что у [`Part::evaluate_prefix`].
    pub fn evaluate_prefix(&mut self, part: &Part, prefix: usize) -> Result<Solid, CadError> {
        let build = self.build_prefix(part, prefix.min(part.features.len()));
        if let Some(solid) = build.solid {
            return Ok(solid);
        }
        if let Some((_, error)) = build.failure {
            return Err(error);
        }
        Err(CadError::InvalidParameter(
            "ничего не построено: все фичи префикса подавлены".to_string(),
        ))
    }

    fn build_prefix(&mut self, part: &Part, bound: usize) -> Build {
        let cacheable = part.features[..bound]
            .iter()
            .position(|feature| feature.enabled && reads_step(&feature.kind, &part.features))
            .unwrap_or(bound);
        let keys = prefix_keys(part, cacheable);

        // Start at the latest matching successful checkpoint.
        let mut start = 0;
        let mut solid = None;
        for p in (0..cacheable).rev() {
            if let Some(index) = self.find_match(part, &keys, p) {
                self.clock += 1;
                self.entries[index].last_used = self.clock;
                solid = Some(self.entries[index].solid.shallow());
                start = p + 1;
                break;
            }
        }
        let reused = part.features[..start]
            .iter()
            .filter(|feature| feature.enabled)
            .count();
        let mut last_applied = start.checked_sub(1);
        let mut built = 0;
        let mut failure = None;
        for i in start..bound {
            if !part.features[i].enabled {
                continue;
            }
            match apply_kind(solid.as_ref(), &part.features, i, part.base_dir.as_deref()) {
                Ok(next) => {
                    built += 1;
                    last_applied = Some(i);
                    if let Some(&key) = keys.get(i) {
                        self.store_checkpoint(part, key, i, &next);
                    }
                    solid = Some(next);
                }
                Err(error) => {
                    failure = Some((i, error));
                    break;
                }
            }
        }

        self.last_reused = reused;
        self.last_built = built;
        if built == 0 && reused > 0 && failure.is_none() {
            self.hits += 1;
        } else {
            self.misses += 1;
        }

        Build {
            solid,
            last_applied,
            failure,
        }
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

fn reads_step(kind: &FeatureKind, features: &[Feature]) -> bool {
    match kind {
        FeatureKind::Step { .. } => true,
        // A pattern or mirror can use the tool of a suppressed source.
        FeatureKind::LinearPattern { of, .. }
        | FeatureKind::CircularPattern { of, .. }
        | FeatureKind::Mirror { of, .. } => features
            .get(*of)
            .is_some_and(|source| matches!(source.kind, FeatureKind::Step { .. })),
        _ => false,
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

//! Инкрементальный кэш префиксов построения детали (QP-107).
//!
//! Обычный `Part::evaluate` на каждой правке пересобирает всё тело с нуля.
//! `EvalCache` запоминает промежуточные тела (чекпоинты) после каждой фичи и
//! ключ — точное состояние истории до этого шага. Повторный `evaluate`
//! не меняет префикс: либо возвращает сохранённое тело (полное попадание),
//! либо пересчитывает только суффикс фич, изменившихся после ближайшего
//! чекпоинта.
//!
//! Чекпоинты одного построения делят снимок разрешённых фич. При поиске
//! сравниваем фичи напрямую, без сериализации JSON и без риска коллизии.
//! Чекпоинты после операции, читающей STEP, не сохраняются: результат зависит
//! от содержимого внешнего файла, которое может измениться между вызовами.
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
use std::path::PathBuf;
use std::sync::Arc;

use cadrum::Solid;

use crate::error::CadError;
use crate::part::{Feature, FeatureKind, ParamValue, Part, apply_kind};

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
    /// Сколько вызовов вернули тело из кэша без перестроения.
    pub hits: u64,
    /// Сколько вызовов строили фичи или не вернули тело из кэша.
    pub misses: u64,
    /// Фич, реально применённых к телу в последнем вызове (без подавленных).
    pub features_built: usize,
    /// Фич префикса, взятых из кэша в последнем вызове (без подавленных).
    pub features_reused: usize,
}

/// Снимок фич, общий для всех чекпоинтов одного построения.
struct Snapshot {
    features: Vec<Feature>,
    parameters: BTreeMap<String, ParamValue>,
    base_dir: Option<PathBuf>,
}

/// Чекпоинт: точное состояние истории и тело после `prefix_len` фич.
struct Entry {
    snapshot: Arc<Snapshot>,
    prefix_len: usize,
    /// Сколько фич было применено (без подавленных).
    applied: usize,
    solid: Solid,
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

    /// Строит деталь как [`Part::evaluate`], учитывая маркер отката и
    /// возвращая ошибку при сбое любой активной фичи.
    pub fn evaluate(&mut self, part: &Part) -> Result<Solid, CadError> {
        self.build(part, part.built_count(), false)
    }

    /// Строит только первые `prefix` фич, независимо от маркера отката.
    /// При сбое после успешной фичи возвращает последнее тело, как
    /// [`Part::evaluate_prefix`].
    pub fn evaluate_prefix(&mut self, part: &Part, prefix: usize) -> Result<Solid, CadError> {
        self.build(part, prefix.min(part.features.len()), true)
    }

    fn build(&mut self, part: &Part, bound: usize, allow_partial: bool) -> Result<Solid, CadError> {
        // Pattern/mirror reference a tool even when the source feature is disabled.
        let cacheable = part.features[..bound]
            .iter()
            .position(|f| {
                f.enabled
                    && match f.kind {
                        FeatureKind::Step { .. } => true,
                        FeatureKind::Mirror { of, .. } | FeatureKind::LinearPattern { of, .. } => {
                            part.features.get(of).is_some_and(|source| {
                                matches!(source.kind, FeatureKind::Step { .. })
                            })
                        }
                        _ => false,
                    }
            })
            .unwrap_or(bound);
        let mut reused = 0;
        let mut start = 0;
        let mut solid = None;
        if let Some(index) = self.find_match(part, cacheable) {
            self.clock += 1;
            let entry = &mut self.entries[index];
            entry.last_used = self.clock;
            reused = entry.applied;
            start = entry.prefix_len;
            solid = Some(entry.solid.shallow());
        }

        let mut snapshot = None;
        let mut built = 0;
        let mut error = None;
        for i in start..bound {
            if !part.features[i].enabled {
                continue;
            }
            match apply_kind(solid.as_ref(), &part.features, i, part.base_dir.as_deref()) {
                Ok(next) => {
                    built += 1;
                    if i < cacheable {
                        let snapshot = snapshot.get_or_insert_with(|| {
                            Arc::new(Snapshot {
                                features: part.features[..cacheable].to_vec(),
                                parameters: part.parameters.clone(),
                                base_dir: part.base_dir.clone(),
                            })
                        });
                        self.store_checkpoint(snapshot, i + 1, reused + built, &next);
                    }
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
        if built == 0 && error.is_none() && solid.is_some() {
            self.hits += 1;
        } else {
            self.misses += 1;
        }

        match (solid, error) {
            (Some(solid), error) if allow_partial || error.is_none() => Ok(solid),
            (_, Some(error)) => Err(error),
            _ => Err(CadError::InvalidParameter(if allow_partial {
                "ничего не построено: все фичи префикса подавлены".to_string()
            } else {
                "нет построенного тела: все фичи до маркера подавлены или rollback равен 0"
                    .to_string()
            })),
        }
    }

    /// Выбирает длиннейший совпавший префикс. Один снимок сравнивается
    /// лишь раз, даже если на него ссылаются все восемь чекпоинтов.
    fn find_match(&self, part: &Part, bound: usize) -> Option<usize> {
        let mut best_len = 0;
        let mut best = None;
        let mut compared: Vec<(&Arc<Snapshot>, usize)> = Vec::new();
        // Свежие чекпоинты обычно длиннее: полное попадание не требует
        // даже создавать список проверенных снимков.
        for (index, entry) in self.entries.iter().enumerate().rev() {
            if entry.prefix_len <= best_len || entry.prefix_len > bound {
                continue;
            }
            let snapshot = &entry.snapshot;
            if snapshot.parameters != part.parameters || snapshot.base_dir != part.base_dir {
                continue;
            }
            let common = if let Some((_, len)) = compared
                .iter()
                .find(|(seen, _)| Arc::ptr_eq(seen, snapshot))
            {
                *len
            } else {
                let limit = entry.prefix_len;
                let len = snapshot.features[..limit]
                    .iter()
                    .zip(&part.features[..limit])
                    .take_while(|(a, b)| a == b)
                    .count();
                // Сохраняем только найденное расхождение: если весь
                // префикс совпал, другой (более длинный) может отличаться.
                if len < limit {
                    compared.push((snapshot, len));
                }
                len
            };
            if common >= entry.prefix_len {
                best = Some(index);
                best_len = entry.prefix_len;
                if best_len == bound {
                    break;
                }
            }
        }
        best
    }

    fn store_checkpoint(
        &mut self,
        snapshot: &Arc<Snapshot>,
        prefix_len: usize,
        applied: usize,
        solid: &Solid,
    ) {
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
            snapshot: Arc::clone(snapshot),
            prefix_len,
            applied,
            solid: solid.shallow(),
            last_used: self.clock,
        });
    }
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

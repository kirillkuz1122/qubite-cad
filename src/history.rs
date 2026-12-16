//! Команды над историей построения детали.
//!
//! Все изменения `Part.features` (кроме прямой загрузки JSON) должны идти
//! через [`apply`]: он проверяет аргументы, атомарно меняет модель (при
//! ошибке аргументов `Part` не меняется) и возвращает [`Change`] со свежим
//! [`EvalReport`]. Геометрическая ошибка не откатывает команду — она лежит в
//! отчёте, это допустимое состояние истории.

use crate::error::CadError;
use crate::part::{
    EdgeSelector, EvalReport, Feature, FeatureKind, FeatureStatus, MAX_FEATURE_NAME_LEN, Mode,
    Part, validate_kind,
};

/// Команда изменения истории.
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryCommand {
    /// Вставить новую фичу перед позицией `at` (`0..=len`).
    Add {
        /// Тип и параметры фичи.
        kind: FeatureKind,
        /// Позиция вставки `0..=len`.
        at: usize,
    },
    /// Изменить параметры/режим фичи; тип не меняется.
    Update {
        /// Позиция фичи.
        position: usize,
        /// Новое тело фичи (тот же тип).
        kind: FeatureKind,
    },
    /// Удалить фичу (последнюю нельзя).
    Delete {
        /// Позиция фичи.
        position: usize,
    },
    /// Переставить фичу: `from` → `to` (индекс после извлечения).
    Move {
        /// Откуда.
        from: usize,
        /// Куда (индекс в списке без извлечённого элемента).
        to: usize,
    },
    /// Переименовать фичу; `None`/пустая строка сбрасывает подпись.
    Rename {
        /// Позиция фичи.
        position: usize,
        /// Новая подпись.
        name: Option<String>,
    },
    /// Подавить/включить фичу.
    SetEnabled {
        /// Позиция фичи.
        position: usize,
        /// `false` — подавить.
        enabled: bool,
    },
    /// Дублировать фичу в позицию `position + 1` с новым `id`.
    Duplicate {
        /// Позиция оригинала.
        position: usize,
    },
    /// Поставить маркер `rollback` на `built` (`== len` снимает маркер).
    SetRollback {
        /// Сколько первых фич строить.
        built: usize,
    },
}

/// Результат применения команды: свежий отчёт и фича в фокусе.
#[derive(Debug)]
pub struct Change {
    /// Отчёт о построении после команды.
    pub report: EvalReport,
    /// `id` фичи, которую логично выделить после команды.
    pub focus_id: Option<u32>,
    /// Менялась ли геометрия: `false` для `Rename` и no-op `SetEnabled`
    /// (тогда GUI не пересобирает сеть).
    pub geometry_changed: bool,
}

/// Применяет команду к детали. При ошибке аргументов `part` не меняется.
///
/// # Errors
/// [`CadError::InvalidParameter`] — некорректная позиция/id/имя/тип или
/// попытка удалить последнюю фичу.
pub fn apply(part: &mut Part, command: HistoryCommand) -> Result<Change, CadError> {
    let mut previous = None;
    apply_with_previous(part, command, &mut previous)
}

/// Применяет команду, переиспользуя `previous` для `Rename`/`SetEnabled`,
/// когда геометрия заведомо не меняется (без повторного `evaluate_report`).
/// Для остальных команд (или если старый отчёт не подходит) строит новый
/// отчёт; на ошибке аргументов `previous` не расходуется.
///
/// # Errors
/// Как у [`apply`].
pub fn apply_with_previous(
    part: &mut Part,
    command: HistoryCommand,
    previous: &mut Option<EvalReport>,
) -> Result<Change, CadError> {
    enum Reuse {
        None,
        Rename(usize),
        SetEnabled { position: usize, enabled: bool },
    }
    let reuse = match &command {
        HistoryCommand::Rename { position, .. } => Reuse::Rename(*position),
        HistoryCommand::SetEnabled { position, enabled } => Reuse::SetEnabled {
            position: *position,
            enabled: *enabled,
        },
        _ => Reuse::None,
    };
    let focus_id = stage(part, command)?;
    match reuse {
        Reuse::Rename(position) => {
            if let Some(mut report) = previous.take() {
                refresh_error_name(&mut report, part, position);
                return Ok(Change {
                    report,
                    focus_id,
                    geometry_changed: false,
                });
            }
        }
        Reuse::SetEnabled { position, enabled } => {
            if let Some(report) = previous.take()
                && let Some(report) = reuse_set_enabled(report, position, enabled)
            {
                return Ok(Change {
                    report,
                    focus_id,
                    geometry_changed: false,
                });
            }
        }
        Reuse::None => *previous = None,
    }
    let report = part.evaluate_report();
    Ok(Change {
        report,
        focus_id,
        geometry_changed: true,
    })
}

/// Mutate a staged document without rebuilding it. Use only on a candidate
/// document; the caller must evaluate and decide whether to commit it.
pub(crate) fn stage(part: &mut Part, command: HistoryCommand) -> Result<Option<u32>, CadError> {
    let focus_id = execute(part, command)?;
    normalize_rollback(part);
    Ok(focus_id)
}

/// A draft edit replayed against the unchanged saved feature. A move is
/// a transient coordinate preference, never a new serialized relation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SketchEditIntent {
    Relation(crate::exact_sketch::relations::RelationEdit),
    MoveAnchor(crate::exact_sketch::constraints::AnchorMove),
}

fn relation_intents(
    edits: &[crate::exact_sketch::relations::RelationEdit],
) -> Result<Vec<SketchEditIntent>, CadError> {
    check_edit_count(edits.len())?;
    Ok(edits
        .iter()
        .copied()
        .map(SketchEditIntent::Relation)
        .collect())
}

fn check_edit_count(count: usize) -> Result<(), CadError> {
    if count > crate::exact_sketch::constraints::MAX_CONSTRAINTS {
        return Err(CadError::InvalidParameter("too many sketch edits".into()));
    }
    Ok(())
}

/// Relation-only compatibility entry point.
pub fn preview_relation_edits(
    part: &Part,
    position: usize,
    edits: &[crate::exact_sketch::relations::RelationEdit],
) -> Result<Part, CadError> {
    preview_sketch_edits(part, position, &relation_intents(edits)?)
}

/// Replay the exact user intents against a copy of the saved feature, never
/// accepting a caller-supplied replacement topology or formula. Each move
/// uses the affine chart of the preceding edit, not a replacement point set.
/// The result is a *candidate*: evaluate all active dependencies before
/// committing it to the document or replacing a file.
pub fn preview_sketch_edits(
    part: &Part,
    position: usize,
    edits: &[SketchEditIntent],
) -> Result<Part, CadError> {
    use crate::exact_sketch::Curve;
    use crate::exact_sketch::constraints::{Axis, AxisLock};
    use crate::part::Profile;

    check_edit_count(edits.len())?;
    let mut candidate = part.clone();
    let feature = feature_at_mut(&mut candidate, position)?;
    let id = feature.id;
    if !feature.enabled || position >= part.built_count() || edits.is_empty() {
        return Err(CadError::InvalidParameter(
            "sketch edits require an active feature and at least one operation".into(),
        ));
    }
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        ..
    } = &mut feature.kind
    else {
        return Err(CadError::InvalidParameter(
            "sketch edits require a saved exact extrusion".into(),
        ));
    };

    let mut locks = Vec::new();
    let mut formula_radii = Vec::new();
    let has_source = part.feature_expression_source(id).is_some();
    if has_source {
        let source = part.feature_value_preserving_expressions(&part.features[position]);
        let raw = &source["profile"]["sketch"];
        for (i, point) in sketch.points.iter().enumerate() {
            for (index, axis) in [Axis::X, Axis::Y].into_iter().enumerate() {
                if raw["points"][i]["xy"][index].is_string() {
                    locks.push(AxisLock {
                        point: point.id,
                        axis,
                        mm: point.xy[index],
                    });
                }
            }
        }
        let loops = std::iter::once((&sketch.outer, &raw["outer"])).chain(
            sketch
                .holes
                .iter()
                .enumerate()
                .map(|(i, h)| (h, &raw["holes"][i])),
        );
        for (contour, json) in loops {
            for (i, curve) in contour.curves.iter().enumerate() {
                if let Curve::Circle { id, .. } = curve
                    && json["curves"][i]["radius"].is_string()
                {
                    formula_radii.push(*id);
                }
            }
        }
    }
    let mut pending_relations = Vec::new();
    for &edit in edits {
        match edit {
            SketchEditIntent::Relation(relation) => pending_relations.push(relation),
            SketchEditIntent::MoveAnchor(target) => {
                if !pending_relations.is_empty() {
                    **sketch = sketch.solve_relation_edits_with_radii(
                        &pending_relations,
                        &locks,
                        &formula_radii,
                    )?;
                    pending_relations.clear();
                }
                **sketch = sketch
                    .prepare_anchor_move(target.point, &locks)
                    .and_then(|plan| plan.apply(target.target_xy))
                    .map_err(|error| CadError::InvalidParameter(error.to_string()))?;
            }
        }
    }
    if !pending_relations.is_empty() {
        **sketch =
            sketch.solve_relation_edits_with_radii(&pending_relations, &locks, &formula_radii)?;
    }
    validate_kind(&feature.kind)?;
    if has_source {
        // Restore expressions over the new numeric fields and relation set,
        // not over the old profile. Re-evaluate to guard against stale input.
        let rebound = candidate.feature_value_preserving_expressions(&candidate.features[position]);
        let preview = candidate.features[position].kind.clone();
        candidate.set_feature_expression_source(id, rebound);
        candidate.resolve_expressions()?;
        if candidate.features[position].kind != preview {
            return Err(CadError::InvalidParameter(
                "the source formulas no longer match the sketch preview".into(),
            ));
        }
    }
    Ok(candidate)
}

#[cfg(feature = "gui")]
pub(crate) fn stage_relation_edits(
    part: &mut Part,
    position: usize,
    kind: FeatureKind,
    edits: &[crate::exact_sketch::relations::RelationEdit],
) -> Result<(), CadError> {
    stage_sketch_edits(part, position, kind, &relation_intents(edits)?)
}

#[cfg(feature = "gui")]
pub(crate) fn stage_sketch_edits(
    part: &mut Part,
    position: usize,
    kind: FeatureKind,
    edits: &[SketchEditIntent],
) -> Result<(), CadError> {
    let candidate = preview_sketch_edits(part, position, edits)?;
    if candidate.features[position].kind != kind {
        return Err(CadError::InvalidParameter(
            "sketch changed since edit preview; reopen it before applying".into(),
        ));
    }
    *part = candidate;
    Ok(())
}

/// Stage a single explicit saved relation change. Unlike a generic update,
/// removal permits a metadata delta but no geometry movement. Creation can
/// move existing numeric anchors, not replace the topology or operation.
#[cfg(feature = "gui")]
pub(crate) fn stage_relation_edit(
    part: &mut Part,
    position: usize,
    kind: FeatureKind,
    edit: crate::exact_sketch::relations::RelationEdit,
) -> Result<(), CadError> {
    use crate::exact_sketch::relations::RelationEdit;
    use crate::part::Profile;

    if !matches!(
        edit,
        RelationEdit::AddHorizontal(_) | RelationEdit::AddVertical(_) | RelationEdit::Remove(_)
    ) {
        return stage_relation_edits(part, position, kind, &[edit]);
    }
    let feature = feature_at_mut(part, position)?;
    let mut expected = feature.kind.clone();
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch: wanted },
        ..
    } = &mut expected
    else {
        return Err(CadError::InvalidParameter(
            "relation edit requires a saved exact extrusion".into(),
        ));
    };
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch: actual },
        ..
    } = &kind
    else {
        return Err(CadError::InvalidParameter(
            "relation edit cannot replace the exact profile".into(),
        ));
    };
    edit.apply(wanted)?;
    if !matches!(edit, RelationEdit::Remove(_)) && wanted.points.len() == actual.points.len() {
        for (prior, next) in wanted.points.iter_mut().zip(&actual.points) {
            if prior.id == next.id {
                prior.xy = next.xy;
            }
        }
    }
    if expected != kind {
        return Err(CadError::InvalidParameter(
            "relation edit changed unrelated feature, profile or topology data".into(),
        ));
    }
    validate_kind(&kind)?;
    feature.kind = kind;
    let id = feature.id;
    part.clear_feature_expression_source(id);
    normalize_rollback(part);
    Ok(())
}

/// Обновляет имя в сообщении ошибки переименованной фичи.
fn refresh_error_name(report: &mut EvalReport, part: &Part, position: usize) {
    let Some(FeatureStatus::Error { message }) = report.statuses.get_mut(position) else {
        return;
    };
    let Some(feature) = part.features.get(position) else {
        return;
    };
    let rest = message
        .split_once("): ")
        .map_or(message.as_str(), |(_, tail)| tail);
    let name = feature
        .name
        .clone()
        .unwrap_or_else(|| feature.kind.type_name().to_string());
    *message = format!(
        "features[{position}] (id={}, «{}», {}): {rest}",
        feature.id,
        name,
        feature.kind.type_name()
    );
}

/// Переиспользует отчёт для `SetEnabled`, только если изменение не влияет на
/// построенное тело/статусы (подавленная/заблокированная/за маркером фича или
/// no-op). Иначе возвращает `None` — нужен новый `evaluate_report`.
fn reuse_set_enabled(mut report: EvalReport, position: usize, enabled: bool) -> Option<EvalReport> {
    let old_status = report.statuses.get(position)?;
    match (old_status, enabled) {
        (FeatureStatus::AfterRollback, _) | (FeatureStatus::Disabled, false) => Some(report),
        (FeatureStatus::Disabled, true) => None,
        (FeatureStatus::Ok, true) | (FeatureStatus::Error { .. }, true) => Some(report),
        (FeatureStatus::Ok, false) | (FeatureStatus::Error { .. }, false) => None,
        (FeatureStatus::Blocked, true) => Some(report),
        (FeatureStatus::Blocked, false) => {
            // Фича уже не строилась из-за ошибки выше — меняется только статус.
            report.statuses[position] = FeatureStatus::Disabled;
            Some(report)
        }
    }
}

/// Выполняет мутацию и возвращает `id` фичи в фокусе.
fn execute(part: &mut Part, command: HistoryCommand) -> Result<Option<u32>, CadError> {
    match command {
        HistoryCommand::Add { kind, at } => {
            let len = part.features.len();
            if at > len {
                return Err(CadError::InvalidParameter(format!(
                    "add: позиция {at} вне диапазона 0..={len}"
                )));
            }
            validate_kind(&kind)?;
            let id = next_id(part);
            part.features.insert(at, Feature::with_kind(kind, id));
            if let Some(rollback) = part.rollback
                && at <= rollback
            {
                part.rollback = Some(rollback + 1);
            }
            Ok(Some(id))
        }
        HistoryCommand::Update { position, kind } => {
            let feature = feature_at_mut(part, position)?;
            if feature.kind.type_name() != kind.type_name() {
                return Err(CadError::InvalidParameter(format!(
                    "update: смена типа фичи запрещена ({} → {})",
                    feature.kind.type_name(),
                    kind.type_name()
                )));
            }
            feature
                .kind
                .preserve_saved_sketch_relations_on_update(&kind)?;
            validate_kind(&kind)?;
            feature.kind = kind;
            let id = feature.id;
            part.clear_feature_expression_source(id);
            Ok(Some(id))
        }
        HistoryCommand::Delete { position } => {
            let len = part.features.len();
            if len <= 1 {
                return Err(CadError::InvalidParameter(
                    "delete: нельзя удалить последнюю фичу — пустую геометрию задайте через rollback 0"
                        .to_string(),
                ));
            }
            if position >= len {
                return Err(CadError::InvalidParameter(format!(
                    "delete: позиция {position} вне диапазона 0..{len}"
                )));
            }
            let removed = part.features.remove(position);
            part.clear_feature_expression_source(removed.id);
            if let Some(rollback) = part.rollback
                && position < rollback
            {
                part.rollback = Some(rollback - 1);
            }
            // После удаления выбрать соседа.
            let focus = if position < part.features.len() {
                Some(part.features[position].id)
            } else {
                part.features.last().map(|feature| feature.id)
            };
            Ok(focus)
        }
        HistoryCommand::Move { from, to } => {
            let len = part.features.len();
            if from >= len {
                return Err(CadError::InvalidParameter(format!(
                    "move: позиция {from} вне диапазона 0..{len}"
                )));
            }
            if to > len {
                return Err(CadError::InvalidParameter(format!(
                    "move: цель {to} вне диапазона 0..={len}"
                )));
            }
            let feature = part.features.remove(from);
            let id = feature.id;
            // `to` — индекс после извлечения (0..=len-1), `len` — в конец.
            let insert_at = to.min(part.features.len());
            part.features.insert(insert_at, feature);
            // Маркер: как delete(from) + add(insert_at).
            if let Some(rollback) = part.rollback {
                let after_delete = if from < rollback {
                    rollback - 1
                } else {
                    rollback
                };
                let after_add = if insert_at <= after_delete {
                    after_delete + 1
                } else {
                    after_delete
                };
                part.rollback = Some(after_add);
            }
            Ok(Some(id))
        }
        HistoryCommand::Rename { position, name } => {
            let cleaned = clean_name(name)?;
            let feature = feature_at_mut(part, position)?;
            feature.name = cleaned;
            Ok(Some(feature.id))
        }
        HistoryCommand::SetEnabled { position, enabled } => {
            let feature = feature_at_mut(part, position)?;
            feature.enabled = enabled;
            Ok(Some(feature.id))
        }
        HistoryCommand::Duplicate { position } => {
            let original = part
                .features
                .get(position)
                .cloned()
                .ok_or_else(|| out_of_range(position, part.features.len()))?;
            let id = next_id(part);
            let source = part.feature_expression_source(original.id).cloned();
            let mut copy = original;
            copy.id = id;
            copy.name = copy.name.map(|name| format!("{name} (копия)"));
            let at = position + 1;
            part.features.insert(at, copy);
            if let Some(source) = source {
                part.set_feature_expression_source(id, source);
            }
            if let Some(rollback) = part.rollback
                && at <= rollback
            {
                part.rollback = Some(rollback + 1);
            }
            Ok(Some(id))
        }
        HistoryCommand::SetRollback { built } => {
            let len = part.features.len();
            if built > len {
                return Err(CadError::InvalidParameter(format!(
                    "rollback: {built} больше длины истории ({len})"
                )));
            }
            part.rollback = if built == len { None } else { Some(built) };
            Ok(None)
        }
    }
}

/// Следующий свободный `id` (монотонно; `next_feature_id` не уменьшается).
fn next_id(part: &mut Part) -> u32 {
    let max_id = part
        .features
        .iter()
        .map(|feature| feature.id)
        .max()
        .unwrap_or(0);
    let id = part.next_feature_id.max(max_id + 1).max(1);
    part.next_feature_id = id + 1;
    id
}

/// Фича по позиции с ошибкой в едином формате.
fn feature_at_mut(part: &mut Part, position: usize) -> Result<&mut Feature, CadError> {
    let len = part.features.len();
    part.features
        .get_mut(position)
        .ok_or_else(|| out_of_range(position, len))
}

fn out_of_range(position: usize, len: usize) -> CadError {
    CadError::InvalidParameter(format!("позиция {position} вне диапазона 0..{len}"))
}

/// Нормализует имя: пустая строка → `None`, длина ограничена
/// [`MAX_FEATURE_NAME_LEN`] символов.
fn clean_name(name: Option<String>) -> Result<Option<String>, CadError> {
    let Some(name) = name else {
        return Ok(None);
    };
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_FEATURE_NAME_LEN {
        return Err(CadError::InvalidParameter(format!(
            "name: длина не больше {MAX_FEATURE_NAME_LEN} символов"
        )));
    }
    Ok(Some(trimmed))
}

/// `Some(len)` → `None` после любой мутации.
fn normalize_rollback(part: &mut Part) {
    if let Some(rollback) = part.rollback
        && rollback >= part.features.len()
    {
        part.rollback = None;
    }
}

/// Вспомогательная функция для тестов/CLI: режим по умолчанию для типа.
pub fn default_kind(type_name: &str) -> Result<FeatureKind, CadError> {
    let at = [0.0; 3];
    let kind = match type_name {
        "box" => FeatureKind::Box {
            size: [20.0, 20.0, 20.0],
            at,
            mode: Mode::Add,
        },
        "cylinder" => FeatureKind::Cylinder {
            radius: 10.0,
            height: 20.0,
            segments: crate::part::DEFAULT_SEGMENTS,
            at,
            mode: Mode::Add,
        },
        "sphere" => FeatureKind::Sphere {
            radius: 10.0,
            segments: crate::part::DEFAULT_SEGMENTS,
            at,
            mode: Mode::Add,
        },
        "cone" => FeatureKind::Cone {
            radius: 10.0,
            height: 20.0,
            segments: crate::part::DEFAULT_SEGMENTS,
            at,
            mode: Mode::Add,
        },
        "extrude" => FeatureKind::Extrude {
            profile: crate::part::Profile::Circle { radius: 10.0 },
            height: 20.0,
            symmetric: false,
            on_plane: None,
            at,
            mode: Mode::Add,
        },
        "revolve" => FeatureKind::Revolve {
            profile: crate::part::Profile::Polygon {
                points: vec![[2.0, 0.0], [5.0, 0.0], [5.0, 10.0], [2.0, 10.0]],
            },
            angle_deg: 360.0,
            at,
            mode: Mode::Add,
        },
        "loft" => FeatureKind::Loft {
            sections: vec![
                crate::part::LoftSection {
                    profile: crate::part::Profile::Circle { radius: 10.0 },
                    at: [0.0, 0.0, 0.0],
                },
                crate::part::LoftSection {
                    profile: crate::part::Profile::Circle { radius: 10.0 },
                    at: [0.0, 0.0, 20.0],
                },
            ],
            ruled: false,
            mode: Mode::Add,
        },
        "sweep" => FeatureKind::Sweep {
            profile: crate::part::Profile::Circle { radius: 3.0 },
            path: crate::part::PathSpec::Polyline {
                points: vec![[0.0, 0.0, 0.0], [0.0, 20.0, 0.0], [10.0, 20.0, 0.0]],
                corner_radius: Some(5.0),
            },
            frame: None,
            mode: Mode::Add,
        },
        "coil" => FeatureKind::Coil {
            radius: 10.0,
            wire_radius: 1.0,
            pitch: 3.0,
            turns: 6.0,
            at,
            axis: crate::part::Axis::Z,
            handedness: crate::part::Handedness::Right,
            mode: Mode::Add,
        },
        "scale" => FeatureKind::Scale {
            factor: 2.0,
            center: None,
        },
        "split" => FeatureKind::Split {
            point: at,
            normal: [0.0, 0.0, 1.0],
            keep: crate::part::SplitKeep::Positive,
        },
        "offset" => FeatureKind::Offset { distance: 1.0 },
        "thread" => FeatureKind::Thread {
            kind: crate::part::ThreadKind::External,
            standard: Some("M10x1.5".to_string()),
            diameter: None,
            pitch: None,
            length: 12.0,
            at,
            axis: crate::part::Axis::Z,
            handedness: crate::part::Handedness::Right,
            clearance: None,
            mode: None,
        },
        "fillet_all" => FeatureKind::FilletAll { radius: 1.0 },
        "chamfer_all" => FeatureKind::ChamferAll { distance: 1.0 },
        "hole" => FeatureKind::Hole {
            radius: 3.0,
            depth: None,
            at,
            mode: Mode::Cut,
        },
        "shell" => FeatureKind::Shell {
            thickness: 2.0,
            open_top: true,
        },
        "fillet_edges" => FeatureKind::FilletEdges {
            radius: 1.0,
            edges: EdgeSelector::Indices { indices: vec![0] },
        },
        "chamfer_edges" => FeatureKind::ChamferEdges {
            distance: 1.0,
            edges: EdgeSelector::Indices { indices: vec![0] },
        },
        "linear_pattern" => FeatureKind::LinearPattern {
            of: 0,
            dx: 10.0,
            dy: 0.0,
            dz: 0.0,
            count: 2,
        },
        "circular_pattern" => FeatureKind::CircularPattern {
            of: 0,
            count: 2,
            axis: crate::part::Axis::Z,
            at,
            angle_deg: 360.0,
        },
        "mirror" => FeatureKind::Mirror {
            of: 0,
            plane: "yz".to_string(),
            offset: 0.0,
        },
        "text" => FeatureKind::Text {
            text: "H".to_string(),
            height: 8.0,
            depth: 1.0,
            at,
            mode: Mode::Add,
        },
        "rib" => FeatureKind::Rib {
            start: at,
            end: [10.0, 0.0, 0.0],
            thickness: 2.0,
            height: 5.0,
            mode: Mode::Add,
        },
        "sketch_extrude" => {
            return Err(CadError::InvalidParameter(
                "sketch_extrude: задайте фичу через --feature-json".to_string(),
            ));
        }
        "step" => {
            return Err(CadError::InvalidParameter(
                "step: задайте фичу через --feature-json с path к STEP-файлу".to_string(),
            ));
        }
        other => {
            return Err(CadError::InvalidParameter(format!(
                "неизвестный тип фичи «{other}» (box, cylinder, sphere, cone, extrude, revolve, \
                 loft, sweep, coil, thread, scale, split, offset, step, text, rib, fillet_all, \
                 chamfer_all, hole, shell, fillet_edges, chamfer_edges, linear_pattern, circular_pattern, mirror)"
            )));
        }
    };
    Ok(kind)
}

//! Reopen the numeric geometry of a saved SketchV1 in its existing operation.
//! The canvas is only a projection. IDs, topology and expressions stay in
//! the canonical profile, and the complete part is rebuilt before commit.

use crate::exact_sketch::constraints::{Axis, AxisLock};
use crate::exact_sketch::relations::{Relation, RelationEdit, RelationId};
use crate::exact_sketch::{Curve, CurveId, ExactSketch, MAX_COORD_MM, PointId};
use crate::history::SketchEditIntent;

use super::*;

#[path = "sketch_edit/alignment.rs"]
mod alignment;
use alignment::{Alignment, LineOverlay, Projection, StraightLine};

#[derive(Clone, Copy)]
enum NumberAddress {
    Anchor {
        index: usize,
        id: PointId,
        axis: usize,
    },
    Radius {
        hole: Option<usize>,
        index: usize,
        id: CurveId,
    },
}

impl NumberAddress {
    fn pointer(self) -> String {
        match self {
            Self::Anchor { index, axis, .. } => format!("/profile/sketch/points/{index}/xy/{axis}"),
            Self::Radius { hole, index, .. } => {
                let loop_path = hole.map_or_else(|| "outer".to_string(), |i| format!("holes/{i}"));
                format!("/profile/sketch/{loop_path}/curves/{index}/radius")
            }
        }
    }

    fn set(self, sketch: &mut ExactSketch, value: f64) -> Result<(), CadError> {
        let next = match self {
            Self::Anchor { index, id, axis } => sketch
                .points
                .get_mut(index)
                .filter(|point| point.id == id)
                .and_then(|point| point.xy.get_mut(axis)),
            Self::Radius { hole, index, id } => {
                let contour = match hole {
                    Some(index) => sketch.holes.get_mut(index),
                    None => Some(&mut sketch.outer),
                };
                match contour.and_then(|contour| contour.curves.get_mut(index)) {
                    Some(Curve::Circle {
                        id: current,
                        radius,
                        ..
                    }) if *current == id => Some(radius),
                    _ => None,
                }
            }
        };
        let Some(next) = next else {
            return Err(invalid(
                "Сохранённый контур изменился. Откройте редактирование заново.",
            ));
        };
        *next = value;
        Ok(())
    }
}

fn invalid(message: impl Into<String>) -> CadError {
    CadError::InvalidParameter(message.into())
}

fn contains_expression(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(_) => true,
        serde_json::Value::Object(fields) => fields.values().any(contains_expression),
        serde_json::Value::Array(items) => items.iter().any(contains_expression),
        _ => false,
    }
}

enum NumberInput {
    Literal(String),
    Expression(String),
}

struct NumberField {
    address: NumberAddress,
    baseline: f64,
    input: NumberInput,
}

impl NumberField {
    fn new(
        address: NumberAddress,
        baseline: f64,
        source: &serde_json::Value,
    ) -> Result<Self, CadError> {
        let input = match source.pointer(&address.pointer()) {
            Some(serde_json::Value::String(expression)) => {
                NumberInput::Expression(expression.clone())
            }
            Some(serde_json::Value::Number(_)) => NumberInput::Literal(baseline.to_string()),
            _ => {
                return Err(invalid(
                    "Не удалось прочитать исходное координатное поле профиля.",
                ));
            }
        };
        Ok(Self {
            address,
            baseline,
            input,
        })
    }

    fn proposed(&self) -> Result<Option<f64>, CadError> {
        let NumberInput::Literal(text) = &self.input else {
            return Ok(None);
        };
        let value: f64 = text
            .trim()
            .replace(',', ".")
            .parse()
            .map_err(|_| invalid("Введите число в миллиметрах, например 4,25."))?;
        if !value.is_finite() || value.abs() > MAX_COORD_MM {
            return Err(invalid("Число должно быть в пределах ±1 000 000 мм."));
        }
        if matches!(self.address, NumberAddress::Radius { .. }) && value <= 0.0 {
            return Err(invalid("Радиус должен быть положительным."));
        }
        Ok((value != self.baseline).then_some(value))
    }
}

enum Control {
    Anchor(PointId, [NumberField; 2]),
    Circle(CurveId, NumberField),
}

impl Control {
    fn label(&self) -> String {
        match self {
            Self::Anchor(id, _) => format!("Точка №{}", id.0),
            Self::Circle(id, _) => format!("Радиус окружности №{}", id.0),
        }
    }

    fn fields(&self) -> &[NumberField] {
        match self {
            Self::Anchor(_, fields) => fields,
            Self::Circle(_, field) => std::slice::from_ref(field),
        }
    }

    fn fields_mut(&mut self) -> &mut [NumberField] {
        match self {
            Self::Anchor(_, fields) => fields,
            Self::Circle(_, field) => std::slice::from_mut(field),
        }
    }
}

pub(in crate::gui) struct SavedSketchEdit {
    feature_id: u32,
    feature_name: String,
    pub(super) base: ExactSketch,
    pub(in crate::gui) plane_label: &'static str,
    pub(in crate::gui) axes: [&'static str; 2],
    controls: Vec<Control>,
    selected: usize,
    straight_lines: Vec<StraightLine>,
    numeric_geometry: bool,
    alignment: Option<Alignment>,
    remove_relation: Option<RelationId>,
    relation_notice: Option<&'static str>,
}

pub(in crate::gui) struct SavedSketchUpdate {
    feature_id: u32,
    kind: FeatureKind,
    source: Option<serde_json::Value>,
    intent: ChangeIntent,
    has_composed_relations: bool,
}

enum ChangeIntent {
    Numbers,
    Relation(RelationEdit),
    Canvas(Vec<SketchEditIntent>),
}

fn location_of(part: &Part, id: u32) -> Result<usize, CadError> {
    let index = part
        .position_of(id)
        .ok_or_else(|| invalid("Операция эскиза больше не найдена."))?;
    if index >= part.built_count() || !part.features[index].enabled {
        return Err(invalid("Включите эту операцию и переместите откат за неё."));
    }
    Ok(index)
}

impl SavedSketchUpdate {
    pub(in crate::gui) fn feature_id(&self) -> u32 {
        self.feature_id
    }

    pub(in crate::gui) fn moves_vertex(&self) -> bool {
        matches!(&self.intent, ChangeIntent::Canvas(edits)
            if edits.iter().any(|edit| matches!(edit, SketchEditIntent::MoveAnchor(_))))
    }

    pub(in crate::gui) fn changes_slot(&self) -> bool {
        matches!(&self.intent, ChangeIntent::Canvas(edits) if edits.iter().any(|edit|
            matches!(edit, SketchEditIntent::Relation(RelationEdit::AddStraightSlot { .. }
                | RelationEdit::AddOrientedSlot { .. } | RelationEdit::UpdateSlot { .. }
                | RelationEdit::SetSlotDimension { .. } | RelationEdit::SetSlotCenter { .. }))))
    }

    pub(in crate::gui) fn requires_full_history(&self) -> bool {
        self.moves_vertex() || self.changes_slot() || self.has_composed_relations
    }

    pub(in crate::gui) fn preview_title(&self) -> &'static str {
        match self.intent {
            ChangeIntent::Canvas(_) if self.moves_vertex() => "Предпросмотр перемещения вершины",
            ChangeIntent::Canvas(_) if self.changes_slot() => "Предпросмотр изменения паза",
            ChangeIntent::Canvas(_) => "Предпросмотр размеров",
            ChangeIntent::Relation(RelationEdit::Remove(_)) => "Предпросмотр удаления связи",
            ChangeIntent::Relation(_) => "Предпросмотр сохранения связи",
            ChangeIntent::Numbers => "Предпросмотр правки",
        }
    }

    pub(in crate::gui) fn apply_label(&self) -> &'static str {
        match self.intent {
            ChangeIntent::Canvas(_) if self.moves_vertex() => "Применить правку эскиза",
            ChangeIntent::Canvas(_) if self.changes_slot() => "Применить параметры паза",
            ChangeIntent::Canvas(_) => "Применить размеры",
            ChangeIntent::Relation(RelationEdit::Remove(_)) => "Удалить связь",
            ChangeIntent::Relation(_) => "Сохранить связь",
            ChangeIntent::Numbers => "Применить к эскизу",
        }
    }

    pub(in crate::gui) fn candidate(&self, part: &Part) -> Result<(Part, usize), CadError> {
        let index = location_of(part, self.feature_id)?;
        let mut candidate = part.clone();
        match &self.intent {
            ChangeIntent::Canvas(edits) => {
                history::stage_sketch_edits(&mut candidate, index, self.kind.clone(), edits)?;
            }
            ChangeIntent::Relation(edit) => {
                history::stage_relation_edit(&mut candidate, index, self.kind.clone(), *edit)?;
            }
            ChangeIntent::Numbers => {
                history::stage(
                    &mut candidate,
                    HistoryCommand::Update {
                        position: index,
                        kind: self.kind.clone(),
                    },
                )?;
            }
        }
        // Normal history Update clears formula sources by design. Restore the
        // edited feature's complete canonical source, including new literals.
        if let Some(source) = &self.source {
            candidate.set_feature_expression_source(self.feature_id, source.clone());
            candidate.resolve_expressions()?;
        }
        Ok((candidate, index))
    }
}

impl SavedSketchEdit {
    fn new(
        part: &Part,
        feature: &Feature,
        sketch: &ExactSketch,
        on_plane: Option<&str>,
    ) -> Result<Self, CadError> {
        let source = part.feature_value_preserving_expressions(feature);
        let mut controls = Vec::new();
        let slot = sketch.straight_slot().map(|(_, slot)| slot);
        let mut point_fields = BTreeMap::new();
        for (index, point) in sketch.points.iter().enumerate() {
            if slot.is_some_and(|owner| owner.owns_point(point.id)) {
                continue;
            }
            point_fields.insert(point.id, controls.len());
            let field = |axis| {
                NumberField::new(
                    NumberAddress::Anchor {
                        index,
                        id: point.id,
                        axis,
                    },
                    point.xy[axis],
                    &source,
                )
            };
            controls.push(Control::Anchor(point.id, [field(0)?, field(1)?]));
        }
        let mut straight_lines = Vec::new();
        for (hole, contour) in std::iter::once((None, &sketch.outer)).chain(
            sketch
                .holes
                .iter()
                .enumerate()
                .map(|(i, contour)| (Some(i), contour)),
        ) {
            for (index, curve) in contour.curves.iter().enumerate() {
                if let Curve::Circle { id, radius, .. } = *curve {
                    let field = NumberField::new(
                        NumberAddress::Radius { hole, index, id },
                        radius,
                        &source,
                    )?;
                    controls.push(Control::Circle(id, field));
                } else if let Curve::Line { id, start, end, .. } = *curve
                    && let (Some(first), Some(second)) =
                        (point_fields.get(&start), point_fields.get(&end))
                {
                    straight_lines.push(StraightLine {
                        id,
                        points: [start, end],
                        fields: [*first, *second],
                    });
                }
            }
        }
        if controls.is_empty() {
            return Err(invalid(
                "Профиль не содержит координат, доступных для редактирования.",
            ));
        }
        let plane_label = sketch.plane.map_or_else(
            || match on_plane {
                Some(plane) if plane.eq_ignore_ascii_case("xz") => "XZ",
                Some(plane) if plane.eq_ignore_ascii_case("yz") => "YZ",
                _ => "XY",
            },
            SketchPlanePreset::label_of,
        );
        let plane_label = if let FeatureKind::FaceSketchBoss(boss) = &feature.kind {
            boss.support.side.label()
        } else {
            plane_label
        };
        let axes = if matches!(feature.kind, FeatureKind::FaceSketchBoss(_)) {
            ["U", "V"]
        } else {
            match plane_label {
                "XZ" => ["X", "Z"],
                "YZ" => ["Y", "Z"],
                "XY" => ["X", "Y"],
                _ => ["U", "V"],
            }
        };
        let selected = controls
            .iter()
            .position(|control| {
                control
                    .fields()
                    .iter()
                    .any(|field| matches!(field.input, NumberInput::Literal(_)))
            })
            .unwrap_or(0);
        straight_lines.sort_unstable_by_key(|line| line.id);
        let numeric_geometry = controls
            .iter()
            .flat_map(Control::fields)
            .all(|field| matches!(field.input, NumberInput::Literal(_)))
            && !source
                .pointer("/profile/sketch/plane")
                .is_some_and(contains_expression);
        Ok(Self {
            feature_id: feature.id,
            feature_name: feature.display_name(),
            base: sketch.clone(),
            plane_label,
            axes,
            controls,
            selected,
            straight_lines,
            numeric_geometry,
            alignment: None,
            remove_relation: None,
            relation_notice: None,
        })
    }

    pub(in crate::gui) fn alignment_state(&self) -> (bool, bool, bool, bool) {
        (
            !self.straight_lines.is_empty(),
            self.alignment
                .as_ref()
                .is_some_and(|draft| !draft.persistent),
            self.persist_relation_open(),
            self.alignment.as_ref().is_none_or(Alignment::ready),
        )
    }

    pub(in crate::gui) fn alignment_open(&self) -> bool {
        self.alignment.is_some()
    }

    pub(in crate::gui) fn persist_relation_open(&self) -> bool {
        self.alignment
            .as_ref()
            .is_some_and(|draft| draft.persistent)
    }

    pub(in crate::gui) fn auxiliary_open(&self) -> bool {
        self.alignment_open() || self.remove_relation.is_some()
    }

    pub(in crate::gui) fn return_to_numeric(&mut self) {
        self.alignment = None;
        self.remove_relation = None;
        self.relation_notice = None;
    }

    pub(super) fn has_pending_numbers(&self) -> bool {
        self.controls
            .iter()
            .flat_map(Control::fields)
            .any(|field| !matches!(field.proposed(), Ok(None)))
    }

    pub(in crate::gui) fn toggle_alignment(&mut self, persistent: bool) {
        let closing = self
            .alignment
            .as_ref()
            .is_some_and(|draft| draft.persistent == persistent);
        self.return_to_numeric();
        if closing || self.straight_lines.is_empty() {
            return;
        }
        if persistent && self.has_pending_numbers() {
            self.relation_notice = Some("Сначала примените или отмените числовую правку.");
        } else {
            self.alignment = Some(Alignment::new(persistent));
        }
    }

    pub(super) fn formula_radii(&self) -> Vec<CurveId> {
        self.controls
            .iter()
            .flat_map(Control::fields)
            .filter_map(|field| match (&field.input, field.address) {
                (NumberInput::Expression(_), NumberAddress::Radius { id, .. }) => Some(id),
                _ => None,
            })
            .collect()
    }

    pub(super) fn formula_locks(&self) -> Vec<AxisLock> {
        self.controls
            .iter()
            .flat_map(Control::fields)
            .filter_map(|field| match (&field.input, field.address) {
                (NumberInput::Expression(_), NumberAddress::Anchor { id, axis, .. }) => {
                    Some(AxisLock {
                        point: id,
                        axis: if axis == 0 { Axis::X } else { Axis::Y },
                        mm: field.baseline,
                    })
                }
                _ => None,
            })
            .collect()
    }

    fn checked_alignment_input(&self) -> Result<ExactSketch, CadError> {
        if !self.numeric_geometry && !self.persist_relation_open() {
            return Err(invalid(
                "Выравнивание доступно только для числового эскиза.",
            ));
        }
        let mut sketch = self.base.clone();
        for control in &self.controls {
            for field in control.fields() {
                let proposed = field
                    .proposed()
                    .map_err(|error| invalid(format!("{}: {error}", control.label())))?;
                if let Some(value) = proposed {
                    field.address.set(&mut sketch, value)?;
                }
            }
        }
        Ok(sketch)
    }

    fn projection(&self) -> Option<&Projection> {
        self.alignment.as_ref().and_then(Alignment::projection)
    }

    fn override_position(field: &NumberField, projection: Option<&Projection>) -> Option<f64> {
        let NumberAddress::Anchor { id, axis, .. } = field.address else {
            return None;
        };
        projection.and_then(|projection| projection.coordinate(id, axis))
    }

    fn proposed_sketch(&self) -> ExactSketch {
        let mut sketch = self.base.clone();
        let projection = self.projection();
        for field in self.controls.iter().flat_map(Control::fields) {
            let value = Self::override_position(field, projection)
                .or_else(|| field.proposed().ok().flatten());
            if let Some(value) = value {
                let _ = field.address.set(&mut sketch, value);
            }
        }
        sketch
    }

    fn line_endpoints(&self, line: StraightLine, projection: Option<&Projection>) -> [[f64; 2]; 2] {
        line.fields.map(|index| {
            let fields = self.controls[index].fields();
            std::array::from_fn(|axis| {
                let field = &fields[axis];
                Self::override_position(field, projection)
                    .or_else(|| field.proposed().ok().flatten())
                    .unwrap_or(field.baseline)
            })
        })
    }

    pub(in crate::gui) fn alignment_overlay(&self) -> Option<LineOverlay> {
        let line = self.straight_lines[*self.alignment.as_ref()?.line.as_ref()?];
        Some(LineOverlay {
            id: line.id,
            before: self.line_endpoints(line, None),
            after: self.line_endpoints(line, self.projection()),
        })
    }

    pub(in crate::gui) fn pick_line(&mut self, world: [f64; 2], tolerance: f64) -> bool {
        if !self.numeric_geometry && !self.persist_relation_open() {
            return false;
        }
        let projection = self.projection();
        let nearest = self
            .straight_lines
            .iter()
            .enumerate()
            .map(|(index, &line)| {
                let [start, end] = self.line_endpoints(line, projection);
                (index, distance_to_segment(world, start, end))
            })
            .filter(|&(_, distance)| distance <= tolerance)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        nearest.is_some_and(|(index, _)| {
            self.alignment
                .as_mut()
                .is_some_and(|alignment| alignment.select(index))
        })
    }

    pub(in crate::gui) fn projected_entities(&self) -> Vec<SketchEntity> {
        let sketch = self.proposed_sketch();
        let points: BTreeMap<_, _> = sketch.points.iter().map(|p| (p.id, p.xy)).collect();
        std::iter::once(&sketch.outer)
            .chain(&sketch.holes)
            .flat_map(|loop_| &loop_.curves)
            .filter_map(|curve| {
                Some(match *curve {
                    Curve::Line { start, end, .. } => SketchEntity::Line {
                        p0: *points.get(&start)?,
                        p1: *points.get(&end)?,
                    },
                    Curve::Arc {
                        start,
                        through,
                        end,
                        ..
                    } => SketchEntity::Arc {
                        start: *points.get(&start)?,
                        through: *points.get(&through)?,
                        end: *points.get(&end)?,
                    },
                    Curve::Circle { center, radius, .. } => SketchEntity::Circle {
                        center: *points.get(&center)?,
                        radius,
                    },
                })
            })
            .collect()
    }

    pub(in crate::gui) fn pick_anchor(&mut self, world: [f64; 2], tolerance: f64) {
        let best = self
            .proposed_sketch()
            .points
            .into_iter()
            .map(|point| (point.id, point_distance(point.xy, world)))
            .filter(|&(_, distance)| distance <= tolerance)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((id, _)) = best
            && let Some(index) = self
                .controls
                .iter()
                .position(|control| matches!(control, Control::Anchor(point, _) if *point == id))
        {
            self.selected = index;
        }
    }

    pub(in crate::gui) fn highlighted_anchor(&self) -> Option<([f64; 2], String)> {
        let Control::Anchor(id, fields) = &self.controls[self.selected] else {
            return None;
        };
        let position = fields
            .each_ref()
            .map(|field| field.proposed().ok().flatten().unwrap_or(field.baseline));
        Some((position, format!("№{}", id.0)))
    }

    fn stage(
        &self,
        part: &Part,
        dimensions: Option<&DimensionDraft>,
    ) -> Result<SavedSketchUpdate, CadError> {
        let index = location_of(part, self.feature_id)?;
        let feature = &part.features[index];
        let mut kind = feature.kind.clone();
        let Some(sketch) = kind.exact_profile_mut() else {
            return Err(invalid("Точный профиль больше не найден."));
        };
        if *sketch != self.base {
            return Err(invalid(
                "Профиль изменился. Откройте редактирование заново.",
            ));
        }
        let linked = |model: &ExactSketch| {
            model
                .relations
                .iter()
                .flat_map(|set| &set.items)
                .any(|row| {
                    matches!(
                        row,
                        Relation::EqualLength { .. } | Relation::LineArcTangent { .. }
                    )
                })
        };
        if let Some(dimensions) = dimensions.filter(|draft| !draft.edits.is_empty()) {
            if self.auxiliary_open() || self.has_pending_numbers() {
                return Err(invalid("Сначала примените или отмените другую правку."));
            }
            *sketch = dimensions.sketch.clone();
            return Ok(SavedSketchUpdate {
                feature_id: self.feature_id,
                kind,
                has_composed_relations: linked(&self.base)
                    || linked(&dimensions.sketch)
                    || dimensions.edits.iter().any(|e| {
                        matches!(
                            e,
                            SketchEditIntent::Relation(
                                RelationEdit::AddEqualLength { .. }
                                    | RelationEdit::AddLineArcTangent { .. }
                            )
                        )
                    }),
                intent: ChangeIntent::Canvas(dimensions.edits.clone()),
                // The ordered history transaction replays geometry edits and
                // preserves canonical formula sources itself.
                source: None,
            });
        }
        let projection = self
            .alignment
            .as_ref()
            .map(Alignment::require_projection)
            .transpose()?;
        let relation_edit = self
            .remove_relation
            .map(RelationEdit::Remove)
            .or_else(|| projection.and_then(|candidate| candidate.edit));
        if relation_edit.is_some() && self.has_pending_numbers() {
            return Err(invalid("Сначала примените или отмените числовую правку."));
        }
        let mut source = part.feature_value_preserving_expressions(feature);
        let mut changed = false;
        for control in &self.controls {
            for field in control.fields() {
                let value = field
                    .proposed()
                    .map_err(|err| invalid(format!("{}: {err}", control.label())))?;
                let value = Self::override_position(field, projection).or(value);
                let Some(value) = value.filter(|value| *value != field.baseline) else {
                    continue;
                };
                let Some(raw) = source
                    .pointer_mut(&field.address.pointer())
                    .filter(|raw| raw.is_number())
                else {
                    return Err(invalid(
                        "Поле задано выражением или изменилось. Откройте эскиз заново.",
                    ));
                };
                field.address.set(sketch, value)?;
                *raw = serde_json::json!(value);
                changed = true;
            }
        }
        if let Some(edit) = relation_edit {
            edit.apply(sketch)?;
            sketch.validate_relations()?;
            let raw = source
                .pointer_mut("/profile/sketch")
                .and_then(serde_json::Value::as_object_mut)
                .ok_or_else(|| invalid("Не удалось сохранить связи исходного профиля."))?;
            raw.insert("relations".into(), serde_json::to_value(&sketch.relations)?);
        } else if !changed {
            return Err(invalid(
                "Измените координату или радиус перед предпросмотром.",
            ));
        }
        Ok(SavedSketchUpdate {
            feature_id: self.feature_id,
            kind,
            has_composed_relations: linked(&self.base),
            intent: relation_edit.map_or(ChangeIntent::Numbers, ChangeIntent::Relation),
            source: part
                .feature_expression_source(self.feature_id)
                .is_some()
                .then_some(source),
        })
    }

    pub(in crate::gui) fn inspector(
        &mut self,
        ui: &mut egui::Ui,
        c: workbench::StudioColors,
        error: Option<&str>,
    ) -> (PanelAction, bool) {
        if let Some(id) = self.remove_relation {
            workbench::eyebrow(ui, "ЭСКИЗ  /  УДАЛЕНИЕ СВЯЗИ", c);
            ui.heading("Удаление связи");
            ui.label(format!("Связь №{}", id.0));
            ui.weak("Положение точек и остальные связи не меняются.");
            if let Some(error) = error {
                ui.colored_label(c.error, error);
            }
            if workbench::accent_button(ui, "К 3D-предпросмотру удаления", c).clicked()
            {
                return (PanelAction::PreviewSavedSketch, false);
            }
            if ui.button("К числовой правке").clicked() {
                self.return_to_numeric();
                return (PanelAction::None, true);
            }
            return (PanelAction::None, false);
        }
        if let Some(alignment) = self.alignment.as_mut() {
            let next = alignment.controls(
                ui,
                c,
                &self.straight_lines,
                self.axes,
                self.numeric_geometry,
            );
            if next.close {
                self.return_to_numeric();
                return (PanelAction::None, true);
            }
            if next.calculate {
                let checked = self.checked_alignment_input();
                let locked = if self.persist_relation_open() {
                    self.formula_locks()
                } else {
                    Vec::new()
                };
                if let Some(alignment) = self.alignment.as_mut() {
                    alignment.calculate(checked, &self.straight_lines, self.axes, &locked);
                }
            }
            let changed = next.changed || next.calculate;
            if let Some(error) = error.filter(|_| !changed) {
                ui.colored_label(c.error, error);
            }
            return (
                if next.preview {
                    PanelAction::PreviewSavedSketch
                } else {
                    PanelAction::None
                },
                changed,
            );
        }
        workbench::eyebrow(ui, "ИСТОРИЯ  /  ТОЧНЫЙ ЭСКИЗ", c);
        ui.heading("Правка эскиза");
        ui.colored_label(
            c.accent,
            format!(
                "{} · ID {} · {}",
                self.feature_name, self.feature_id, self.plane_label
            ),
        );
        ui.weak("Выберите точку на чертеже или поле в списке. Топология и плоскость не меняются.");
        let mut remove = None;
        if let Some(relations) = &self.base.relations {
            egui::CollapsingHeader::new(format!("Сохранённые связи: {}", relations.items.len()))
                .default_open(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("qc-saved-relation-list")
                        .max_height(192.0)
                        .show_rows(ui, 40.0, relations.items.len(), |ui, rows| {
                            for relation in &relations.items[rows] {
                                let id = relation.id();
                                let description = match relation {
                                    Relation::Dimension {
                                        line,
                                        axis,
                                        delta_mm,
                                        ..
                                    } => {
                                        let axis = self.axes[usize::from(*axis == Axis::Y)];
                                        format!(
                                            "Размер №{} по {axis}: {} мм",
                                            line.0,
                                            delta_mm.abs()
                                        )
                                    }
                                    Relation::PointDimension {
                                        start,
                                        end,
                                        axis,
                                        delta_mm,
                                        ..
                                    } => {
                                        let axis = self.axes[usize::from(*axis == Axis::Y)];
                                        format!(
                                            "№{} и №{} по {axis}: {} мм",
                                            start.0,
                                            end.0,
                                            delta_mm.abs()
                                        )
                                    }
                                    Relation::Length { line, mm, .. } => {
                                        format!("Длина отрезка №{}: {} мм", line.0, mm)
                                    }
                                    Relation::EqualLength { first, second, .. } => {
                                        format!(
                                            "Равные длины отрезков №{} и №{}",
                                            first.0, second.0
                                        )
                                    }
                                    Relation::LineArcTangent {
                                        line, arc, vertex, ..
                                    } => {
                                        format!(
                                            "Касание отрезка №{} и дуги №{} в точке №{}",
                                            line.0, arc.0, vertex.0
                                        )
                                    }
                                    Relation::Angle {
                                        first,
                                        second,
                                        signed_deg,
                                        ..
                                    } => {
                                        format!(
                                            "Угол №{} / №{}: {}°",
                                            first.0,
                                            second.0,
                                            signed_deg.abs()
                                        )
                                    }
                                    Relation::StraightSlot { slot, .. } => format!(
                                        "Паз №{}: ширина {} мм · между центрами {} мм",
                                        slot.hole.0, slot.width_mm, slot.spacing_mm
                                    ),
                                    Relation::ArcRadius { arc, mm, .. } => {
                                        format!("Дуга №{}: R {} мм", arc.0, mm)
                                    }
                                    Relation::Radius { circle, mm, .. } => {
                                        format!("Окружность №{}: Ø {} мм", circle.0, 2.0 * mm)
                                    }
                                    Relation::Fixed { point, .. } => {
                                        format!("Фиксированная точка №{}", point.0)
                                    }
                                    Relation::Horizontal { line, .. } => {
                                        format!("Горизонталь отрезка №{}", line.0)
                                    }
                                    Relation::Vertical { line, .. } => {
                                        format!("Вертикаль отрезка №{}", line.0)
                                    }
                                };
                                ui.label(format!("№{} · {description}", id.0));
                                if !matches!(relation, Relation::StraightSlot { .. })
                                    && ui
                                        .small_button(format!("Удалить связь №{}", id.0))
                                        .clicked()
                                {
                                    remove = Some(id);
                                }
                            }
                        });
                });
        }
        if let Some(id) = remove {
            if self.has_pending_numbers() {
                self.relation_notice = Some("Сначала примените или отмените числовую правку.");
            } else {
                self.return_to_numeric();
                self.remove_relation = Some(id);
                return (PanelAction::None, true);
            }
        }
        if !self.straight_lines.is_empty() {
            let mut choice = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("Выровнять отрезок…").clicked() {
                    choice = Some(false);
                }
                if ui.button("Добавить связь H/V…").clicked() {
                    choice = Some(true);
                }
            });
            if let Some(persistent) = choice {
                self.toggle_alignment(persistent);
                return (PanelAction::None, true);
            }
        }
        if let Some(notice) = self.relation_notice {
            ui.colored_label(c.error, notice);
        }
        ui.add_space(6.0);
        egui::ComboBox::from_id_salt("qc-saved-sketch-control")
            .selected_text(self.controls[self.selected].label())
            .show_ui(ui, |ui| {
                for (index, control) in self.controls.iter().enumerate() {
                    ui.selectable_value(&mut self.selected, index, control.label());
                }
            });
        let caption = if matches!(self.controls[self.selected], Control::Circle(..)) {
            ["Радиус", ""]
        } else {
            self.axes
        };
        let mut changed = false;
        for (i, field) in self.controls[self.selected]
            .fields_mut()
            .iter_mut()
            .enumerate()
        {
            ui.label(format!("{}, мм", caption[i]));
            match &mut field.input {
                NumberInput::Literal(text) => {
                    let id = if i == 0 {
                        "qc-saved-sketch-first"
                    } else {
                        "qc-saved-sketch-second"
                    };
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(text)
                                .id(egui::Id::unique(id))
                                .desired_width(112.0)
                                .char_limit(24),
                        )
                        .changed();
                }
                NumberInput::Expression(expression) => {
                    ui.monospace(format!("{expression} = {}", field.baseline));
                    ui.weak(
                        "Выражение не заменяется. Меняйте связанные параметры или исходный JSON.",
                    );
                }
            }
        }
        if changed {
            self.relation_notice = None;
        }
        if let Some(error) = error.filter(|_| !changed) {
            ui.colored_label(c.error, error);
        }
        ui.separator();
        let mut action = PanelAction::None;
        if workbench::accent_button(ui, "К предпросмотру правки", c).clicked() {
            action = PanelAction::PreviewSavedSketch;
        }
        if ui.button("Отменить правку").clicked() {
            action = PanelAction::SketchCancel;
        }
        (action, changed)
    }
}

impl SketchSession {
    pub(in crate::gui) fn saved_sketch_update(
        &self,
        part: &Part,
    ) -> Result<SavedSketchUpdate, CadError> {
        self.check_dimension_input().map_err(invalid)?;
        let edit = self
            .saved_edit
            .as_ref()
            .ok_or_else(|| invalid("Откройте сохранённый эскиз."))?;
        edit.stage(part, self.editor.dimensions.as_deref())
    }
}

impl QcApp {
    pub(in crate::gui) fn start_saved_sketch_edit(&mut self) {
        if self.sketch.is_some() || self.operation.is_some() {
            return;
        }
        let new_edit = (|| {
            let part = self
                .part
                .as_ref()
                .ok_or_else(|| invalid("Сначала откройте деталь."))?;
            let feature = self
                .editor
                .selected
                .and_then(|index| part.features.get(index))
                .ok_or_else(|| invalid("Выберите выдавливание в истории."))?;
            location_of(part, feature.id)?;
            let Some((sketch, on_plane)) = feature.kind.exact_profile() else {
                return Err(invalid(
                    "У выбранной операции нет редактируемого точного эскиза.",
                ));
            };
            let edit = SavedSketchEdit::new(part, feature, sketch, on_plane)?;
            let face = if let FeatureKind::FaceSketchBoss(boss) = &feature.kind {
                let mut prefix = part.clone();
                prefix.rollback = part.position_of(feature.id);
                let body = self.eval_cache.evaluate(&prefix)?;
                let prism =
                    crate::topology::located_prism::LocatedPrism::from_evaluated(&prefix, &body)
                        .map_err(|_| {
                            invalid("Не удалось подтвердить опорную грань текущего эскиза.")
                        })?;
                if prism.source_feature_id() != boss.support.source_feature_id {
                    return Err(invalid("Исходное выдавливание опорной грани изменилось."));
                }
                Some(face_probe::SketchFace::from_located(
                    &prism,
                    boss.support.side,
                ))
            } else {
                None
            };
            Ok((edit, face))
        })();
        let (edit, face) = match new_edit {
            Ok(edit) => edit,
            Err(err) => {
                self.status = Status::Error(err.to_string());
                return;
            }
        };
        self.start_sketch();
        self.invalidate_face_probe();
        self.studio.body_selected = false;
        self.studio.picked_point = None;
        if let Some(session) = self.sketch.as_mut() {
            session.editor.set_tool(SketchTool::Select);
            session.editor.entities = edit.projected_entities();
            session.saved_edit = Some(edit);
            session.face = face;
            session.face_revision = face.map(|_| self.change_seq);
            session.restore_saved_dimensions();
        }
        self.status =
            Status::Ok("Редактирование сохранённого эскиза: изменения пока не применены".into());
    }
}

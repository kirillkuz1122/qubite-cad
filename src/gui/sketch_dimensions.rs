//! On-canvas driving dimensions. An uncommitted placement is UI state only.
//! Solved snapshots use the same stable IDs and equations as SketchV1; no
//! solving, remeshing or rebuilding the endpoint graph in pointer-move frames.

use super::*;
use crate::exact_sketch::{
    Curve, CurveId, ExactSketch, PointId,
    constraints::{Axis, AxisLock, ConstraintState},
    relations::{Relation, RelationEdit, RelationId},
};

#[path = "sketch_dimensions/canvas.rs"]
mod canvas;
#[path = "sketch_dimensions/inspector.rs"]
mod inspector;
#[path = "sketch_dimensions/interaction.rs"]
mod interaction;

#[derive(Debug)]
pub(super) struct DimensionDraft {
    pub(super) sketch: ExactSketch,
    pub(super) edits: Vec<RelationEdit>,
    state: ConstraintState,
    center: [f64; 2],
    // Canvas order is creation order on a new sketch; contour order on reopen.
    ids: Vec<CurveId>,
    curves: BTreeMap<CurveId, Curve>,
    points: BTreeMap<PointId, [f64; 2]>,
    // Sheet layout is separate from engineering data. Reopen lays out the
    // dimensions outside the profile again at the current display scale.
    // Offsets are mm in screen-oriented X/Y, or tangent/normal for Length.
    offsets: BTreeMap<RelationId, egui::Vec2>,
}

impl DimensionDraft {
    fn new(
        sketch: ExactSketch,
        edits: Vec<RelationEdit>,
        saved: Option<&SavedSketchEdit>,
        offsets: BTreeMap<RelationId, egui::Vec2>,
    ) -> Result<Self, String> {
        let state = match saved {
            Some(edit) => {
                sketch.constraint_state_with_radii(&edit.formula_locks(), &edit.formula_radii())
            }
            None => sketch.constraint_state(&[]),
        }
        .map_err(|err| err.to_string())?;
        let curves: Vec<_> = std::iter::once(&sketch.outer)
            .chain(&sketch.holes)
            .flat_map(|contour| contour.curves.iter().copied())
            .collect();
        let mut ids: Vec<_> = curves.iter().map(|curve| curve.id()).collect();
        if saved.is_none() {
            ids.sort_unstable();
        }
        Ok(Self {
            center: std::array::from_fn(|i| {
                sketch.points.iter().map(|p| p.xy[i]).sum::<f64>()
                    / sketch.points.len().max(1) as f64
            }),
            points: sketch.points.iter().map(|p| (p.id, p.xy)).collect(),
            curves: curves
                .into_iter()
                .map(|curve| (curve.id(), curve))
                .collect(),
            state,
            sketch,
            edits,
            ids,
            offsets,
        })
    }

    /// Fresh profiles intern points in insertion order. Appending holes is
    /// allowed, renumbering any retained curve or anchor is not.
    pub(super) fn attach(&self, sketch: &mut ExactSketch) -> Result<(), String> {
        if !sketch.points.starts_with(&self.sketch.points)
            || sketch.outer != self.sketch.outer
            || !self
                .sketch
                .holes
                .iter()
                .all(|hole| sketch.holes.contains(hole))
        {
            return Err(
                "Геометрия изменилась вне редактора размеров. Отмените действие или снимите связи."
                    .into(),
            );
        }
        sketch.relations = self.sketch.relations.clone();
        sketch.validate_relations().map_err(|err| err.to_string())
    }

    fn project(&self, previous: &Self, entities: &[SketchEntity]) -> Vec<SketchEntity> {
        self.ids
            .iter()
            .zip(entities)
            .map(|(&id, original)| {
                // A contour may traverse a manually drawn edge backwards.
                // Preserve its drawing direction so fresh point IDs stay stable.
                let pair = |start, end| {
                    let first = match original {
                        SketchEntity::Line { p0, .. } => p0,
                        SketchEntity::Arc { start, .. } => start,
                        _ => unreachable!("only lines and arcs have endpoints"),
                    };
                    let mut pair = [self.points[&start], self.points[&end]];
                    if point_distance(*first, previous.points[&end])
                        < point_distance(*first, previous.points[&start])
                    {
                        pair.swap(0, 1);
                    }
                    pair
                };
                match self.curves[&id] {
                    Curve::Line { start, end, .. } => {
                        let [p0, p1] = pair(start, end);
                        SketchEntity::Line { p0, p1 }
                    }
                    Curve::Arc {
                        start,
                        through,
                        end,
                        ..
                    } => {
                        let [start, end] = pair(start, end);
                        SketchEntity::Arc {
                            start,
                            through: self.points[&through],
                            end,
                        }
                    }
                    Curve::Circle { center, radius, .. } => SketchEntity::Circle {
                        center: self.points[&center],
                        radius,
                    },
                }
            })
            .collect()
    }

    fn relations(&self) -> &[Relation] {
        self.sketch
            .relations
            .as_ref()
            .map_or(&[], |set| set.items.as_slice())
    }

    fn drivers(&self) -> impl Iterator<Item = Driver> + '_ {
        self.relations()
            .iter()
            .filter_map(|relation| match *relation {
                Relation::Dimension {
                    id,
                    line,
                    axis,
                    delta_mm,
                } => Some(Driver {
                    target: Target::Span(line, axis),
                    id,
                    mm: delta_mm.abs(),
                }),
                Relation::PointDimension {
                    id,
                    start,
                    end,
                    axis,
                    delta_mm,
                } => Some(Driver {
                    target: Target::Points(start, end, axis),
                    id,
                    mm: delta_mm.abs(),
                }),
                Relation::Length { id, line, mm } => Some(Driver {
                    target: Target::Length(line),
                    id,
                    mm,
                }),
                Relation::Radius { id, circle, mm } => Some(Driver {
                    target: Target::Diameter(circle),
                    id,
                    mm: 2.0 * mm,
                }),
                _ => None,
            })
    }

    fn find_driver(&self, target: Target) -> Option<Driver> {
        self.drivers().find(|driver| {
            if driver.target == target {
                return true;
            }
            // The same projection reached by clicking two endpoints, in
            // either order, edits the existing driver without a second row.
            if target.axis().is_none() || driver.target.axis() != target.axis() {
                return false;
            }
            let [a, b] = self.endpoints(target);
            let [x, y] = self.endpoints(driver.target);
            [a, b] == [x, y] || [b, a] == [x, y]
        })
    }

    fn can_drive(&self, target: Target) -> bool {
        match target {
            Target::Span(line, axis) => self.state.can_dimension(line, axis),
            Target::Points(start, end, axis) => self.state.can_dimension_points(start, end, axis),
            Target::Diameter(circle) => self.state.can_dimension_radius(circle),
            Target::Length(line) => self.state.can_dimension_length(line),
        }
    }

    fn measure(&self, target: Target) -> f64 {
        match target {
            Target::Diameter(id) => {
                let Curve::Circle { radius, .. } = self.curves[&id] else {
                    unreachable!()
                };
                radius * 2.0
            }
            Target::Length(_) => {
                let [start, end] = self.endpoints(target);
                point_distance(self.points[&start], self.points[&end])
            }
            Target::Span(_, axis) | Target::Points(_, _, axis) => {
                let [start, end] = self.endpoints(target);
                let axis = usize::from(axis == Axis::Y);
                (self.points[&start][axis] - self.points[&end][axis]).abs()
            }
        }
    }

    fn endpoints(&self, target: Target) -> [PointId; 2] {
        match target {
            Target::Points(a, b, _) => [a, b],
            Target::Span(id, _) | Target::Diameter(id) | Target::Length(id) => {
                match self.curves[&id] {
                    Curve::Line { start, end, .. } => [start, end],
                    Curve::Circle { center, .. } => [center, center],
                    _ => unreachable!("dimension on unsupported curve"),
                }
            }
        }
    }

    /// Unit screen tangent, independent of pan and uniform zoom. Stable
    /// endpoint order keeps the callout on the same side after solving.
    fn aligned_tangent(&self, target: Target) -> Option<egui::Vec2> {
        let Target::Length(_) = target else {
            return None;
        };
        let [mut start, mut end] = self.endpoints(target);
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        let [x, y] = self.points[&start];
        let [dx, dy] = self.points[&end];
        let (dx, dy) = (dx - x, dy - y);
        let len = dx.hypot(dy);
        Some(egui::vec2((dx / len) as f32, (-dy / len) as f32))
    }

    fn store_label_offset(&self, target: Target, offset: egui::Vec2, px_per_mm: f32) -> egui::Vec2 {
        let offset = offset / px_per_mm;
        self.aligned_tangent(target)
            .map_or(offset, |t| egui::vec2(offset.dot(t), offset.dot(t.rot90())))
    }

    fn placed_label_offset(&self, driver: Driver, px_per_mm: f32) -> Option<egui::Vec2> {
        let offset = *self.offsets.get(&driver.id)? * px_per_mm;
        Some(
            self.aligned_tangent(driver.target)
                .map_or(offset, |t| t * offset.x + t.rot90() * offset.y),
        )
    }

    fn is_fixed(&self, point: PointId) -> Option<RelationId> {
        self.relations()
            .iter()
            .find_map(|relation| match *relation {
                Relation::Fixed { id, point: at, .. } if at == point => Some(id),
                _ => None,
            })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Span(CurveId, Axis),
    Length(CurveId),
    Points(PointId, PointId, Axis),
    Diameter(CurveId),
}

impl Target {
    fn axis(self) -> Option<Axis> {
        match self {
            Self::Span(_, a) | Self::Points(_, _, a) => Some(a),
            Self::Diameter(_) | Self::Length(_) => None,
        }
    }
    fn title(self, axes: [&str; 2]) -> String {
        match self {
            Self::Span(_, axis) | Self::Points(_, _, axis) => {
                format!("Размер по {}", axes[usize::from(axis == Axis::Y)])
            }
            Self::Diameter(_) => "Диаметр".into(),
            Self::Length(_) => "Длина отрезка".into(),
        }
    }

    fn edit(self, existing: Option<RelationId>, mm: f64) -> RelationEdit {
        let mm = if matches!(self, Self::Diameter(_)) {
            mm / 2.0
        } else {
            mm
        };
        if let Some(id) = existing {
            return RelationEdit::SetDimension { id, mm };
        }
        match self {
            Self::Span(line, axis) => RelationEdit::AddDimension { line, axis, mm },
            Self::Length(line) => RelationEdit::AddLength { line, mm },
            Self::Points(start, end, axis) => RelationEdit::AddPointDimension {
                start,
                end,
                axis,
                mm,
            },
            Self::Diameter(circle) => RelationEdit::AddRadius { circle, mm },
        }
    }
}

#[derive(Clone, Copy)]
struct Driver {
    target: Target,
    id: RelationId,
    // Always displayed units: a circle's diameter, not its radius.
    mm: f64,
}

struct EditField {
    target: Target,
    existing: Option<RelationId>,
    offset: egui::Vec2,
    text: String,
    focus: bool,
}

#[derive(Clone, Copy)]
enum Reference {
    Curve(CurveId),
    Length(CurveId),
    Pair(PointId, PointId, Option<Axis>),
}

#[derive(Default)]
enum Phase {
    #[default]
    Pick,
    Fix,
    FirstPoint(PointId),
    Place(Reference),
    Input(EditField),
}

#[derive(Default)]
pub(super) struct DimensionTool {
    // Automatic H/V and origin are previews until the first accepted edit.
    preview: Option<Shared<DimensionDraft>>,
    can_infer: bool,
    manual_only: bool,
    phase: Phase,
    hovered: Option<RelationId>,
}

impl SketchEditor {
    pub(in crate::gui) fn has_dimension_edits(&self) -> bool {
        self.dimensions
            .as_ref()
            .is_some_and(|draft| !draft.edits.is_empty())
    }

    pub(super) fn protected_entity(&self, index: usize) -> bool {
        self.dimensions
            .as_ref()
            .is_some_and(|draft| index < draft.ids.len())
    }
}

impl SketchSession {
    pub(super) fn try_delete_entity(&mut self, index: usize) {
        if self.editor.protected_entity(index) {
            self.message = Some("Сначала снимите связи в инструменте «Размер» (D).".into());
        } else if self.editor.delete_entity(index) {
            self.message = None;
        }
    }

    pub(super) fn restore_saved_dimensions(&mut self) {
        let Some(saved) = &self.saved_edit else {
            return;
        };
        if saved.base.relations.is_some() {
            match DimensionDraft::new(saved.base.clone(), Vec::new(), Some(saved), BTreeMap::new())
            {
                Ok(draft) => self.editor.dimensions = Some(Shared::new(draft)),
                Err(error) => self.message = Some(error),
            }
        }
    }

    fn model(&self) -> Option<&DimensionDraft> {
        self.dimensions
            .preview
            .as_deref()
            .or(self.editor.dimensions.as_deref())
    }

    fn visible_model(&self) -> Option<&DimensionDraft> {
        if self
            .saved_edit
            .as_ref()
            .is_some_and(|edit| edit.auxiliary_open() || edit.has_pending_numbers())
        {
            return None;
        }
        self.model()
    }

    pub(super) fn locked_curves(&self) -> impl Fn(usize) -> bool + '_ {
        let model = self.visible_model();
        move |index: usize| {
            model.is_some_and(|draft| {
                draft
                    .ids
                    .get(index)
                    .is_some_and(|id| draft.state.locked_curves.contains(id))
            })
        }
    }

    fn formula_locks(&self) -> Vec<AxisLock> {
        self.saved_edit
            .as_ref()
            .map_or_else(Vec::new, SavedSketchEdit::formula_locks)
    }

    fn formula_radii(&self) -> Vec<CurveId> {
        self.saved_edit
            .as_ref()
            .map_or_else(Vec::new, SavedSketchEdit::formula_radii)
    }

    fn prepare_dimensions(&mut self) -> Result<(), String> {
        if !self.editor.pending.is_empty() {
            return Err("Завершите элемент или нажмите Esc, затем D.".into());
        }
        if self
            .saved_edit
            .as_ref()
            .is_some_and(|edit| edit.auxiliary_open() || edit.has_pending_numbers())
        {
            return Err("Завершите другую правку или отмените её перед вводом размеров.".into());
        }
        let previous = self.editor.dimensions.as_deref();
        if previous.is_some_and(|model| model.ids.len() == self.editor.entities.len()) {
            self.dimensions.preview = None;
            self.dimensions.can_infer = false;
            return Ok(());
        }
        let mut sketch = if let Some(saved) = &self.saved_edit {
            saved.base.clone()
        } else {
            let Profile::SketchV1 { sketch } =
                self.editor.build_exact_profile_on(self.plane)?.profile
            else {
                unreachable!("exact profile is always SketchV1")
            };
            *sketch
        };
        let mut edits = sketch.suggest_axis_relations(true);
        self.dimensions.can_infer = !edits.is_empty();
        if self.dimensions.manual_only {
            edits.clear();
        } else if !edits.is_empty() {
            sketch = sketch
                .solve_relation_edits_with_radii(
                    &edits,
                    &self.formula_locks(),
                    &self.formula_radii(),
                )
                .map_err(|err| err.to_string())?;
        }
        let offsets = previous
            .map(|draft| draft.offsets.clone())
            .unwrap_or_default();
        let draft = DimensionDraft::new(sketch, edits, self.saved_edit.as_ref(), offsets)?;
        self.dimensions.preview = Some(Shared::new(draft));
        Ok(())
    }

    pub(in crate::gui) fn choose_tool(&mut self, tool: SketchTool) {
        if tool == SketchTool::Dimension
            && let Err(message) = self.prepare_dimensions()
        {
            self.message = Some(message);
            return;
        }
        if tool != SketchTool::Dimension {
            self.dimensions = DimensionTool::default();
        } else {
            self.dimensions.phase = Phase::Pick;
            self.precision.open = false;
        }
        self.editor.set_tool(tool);
        self.message = None;
    }

    pub(super) fn dimension_inspector_active(&self) -> bool {
        self.editor.tool == SketchTool::Dimension
            || (self.saved_edit.is_some() && self.editor.has_dimension_edits())
    }

    pub(in crate::gui) fn check_dimension_input(&self) -> Result<(), String> {
        if matches!(
            self.dimensions.phase,
            Phase::FirstPoint(_) | Phase::Place(_) | Phase::Input(_)
        ) {
            return Err("Подтвердите размер клавишей Enter или отмените его клавишей Esc.".into());
        }
        Ok(())
    }

    pub(in crate::gui) fn sketch_history(&mut self, redo: bool) {
        if self
            .saved_edit
            .as_ref()
            .is_some_and(|edit| edit.auxiliary_open() || edit.has_pending_numbers())
        {
            return;
        }
        let active = self.editor.tool == SketchTool::Dimension;
        let changed = if redo {
            self.editor.redo()
        } else {
            self.editor.undo()
        };
        if changed {
            self.dimensions = DimensionTool::default();
            self.message = None;
            if active && self.prepare_dimensions().is_err() {
                self.choose_tool(SketchTool::Select);
            }
        }
    }

    fn solve_dimension(
        &mut self,
        edit: RelationEdit,
        placement: Option<(Target, egui::Vec2)>,
    ) -> Result<(), String> {
        let current = self.model().ok_or("Нет контура для задания размера.")?;
        if current.ids.len() != self.editor.entities.len() {
            return Err("Контур изменился. Включите D заново.".into());
        }
        let sketch = current
            .sketch
            .solve_relation_edits_with_radii(&[edit], &self.formula_locks(), &self.formula_radii())
            .map_err(|err| format!("Изменение нарушает связи или контур: {err}"))?;
        let mut edits = Vec::new();
        if self.saved_edit.is_some() {
            edits.clone_from(&current.edits);
            edits.push(edit);
            if edits.len() > crate::exact_sketch::constraints::MAX_CONSTRAINTS {
                return Err("Подтвердите текущую правку, затем откройте эскиз снова.".into());
            }
        }
        let mut next = DimensionDraft::new(
            sketch,
            edits,
            self.saved_edit.as_ref(),
            current.offsets.clone(),
        )?;
        if let Some((target, offset)) = placement
            && let Some(driver) = next.find_driver(target)
        {
            next.offsets.insert(
                driver.id,
                current.store_label_offset(target, offset, self.px_per_mm),
            );
        }
        if let RelationEdit::Remove(id) = edit {
            next.offsets.remove(&id);
        }
        let entities = next.project(current, &self.editor.entities);
        if self.saved_edit.is_none() {
            // Validate the actual document path, not just the solver's draft.
            let mut projected = profile::exact_sketch_from_entities(&entities, self.plane.plane())?;
            next.attach(&mut projected)?;
        }
        self.editor.push_history();
        self.editor.entities = entities;
        self.editor.dimensions = Some(Shared::new(next));
        self.editor.selected = None;
        self.editor.update_anchor();
        self.message = None;
        self.dimensions = DimensionTool::default();
        Ok(())
    }
}

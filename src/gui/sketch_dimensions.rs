//! On-canvas driving dimensions. An uncommitted placement is UI state only.
//! Solved snapshots use the same stable IDs and equations as SketchV1; no
//! solving, remeshing or rebuilding the endpoint graph in pointer-move frames.

use super::*;
use crate::exact_sketch::{
    Curve, CurveId, ExactSketch, MAX_ANGLE_DEGREES, MIN_ANGLE_DEGREES, PointId, StraightCorner,
    StraightSlot,
    constraints::{Axis, AxisLock, ConstraintState},
    relations::{Relation, RelationEdit, RelationId},
};
use crate::history::SketchEditIntent;

#[path = "sketch_dimensions/angular.rs"]
mod angular;
#[path = "sketch_dimensions/canvas.rs"]
mod canvas;
#[path = "sketch_dimensions/inspector.rs"]
mod inspector;
#[path = "sketch_dimensions/interaction.rs"]
mod interaction;

#[derive(Debug)]
pub(super) struct DimensionDraft {
    pub(super) sketch: ExactSketch,
    pub(super) edits: Vec<SketchEditIntent>,
    state: ConstraintState,
    center: [f64; 2],
    // Canvas order is creation order on a new sketch; contour order on reopen.
    ids: Vec<CurveId>,
    curves: BTreeMap<CurveId, Curve>,
    points: BTreeMap<PointId, [f64; 2]>,
    arcs: BTreeMap<CurveId, ArcDraft>,
    // Sheet layout is separate from engineering data. Reopen lays out the
    // dimensions outside the profile again at the current display scale.
    // Offsets are mm in screen-oriented X/Y, tangent/normal for Length,
    // or a radial distance from the Angle vertex.
    offsets: BTreeMap<RelationId, Placement>,
}

#[derive(Debug)]
struct ArcDraft {
    geometry: DraftArc,
    // The cached exact value is used to seed input, not rounded paint data.
    exact_radius: f64,
    through: [f64; 2],
}

impl DimensionDraft {
    fn new(
        sketch: ExactSketch,
        edits: Vec<SketchEditIntent>,
        saved: Option<&SavedSketchEdit>,
        offsets: BTreeMap<RelationId, Placement>,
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
        let points: BTreeMap<_, _> = sketch.points.iter().map(|p| (p.id, p.xy)).collect();
        let arcs = curves
            .iter()
            .filter_map(|curve| {
                let Curve::Arc {
                    id,
                    start,
                    through,
                    end,
                } = *curve
                else {
                    return None;
                };
                let through = points[&through];
                let geometry = arc_geometry(points[&start], through, points[&end]).ok()?;
                let exact_radius = sketch.arc_radius_mm(id).ok()?;
                Some((
                    id,
                    ArcDraft {
                        geometry,
                        exact_radius,
                        through,
                    },
                ))
            })
            .collect();
        Ok(Self {
            center: std::array::from_fn(|i| {
                sketch.points.iter().map(|p| p.xy[i]).sum::<f64>()
                    / sketch.points.len().max(1) as f64
            }),
            points,
            arcs,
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

    fn entity_at(&self, id: CurveId) -> SketchEntity {
        match self.curves[&id] {
            Curve::Line { start, end, .. } => SketchEntity::Line {
                p0: self.points[&start],
                p1: self.points[&end],
            },
            Curve::Arc {
                start,
                through,
                end,
                ..
            } => SketchEntity::Arc {
                start: self.points[&start],
                through: self.points[&through],
                end: self.points[&end],
            },
            Curve::Circle { center, radius, .. } => SketchEntity::Circle {
                center: self.points[&center],
                radius,
            },
        }
    }

    pub(super) fn check_slot_projection(&self, entities: &[SketchEntity]) -> Result<(), String> {
        let matches = self.ids.len() == entities.len()
            && self.ids.iter().zip(entities).all(|(&id, entity)| {
                std::mem::discriminant(&self.entity_at(id)) == std::mem::discriminant(entity)
            })
            && self.project(self, entities) == entities;
        if !matches {
            return Err("Геометрия изменилась вне параметров паза. Отмените изменение.".into());
        }
        Ok(())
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

    /// Resolve each drawn straight segment into two point-vector slots once.
    /// Keep the user's drawing direction for canonical rebuilds of new sketches.
    pub(super) fn vertex_drag_lines(&self, entities: &[SketchEntity]) -> Option<Vec<[usize; 2]>> {
        if entities.len() != self.ids.len() {
            return None;
        }
        let slots: BTreeMap<_, _> = self
            .sketch
            .points
            .iter()
            .enumerate()
            .map(|(index, point)| (point.id, index))
            .collect();
        self.ids
            .iter()
            .zip(entities)
            .map(|(id, entity)| {
                let (Curve::Line { start, end, .. }, SketchEntity::Line { p0, p1 }) =
                    (self.curves.get(id)?, entity)
                else {
                    return None;
                };
                let mut pair = [*slots.get(start)?, *slots.get(end)?];
                if point_distance(*p0, self.sketch.points[pair[1]].xy)
                    < point_distance(*p0, self.sketch.points[pair[0]].xy)
                {
                    pair.swap(0, 1);
                }
                (point_distance(*p0, self.sketch.points[pair[0]].xy) <= SKETCH_JOIN_TOL
                    && point_distance(*p1, self.sketch.points[pair[1]].xy) <= SKETCH_JOIN_TOL)
                    .then_some(pair)
            })
            .collect()
    }

    fn relations(&self) -> &[Relation] {
        self.sketch
            .relations
            .as_ref()
            .map_or(&[], |set| set.items.as_slice())
    }

    fn reference_labels(&self) -> impl Iterator<Item = Driver> + '_ {
        self.sketch.reference_lengths().iter().map(|r| {
            let target = Target::Length(r.line);
            Driver {
                target,
                id: r.id,
                value: self.measure(target),
            }
        })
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
                    value: delta_mm.abs(),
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
                    value: delta_mm.abs(),
                }),
                Relation::Length { id, line, mm } => Some(Driver {
                    target: Target::Length(line),
                    id,
                    value: mm,
                }),
                Relation::Angle {
                    id,
                    first,
                    second,
                    vertex,
                    signed_deg,
                } => {
                    let corner = self.sketch.straight_corner(first, second).ok()?;
                    (corner.vertex() == vertex).then_some(Driver {
                        target: Target::Angle(corner),
                        id,
                        value: signed_deg.abs(),
                    })
                }
                Relation::ArcRadius { id, arc, mm, .. } => {
                    self.arcs.contains_key(&arc).then_some(Driver {
                        target: Target::ArcRadius(arc),
                        id,
                        value: mm,
                    })
                }
                Relation::Radius { id, circle, mm } => Some(Driver {
                    target: Target::Diameter(circle),
                    id,
                    value: 2.0 * mm,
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
            Target::ArcRadius(arc) => self.state.can_dimension_arc_radius(arc),
            Target::Length(line) => self.state.can_dimension_length(line),
            Target::Angle(corner) => self.state.can_dimension_angle(corner),
        }
    }

    fn measure(&self, target: Target) -> f64 {
        match target {
            Target::ArcRadius(arc) => self.arcs[&arc].exact_radius,
            Target::Angle(corner) => self
                .sketch
                .corner_degrees(corner)
                .expect("only validated straight corners can become targets")
                .abs(),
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
            Target::Angle(_) | Target::ArcRadius(_) => unreachable!("requires its own annotation"),
            Target::Span(id, _) | Target::Diameter(id) | Target::Length(id) => {
                match self.curves[&id] {
                    Curve::Line { start, end, .. } => [start, end],
                    Curve::Circle { center, .. } => [center, center],
                    _ => unreachable!("dimension on unsupported curve"),
                }
            }
        }
    }

    fn radius_blocker(&self, arc: CurveId) -> &'static str {
        if self.arcs[&arc].geometry.sweep.abs() >= std::f64::consts::PI {
            return "Радиус большой дуги можно измерить, но пока нельзя задать. R управляет только малой дугой.";
        }
        let Curve::Arc { start, end, .. } = self.curves[&arc] else {
            unreachable!("arc radius requires an arc")
        };
        if ![start, end]
            .into_iter()
            .all(|p| self.state.locked_points.contains(&p))
        {
            return "Сначала закрепите оба конца дуги фиксацией или осевыми размерами. Привязка к сетке не закрепляет точку.";
        }
        "Для R нужна малая дуга с жёстко закреплёнными концами и независимой точкой на дуге. Проверьте связи и формулы точки."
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

    fn store_label_offset(
        &self,
        target: Target,
        placement: Placement,
        px_per_mm: f32,
    ) -> Placement {
        match placement {
            Placement::Offset(offset) => {
                let offset = offset / px_per_mm;
                Placement::Offset(
                    self.aligned_tangent(target)
                        .map_or(offset, |t| egui::vec2(offset.dot(t), offset.dot(t.rot90()))),
                )
            }
            Placement::Arc(radius) => Placement::Arc(radius / px_per_mm),
        }
    }

    fn placed_label_offset(&self, driver: Driver, px_per_mm: f32) -> Option<Placement> {
        Some(match *self.offsets.get(&driver.id)? {
            Placement::Offset(offset) => {
                let offset = offset * px_per_mm;
                Placement::Offset(
                    self.aligned_tangent(driver.target)
                        .map_or(offset, |t| t * offset.x + t.rot90() * offset.y),
                )
            }
            Placement::Arc(radius) => Placement::Arc(radius * px_per_mm),
        })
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
    Angle(StraightCorner),
    Points(PointId, PointId, Axis),
    Diameter(CurveId),
    ArcRadius(CurveId),
}

impl Target {
    fn axis(self) -> Option<Axis> {
        match self {
            Self::Span(_, a) | Self::Points(_, _, a) => Some(a),
            Self::Diameter(_) | Self::ArcRadius(_) | Self::Length(_) | Self::Angle(_) => None,
        }
    }
    fn title(self, axes: [&str; 2]) -> String {
        match self {
            Self::Span(_, axis) | Self::Points(_, _, axis) => {
                format!("Размер по {}", axes[usize::from(axis == Axis::Y)])
            }
            Self::Diameter(_) => "Диаметр".into(),
            Self::ArcRadius(_) => "Радиус дуги".into(),
            Self::Length(_) => "Длина отрезка".into(),
            Self::Angle(_) => "Угол между отрезками".into(),
        }
    }

    fn is_angle(self) -> bool {
        matches!(self, Self::Angle(_))
    }

    fn unit(self) -> &'static str {
        if self.is_angle() { "°" } else { "мм" }
    }

    fn edit(self, existing: Option<RelationId>, value: f64) -> RelationEdit {
        if let Self::Angle(corner) = self {
            let [first, second] = corner.lines();
            return existing.map_or(
                RelationEdit::AddAngle {
                    first,
                    second,
                    deg: value,
                },
                |id| RelationEdit::SetAngle { id, deg: value },
            );
        }
        let mm = if matches!(self, Self::Diameter(_)) {
            value / 2.0
        } else {
            value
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
            Self::ArcRadius(arc) => RelationEdit::AddArcRadius { arc, mm },
            Self::Angle(_) => unreachable!("angles are not linear dimensions"),
        }
    }
}

#[derive(Clone, Copy)]
struct Driver {
    target: Target,
    id: RelationId,
    // Always displayed units: diameter, an unsigned angle in degrees, or mm.
    value: f64,
}

#[derive(Clone, Copy, Debug)]
enum Placement {
    Offset(egui::Vec2),
    Arc(f32),
}

struct EditField {
    target: Target,
    existing: Option<RelationId>,
    placement: Placement,
    text: String,
    focus: bool,
}

#[derive(Clone, Copy)]
enum Reference {
    Curve(CurveId),
    Projection(CurveId), // explicit X/Y; do not infer a corner
    Length(CurveId),
    MeasuredLength(CurveId),
    Angle(StraightCorner),
    Pair(PointId, PointId, Option<Axis>),
}

#[derive(Default)]
enum Phase {
    #[default]
    Pick,
    Fix,
    FirstPoint(PointId),
    EqualSecond(CurveId),
    TangentSecond(CurveId),
    AngleSecond(CurveId),
    ReadReference(RelationId),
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
    pub(in crate::gui) fn has_canvas_edits(&self) -> bool {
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
        if self.has_slot() {
            self.message = Some("Паз и его контур нельзя удалять по частям. Отмените создание паза или измените его параметры.".into());
        } else if self.editor.protected_entity(index) {
            self.message = Some("Сначала снимите связи в инструменте «Размер» (D).".into());
        } else if self.editor.delete_entity(index) {
            self.chain_first = None;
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

    pub(super) fn current_slot(&self) -> Option<(RelationId, StraightSlot)> {
        self.editor
            .dimensions
            .as_ref()
            .and_then(|draft| draft.sketch.straight_slot())
            .or_else(|| {
                self.saved_edit
                    .as_ref()
                    .and_then(|edit| edit.base.straight_slot())
            })
    }

    pub(in crate::gui) fn has_slot(&self) -> bool {
        self.current_slot().is_some()
    }

    pub(super) fn solve_slot(&mut self, commands: &[RelationEdit]) -> Result<(), String> {
        if commands.is_empty() {
            return Ok(());
        }
        let saved = self.saved_edit.is_some();
        let initial = self.editor.dimensions.clone();
        let base = if saved || self.has_slot() {
            initial
                .as_ref()
                .ok_or("Откройте точный профиль паза заново.")?
                .sketch
                .clone()
        } else {
            let Profile::SketchV1 { sketch } =
                self.editor.build_exact_profile_on(self.plane)?.profile
            else {
                unreachable!("exact sketch")
            };
            *sketch
        };
        let current = DimensionDraft::new(
            base,
            initial
                .as_ref()
                .map_or_else(Vec::new, |draft| draft.edits.clone()),
            self.saved_edit.as_ref(),
            initial
                .as_ref()
                .map_or_else(BTreeMap::new, |draft| draft.offsets.clone()),
        )?;
        if current.ids.len() != self.editor.entities.len() {
            return Err("Контур изменился. Откройте инструмент «Прямой паз» заново.".into());
        }
        let sketch = current
            .sketch
            .solve_relation_edits_with_radii(commands, &self.formula_locks(), &self.formula_radii())
            .map_err(|err| {
                let detail = err.to_string();
                if detail.contains("touch or cross") || detail.contains("must be strictly inside") {
                    "Паз должен целиком лежать внутри контура, не касаясь края.".to_string()
                } else if detail.contains("slot rotation must stay clear")
                    || detail.contains("a free slot needs clearance")
                {
                    "Паз не может повернуться, не задев контур. Попробуйте меньший поворот."
                        .to_string()
                } else if detail.contains("ambiguous half-turn") {
                    "Поверните паз на пол-оборота за несколько меньших движений.".to_string()
                } else if detail.contains("slot extent is outside") {
                    "Паз выходит за допустимый диапазон координат эскиза.".to_string()
                } else {
                    format!("Не удалось изменить паз: {detail}")
                }
            })?;
        let mut edits = current.edits.clone();
        if saved {
            edits.extend(commands.iter().copied().map(SketchEditIntent::Relation));
            if edits.len() > crate::exact_sketch::constraints::MAX_CONSTRAINTS {
                return Err("Примените текущую правку, затем откройте эскиз снова.".into());
            }
        }
        let next = DimensionDraft::new(
            sketch,
            edits,
            self.saved_edit.as_ref(),
            current.offsets.clone(),
        )?;
        // Existing curve IDs stay in their previous order; newly generated
        // slot members append in canonical contour order. Never re-intern
        // six generated anchors through the loose pointer-drawing graph.
        let count = current.ids.len();
        let old_entities = &self.editor.entities;
        let mut entities = if next.ids.len() == count {
            next.project(&current, old_entities)
        } else {
            if !next.ids.starts_with(&current.ids) {
                return Err("Не удалось сохранить идентификаторы контура.".into());
            }
            old_entities.clone()
        };
        for &id in &next.ids[count..] {
            entities.push(next.entity_at(id));
        }
        next.check_slot_projection(&entities)?;
        self.editor.push_history();
        self.editor.entities = entities;
        self.editor.selected = None;
        self.editor.dimensions = Some(Shared::new(next));
        self.editor.update_anchor();
        self.dimensions = DimensionTool::default();
        self.message = None;
        Ok(())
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
        let legacy_slot = model
            .and_then(|draft| draft.sketch.straight_slot().map(|(_, slot)| slot))
            .filter(|slot| slot.orientation.is_none());
        move |index: usize| {
            model.is_some_and(|draft| {
                draft.ids.get(index).is_some_and(|id| {
                    !legacy_slot.is_some_and(|owner| owner.owns_curve(*id))
                        && draft.state.locked_curves.contains(id)
                })
            })
        }
    }

    pub(super) fn formula_locks(&self) -> Vec<AxisLock> {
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
        let prior = self.editor.dimensions.as_deref();
        let previous = prior.filter(|model| model.ids.len() == self.editor.entities.len());
        if previous.is_some_and(|p| {
            !p.sketch
                .relations
                .as_ref()
                .is_some_and(|set| set.reference_only_history)
        }) {
            self.dimensions.can_infer = false;
            self.dimensions.preview = None;
            return Ok(());
        }
        let mut sketch = if let Some(previous) = previous {
            previous.sketch.clone()
        } else if let Some(saved) = &self.saved_edit {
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
        if previous.is_some() && (edits.is_empty() || self.dimensions.manual_only) {
            self.dimensions.preview = None;
            return Ok(());
        }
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
        let offsets = prior.map(|draft| draft.offsets.clone()).unwrap_or_default();
        // On a saved sketch, replay the already staged passive edits
        // first. These new rows still belong only to the preview until
        // a driving edit chooses to use them.
        let mut ordered = previous.map_or_else(Vec::new, |draft| draft.edits.clone());
        ordered.extend(edits.into_iter().map(SketchEditIntent::Relation));
        let draft = DimensionDraft::new(sketch, ordered, self.saved_edit.as_ref(), offsets)?;
        self.dimensions.preview = Some(Shared::new(draft));
        Ok(())
    }

    pub(in crate::gui) fn choose_tool(&mut self, tool: SketchTool) {
        self.vertex_drag.cancel();
        if tool == SketchTool::Slot {
            if self.editor.tool != SketchTool::Slot {
                self.enter_slot_tool();
            }
            return;
        }
        if self.has_slot() && !matches!(tool, SketchTool::Select | SketchTool::Dimension) {
            self.message = Some("В этом эскизе уже есть паз. Его размеры меняются в «Прямом пазе», внешний контур — через D.".into());
            return;
        }
        if tool == SketchTool::Dimension
            && let Err(message) = self.prepare_dimensions()
        {
            self.message = Some(message);
            return;
        }
        self.slot = SlotTool::default();
        if tool != SketchTool::Dimension {
            self.dimensions = DimensionTool::default();
        } else {
            self.dimensions.phase = Phase::Pick;
            self.precision.open = false;
        }
        self.chain_first = None;
        self.editor.set_tool(tool);
        self.message = None;
    }

    pub(super) fn dimension_inspector_active(&self) -> bool {
        self.editor.tool == SketchTool::Dimension
            || (self.editor.tool != SketchTool::Slot
                && self.saved_edit.is_some()
                && self.editor.has_canvas_edits())
    }

    pub(in crate::gui) fn check_dimension_input(&self) -> Result<(), String> {
        if self.vertex_drag.captured() {
            return Err("Завершите перенос вершины или нажмите Esc.".into());
        }
        self.check_slot_input()?;
        if matches!(self.dimensions.phase, Phase::TangentSecond(_)) {
            return Err("Укажите дугу для касания или нажмите Esc.".into());
        }
        if matches!(
            self.dimensions.phase,
            Phase::FirstPoint(_)
                | Phase::AngleSecond(_)
                | Phase::EqualSecond(_)
                | Phase::Place(_)
                | Phase::Input(_)
        ) {
            return Err("Подтвердите размер клавишей Enter или отмените его клавишей Esc.".into());
        }
        Ok(())
    }

    pub(in crate::gui) fn sketch_history(&mut self, redo: bool) {
        if self.vertex_drag.captured() {
            self.vertex_drag.cancel();
            return;
        }
        if self
            .saved_edit
            .as_ref()
            .is_some_and(|edit| edit.auxiliary_open() || edit.has_pending_numbers())
        {
            return;
        }
        if !redo && self.undo_slot_click() {
            return;
        }
        let active = self.editor.tool == SketchTool::Dimension;
        // Undoing the first edge leaves its origin available for immediate
        // redo. One more undo crosses the run's birth: even a line restored
        // at the same index is then unrelated and must not become the tail.
        let before_run = !redo && self.chain_first.is_some() && self.line_run().is_none();
        let changed = if redo {
            self.editor.redo()
        } else {
            self.editor.undo()
        };
        if changed {
            if before_run {
                self.chain_first = None;
            }
            self.dimensions = DimensionTool::default();
            self.message = None;
            if active && self.prepare_dimensions().is_err() {
                self.choose_tool(SketchTool::Select);
            } else if self.editor.tool == SketchTool::Slot {
                self.enter_slot_tool();
            }
        }
    }

    pub(super) fn vertex_drag_over_label(&self, rect: egui::Rect, pos: egui::Pos2) -> bool {
        matches!(self.dimensions.phase, Phase::Input(_))
            || (matches!(self.dimensions.phase, Phase::Pick) && self.label_at(rect, pos).is_some())
            || self.slot_label_hit(rect, pos)
    }

    pub(super) fn vertex_drag_base(&self) -> Result<Shared<DimensionDraft>, String> {
        if let Some(draft) = self.editor.dimensions.as_ref() {
            if draft.ids.len() != self.editor.entities.len() {
                return Err(
                    "Контур изменился. Завершите редактирование и попробуйте снова.".into(),
                );
            }
            return Ok(Shared::clone(draft));
        }
        let sketch = if let Some(saved) = &self.saved_edit {
            saved.base.clone()
        } else {
            let Profile::SketchV1 { sketch } = self
                .editor
                .build_exact_profile_on(self.plane)
                .map_err(|_| "Для переноса вершины сначала замкните контур из отрезков.")?
                .profile
            else {
                unreachable!("exact profile is always SketchV1")
            };
            *sketch
        };
        Ok(Shared::new(DimensionDraft::new(
            sketch,
            Vec::new(),
            self.saved_edit.as_ref(),
            BTreeMap::new(),
        )?))
    }

    pub(super) fn accept_vertex_drag(
        &mut self,
        current: &DimensionDraft,
        sketch: ExactSketch,
        entities: Vec<SketchEntity>,
        movement: crate::exact_sketch::constraints::AnchorMove,
    ) -> Result<(), String> {
        let mut edits = Vec::new();
        if self.saved_edit.is_some() {
            edits.clone_from(&current.edits);
            edits.push(SketchEditIntent::MoveAnchor(movement));
            if edits.len() > crate::exact_sketch::constraints::MAX_CONSTRAINTS {
                return Err("Примените текущую правку, затем откройте эскиз снова.".into());
            }
        }
        let retain_model = self.saved_edit.is_some() || sketch.relations.is_some();
        let next = DimensionDraft::new(
            sketch,
            edits,
            self.saved_edit.as_ref(),
            current.offsets.clone(),
        )?;
        if self.saved_edit.is_none() {
            let mut rebuilt = profile::exact_sketch_from_entities(&entities, self.plane.plane())?;
            next.attach(&mut rebuilt)?;
        }
        self.editor.push_history();
        self.editor.entities = entities;
        self.editor.dimensions = retain_model.then(|| Shared::new(next));
        self.editor.selected = None;
        self.editor.update_anchor();
        self.message = None;
        Ok(())
    }

    fn reference_base(&self) -> Result<Shared<DimensionDraft>, String> {
        let Some(prior) = self
            .editor
            .dimensions
            .as_ref()
            .filter(|model| model.ids.len() != self.editor.entities.len())
        else {
            return self.vertex_drag_base();
        };
        if self.saved_edit.is_some() {
            return Err("Геометрия изменена вне сохранённого эскиза.".into());
        }
        // Do not borrow D's speculative preview. Valid holes drawn after
        // earlier dimensions can extend the committed contour's entity
        // list; normal exact-profile attachment verifies all prior IDs.
        let Profile::SketchV1 { sketch } = self.editor.build_exact_profile_on(self.plane)?.profile
        else {
            unreachable!("exact profile is always SketchV1");
        };
        Ok(Shared::new(DimensionDraft::new(
            *sketch,
            prior.edits.clone(),
            None,
            prior.offsets.clone(),
        )?))
    }

    fn solve_dimension(
        &mut self,
        edit: RelationEdit,
        placement: Option<(Target, Placement)>,
    ) -> Result<(), String> {
        let current = if matches!(
            edit,
            RelationEdit::AddReferenceLength(_) | RelationEdit::RemoveReferenceLength(_)
        ) {
            // Never commit the tentative H/V/origin rows pictured by D.
            // A measurement uses the actual, already committed sketch.
            self.reference_base()?
        } else {
            self.dimensions
                .preview
                .as_ref()
                .or(self.editor.dimensions.as_ref())
                .map(Shared::clone)
                .ok_or("Нет контура для задания размера.")?
        };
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
            edits.push(SketchEditIntent::Relation(edit));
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
        if let Some((target, offset)) = placement {
            let label = if let RelationEdit::AddReferenceLength(_) = edit {
                next.reference_labels().find(|label| label.target == target)
            } else {
                next.find_driver(target)
            };
            if let Some(label) = label {
                next.offsets.insert(
                    label.id,
                    current.store_label_offset(target, offset, self.px_per_mm),
                );
            }
        }
        if let RelationEdit::Remove(id) | RelationEdit::RemoveReferenceLength(id) = edit {
            next.offsets.remove(&id);
        }
        let entities = next.project(&current, &self.editor.entities);
        if next.sketch.straight_slot().is_some() {
            next.check_slot_projection(&entities)?;
        } else if self.saved_edit.is_none() {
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

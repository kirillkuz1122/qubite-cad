//! Picking and command lifecycle. A dimension never changes geometry until
//! Enter or the explicit confirmation action has validated the whole draft.

use super::*;

const FIELD_ID: &str = "qc-dimension-value";

impl DimensionDraft {
    pub(super) fn near_point(&self, world: [f64; 2], tolerance: f64) -> Option<PointId> {
        self.points
            .iter()
            .map(|(&id, &at)| (id, point_distance(world, at)))
            .filter(|(_, distance)| *distance <= tolerance)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    fn curve_distance(&self, curve: Curve, world: [f64; 2]) -> f64 {
        match curve {
            Curve::Line { start, end, .. } => {
                distance_to_segment(world, self.points[&start], self.points[&end])
            }
            Curve::Circle { center, radius, .. } => {
                (point_distance(world, self.points[&center]) - radius).abs()
            }
            Curve::Arc { id, .. } => self.arcs.get(&id).map_or(f64::INFINITY, |arc| {
                let [x, y] = arc.geometry.center;
                let theta = (world[1] - y).atan2(world[0] - x);
                if arc.geometry.contains_angle(theta) {
                    (point_distance(world, arc.geometry.center) - arc.geometry.radius).abs()
                } else {
                    // Do not pick the invisible complement of this arc.
                    f64::INFINITY
                }
            }),
        }
    }

    pub(super) fn near_curve(&self, world: [f64; 2], tolerance: f64) -> Option<CurveId> {
        self.curves
            .iter()
            .map(|(&id, &curve)| (id, self.curve_distance(curve, world)))
            .filter(|(_, distance)| *distance <= tolerance)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    pub(super) fn corner_pair(
        &self,
        first: CurveId,
        second: CurveId,
    ) -> Result<StraightCorner, &'static str> {
        let corner = self
            .sketch
            .straight_corner(first, second)
            .map_err(|_| "Для угла выберите два соседних прямых отрезка с общей вершиной.")?;
        self.sketch
            .corner_degrees(corner)
            .map_err(|_| "Угол не различим: отрезки слишком короткие или почти коллинеарны.")?;
        Ok(corner)
    }

    /// A paired relation never silently chooses a point or a tied edge.
    fn unique_curve_pick(&self, world: [f64; 2], unit: f64) -> Option<CurveId> {
        if self.near_point(world, 7.0 * unit).is_some() {
            return None;
        }
        let second = self.near_curve(world, SNAP_TOLERANCE_PX * unit)?;
        let distance = self.curve_distance(self.curves[&second], world);
        // Two nearby edges are easy to mis-pick. Ask for a more precise
        // click or a zoom rather than resolve a tie by arbitrary curve ID.
        if self.curves.iter().any(|(&id, &curve)| {
            id != second && self.curve_distance(curve, world) <= distance + unit
        }) {
            return None;
        }
        Some(second)
    }

    pub(super) fn equal_candidate(
        &self,
        first: CurveId,
        world: [f64; 2],
        unit: f64,
    ) -> Option<CurveId> {
        let second = self.unique_curve_pick(world, unit)?;
        (first != second
            && matches!(self.curves[&second], Curve::Line { .. })
            && !self
                .sketch
                .straight_slot()
                .is_some_and(|(_, slot)| slot.owns_curve(second)))
        .then_some(second)
    }

    pub(super) fn tangent_candidate(
        &self,
        line: CurveId,
        world: [f64; 2],
        unit: f64,
    ) -> Option<(CurveId, PointId)> {
        let arc = self.unique_curve_pick(world, unit)?;
        self.arcs.get(&arc)?;
        let join = self.sketch.line_arc_join(line, arc).ok()?;
        Some((arc, join.vertex()))
    }

    pub(super) fn has_tangent_neighbor(&self, line: CurveId) -> bool {
        let Some(&Curve::Line {
            start: a, end: b, ..
        }) = self.curves.get(&line)
        else {
            return false;
        };
        // Only check adjacency for arcs that actually use an endpoint.
        self.arcs.keys().copied().any(|id| {
            matches!(self.curves[&id], Curve::Arc { start, end, .. }
                if [a, b].into_iter().any(|p| p == start || p == end))
                && self.sketch.line_arc_join(line, id).is_ok()
        })
    }

    pub(super) fn angle_candidate(
        &self,
        first: CurveId,
        world: [f64; 2],
        mm_per_px: f64,
        explicit: bool,
    ) -> Option<CurveId> {
        // Keep the existing point hit zone. In ordinary placement a
        // candidate must also be close and clearly nearer than the first edge.
        if self.near_point(world, 7.0 * mm_per_px).is_some() {
            return None;
        }
        let close = if explicit { SNAP_TOLERANCE_PX } else { 4.0 };
        let nearest = self
            .curves
            .iter()
            .filter(|(id, curve)| **id != first && matches!(curve, Curve::Line { .. }))
            .map(|(&id, &curve)| (id, self.curve_distance(curve, world)))
            .filter(|(_, d)| *d <= close * mm_per_px)
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        if !explicit
            && self.curve_distance(self.curves[&first], world) - nearest.1 < 2.0 * mm_per_px
        {
            return None;
        }
        Some(nearest.0)
    }

    pub(super) fn inferred_corner(
        &self,
        first: CurveId,
        world: [f64; 2],
        mm_per_px: f64,
    ) -> Option<StraightCorner> {
        if !matches!(self.curves[&first], Curve::Line { .. }) {
            return None;
        }
        let second = self.angle_candidate(first, world, mm_per_px, false)?;
        // A true parallel offset always wins over angular inference.
        if self.near_curve(world, 4.0 * mm_per_px) != Some(second)
            || self.parallel_span(first, second).is_some()
        {
            return None;
        }
        self.corner_pair(first, second).ok()
    }

    /// The projection which an axis relation holds at zero, not the axis
    /// along the line. A horizontal line has zero local Y difference.
    pub(super) fn zero_projection(&self, id: CurveId) -> Option<(Axis, RelationId)> {
        self.relations()
            .iter()
            .find_map(|relation| match *relation {
                Relation::Horizontal { id: key, line } if id == line => Some((Axis::Y, key)),
                Relation::Vertical { id: key, line } if id == line => Some((Axis::X, key)),
                _ => None,
            })
    }

    // Two parallel H/V edges define the same projected span as their
    // respective start points, provided both keep their orientation.
    fn parallel_span(&self, a: CurveId, b: CurveId) -> Option<Reference> {
        let (axis, _) = self.zero_projection(a)?;
        if a == b || self.zero_projection(b)?.0 != axis {
            return None;
        }
        let [start, _] = self.endpoints(Target::Span(a, axis));
        let [end, _] = self.endpoints(Target::Span(b, axis));
        Some(Reference::Pair(start, end, Some(axis)))
    }

    pub(super) fn positioning(&self, reference: Reference, world: [f64; 2]) -> Target {
        let (a, b) = match reference {
            Reference::Length(id) | Reference::MeasuredLength(id) => return Target::Length(id),
            Reference::Angle(corner) => return Target::Angle(corner),
            Reference::Curve(id) | Reference::Projection(id) => match self.curves[&id] {
                Curve::Line { start, end, .. } => (start, end),
                Curve::Circle { .. } => return Target::Diameter(id),
                Curve::Arc { .. } => return Target::ArcRadius(id),
            },
            Reference::Pair(a, b, Some(axis)) => return Target::Points(a, b, axis),
            Reference::Pair(a, b, None) => (a, b),
        };
        let [start, end] = [self.points[&a], self.points[&b]];
        let outside =
            |i: usize| (world[i] - start[i].max(end[i])).max(start[i].min(end[i]) - world[i]);
        let axis = if start[0] == end[0] {
            Axis::Y
        } else if start[1] == end[1] || outside(1) >= outside(0) {
            Axis::X
        } else {
            Axis::Y
        };
        match reference {
            Reference::Curve(id) | Reference::Projection(id) => Target::Span(id, axis),
            Reference::Pair(..) => Target::Points(a, b, axis),
            Reference::Length(_) | Reference::MeasuredLength(_) | Reference::Angle(_) => {
                unreachable!("non-projected dimensions")
            }
        }
    }
}

impl SketchSession {
    fn enter_input(&mut self, target: Target, placement: Placement) {
        let Some(model) = self.model() else { return };
        let driver = model.find_driver(target);
        let formula_radius = if let Target::Diameter(id) = target {
            self.saved_edit
                .as_ref()
                .is_some_and(|edit| edit.formula_radii().contains(&id))
        } else {
            false
        };
        if formula_radius || (driver.is_none() && !model.can_drive(target)) {
            let message = if formula_radius {
                "Радиус задан формулой. Измените связанный параметр.".into()
            } else if let Target::ArcRadius(arc) = target {
                model.radius_blocker(arc).into()
            } else if target.is_angle() {
                "Угол уже определён связями или недоступен в текущей конфигурации.".into()
            } else if matches!(target, Target::Length(_)) {
                "Длина уже определена связями или недоступна. Для измерения выберите «Справочная длина».".into()
            } else {
                "Этот размер уже следует из связей. Измените существующий размер или снимите фиксацию.".into()
            };
            self.dimensions.phase = Phase::Pick;
            self.message = Some(message);
            return;
        }
        let value = driver.map_or_else(|| model.measure(target), |driver| driver.value);
        self.dimensions.phase = Phase::Input(EditField {
            target,
            existing: driver.map(|driver| driver.id),
            placement,
            text: value.to_string(),
            focus: true,
        });
        self.message = None;
    }

    pub(super) fn begin_reference_length(&mut self, line: CurveId) {
        let actual = match self.reference_base() {
            Ok(model) => model,
            Err(error) => {
                self.message = Some(error);
                return;
            }
        };
        self.dimensions.phase = actual
            .sketch
            .reference_lengths()
            .iter()
            .find(|r| r.line == line)
            .map_or(Phase::Place(Reference::MeasuredLength(line)), |r| {
                Phase::ReadReference(r.id)
            });
        self.dimensions.preview = Some(actual);
        self.dimensions.can_infer = false;
        self.message = None;
    }

    fn place_reference_length(&mut self, line: CurveId, placement: Placement) {
        if let Err(error) = self.solve_dimension(
            RelationEdit::AddReferenceLength(line),
            Some((Target::Length(line), placement)),
        ) {
            self.message = Some(error);
        }
    }

    pub(super) fn edit_label(&mut self, driver: Driver, placement: Placement) {
        self.choose_tool(SketchTool::Dimension);
        if self.editor.tool == SketchTool::Dimension && self.message.is_none() {
            self.enter_input(driver.target, placement);
        }
    }

    fn fix_point(&mut self, point: PointId) {
        let Some(model) = self.model() else { return };
        let edit = if let Some(id) = model.is_fixed(point) {
            RelationEdit::Remove(id)
        } else if model.state.locked_points.contains(&point) {
            self.message = Some("Точка уже определена связями или формулой.".into());
            return;
        } else {
            RelationEdit::AddFixed(point)
        };
        if let Err(error) = self.solve_dimension(edit, None) {
            self.message = Some(error);
        }
    }

    pub(in crate::gui::sketch) fn dimension_click(
        &mut self,
        rect: egui::Rect,
        pos: egui::Pos2,
        double: bool,
    ) -> bool {
        let active = self.editor.tool == SketchTool::Dimension;
        if matches!(self.dimensions.phase, Phase::Input(_)) {
            return true;
        }
        if self.editor.pending.is_empty()
            && matches!(self.dimensions.phase, Phase::Pick | Phase::ReadReference(_))
            && let Some((driver, offset, reference)) = self.label_at(rect, pos)
        {
            if double || active {
                if reference {
                    self.choose_tool(SketchTool::Dimension);
                    if self.editor.tool == SketchTool::Dimension
                        && let Target::Length(line) = driver.target
                    {
                        self.begin_reference_length(line);
                    }
                } else {
                    self.edit_label(driver, offset);
                }
            }
            return true;
        }
        if !active {
            return false;
        }
        let Some(model) = self.model() else {
            return true;
        };
        let world = self.to_world(rect, pos);
        let tolerance = 1.0 / f64::from(self.px_per_mm);
        let point = model.near_point(world, 7.0 * tolerance);
        let curve = model.near_curve(world, SNAP_TOLERANCE_PX * tolerance);
        if !matches!(
            self.dimensions.phase,
            Phase::EqualSecond(_) | Phase::TangentSecond(_)
        ) && model.sketch.straight_slot().is_some_and(|(_, slot)| {
            point.is_some_and(|id| slot.owns_point(id))
                || curve.is_some_and(|id| slot.owns_curve(id))
        }) {
            self.redirect_owned_slot();
            return true;
        }
        match self.dimensions.phase {
            Phase::Fix => {
                if let Some(point) = point {
                    self.fix_point(point);
                } else {
                    self.message = Some("Укажите точку или центр окружности.".into());
                }
            }
            Phase::Pick | Phase::ReadReference(_) => {
                if let Some(point) = point {
                    self.dimensions.phase = Phase::FirstPoint(point);
                    self.message = None;
                } else if let Some(id) = curve {
                    let target = Target::ArcRadius(id);
                    self.message = if model.arcs.contains_key(&id)
                        && model.find_driver(target).is_none()
                        && !model.can_drive(target)
                    {
                        Some(model.radius_blocker(id).into())
                    } else {
                        None
                    };
                    self.dimensions.phase = Phase::Place(Reference::Curve(id));
                } else {
                    self.message = Some("Укажите отрезок, дугу, окружность или две точки.".into());
                }
            }
            Phase::FirstPoint(a) => {
                if let Some(b) = point.filter(|b| *b != a) {
                    self.dimensions.phase = Phase::Place(Reference::Pair(a, b, None));
                    self.message = None;
                } else {
                    self.message = Some("Выберите вторую точку или центр окружности.".into());
                }
            }
            Phase::EqualSecond(first) => {
                let Some(second) = model.equal_candidate(first, world, tolerance) else {
                    self.message =
                        Some("Щёлкните по другому прямому отрезку, не по вершине или пазу.".into());
                    return true;
                };
                if model.relations().iter().any(|row| {
                    matches!(*row, Relation::EqualLength { first: a, second: b, .. }
                        if [a, b] == [first.min(second), first.max(second)])
                }) {
                    self.message = Some("Эти отрезки уже связаны равенством длин.".into());
                } else if self
                    .solve_dimension(RelationEdit::AddEqualLength { first, second }, None)
                    .is_err()
                {
                    self.message = Some(
                        "Не удалось связать длины. Проверьте размеры обоих отрезков и форму контура.".into(),
                    );
                } else {
                    self.fit_dimensions_if_needed(rect);
                }
            }
            Phase::TangentSecond(line) => {
                let Some((arc, _)) = model.tangent_candidate(line, world, tolerance) else {
                    self.message = Some(
                        "Щёлкните по соседней дуге с общей вершиной, не по точке или пазу.".into(),
                    );
                    return true;
                };
                if model.relations().iter().any(|row| {
                    matches!(*row, Relation::LineArcTangent { line: l, arc: a, .. } if l == line && a == arc)
                }) {
                    self.message = Some("Этот отрезок уже связан касанием с дугой.".into());
                } else if self.solve_dimension(RelationEdit::AddLineArcTangent { line, arc }, None).is_err() {
                    self.message = Some("Касание не применено. Нужна малая дуга без разворота; проверьте размеры и другие связи.".into());
                } else {
                    self.fit_dimensions_if_needed(rect);
                }
            }
            Phase::AngleSecond(first) => {
                let chosen = model
                    .angle_candidate(first, world, tolerance, true)
                    .ok_or("Щёлкните по второму отрезку, не по вершине.")
                    .and_then(|id| model.corner_pair(first, id));
                match chosen {
                    Ok(corner) => {
                        self.dimensions.phase = Phase::Place(Reference::Angle(corner));
                        self.message = None;
                    }
                    Err(hint) => self.message = Some(hint.into()),
                }
            }
            Phase::Place(Reference::MeasuredLength(line)) => {
                let placement = self.label_offset(rect, Target::Length(line), Some(pos));
                self.place_reference_length(line, placement);
            }
            Phase::Place(reference) => {
                if let Reference::Curve(first) | Reference::Projection(first) = reference
                    && let Some(other) = curve
                    && let Some(pair) = model.parallel_span(first, other)
                {
                    self.dimensions.phase = Phase::Place(pair);
                    self.message = None;
                } else if let Reference::Curve(first) = reference
                    && let Some(corner) = model.inferred_corner(first, world, tolerance)
                {
                    self.dimensions.phase = Phase::Place(Reference::Angle(corner));
                    self.message = None;
                } else {
                    let target = model.positioning(reference, world);
                    let placement = self.label_offset(rect, target, Some(pos));
                    self.enter_input(target, placement);
                }
            }
            Phase::Input(_) => unreachable!(),
        }
        true
    }

    pub(super) fn accept_input(&mut self) {
        let Phase::Input(input) = &self.dimensions.phase else {
            return;
        };
        let angle = input.target.is_angle();
        let text = input.text.trim();
        let text = if angle {
            text.strip_suffix('°').unwrap_or(text).trim_end()
        } else {
            text
        };
        let text = text.replace(',', ".");
        let value = text
            .parse::<f64>()
            .ok()
            .or_else(|| crate::expr::evaluate(&text, &BTreeMap::new()).ok());
        let result = match value.filter(|v| {
            v.is_finite()
                && if angle {
                    (MIN_ANGLE_DEGREES..=MAX_ANGLE_DEGREES).contains(v)
                } else {
                    *v > 0.0
                }
        }) {
            Some(value) => {
                if let Target::ArcRadius(arc) = input.target
                    && let Some(model) = self.model()
                    && let Curve::Arc { start, end, .. } = model.curves[&arc]
                    && value <= 0.5 * point_distance(model.points[&start], model.points[&end])
                {
                    Err("Радиус должен быть больше половины хорды дуги.".into())
                } else {
                    let edit = input.target.edit(input.existing, value);
                    self.solve_dimension(edit, Some((input.target, input.placement)))
                }
            }
            None if angle => {
                Err("Введите угол от 0,1° до 179,9°. Отрицательный ввод не меняет сторону.".into())
            }
            None => Err("Введите положительный размер в мм, например 12,5 или 50/4.".into()),
        };
        if let Err(error) = result {
            self.message = Some(error);
            if let Phase::Input(input) = &mut self.dimensions.phase {
                input.focus = true;
            }
        }
    }

    pub(super) fn remove_dimension(&mut self, id: RelationId) {
        if let Err(message) = self.solve_dimension(RelationEdit::Remove(id), None) {
            self.message = Some(message);
        }
    }

    pub(super) fn cancel_placement(&mut self) {
        let was_reference = matches!(
            self.dimensions.phase,
            Phase::Place(Reference::MeasuredLength(_)) | Phase::ReadReference(_)
        );
        self.dimensions.phase = Phase::Pick;
        self.message = if was_reference {
            self.prepare_dimensions().err()
        } else {
            None
        };
    }

    pub(in crate::gui::sketch) fn dimension_keys(
        &mut self,
        ctx: &egui::Context,
        rect: egui::Rect,
    ) -> bool {
        if matches!(self.dimensions.phase, Phase::Input(_)) {
            return true;
        }
        if ctx.egui_wants_keyboard_input() {
            return false;
        }
        let mods = ctx.input(|i| i.modifiers);
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        if !mods.alt
            && (mods.ctrl || mods.command)
            && (pressed(egui::Key::Z) || pressed(egui::Key::Y))
        {
            if self.saved_edit.is_none()
                || self.editor.has_canvas_edits()
                || !self.editor.redo.is_empty()
            {
                self.sketch_history(pressed(egui::Key::Y) || mods.shift);
            }
            return true;
        }
        if mods != egui::Modifiers::NONE {
            return false;
        }
        if pressed(egui::Key::D) {
            self.choose_tool(SketchTool::Dimension);
            return true;
        }
        if self.editor.tool != SketchTool::Dimension {
            return false;
        }
        if pressed(egui::Key::Escape) {
            if matches!(self.dimensions.phase, Phase::Pick) {
                self.choose_tool(SketchTool::Select);
            } else {
                self.cancel_placement();
            }
            return true;
        }
        if matches!(self.dimensions.phase, Phase::TangentSecond(_)) && pressed(egui::Key::Enter) {
            self.message = Some("Сначала щёлкните по дуге для касания.".into());
            return true;
        }
        if matches!(
            self.dimensions.phase,
            Phase::AngleSecond(_) | Phase::EqualSecond(_)
        ) && pressed(egui::Key::Enter)
        {
            self.message = Some("Сначала щёлкните по второму отрезку.".into());
            return true;
        }
        if let Phase::Place(reference) = self.dimensions.phase {
            let typing = ctx.input(|i| {
                i.events.iter().any(|event| {
                    matches!(event,egui::Event::Text(s) | egui::Event::Paste(s)
                    if s.starts_with(|c:char| c.is_ascii_digit() || matches!(c, '.' | ',' | '(')))
                })
            });
            if (pressed(egui::Key::Enter) || typing)
                && let Some(model) = self.model()
            {
                let hover = ctx.pointer_hover_pos().filter(|p| rect.contains(*p));
                let target = model.positioning(
                    reference,
                    self.to_world(rect, hover.unwrap_or(rect.center())),
                );
                let offset = self.label_offset(rect, target, None);
                if let Reference::MeasuredLength(line) = reference {
                    if typing {
                        self.message = Some(
                            "Справочная длина вычисляется по точкам, число не вводится.".into(),
                        );
                    } else {
                        self.place_reference_length(line, offset);
                    }
                } else {
                    self.enter_input(target, offset);
                }
                return true;
            }
        }
        false
    }

    pub(in crate::gui::sketch) fn dimension_field(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        active: bool,
        c: workbench::StudioColors,
    ) {
        let Phase::Input(field) = &self.dimensions.phase else {
            return;
        };
        let at = self.field_position(rect, field);
        let id = egui::Id::unique(FIELD_ID);
        let Phase::Input(field) = &mut self.dimensions.phase else {
            return;
        };
        let focus = active && std::mem::take(&mut field.focus);
        if focus {
            use egui::text::{CCursor, CCursorRange};
            ui.memory_mut(|m| m.request_focus(id));
            // Fresh text state: Ctrl+Z here must not restore a different driver.
            let mut state = egui::text_edit::TextEditState::default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(field.text.chars().count()),
            )));
            state.store(ui.ctx(), id);
        }
        let confirm = active && !focus && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let cancel = active && ui.input(|i| i.key_pressed(egui::Key::Escape));
        let painter = ui.painter().with_clip_rect(rect);
        let bounds = egui::Rect::from_center_size(at, egui::vec2(152.0, 34.0));
        painter.rect_filled(bounds, 5.0, c.surface);
        painter.rect_stroke(
            bounds,
            5.0,
            egui::Stroke::new(
                1.5,
                if self.message.is_some() {
                    c.error
                } else {
                    c.primary
                },
            ),
            egui::StrokeKind::Inside,
        );
        painter.text(
            bounds.right_center() - egui::vec2(8.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            field.target.unit(),
            egui::FontId::proportional(13.0),
            c.text,
        );
        let response = ui.place(
            egui::Rect::from_center_size(at - egui::vec2(12.0, 0.0), egui::vec2(112.0, 24.0)),
            egui::TextEdit::singleline(&mut field.text)
                .id(id)
                .char_limit(64)
                .desired_width(112.0)
                .font(egui::FontId::monospace(14.0)),
        );
        // The click that created the field belonged to the canvas, so
        // egui can surrender focus when registering this new widget.
        if focus {
            response.request_focus();
        }
        if response.changed() {
            self.message = None;
        }
        if confirm || cancel {
            response.surrender_focus();
            if cancel {
                self.cancel_placement();
            } else {
                self.accept_input();
                self.fit_dimensions_if_needed(rect);
            }
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn fit_dimensions_if_needed(&mut self, rect: egui::Rect) {
        if let Some(model) = self.model()
            && !matches!(self.dimensions.phase, Phase::Input(_))
        {
            let safe = rect.shrink2(egui::vec2(56.0, 68.0));
            if model
                .points
                .values()
                .any(|p| !safe.contains(self.to_screen(rect, *p)))
                || self.editor.entities.iter().any(|entity| match *entity {
                    SketchEntity::Circle { center, radius } => [-1.0, 1.0].iter().any(|s| {
                        !safe.contains(
                            self.to_screen(rect, [center[0] + s * radius, center[1] + s * radius]),
                        )
                    }),
                    _ => false,
                })
            {
                self.fit(rect, None);
            }
        }
    }
}

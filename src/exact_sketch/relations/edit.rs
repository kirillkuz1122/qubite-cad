//! Transactional, explicit editing of saved sketch relations. File loading
//! and ordinary history/parameter evaluation never invoke these operations.

use super::*;
use crate::exact_sketch::{SlotAngleEdit, SlotDimension, SlotOrientation, constraints::AxisLock};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RelationEdit {
    AddHorizontal(CurveId),
    AddVertical(CurveId),
    /// Anchor the current coordinates (never silently move to the origin).
    AddFixed(PointId),
    /// Positive magnitude; use the current projection's direction.
    AddDimension {
        line: CurveId,
        axis: Axis,
        mm: f64,
    },
    /// Project between two anchors, e.g. from a corner to a bore centre.
    AddPointDimension {
        start: PointId,
        end: PointId,
        axis: Axis,
        mm: f64,
    },
    /// A true Euclidean length, not an X/Y projection.
    AddLength {
        line: CurveId,
        mm: f64,
    },
    /// Add a read-only true length, without inserting an equation.
    AddReferenceLength(CurveId),
    RemoveReferenceLength(RelationId),
    /// Keep two straight segments equal as other dimensions change.
    AddEqualLength {
        first: CurveId,
        second: CurveId,
    },
    /// A positive principal angle; the current corner supplies its sign.
    AddAngle {
        first: CurveId,
        second: CurveId,
        deg: f64,
    },
    /// Literal radius, not diameter.
    AddRadius {
        circle: CurveId,
        mm: f64,
    },
    /// Radius (not diameter) on the current regular minor arc branch.
    AddArcRadius {
        arc: CurveId,
        mm: f64,
    },
    /// Join an existing straight line to an exact minor arc without fixing either.
    AddLineArcTangent {
        line: CurveId,
        arc: CurveId,
    },
    /// Insert one isolated horizontal cutout in an existing straight profile.
    AddStraightSlot {
        left_center: [f64; 2],
        width_mm: f64,
        spacing_mm: f64,
    },
    /// Place both centers freely and retain the oriented pose without fixing its angle.
    AddOrientedSlot {
        first_center: [f64; 2],
        width_mm: f64,
        spacing_mm: f64,
        degrees: f64,
    },
    /// Regenerate the entire slot atomically, retaining its relation and member IDs.
    UpdateSlot {
        id: RelationId,
        first_center: [f64; 2],
        width_mm: f64,
        spacing_mm: f64,
        angle: SlotAngleEdit,
    },
    SetSlotDimension {
        id: RelationId,
        dimension: SlotDimension,
        mm: f64,
    },
    SetSlotCenter {
        id: RelationId,
        left_center: [f64; 2],
    },
    /// Preserve the original target, axis, branch, sign and relation ID.
    SetDimension {
        id: RelationId,
        mm: f64,
    },
    /// Change the positive magnitude of an angle without changing its sign.
    SetAngle {
        id: RelationId,
        deg: f64,
    },
    Remove(RelationId),
}

impl RelationEdit {
    /// Apply only metadata to a draft. Historical H/V alignment can also
    /// supply transient endpoint locks before projecting this draft.
    pub(crate) fn apply(self, sketch: &mut ExactSketch) -> Result<RelationId, CadError> {
        if let Self::RemoveReferenceLength(id) = self {
            let list = &mut sketch
                .relations
                .as_mut()
                .ok_or_else(|| bad("no length references"))?
                .reference_lengths;
            let index = list
                .iter()
                .position(|r| r.id == id)
                .ok_or_else(|| bad(format!("length reference #{} does not exist", id.0)))?;
            list.remove(index);
            return Ok(id);
        }
        if let Self::UpdateSlot {
            id,
            first_center,
            width_mm,
            spacing_mm,
            angle,
        } = self
        {
            let (_, before) = sketch
                .straight_slot()
                .filter(|(target, _)| *target == id)
                .ok_or_else(|| bad(format!("saved relation #{} is not a straight slot", id.0)))?;
            let slot = before.updated(sketch, first_center, width_mm, spacing_mm, angle)?;
            let kind = sketch
                .relations
                .as_mut()
                .and_then(|set| set.items.iter_mut().find(|r| r.id() == id))
                .ok_or_else(|| bad("saved slot changed during edit"))?;
            *kind = Relation::StraightSlot { id, slot };
            return Ok(id);
        }
        if let Self::Remove(target)
        | Self::SetDimension { id: target, .. }
        | Self::SetAngle { id: target, .. }
        | Self::SetSlotDimension { id: target, .. }
        | Self::SetSlotCenter { id: target, .. } = self
        {
            let set = sketch
                .relations
                .as_mut()
                .ok_or_else(|| bad("no saved relations"))?;
            let index = set
                .items
                .iter()
                .position(|relation| relation.id() == target)
                .ok_or_else(|| bad(format!("saved relation #{} does not exist", target.0)))?;
            if let Self::SetDimension { mm, .. } = self {
                match &mut set.items[index] {
                    Relation::Dimension { delta_mm, .. }
                    | Relation::PointDimension { delta_mm, .. } => {
                        *delta_mm = magnitude(mm)?.copysign(*delta_mm)
                    }
                    Relation::Length { mm: len, .. } if nonlinear::valid_mm(mm) => *len = mm,
                    Relation::Length { .. } => return Err(bad("invalid straight-line length")),
                    Relation::Radius { mm: radius, .. } if valid_radius(mm) => *radius = mm,
                    Relation::Radius { .. } => return Err(bad("invalid circle radius")),
                    Relation::ArcRadius { mm: radius, .. } if valid_radius(mm) => *radius = mm,
                    Relation::ArcRadius { .. } => return Err(bad("invalid arc radius")),
                    _ => return Err(bad(format!("relation #{} is not a dimension", target.0))),
                }
            } else if let Self::SetAngle { deg, .. } = self {
                let Relation::Angle { signed_deg, .. } = &mut set.items[index] else {
                    return Err(bad(format!("relation #{} is not an angle", target.0)));
                };
                *signed_deg = angle_magnitude(deg)?.copysign(*signed_deg);
            } else if let Self::SetSlotDimension { dimension, mm, .. } = self {
                let Relation::StraightSlot { slot, .. } = &mut set.items[index] else {
                    return Err(bad(format!(
                        "relation #{} is not a straight slot",
                        target.0
                    )));
                };
                match dimension {
                    SlotDimension::Width => slot.width_mm = mm,
                    SlotDimension::CenterSpacing => slot.spacing_mm = mm,
                }
                slot.positions()?;
            } else if let Self::SetSlotCenter { left_center, .. } = self {
                let Relation::StraightSlot { slot, .. } = &mut set.items[index] else {
                    return Err(bad(format!(
                        "relation #{} is not a straight slot",
                        target.0
                    )));
                };
                slot.left_center = left_center;
                slot.positions()?;
            } else if matches!(set.items[index], Relation::StraightSlot { .. }) {
                return Err(bad("a generated slot cannot be detached from its cutout"));
            } else {
                set.items.remove(index);
            }
            return Ok(target);
        }
        let id = RelationId(
            sketch
                .relations
                .as_ref()
                .map_or(1, |set| set.next_relation_id),
        );
        let next =
            id.0.checked_add(1)
                .ok_or_else(|| bad("saved relation IDs are exhausted"))?;
        if let Self::AddReferenceLength(line) = self {
            sketch.reference_segment_mm(line)?;
            let set = sketch
                .relations
                .get_or_insert_with(|| RelationSet::empty(true));
            if set.reference_lengths.len() >= MAX_REFERENCE_LENGTHS
                || set.items.len().saturating_add(set.reference_lengths.len()) >= MAX_CONSTRAINTS
            {
                return Err(bad("the saved reference set is at its limit"));
            }
            if set.reference_lengths.iter().any(|r| r.line == line) {
                return Err(bad("the segment already has a length reference"));
            }
            set.next_relation_id = next;
            set.reference_lengths.push(ReferenceLength { id, line });
            return Ok(id);
        }
        let relation = match self {
            Self::AddHorizontal(line) => Relation::Horizontal { id, line },
            Self::AddVertical(line) => Relation::Vertical { id, line },
            Self::AddFixed(point) => Relation::Fixed {
                id,
                point,
                xy: sketch.position(point)?,
            },
            Self::AddDimension { line, axis, mm } => {
                let delta = sketch.projection(line, axis)?;
                if !valid_span(delta) {
                    return Err(bad(
                        "the line projection is too small to infer its direction",
                    ));
                }
                Relation::Dimension {
                    id,
                    line,
                    axis,
                    delta_mm: magnitude(mm)?.copysign(delta),
                }
            }
            Self::AddPointDimension {
                start,
                end,
                axis,
                mm,
            } => {
                let delta =
                    sketch.position(end)?[axis.index()] - sketch.position(start)?[axis.index()];
                if !valid_span(delta) {
                    return Err(bad(
                        "the point projection is too small to infer its direction",
                    ));
                }
                Relation::PointDimension {
                    id,
                    start,
                    end,
                    axis,
                    delta_mm: magnitude(mm)?.copysign(delta),
                }
            }
            Self::AddLength { line, mm } => {
                if !nonlinear::valid_mm(mm) {
                    return Err(bad("invalid straight-line length"));
                }
                Relation::Length { id, line, mm }
            }
            Self::AddEqualLength { first, second } => {
                if first == second {
                    return Err(bad("pick two distinct segments for equal length"));
                }
                Relation::EqualLength {
                    id,
                    first: first.min(second),
                    second: first.max(second),
                }
            }
            Self::AddAngle { first, second, deg } => {
                let corner = sketch.straight_corner(first, second)?;
                let [first, second] = corner.lines();
                let deg = angle_magnitude(deg)?;
                let facing = sketch.corner_degrees(corner)?;
                Relation::Angle {
                    id,
                    first,
                    second,
                    vertex: corner.vertex(),
                    signed_deg: deg.copysign(facing),
                }
            }
            Self::AddRadius { circle, mm } => {
                if !valid_radius(mm) {
                    return Err(bad("invalid circle radius"));
                }
                Relation::Radius { id, circle, mm }
            }
            Self::AddArcRadius { arc, mm } => {
                if !valid_radius(mm) {
                    return Err(bad("invalid arc radius"));
                }
                let points = sketch.arc_positions(arc)?;
                let side = arcs::side(points);
                if arcs::sample(points, side).is_none() {
                    return Err(bad("the arc is not a regular minor arc"));
                }
                Relation::ArcRadius { id, arc, mm, side }
            }
            Self::AddLineArcTangent { line, arc } => {
                let join = sketch.line_arc_join(line, arc)?;
                let side = tangent::saved_side(sketch, join)?;
                Relation::LineArcTangent {
                    id,
                    line,
                    arc,
                    vertex: join.vertex(),
                    side,
                }
            }
            Self::AddStraightSlot {
                left_center,
                width_mm,
                spacing_mm,
            } => Relation::StraightSlot {
                id,
                slot: StraightSlot::new(sketch, left_center, width_mm, spacing_mm, None)?,
            },
            Self::AddOrientedSlot {
                first_center,
                width_mm,
                spacing_mm,
                degrees,
            } => Relation::StraightSlot {
                id,
                slot: StraightSlot::new(
                    sketch,
                    first_center,
                    width_mm,
                    spacing_mm,
                    Some(SlotOrientation::Free { degrees }),
                )?,
            },
            Self::Remove(_)
            | Self::AddReferenceLength(_)
            | Self::RemoveReferenceLength(_)
            | Self::SetDimension { .. }
            | Self::SetAngle { .. }
            | Self::SetSlotDimension { .. }
            | Self::SetSlotCenter { .. }
            | Self::UpdateSlot { .. } => unreachable!(),
        };
        let set = sketch
            .relations
            .get_or_insert_with(|| RelationSet::empty(false));
        if set.items.len().saturating_add(set.reference_lengths.len()) >= MAX_CONSTRAINTS {
            return Err(bad("the saved relation set is at its limit"));
        }
        if let Some(existing) = set
            .items
            .iter()
            .find(|existing| existing.equation() == relation.equation())
        {
            return Err(bad(format!(
                "saved relation #{} already matches",
                existing.id().0
            )));
        }
        set.next_relation_id = next;
        set.reference_only_history = false;
        set.items.push(relation);
        Ok(id)
    }
}

impl RelationSet {
    fn empty(reference_only_history: bool) -> Self {
        Self {
            version: VERSION,
            next_relation_id: 1,
            items: Vec::new(),
            reference_lengths: Vec::new(),
            reference_only_history,
        }
    }
}

fn angle_magnitude(deg: f64) -> Result<f64, CadError> {
    if deg > 0.0 && angles::valid_signed(deg) {
        Ok(deg)
    } else {
        Err(bad("enter an angle from 0.1 to 179.9 degrees"))
    }
}

fn magnitude(mm: f64) -> Result<f64, CadError> {
    if mm > 0.0 && valid_span(mm) {
        Ok(mm)
    } else {
        Err(bad(
            "a dimension must be a positive, finite distance in the supported range",
        ))
    }
}

impl ExactSketch {
    fn position(&self, id: PointId) -> Result<[f64; 2], CadError> {
        self.points
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.xy)
            .ok_or_else(|| bad(format!("point #{} does not exist", id.0)))
    }

    fn projection(&self, line: CurveId, axis: Axis) -> Result<f64, CadError> {
        let Some(Curve::Line { start, end, .. }) = std::iter::once(&self.outer)
            .chain(&self.holes)
            .flat_map(|c| &c.curves)
            .find(|curve| curve.id() == line)
        else {
            return Err(bad(format!("curve #{} is not a straight line", line.0)));
        };
        Ok(self.position(*end)?[axis.index()] - self.position(*start)?[axis.index()])
    }

    /// Suggestions for a UI to offer visibly, never to apply on read. No
    /// tolerance snapping, no off-origin anchors, no resurrection of removed
    /// constraints, and no orientation assumptions for oblique segments.
    pub fn suggest_axis_relations(&self, anchor_origin: bool) -> Vec<RelationEdit> {
        if self
            .relations
            .as_ref()
            .is_some_and(|set| !set.items.is_empty() || !set.reference_only_history)
        {
            return Vec::new();
        }
        let coords: BTreeMap<_, _> = self.points.iter().map(|p| (p.id, p.xy)).collect();
        let mut edits = Vec::new();
        for &curve in std::iter::once(&self.outer)
            .chain(&self.holes)
            .flat_map(|c| &c.curves)
        {
            if let Curve::Line { id, start, end } = curve
                && let (Some(a), Some(b)) = (coords.get(&start), coords.get(&end))
            {
                if a[1] == b[1] && a[0] != b[0] {
                    edits.push(RelationEdit::AddHorizontal(id));
                } else if a[0] == b[0] && a[1] != b[1] {
                    edits.push(RelationEdit::AddVertical(id));
                }
            }
        }
        if anchor_origin && let Some(p) = self.points.iter().find(|p| p.xy == [0.0, 0.0]) {
            edits.push(RelationEdit::AddFixed(p.id));
        }
        edits
    }

    pub fn solve_relation_edit(
        &self,
        edit: RelationEdit,
        locks: &[AxisLock],
    ) -> Result<Self, CadError> {
        self.solve_relation_edits(&[edit], locks)
    }

    pub fn solve_relation_edits(
        &self,
        edits: &[RelationEdit],
        locks: &[AxisLock],
    ) -> Result<Self, CadError> {
        self.solve_relation_edits_with_radii(edits, locks, &[])
    }

    /// Each operation sees the previous result, including the current
    /// coordinates when a point is pinned. The entire batch is atomic.
    pub fn solve_relation_edits_with_radii(
        &self,
        edits: &[RelationEdit],
        locks: &[AxisLock],
        formula_radii: &[CurveId],
    ) -> Result<Self, CadError> {
        if edits.len() > MAX_CONSTRAINTS {
            return Err(bad("too many sketch edits"));
        }
        if locks.is_empty() && formula_radii.is_empty() {
            self.validate_relations()?;
        } else {
            self.constraint_state_with_radii(locks, formula_radii)?;
        }
        let mut draft = self.clone();
        for &edit in edits {
            // Only offer a new driver if its row adds independent rank.
            // Editing a previously accepted driver uses SetDimension or SetAngle.
            let moves = match edit {
                RelationEdit::AddDimension { line, axis, .. } => {
                    let (_, state) = draft.solve_saved(locks, formula_radii)?;
                    if !state.can_dimension(line, axis) {
                        return Err(bad(format!(
                            "projection of line #{} is already determined or unavailable",
                            line.0
                        )));
                    }
                    true
                }
                RelationEdit::AddPointDimension {
                    start, end, axis, ..
                } => {
                    let (_, state) = draft.solve_saved(locks, formula_radii)?;
                    if !state.can_dimension_points(start, end, axis) {
                        return Err(bad(format!(
                            "projection of points #{} and #{} is already determined or unavailable",
                            start.0, end.0
                        )));
                    }
                    true
                }
                RelationEdit::AddLength { line, .. } => {
                    // Resolve the new row in the actual chart, which
                    // distinguishes an impossible span from a dependent
                    // one. A singular result is never accepted as locked.
                    if draft
                        .relations
                        .iter()
                        .flat_map(|s| &s.items)
                        .any(|r| matches!(r,Relation::Length{line:prior,..} if *prior==line))
                    {
                        return Err(bad("line already has an accepted true length"));
                    }
                    true
                }
                RelationEdit::AddAngle { first, second, .. } => {
                    let reference = draft.straight_corner(first, second)?;
                    if draft.relations.iter().flat_map(|s|&s.items).any(|r|
                        matches!(r,Relation::Angle{first,second,..} if [*first,*second]==reference.lines())) {
                        return Err(bad("corner already has an accepted angle"));
                    }
                    true
                }
                RelationEdit::SetAngle { .. }
                | RelationEdit::AddEqualLength { .. }
                | RelationEdit::AddLineArcTangent { .. }
                | RelationEdit::AddStraightSlot { .. }
                | RelationEdit::AddOrientedSlot { .. }
                | RelationEdit::UpdateSlot { .. }
                | RelationEdit::SetSlotDimension { .. }
                | RelationEdit::SetSlotCenter { .. } => true,
                // Let the existing hard chart and rank checks report why a
                // new radius is unavailable (free chord, shared through, etc.).
                RelationEdit::AddArcRadius { .. } => true,
                RelationEdit::AddRadius { circle, .. } => {
                    if formula_radii.contains(&circle)
                        || draft
                            .relations
                            .iter()
                            .flat_map(|s| &s.items)
                            .any(|r| matches!(r, Relation::Radius {circle:id,..} if *id == circle))
                    {
                        return Err(bad(format!(
                            "radius of circle #{} is already determined",
                            circle.0
                        )));
                    }
                    true
                }
                RelationEdit::SetDimension { id, .. } => {
                    if draft.relations.iter().flat_map(|s| &s.items).any(|r|
                        matches!(r, Relation::Radius {id: target,circle,..} if *target==id && formula_radii.contains(circle))) {
                        return Err(bad("cannot override a formula radius"));
                    }
                    true
                }
                RelationEdit::AddHorizontal(line) => draft.projection(line, Axis::Y)? != 0.0,
                RelationEdit::AddVertical(line) => draft.projection(line, Axis::X)? != 0.0,
                RelationEdit::AddFixed(_)
                | RelationEdit::Remove(_)
                | RelationEdit::AddReferenceLength(_)
                | RelationEdit::RemoveReferenceLength(_) => false,
            };
            edit.apply(&mut draft)?;
            if moves {
                draft = draft.solve_saved(locks, formula_radii)?.0.sketch;
            }
        }
        // Stationary metadata edits (including a large run of inferred
        // exact H/V edges) need no projection; still validate all references.
        draft.resolve()?;
        Ok(draft)
    }
}

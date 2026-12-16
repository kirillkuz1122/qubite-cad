//! Saved, declarative positional relations on stable SketchV1 IDs.
//! Reading/evaluating verifies coordinates; it never projects or moves them.

use serde::{Deserialize, Deserializer, Serialize};

use super::{
    ArcSide, Curve, CurveId, ExactSketch, MAX_CURVES, MAX_HOLES, MAX_POINTS, MIN_LENGTH, PointId,
    StraightSlot, angles, arcs, bad,
    constraints::{
        Axis, Constraint, EqualityClasses, MAX_CONSTRAINTS, line_points, nonlinear, span_matches,
        valid_span,
    },
    slots, tangent, valid_coord, valid_radius,
};
use crate::error::CadError;
use std::collections::{BTreeMap, BTreeSet};

mod edit;
pub use edit::RelationEdit;

pub const VERSION: u32 = 1;
pub(crate) const MAX_REFERENCE_LENGTHS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelationId(pub u32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationSet {
    #[serde(deserialize_with = "supported_version")]
    pub version: u32,
    /// Next unused ID, retained even if the collection becomes empty.
    pub next_relation_id: u32,
    pub items: Vec<Relation>,
    /// Measurements share the ID allocator, not the solver's equations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_lengths: Vec<ReferenceLength>,
    /// This set has allocated only passive references. Keep this after
    /// removing the last readout, so D can still suggest first-time H/V.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reference_only_history: bool,
}

/// A measured straight segment. Its value is always derived, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReferenceLength {
    pub id: RelationId,
    pub line: CurveId,
}

fn read_object<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    struct MapOnly<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for MapOnly<T> {
        type Value = T;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a saved sketch object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, fields: A) -> Result<T, A::Error> {
            // Exact typing still rejects unknown, missing and duplicate keys.
            T::deserialize(serde::de::value::MapAccessDeserializer::new(fields))
        }
    }
    deserializer.deserialize_map(MapOnly(std::marker::PhantomData))
}

impl<'de> Deserialize<'de> for ReferenceLength {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            id: RelationId,
            line: CurveId,
        }
        let Fields { id, line } = read_object(deserializer)?;
        Ok(Self { id, line })
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn measured_length(a: [f64; 2], b: [f64; 2]) -> Result<f64, CadError> {
    let mm = (b[0] - a[0]).hypot(b[1] - a[1]);
    if mm.is_finite() && mm > MIN_LENGTH {
        Ok(mm)
    } else {
        Err(bad(
            "a length reference requires a finite, nondegenerate segment",
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Relation {
    Fixed {
        id: RelationId,
        point: PointId,
        xy: [f64; 2],
    },
    Horizontal {
        id: RelationId,
        line: CurveId,
    },
    Vertical {
        id: RelationId,
        line: CurveId,
    },
    Dimension {
        id: RelationId,
        line: CurveId,
        axis: Axis,
        delta_mm: f64,
    },
    PointDimension {
        id: RelationId,
        start: PointId,
        end: PointId,
        axis: Axis,
        delta_mm: f64,
    },
    Length {
        id: RelationId,
        line: CurveId,
        mm: f64,
    },
    EqualLength {
        id: RelationId,
        first: CurveId,
        second: CurveId,
    },
    Angle {
        id: RelationId,
        first: CurveId,
        second: CurveId,
        vertex: PointId,
        signed_deg: f64,
    },
    Radius {
        id: RelationId,
        circle: CurveId,
        mm: f64,
    },
    /// Radius of the existing regular minor branch of a three-point arc.
    ArcRadius {
        id: RelationId,
        arc: CurveId,
        mm: f64,
        side: ArcSide,
    },
    /// Stable line, minor arc and shared anchor. Side is independent of winding.
    LineArcTangent {
        id: RelationId,
        line: CurveId,
        arc: CurveId,
        vertex: PointId,
        side: ArcSide,
    },
    StraightSlot {
        id: RelationId,
        slot: StraightSlot,
    },
}

impl Relation {
    pub fn id(self) -> RelationId {
        match self {
            Self::Fixed { id, .. }
            | Self::Horizontal { id, .. }
            | Self::Vertical { id, .. }
            | Self::Dimension { id, .. }
            | Self::PointDimension { id, .. }
            | Self::Length { id, .. }
            | Self::EqualLength { id, .. }
            | Self::Angle { id, .. }
            | Self::Radius { id, .. }
            | Self::ArcRadius { id, .. }
            | Self::LineArcTangent { id, .. }
            | Self::StraightSlot { id, .. } => id,
        }
    }

    /// Convert a saved relation to a draft solver equation. This is not
    /// called implicitly by the document reader or evaluator.
    pub fn equation(self) -> Constraint {
        match self {
            Self::Fixed { point, xy, .. } => Constraint::Fixed { point, xy },
            Self::Horizontal { line, .. } => Constraint::Horizontal { line },
            Self::Vertical { line, .. } => Constraint::Vertical { line },
            Self::Dimension {
                line,
                axis,
                delta_mm,
                ..
            } => Constraint::Dimension {
                line,
                axis,
                delta_mm,
            },
            Self::PointDimension {
                start,
                end,
                axis,
                delta_mm,
                ..
            } => Constraint::PointDimension {
                start,
                end,
                axis,
                delta_mm,
            },
            Self::Length { line, mm, .. } => Constraint::Length { line, mm },
            Self::EqualLength { first, second, .. } => Constraint::EqualLength { first, second },
            Self::Angle {
                first,
                second,
                vertex,
                signed_deg,
                ..
            } => Constraint::Angle {
                first,
                second,
                vertex,
                signed_deg,
            },
            Self::Radius { circle, mm, .. } => Constraint::Radius { circle, mm },
            Self::ArcRadius { arc, mm, side, .. } => Constraint::ArcRadius { arc, mm, side },
            Self::LineArcTangent {
                line,
                arc,
                vertex,
                side,
                ..
            } => Constraint::LineArcTangent {
                line,
                arc,
                vertex,
                side,
            },
            Self::StraightSlot { slot, .. } => Constraint::StraightSlot { slot },
        }
    }
}

fn supported_version<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let version = u32::deserialize(deserializer)?;
    if version != VERSION {
        return Err(serde::de::Error::custom(format!(
            "unsupported SketchV1 relation version {version}; expected {VERSION}"
        )));
    }
    Ok(version)
}

pub(super) fn deserialize_present<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RelationSet>, D::Error> {
    // Missing property uses the field default. An explicit null is not a
    // serialized relation set and must not disappear on the next save.
    read_object(deserializer).map(Some)
}

impl ExactSketch {
    pub fn reference_lengths(&self) -> &[ReferenceLength] {
        self.relations
            .as_ref()
            .map_or(&[], |set| &set.reference_lengths)
    }

    /// Measure a saved readout against the current analytic anchors.
    pub fn reference_length_mm(&self, id: RelationId) -> Result<f64, CadError> {
        let reference = self
            .reference_lengths()
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| bad(format!("length reference #{} does not exist", id.0)))?;
        self.reference_segment_mm(reference.line)
    }

    fn reference_segment_mm(&self, line: CurveId) -> Result<f64, CadError> {
        if self
            .straight_slot()
            .is_some_and(|(_, slot)| slot.owns_curve(line))
        {
            return Err(bad("use W and S to measure the generated slot"));
        }
        let endpoints = std::iter::once(&self.outer)
            .chain(&self.holes)
            .flat_map(|c| &c.curves)
            .find_map(|curve| match *curve {
                Curve::Line { id, start, end } if id == line => Some([start, end]),
                _ => None,
            })
            .ok_or_else(|| {
                bad(format!(
                    "length reference requires straight curve #{}",
                    line.0
                ))
            })?;
        let [Some(a), Some(b)] = endpoints.map(|id| self.points.iter().find(|p| p.id == id)) else {
            return Err(bad("length reference requires both bound anchors"));
        };
        measured_length(a.xy, b.xy)
    }

    /// Return the explicitly generated slot, never infer one by proximity or
    /// a similar-looking arbitrary set of arcs. Resolve a document to verify it.
    pub fn straight_slot(&self) -> Option<(RelationId, StraightSlot)> {
        self.relations
            .as_ref()?
            .items
            .iter()
            .find_map(|relation| match *relation {
                Relation::StraightSlot { id, slot } => Some((id, slot)),
                _ => None,
            })
    }

    // Preserve unordered H/V endpoints, ordered dimension endpoints,
    // circle centres and driving arc anchors. Generic edits cannot retarget.
    pub(crate) fn preserve_bound_line_endpoints(&self, replacement: &Self) -> Result<(), CadError> {
        let Some(relations) = &self.relations else {
            return Ok(());
        };
        let curves = |sketch: &Self| {
            std::iter::once(&sketch.outer)
                .chain(&sketch.holes)
                .flat_map(|c| &c.curves)
                .map(|&curve| (curve.id(), curve))
                .collect::<BTreeMap<_, _>>()
        };
        let old = curves(self);
        let new = curves(replacement);
        for reference in &relations.reference_lengths {
            let [a, b] = line_points(&old, reference.line).map_err(|e| bad(e.to_string()))?;
            let [c, d] = line_points(&new, reference.line).map_err(|e| bad(e.to_string()))?;
            if [a.min(b), a.max(b)] != [c.min(d), c.max(d)] {
                return Err(bad(format!(
                    "length reference #{}: its bound segment cannot be retargeted",
                    reference.id.0
                )));
            }
        }
        for &relation in &relations.items {
            let line = match relation {
                Relation::Horizontal { line, .. }
                | Relation::Vertical { line, .. }
                | Relation::Dimension { line, .. }
                | Relation::Length { line, .. } => line,
                Relation::Fixed { .. } | Relation::PointDimension { .. } => continue,
                Relation::EqualLength { first, second, .. } => {
                    for line in [first, second] {
                        let [a, b] = line_points(&old, line).map_err(|e| bad(e.to_string()))?;
                        let [c, d] = line_points(&new, line).map_err(|e| bad(e.to_string()))?;
                        if [a.min(b), a.max(b)] != [c.min(d), c.max(d)] {
                            return Err(bad(format!(
                                "saved relation #{}: endpoints of equal-length line #{} cannot be replaced",
                                relation.id().0,
                                line.0,
                            )));
                        }
                    }
                    continue;
                }
                Relation::Angle {
                    first,
                    second,
                    vertex,
                    ..
                } => {
                    let prior = angles::verified_corner(self, first, second, vertex)?;
                    if angles::verified_corner(replacement, first, second, vertex).ok()
                        != Some(prior)
                    {
                        return Err(bad(format!(
                            "saved relation #{}: bound corner endpoints cannot be replaced by a feature edit",
                            relation.id().0
                        )));
                    }
                    continue;
                }
                Relation::ArcRadius { arc, .. } => {
                    if arcs::anchors(&old, arc) != arcs::anchors(&new, arc) {
                        return Err(bad(format!(
                            "saved relation #{}: bound arc #{} anchors cannot be replaced by a feature edit",
                            relation.id().0,
                            arc.0
                        )));
                    }
                    continue;
                }
                Relation::LineArcTangent {
                    line, arc, vertex, ..
                } => {
                    let prior = tangent::verified_join(self, line, arc, vertex)?;
                    if tangent::verified_join(replacement, line, arc, vertex).ok() != Some(prior) {
                        return Err(bad(format!(
                            "saved relation #{}: bound tangent anchors cannot be replaced by a feature edit",
                            relation.id().0
                        )));
                    }
                    continue;
                }
                Relation::StraightSlot { .. } => {
                    slots::owned_slot(replacement, std::iter::once(relation.equation()))?;
                    continue;
                }
                Relation::Radius { circle, .. } => {
                    if !matches!((old.get(&circle),new.get(&circle)),
                        (Some(Curve::Circle {center:a,..}),Some(Curve::Circle {center:b,..})) if a==b)
                    {
                        return Err(bad(format!(
                            "saved relation #{}: bound circle #{} centre cannot be replaced by a feature edit",
                            relation.id().0,
                            circle.0
                        )));
                    }
                    continue;
                }
            };
            if !matches!((old.get(&line),new.get(&line)),
                (Some(Curve::Line{start:a,end:b,..}), Some(Curve::Line{start:c,end:d,..}))
                if (a==c && b==d) || (!matches!(relation, Relation::Dimension{..}) && a==d && b==c))
            {
                return Err(bad(format!(
                    "saved relation #{}: bound line #{} endpoints cannot be replaced by a feature edit",
                    relation.id().0,
                    line.0
                )));
            }
        }
        Ok(())
    }

    /// Verify the saved equalities against the already-resolved coordinates.
    /// Use a non-projecting rank check, never an iterative solve or OCCT,
    /// including for suppressed features.
    pub fn validate_relations(&self) -> Result<(), CadError> {
        let Some(relations) = &self.relations else {
            return Ok(());
        };
        if relations.version != VERSION {
            return Err(bad(format!(
                "unsupported relation version {}; expected {VERSION}",
                relations.version
            )));
        }
        if relations
            .items
            .len()
            .saturating_add(relations.reference_lengths.len())
            > MAX_CONSTRAINTS
            || relations.reference_lengths.len() > MAX_REFERENCE_LENGTHS
            || self.points.len() > MAX_POINTS
            || self.holes.len() > MAX_HOLES
        {
            return Err(bad(
                "saved relations or profile exceed the supported limits",
            ));
        }
        if relations.next_relation_id == 0 {
            return Err(bad("next_relation_id must be positive"));
        }
        if relations.reference_only_history
            && (!relations.items.is_empty() || relations.next_relation_id <= 1)
        {
            return Err(bad(
                "reference-only history cannot contain solver relations or a fresh allocator",
            ));
        }
        let mut points = BTreeMap::new();
        for (index, anchor) in self.points.iter().enumerate() {
            if anchor.id.0 == 0
                || !anchor.xy.into_iter().all(valid_coord)
                || points.insert(anchor.id, (index, anchor.xy)).is_some()
            {
                return Err(bad(
                    "saved relations require unique, valid point IDs/coordinates",
                ));
            }
        }
        let mut curves = BTreeMap::new();
        for &curve in std::iter::once(&self.outer)
            .chain(&self.holes)
            .flat_map(|contour| &contour.curves)
        {
            if curve.id().0 == 0 || curves.insert(curve.id(), curve).is_some() {
                return Err(bad("saved relations require unique, valid curve IDs"));
            }
            if curves.len() > MAX_CURVES {
                return Err(bad("profile exceeds the supported curve limit"));
            }
        }
        let slot = slots::owned_slot(self, relations.items.iter().map(|r| r.equation()))?;
        let mut ids = BTreeSet::new();
        let mut measured_lines = BTreeSet::new();
        for &ReferenceLength { id, line } in &relations.reference_lengths {
            let issue = |message: String| bad(format!("length reference #{}: {message}", id.0));
            if id.0 == 0 || id.0 >= relations.next_relation_id || !ids.insert(id) {
                return Err(issue(
                    "ID is zero, duplicate, or not below next_relation_id".into(),
                ));
            }
            if !measured_lines.insert(line) || slot.is_some_and(|s| s.owns_curve(line)) {
                return Err(issue("repeated segment or generated slot curve".into()));
            }
            let [a, b] = line_points(&curves, line).map_err(|e| issue(e.to_string()))?;
            let [Some((_, a)), Some((_, b))] = [points.get(&a), points.get(&b)] else {
                return Err(issue("both segment endpoints must exist".into()));
            };
            measured_length(*a, *b).map_err(|e| issue(e.to_string()))?;
        }
        // Verify structural independence separately from numeric satisfaction.
        // Each fixed coordinate shares a single absolute reference. Insert
        // dimension rows last so reordering a file cannot hide a redundant
        // driver (e.g. another width on the opposite side of a rectangle).
        let world = points.len();
        let mut rank: [EqualityClasses; 2] =
            std::array::from_fn(|_| EqualityClasses::new(world + 1));
        let mut dimensions = Vec::new();
        let mut radii = BTreeSet::new();
        let mut nonlinear_rows = Vec::new();
        let mut length_pairs = BTreeSet::new();
        let mut angle_pairs = BTreeSet::new();
        let mut arc_radii = BTreeSet::new();
        let mut tangent_joins = BTreeSet::new();
        for &relation in &relations.items {
            let id = relation.id();
            let issue = |message: String| bad(format!("saved relation #{}: {message}", id.0));
            if id.0 == 0 || id.0 >= relations.next_relation_id || !ids.insert(id) {
                return Err(issue(
                    "ID is zero, duplicate, or not below next_relation_id".into(),
                ));
            }
            let xy = |point: PointId| {
                points
                    .get(&point)
                    .copied()
                    .ok_or_else(|| issue(format!("point #{} does not exist", point.0)))
            };
            match relation.equation() {
                Constraint::Fixed {
                    point,
                    xy: expected,
                } => {
                    let (anchor, actual) = xy(point)?;
                    for axis in &mut rank {
                        axis.join([anchor, world]);
                    }
                    if !expected.into_iter().all(valid_coord) {
                        return Err(issue(
                            "fixed target is not a valid literal coordinate".into(),
                        ));
                    }
                    if actual != expected {
                        return Err(issue(format!(
                            "fixed point #{} requires {:?} mm; found {:?} mm",
                            point.0, expected, actual
                        )));
                    }
                }
                equation @ (Constraint::Dimension { axis, delta_mm, .. }
                | Constraint::PointDimension { axis, delta_mm, .. }) => {
                    let [start, end] = equation
                        .dimension_points(&curves)
                        .map_err(|e| issue(e.to_string()))?;
                    let (i, a) = xy(start)?;
                    let (j, b) = xy(end)?;
                    dimensions.push((id, axis, [i, j]));
                    let (a, b) = (a[axis.index()], b[axis.index()]);
                    if !valid_span(delta_mm) || !span_matches(a, b, delta_mm) {
                        return Err(issue(format!(
                            "points #{} and #{} require {axis:?} projection {delta_mm} mm; found {} mm",
                            start.0,
                            end.0,
                            b - a
                        )));
                    }
                }
                Constraint::Length { line, mm } => {
                    let Some(Curve::Line { start, end, .. }) = curves.get(&line) else {
                        return Err(issue(format!("curve #{} is not a straight line", line.0)));
                    };
                    let (i, a) = xy(*start)?;
                    let (j, b) = xy(*end)?;
                    if !nonlinear::valid_mm(mm) || !nonlinear::matches([a, b], mm) {
                        return Err(issue(format!(
                            "line #{} requires true length {mm} mm; found {} mm",
                            line.0,
                            (b[0] - a[0]).hypot(b[1] - a[1])
                        )));
                    }
                    if !length_pairs.insert([i.min(j), i.max(j)]) {
                        return Err(issue("duplicate true length on the same endpoints".into()));
                    }
                    if nonlinear_rows.len() >= nonlinear::MAX_NONLINEAR_ROWS {
                        return Err(issue("too many combined nonlinear constraints".into()));
                    }
                    nonlinear_rows.push(nonlinear::Equation::Length {
                        line,
                        pair: [i, j],
                        mm,
                    });
                }
                Constraint::EqualLength { first, second } => {
                    if first >= second {
                        return Err(issue(
                            "equal lengths need two distinct lines in canonical ID order".into(),
                        ));
                    }
                    if nonlinear_rows.len() >= nonlinear::MAX_NONLINEAR_ROWS {
                        return Err(issue("too many combined nonlinear constraints".into()));
                    }
                    let indices = |line| {
                        let [a, b] =
                            line_points(&curves, line).map_err(|e| issue(e.to_string()))?;
                        Ok::<_, CadError>([xy(a)?.0, xy(b)?.0])
                    };
                    let pairs = [indices(first)?, indices(second)?];
                    if !nonlinear::equal_lengths(pairs.map(|pair| pair.map(|i| self.points[i].xy)))
                    {
                        return Err(issue(format!(
                            "segments #{} and #{} do not have equal lengths",
                            first.0, second.0
                        )));
                    }
                    nonlinear_rows.push(nonlinear::Equation::EqualLength {
                        lines: [first, second],
                        pairs,
                    });
                }
                Constraint::Angle {
                    first,
                    second,
                    vertex,
                    signed_deg,
                } => {
                    let corner = angles::verified_corner(self, first, second, vertex)
                        .map_err(|error| issue(error.to_string()))?;
                    if !angle_pairs.insert(corner.lines()) {
                        return Err(issue("duplicate angle on the same two sides".into()));
                    }
                    let [a, o, b] = corner.points();
                    let [(i, a), (j, o), (k, b)] = [xy(a)?, xy(o)?, xy(b)?];
                    if !angles::matches([a, o, b], signed_deg) {
                        return Err(issue(format!(
                            "corner requires signed angle {signed_deg}° on its original branch"
                        )));
                    }
                    if nonlinear_rows.len() >= nonlinear::MAX_NONLINEAR_ROWS {
                        return Err(issue("too many combined nonlinear constraints".into()));
                    }
                    nonlinear_rows.push(nonlinear::Equation::Angle {
                        sides: corner.lines(),
                        points: [i, j, k],
                        signed_deg,
                    });
                }
                Constraint::ArcRadius { arc, mm, side } => {
                    if !arc_radii.insert(arc) {
                        return Err(issue(format!("duplicate driving radius on arc #{}", arc.0)));
                    }
                    let [a, t, b] = arcs::isolated_anchors(&curves, arc)
                        .map_err(|reason| issue(reason.into()))?;
                    let [(i, a), (j, t), (k, b)] = [xy(a)?, xy(t)?, xy(b)?];
                    let positions = [a, t, b];
                    if !arcs::valid_target(positions, mm)
                        || !arcs::sample(positions, side).is_some_and(|sample| sample.accepts(mm))
                    {
                        return Err(issue(format!(
                            "arc #{} requires radius {mm} mm on its original regular minor branch",
                            arc.0
                        )));
                    }
                    if nonlinear_rows.len() >= nonlinear::MAX_NONLINEAR_ROWS {
                        return Err(issue("too many combined nonlinear constraints".into()));
                    }
                    nonlinear_rows.push(nonlinear::Equation::ArcRadius {
                        arc,
                        points: [i, j, k],
                        mm,
                        side,
                    });
                }
                Constraint::LineArcTangent {
                    line,
                    arc,
                    vertex,
                    side,
                } => {
                    let join = tangent::verified_join(self, line, arc, vertex)
                        .map_err(|e| issue(e.to_string()))?;
                    if !tangent_joins.insert((line, arc, vertex)) {
                        return Err(issue("duplicate tangency on the same line and arc".into()));
                    }
                    if nonlinear_rows.len() >= nonlinear::MAX_NONLINEAR_ROWS {
                        return Err(issue("too many combined nonlinear constraints".into()));
                    }
                    let [l, a, t, b] = join.points();
                    let [(i, l), (j, a), (k, t), (m, b)] = [xy(l)?, xy(a)?, xy(t)?, xy(b)?];
                    let side = join.orient_side(side);
                    if !tangent::matches([l, a, t, b], side) {
                        return Err(issue(format!(
                            "line #{} is not a smooth continuation of arc #{} on the saved minor branch",
                            line.0, arc.0
                        )));
                    }
                    nonlinear_rows.push(nonlinear::Equation::LineArcTangent {
                        line,
                        arc,
                        points: [i, j, k, m],
                        side,
                    });
                }
                Constraint::StraightSlot { slot } => {
                    let expected = slot.positions().map_err(|error| issue(error.to_string()))?;
                    let mut actual = [[0.0; 2]; 6];
                    for (i, point) in slot.points.into_iter().enumerate() {
                        let (anchor, coords) = xy(point)?;
                        actual[i] = coords;
                        for axis in &mut rank {
                            axis.join([anchor, world]);
                        }
                    }
                    if !slots::coordinates_match(&expected, &actual) {
                        return Err(issue(
                            "slot width, center spacing or placement disagrees with the saved anchors".into(),
                        ));
                    }
                    if slot.angle_is_free() {
                        slot.verify_free_clearance(&self.outer, |p| xy(p).ok().map(|(_, at)| at))
                            .map_err(|e| issue(e.to_string()))?;
                    }
                }
                Constraint::Radius { circle, mm } => {
                    let Some(Curve::Circle { center, radius, .. }) = curves.get(&circle) else {
                        return Err(issue(format!("curve #{} is not a circle", circle.0)));
                    };
                    xy(*center)?;
                    if !radii.insert(circle) {
                        return Err(issue(format!("duplicate radius on circle #{}", circle.0)));
                    }
                    if !valid_radius(mm) || *radius != mm {
                        return Err(issue(format!(
                            "circle #{} requires radius {mm} mm; found {radius} mm",
                            circle.0
                        )));
                    }
                }
                equation @ (Constraint::Horizontal { line } | Constraint::Vertical { line }) => {
                    let Some(Curve::Line { start, end, .. }) = curves.get(&line) else {
                        return Err(issue(format!("curve #{} is not a straight line", line.0)));
                    };
                    let (i, start) = xy(*start)?;
                    let (j, end) = xy(*end)?;
                    let (axis, name) = if matches!(equation, Constraint::Horizontal { .. }) {
                        (1, "horizontal")
                    } else {
                        (0, "vertical")
                    };
                    rank[axis].join([i, j]);
                    if start[axis] != end[axis] {
                        return Err(issue(format!(
                            "line #{} is not {name}: {} mm != {} mm",
                            line.0, start[axis], end[axis]
                        )));
                    }
                }
            }
        }
        for (id, axis, pair) in dimensions {
            if !rank[axis.index()].join(pair) {
                return Err(bad(format!(
                    "saved relation #{}: {axis:?} dimension already determined by other constraints",
                    id.0
                )));
            }
        }
        if !nonlinear_rows.is_empty() {
            let fixed = rank.each_mut().map(|axis| axis.root(world));
            let groups: Vec<_> = (0..self.points.len())
                .map(|i| {
                    std::array::from_fn(|a| {
                        let group = rank[a].root(i);
                        (group != fixed[a]).then_some(group)
                    })
                })
                .collect();
            let mut xy: Vec<_> = self.points.iter().map(|p| p.xy).collect();
            nonlinear::run(&mut xy, &groups, &nonlinear_rows, nonlinear::Mode::Verify)
                .map_err(|error| bad(error.to_string()))?;
        }
        Ok(())
    }
}

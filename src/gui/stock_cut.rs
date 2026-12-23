//! Native finite stock cuts. The preset fills existing Extrude fields;
//! neither the plane nor the displayed mesh becomes a live face reference.

use super::*;

/// World axis, start along that axis and positive travel. Rounding to whole
/// millimetres after a 1 mm allowance leaves at least 0.5 mm clear either end.
/// Use the current B-rep, not the f32 camera box or a previously staged preview.
pub(super) fn span(plane: SketchPlanePreset, stock: &Solid) -> (usize, f64, f64) {
    let [min, max] = stock.bounding_box();
    let axis = axis(plane);
    let lo = min[axis].round() - 1.;
    let hi = max[axis].round() + 1.;
    let start = if plane == SketchPlanePreset::Xz {
        hi
    } else {
        lo
    };
    (axis, start, hi - lo)
}

fn axis(plane: SketchPlanePreset) -> usize {
    match plane {
        SketchPlanePreset::Xy => 2,
        SketchPlanePreset::Xz => 1,
        SketchPlanePreset::Yz => 0,
    }
}

pub(super) fn plane(feature: &Feature) -> Option<SketchPlanePreset> {
    let FeatureKind::Extrude {
        profile: Profile::SketchV1 { sketch },
        on_plane: None,
        ..
    } = &feature.kind
    else {
        return None;
    };
    SketchPlanePreset::for_plane(sketch.plane?)
}

fn material_cut(feature: &Feature) -> bool {
    feature.enabled
        && matches!(
            &feature.kind,
            FeatureKind::ThroughAllCut(_)
                | FeatureKind::Hole {
                    mode: Mode::Cut,
                    ..
                }
                | FeatureKind::Extrude {
                    mode: Mode::Cut,
                    profile: Profile::SketchV1 { .. },
                    ..
                }
        )
}

pub(super) fn affected(part: &Part, index: usize) -> bool {
    part.features[index..].iter().any(material_cut)
}

fn extent(feature: &Feature) -> Option<(f64, f64, bool)> {
    let FeatureKind::Extrude {
        height,
        at,
        symmetric,
        ..
    } = &feature.kind
    else {
        return None;
    };
    Some((at[axis(plane(feature)?)], *height, *symmetric))
}

pub(super) fn check_edit(cache: &mut EvalCache, old: &Part, part: &Part) -> Result<(), CadError> {
    // Pattern/mirror tools are built from their source kind even when
    // the source itself is suppressed. Start at the first effective change,
    // not at an unrelated disabled row or an earlier independent cut.
    let source_changed = |f: &Feature| match &f.kind {
        FeatureKind::LinearPattern { of, .. }
        | FeatureKind::CircularPattern { of, .. }
        | FeatureKind::Mirror { of, .. } => old
            .features
            .get(*of)
            .zip(part.features.get(*of))
            .is_some_and(|(a, b)| a.kind != b.kind),
        _ => false,
    };
    let Some(index) = old
        .features
        .iter()
        .zip(&part.features)
        .position(|(a, b)| b.enabled && (a.kind != b.kind || source_changed(b)))
    else {
        return Ok(());
    };
    let Some(last) = part
        .features
        .iter()
        .rposition(material_cut)
        .filter(|i| *i >= index)
    else {
        return Ok(());
    };
    // Parameter edits do not insert/reorder features. Only an explicit axial
    // change of the edited cutter may turn a through bore into a blind recess.
    // Moving it across the sketch plane, or resizing stock upstream, may not.
    let edited = &part.features[index];
    let explicit = (extent(&old.features[index]) != extent(edited)).then_some(edited.id);
    let mut full = part.clone();
    // Include hidden cuts, not any unrelated broken feature following them.
    full.rollback = Some(last + 1);
    cache.evaluate(&full)?;
    check(cache, Some(old), &full, index, explicit)
}

fn removed(before: f64, after: f64) -> bool {
    before.is_finite()
        && after.is_finite()
        && after > 0.
        && before - after > 1e-8_f64.max(before.abs() * 1e-12)
}

/// Whether extending this exact axis-aligned tool would remove more stock.
/// A longer leg elsewhere may exceed the saved depth but not intersect this
/// particular cut. Comparing the entire bounding box alone is not sufficient.
fn depth_limited(feature: &Feature, stock: &Solid, volume: f64) -> Result<bool, CadError> {
    let Some(preset) = plane(feature) else {
        return Ok(false);
    };
    let mut full = feature.clone();
    let FeatureKind::Extrude {
        height,
        at,
        symmetric,
        ..
    } = &mut full.kind
    else {
        return Ok(false);
    };
    let (axis, start, distance) = span(preset, stock);
    let travel = if preset == SketchPlanePreset::Xz {
        -*height
    } else {
        *height
    };
    let p = at[axis] - if *symmetric { travel / 2. } else { 0. };
    let q = p + travel;
    let [min, max] = stock.bounding_box();
    if p.min(q) <= min[axis] && p.max(q) >= max[axis] {
        return Ok(false);
    }
    at[axis] = start;
    *height = distance;
    *symmetric = false;
    let extended = crate::part::apply_kind(Some(stock), &[full], 0, None)?;
    Ok(removed(volume, extended.volume()))
}

/// Call only after a successful rebuild through the last affected cut:
/// evaluate_prefix returns a partial solid on failure. Check each cut at
/// its *own* position. Later steps may change the final volume either way.
pub(super) fn check(
    cache: &mut EvalCache,
    old: Option<&Part>,
    part: &Part,
    index: usize,
    explicit_depth: Option<u32>,
) -> Result<(), CadError> {
    for (i, feature) in part.features.iter().enumerate().skip(index) {
        if !material_cut(feature) {
            continue;
        }
        let before = cache.evaluate_prefix(part, i)?;
        let after = cache.evaluate_prefix(part, i + 1)?;
        let volume = after.volume();
        if !removed(before.volume(), volume) {
            return Err(CadError::InvalidParameter(format!(
                "Вырез №{} не снимает материал. Проверьте положение эскиза и направление выдавливания.",
                i + 1
            )));
        }
        // Don't infer intent for a new finite-depth cut or force a blind
        // pocket to become through. Reject only a *transition* to leaving
        // material behind during a stock edit, sketch change or history insertion.
        if Some(feature.id) != explicit_depth
            && let Some(old) = old
            && let Some(j) = old.position_of(feature.id)
            && material_cut(&old.features[j])
            && depth_limited(feature, &before, volume)?
        {
            let prior_stock = cache.evaluate_prefix(old, j)?;
            let prior_cut = cache.evaluate_prefix(old, j + 1)?;
            if !depth_limited(&old.features[j], &prior_stock, prior_cut.volume())? {
                return Err(CadError::InvalidParameter(format!(
                    "Длины выреза №{} больше не хватает. Сначала увеличьте длину выреза в истории.",
                    i + 1
                )));
            }
        }
    }
    Ok(())
}

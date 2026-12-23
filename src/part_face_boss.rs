//! Face-attached outward extrusion with bounded, verified semantic provenance.
//! The persisted sketch contains *only* UV coordinates; an old reader cannot
//! accidentally model it as an absolute XY extrusion.
use super::*;
use crate::{exact_sketch::ExactSketch, topology::located_prism::LocatedPrism};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaceSketchBoss {
    /// An immutable source feature ID + a semantic role within a verified shape.
    #[serde(deserialize_with = "support_object")]
    pub support: FaceSupport,
    /// Only a local SketchV1 can appear here. A world-space plane is redundant.
    #[serde(deserialize_with = "local_profile_object")]
    pub profile: Profile,
    pub height: f64,
}

// Keep the new wire contract strict without changing legacy Profile parsing.
fn support_object<'de, D: serde::Deserializer<'de>>(d: D) -> Result<FaceSupport, D::Error> {
    let v = Value::deserialize(d)?;
    if !v.is_object() {
        return Err(serde::de::Error::custom("support must be an object"));
    }
    serde_json::from_value(v).map_err(serde::de::Error::custom)
}
fn local_profile_object<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Profile, D::Error> {
    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
    enum Local {
        SketchV1 { sketch: Box<ExactSketch> },
    }
    let v = Value::deserialize(d)?;
    let Some(o) = v.get("sketch").and_then(Value::as_object) else {
        return Err(serde::de::Error::custom(
            "a local sketch object is required",
        ));
    };
    if o.contains_key("plane") {
        return Err(serde::de::Error::custom(
            "local face sketch must not store a plane",
        ));
    }
    let Local::SketchV1 { sketch } = serde_json::from_value(v).map_err(serde::de::Error::custom)?;
    Ok(Profile::SketchV1 { sketch })
}

fn invalid(message: &str) -> CadError {
    CadError::InvalidParameter(format!("Выступ на грани: {message}"))
}

impl FaceSketchBoss {
    fn local_sketch(&self) -> Result<&ExactSketch, CadError> {
        if self.support.source_feature_id == 0 {
            return Err(invalid("не указан ID исходной операции"));
        }
        let Profile::SketchV1 { sketch } = &self.profile else {
            return Err(invalid("требуется локальный профиль SketchV1"));
        };
        if sketch.plane.is_some() {
            return Err(invalid(
                "локальный эскиз на грани не может содержать другую плоскость",
            ));
        }
        if !self.height.is_finite()
            || self.height <= 0.
            || self.height > crate::exact_sketch::MAX_COORD_MM
        {
            return Err(invalid("высота вне диапазона (0, 1 000 000] мм"));
        }
        Ok(sketch)
    }

    pub(super) fn validate_local(&self) -> Result<(), CadError> {
        self.local_sketch()?.resolve()?;
        Ok(())
    }

    pub(super) fn apply(
        &self,
        stock: Option<&Solid>,
        prefix: &[Feature],
    ) -> Result<Solid, CadError> {
        let local = self.local_sketch()?;
        let missing = || {
            invalid("опора потеряна: нужен прежний прямоугольный профиль XY до изменения топологии")
        };
        let body = stock.ok_or_else(missing)?;
        // Recompute the role on today's input solid. This verifies all six faces
        // and twelve straight edges against the source design on every rebuild.
        let prism = LocatedPrism::from_prefix(prefix, body).map_err(|_| missing())?;
        if prism.source_feature_id() != self.support.source_feature_id {
            return Err(missing());
        }
        let frame = prism.frame(self.support.side);
        let [[_, _], [width, _], [_, depth], _] = prism.outline_uv(self.support.side);
        let mut placed = local.clone();
        placed.plane = Some(frame);
        let tool = build_extrude(
            &Profile::SketchV1 {
                sketch: Box::new(placed),
            },
            self.height,
            false,
            None,
            [0.; 3],
        )?;
        // These are principal-axis planes. Projecting the extrema of the exact
        // tool box onto the signed U,V axes bounds even circular/arc bulges,
        // not just the user's anchor points. Refuse touches and overhangs.
        let o = DVec3::from_array(frame.origin);
        let n = DVec3::from_array(frame.normal);
        let u = DVec3::from_array(frame.x_axis);
        let v = n.cross(u);
        let [lo, hi] = tool.bounding_box();
        if [lo, hi]
            .into_iter()
            .any(|p| !p.is_finite() || p.abs().max_element() > crate::exact_sketch::MAX_COORD_MM)
        {
            return Err(invalid("координаты выступа вне рабочего диапазона"));
        }
        for (axis, limit) in [(u, width), (v, depth)] {
            let a = (lo - o).dot(axis);
            let b = (hi - o).dot(axis);
            if a.min(b) <= crate::exact_sketch::JOIN_TOL_MM
                || a.max(b) >= limit - crate::exact_sketch::JOIN_TOL_MM
            {
                return Err(invalid(
                    "весь профиль выступа должен лежать внутри выбранной грани, не касаясь края",
                ));
            }
        }
        let result = combine(body, Mode::Add, &tool)?;
        // Bounded volume guard: if a small boss disappears at this scale,
        // don't report success simply because the body itself is large.
        let before = body.volume();
        let delta = result.volume() - before;
        let expected = tool.volume();
        if !before.is_finite()
            || !delta.is_finite()
            || !expected.is_finite()
            || expected <= 0.
            || delta <= 0.
            || (delta - expected).abs() > 1e-8_f64.max(expected * 1e-6)
        {
            return Err(invalid("ядро не подтвердило добавленный объём"));
        }
        Ok(result)
    }
}

use cadrum::{DQuat, DVec3};
use serde::{Deserialize, Serialize};

use super::DocumentError;

/// Rigid placement in its parent frame. Distances are mm; rotation is a unit quaternion (x, y, z, w).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pose {
    pub translation_mm: [f64; 3],
    pub rotation_xyzw: [f64; 4],
}

impl Default for Pose {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Pose {
    pub const IDENTITY: Self = Self {
        translation_mm: [0.0; 3],
        rotation_xyzw: [0.0, 0.0, 0.0, 1.0],
    };

    pub fn from_translation(translation_mm: [f64; 3]) -> Self {
        Self {
            translation_mm,
            ..Self::IDENTITY
        }
    }

    /// Check that the supplied quaternion is finite and unit-length to within 1e-8.
    pub fn validate(self) -> Result<(), DocumentError> {
        let q = DQuat::from_array(self.rotation_xyzw);
        if !DVec3::from_array(self.translation_mm).is_finite()
            || !q.is_finite()
            || (q.length_squared() - 1.0).abs() > 1e-8
        {
            return Err(DocumentError::InvalidPose);
        }
        Ok(())
    }

    /// Compose placements, applying the child pose first.
    pub fn compose(self, child: Self) -> Result<Self, DocumentError> {
        self.validate()?;
        child.validate()?;
        let rotation = DQuat::from_array(self.rotation_xyzw).normalize();
        let translation = DVec3::from_array(self.translation_mm)
            + rotation * DVec3::from_array(child.translation_mm);
        let q = (rotation * DQuat::from_array(child.rotation_xyzw).normalize()).normalize();
        let composed = Self {
            translation_mm: translation.to_array(),
            rotation_xyzw: q.to_array(),
        };
        composed.validate()?;
        Ok(composed)
    }
}

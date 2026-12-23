//! Declarative entries for trained Gaussian splats in a `Document` (record D9): which file and
//! where it stands.

use crate::ParamValue;
use crate::scan::{UpAxis, one, placement, shown};
use glam::{DMat3, DVec3};
use serde::{Deserialize, Serialize};

/// Splats in the scene, placed like a [`crate::ScanSpec`]. Several entries can show one file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplatSpec {
    pub id: String,
    /// PLY, SPZ or GLB file below the viewer's scan folder.
    pub source: String,
    /// World position of `pivot`, in meters.
    #[serde(default)]
    pub at: [f64; 3],
    /// Source point that lands on `at`.
    #[serde(default)]
    pub pivot: [f64; 3],
    /// Turn about the world's up axis, in degrees.
    #[serde(default)]
    pub yaw: f64,
    /// SPZ and GLB files have Y up. PLY files from trainers mostly have `-y`.
    #[serde(default)]
    pub up: UpAxis,
    /// Meters per source unit.
    #[serde(default = "one")]
    pub scale: f64,
    /// Hidden while below 0.5.
    #[serde(default = "shown")]
    pub visible: ParamValue,
    /// Particles flow around the opaque splats.
    #[serde(default)]
    pub obstacle: bool,
}

impl SplatSpec {
    /// (rotation, translation) that take a source point, times `scale`, to the world.
    pub fn placement(&self) -> (DMat3, DVec3) {
        placement(self.at, self.pivot, self.yaw, self.up, self.scale, [0.0; 3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn down_axis_files_stand_upright() {
        let s: SplatSpec = serde_json::from_value(serde_json::json!({
            "id": "a", "source": "a.ply", "up": "-y", "at": [1.0, 2.0, 3.0], "pivot": [0.0, 1.0, 0.0], "scale": 2.0,
        }))
        .unwrap();
        let (r, t) = s.placement();
        // One unit above the pivot in the file, where up is -Y, is 2 m above it in the world.
        let world = r * (DVec3::new(0.0, 0.0, 0.0) * 2.0) + t;
        assert!(world.distance(DVec3::new(1.0, 2.0, 5.0)) < 1e-9, "{world}");
        assert!((r.determinant() - 1.0).abs() < 1e-9);
        assert_eq!(serde_json::to_value(s.up).unwrap(), "-y");
    }
}

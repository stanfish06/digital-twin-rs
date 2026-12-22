//! Declarative scan entries in a `Document` (record D38): which point cloud, where it stands and
//! what colors it.

use crate::ParamValue;
use crate::binding::parse_color;
use glam::{DMat3, DVec3};
use serde::{Deserialize, Serialize};

pub(crate) fn one() -> f64 {
    1.0
}
fn one_f32() -> f32 {
    1.0
}
pub(crate) fn shown() -> ParamValue {
    ParamValue::Const(1.0)
}

/// Axis that points up in the source file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpAxis {
    #[default]
    Z,
    Y,
    /// Up is toward negative Y, as in most files from splat trainers.
    #[serde(rename = "-y")]
    MinusY,
}

/// (rotation, translation) that take a source point given relative to `origin`, times `scale`, to
/// `at + turn(yaw) * up_axis_to_z * scale * (p - pivot)`. Computed in f64, so a pivot near a far
/// origin leaves small, exact numbers.
pub(crate) fn placement(
    at: [f64; 3],
    pivot: [f64; 3],
    yaw: f64,
    up: UpAxis,
    scale: f64,
    origin: [f64; 3],
) -> (DMat3, DVec3) {
    let up = match up {
        UpAxis::Z => DMat3::IDENTITY,
        UpAxis::Y => DMat3::from_rotation_x(std::f64::consts::FRAC_PI_2),
        UpAxis::MinusY => DMat3::from_rotation_x(-std::f64::consts::FRAC_PI_2),
    };
    let r = DMat3::from_rotation_z(yaw.to_radians()) * up;
    let t = DVec3::from(at) + r * ((DVec3::from(origin) - DVec3::from(pivot)) * scale);
    (r, t)
}

/// What gives a point its color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanColorSpec {
    /// The scan's own colors; intensity, then height, for a scan without them.
    #[default]
    Rgb,
    Intensity,
    /// World height through the ramp.
    Height,
    /// One palette color per classification code.
    Class,
    /// The entry's `solid` color.
    Solid,
}

/// A scan in the scene. A source point p goes to
/// `at + turn(yaw) * up_axis_to_z * scale * (p - pivot)`; with only `source` given, source
/// coordinates are world coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanSpec {
    pub id: String,
    /// File below the viewer's scan folder.
    pub source: String,
    /// World position of `pivot`, in meters.
    #[serde(default)]
    pub at: [f64; 3],
    /// Source point that lands on `at`. Georeferenced scans need one: their raw coordinates are
    /// too large for the scene's f32 positions.
    #[serde(default)]
    pub pivot: [f64; 3],
    /// Turn about the world's up axis, in degrees.
    #[serde(default)]
    pub yaw: f64,
    #[serde(default)]
    pub up: UpAxis,
    /// Meters per source unit.
    #[serde(default = "one")]
    pub scale: f64,
    /// Hidden while below 0.5.
    #[serde(default = "shown")]
    pub visible: ParamValue,
    #[serde(default)]
    pub color: ScanColorSpec,
    /// Values at the ends of the ramp: intensity from 0 to 1, height in meters. The scan's own
    /// range by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f32; 2]>,
    /// Colors along the ramp, evenly spaced; viridis by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ramp: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid: Option<String>,
    /// How strongly the surface direction shades the color, 0 to 1. By default 0 for `rgb`, whose
    /// colors already hold the light of the day of the scan, and 0.75 for the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shade: Option<f32>,
    /// Disk size factor: above 1 closes gaps and blurs edges.
    #[serde(default = "one_f32")]
    pub size: f32,
    /// Particles flow around the scanned surfaces.
    #[serde(default)]
    pub obstacle: bool,
}

const VIRIDIS: [[u8; 3]; 8] = [
    [68, 1, 84],
    [70, 50, 127],
    [54, 92, 141],
    [39, 127, 142],
    [31, 161, 135],
    [74, 194, 109],
    [159, 218, 58],
    [253, 231, 37],
];

/// Eight evenly spaced colors along a ramp, viridis when it is empty. Colors that do not parse are
/// skipped.
pub fn ramp_stops(ramp: &[String]) -> [[u8; 3]; 8] {
    let given: Vec<[u8; 4]> = ramp.iter().filter_map(|c| parse_color(c)).collect();
    if given.is_empty() {
        return VIRIDIS;
    }
    std::array::from_fn(|i| {
        let x = i as f32 / 7.0 * (given.len() - 1) as f32;
        let (a, f) = (x as usize, x.fract());
        let b = (a + 1).min(given.len() - 1);
        std::array::from_fn(|c| (given[a][c] as f32 * (1.0 - f) + given[b][c] as f32 * f).round() as u8)
    })
}

impl ScanSpec {
    /// (rotation, translation) that take a point given relative to `origin`, times `scale`, to the
    /// world.
    pub fn placement(&self, origin: [f64; 3]) -> (DMat3, DVec3) {
        placement(self.at, self.pivot, self.yaw, self.up, self.scale, origin)
    }

    /// Eight evenly spaced ramp colors.
    pub fn stops(&self) -> [[u8; 3]; 8] {
        ramp_stops(&self.ramp)
    }

    pub fn solid_color(&self) -> [u8; 3] {
        let c = self
            .solid
            .as_deref()
            .and_then(parse_color)
            .unwrap_or([200, 200, 200, 255]);
        [c[0], c[1], c[2]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(json: serde_json::Value) -> ScanSpec {
        serde_json::from_value(json).unwrap()
    }

    fn close(a: DVec3, b: [f64; 3]) {
        assert!((a - DVec3::from(b)).length() < 1e-6, "{a} is not {b:?}");
    }

    #[test]
    fn placement() {
        // Source coordinates are world coordinates unless the entry says otherwise.
        let s = spec(serde_json::json!({ "id": "a", "source": "a.dtscan" }));
        let (r, t) = s.placement([5.0, 6.0, 7.0]);
        close(r * DVec3::new(1.0, 2.0, 3.0) + t, [6.0, 8.0, 10.0]);

        // A georeferenced, Y-up scan in centimeters, turned a quarter.
        let s = spec(serde_json::json!({
            "id": "b", "source": "b.dtscan", "up": "y", "scale": 0.01, "yaw": 90.0,
            "pivot": [500_000.0, 100.0, 4_000_000.0], "at": [10.0, 20.0, 0.0],
        }));
        let origin = [499_900.0, 0.0, 3_999_900.0];
        let (r, t) = s.placement(origin);
        let world = |p: [f64; 3]| r * ((DVec3::from(p) - DVec3::from(origin)) * 0.01) + t;
        close(world([500_000.0, 100.0, 4_000_000.0]), [10.0, 20.0, 0.0]);
        // 1 m along source up is 1 m up; 1 m along source x is 1 m along world y.
        close(world([500_000.0, 200.0, 4_000_000.0]), [10.0, 20.0, 1.0]);
        close(world([500_100.0, 100.0, 4_000_000.0]), [10.0, 21.0, 0.0]);
    }

    #[test]
    fn ramp_and_unknown_fields() {
        let s = spec(serde_json::json!({ "id": "a", "source": "a", "ramp": ["#000000", "#ffffff"] }));
        assert_eq!(s.stops()[0], [0; 3]);
        assert_eq!(s.stops()[7], [255; 3]);
        assert!(s.stops().windows(2).all(|w| w[0][0] < w[1][0]));
        let bad = serde_json::json!({ "id": "a", "source": "a", "colour": "rgb" });
        assert!(serde_json::from_value::<ScanSpec>(bad).is_err());
    }
}

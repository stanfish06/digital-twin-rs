//! Declarative simulation entries in a `Document` (record D17).
//!
//! Pure data schema with no dependency on `dt-sim` or `wgpu`. Parameters accept either a literal
//! number or a signal binding `{ signal, default, scale, offset }` evaluated from the `Store`.

use crate::binding::parse_color;
use crate::signal::{Catalog, Store};
use serde::{Deserialize, Serialize};

fn one_f64() -> f64 {
    1.0
}
fn one_f32() -> f32 {
    1.0
}
fn default_count() -> u32 {
    65_536
}
fn default_dt() -> f32 {
    1.0 / 60.0
}
fn default_max_substeps() -> u32 {
    4
}
fn default_sdf_dims() -> [u32; 3] {
    [96, 64, 24]
}
fn default_unit() -> String {
    "m/s".into()
}

/// Either a constant number or a signal lookup `store[signal] * scale + offset`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Const(f64),
    Signal {
        signal: String,
        #[serde(default)]
        default: f64,
        #[serde(default = "one_f64")]
        scale: f64,
        #[serde(default)]
        offset: f64,
    },
}

impl Default for ParamValue {
    fn default() -> Self {
        Self::Const(0.0)
    }
}

impl ParamValue {
    pub fn eval(&self, catalog: &Catalog, store: &Store) -> f32 {
        let v = match self {
            Self::Const(c) => *c,
            Self::Signal {
                signal,
                default,
                scale,
                offset,
            } => {
                let raw = catalog.get(signal).and_then(|id| store.get(id)).unwrap_or(*default);
                raw * *scale + *offset
            }
        };
        v as f32
    }

    pub fn signal_path(&self) -> Option<&str> {
        match self {
            Self::Const(_) => None,
            Self::Signal { signal, .. } => Some(signal.as_str()),
        }
    }
}

/// Which solver implementation runs a `SimSpec`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimSolverKind {
    #[default]
    ParticleAdvection,
}

/// Provenance label carried into UI chrome (record D17).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimProvenance {
    Procedural,
    #[default]
    Solver,
    Imported,
    External,
}

impl SimProvenance {
    pub fn label(self) -> &'static str {
        match self {
            Self::Procedural => "Procedural",
            Self::Solver => "Solver",
            Self::Imported => "Imported",
            Self::External => "External",
        }
    }
}

/// Which per-particle quantity drives the display color ramp.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParticleColorBySpec {
    Speed,
    #[default]
    Scalar,
}

/// A simulation entry inside a `Document`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SimSpec {
    pub id: String,
    #[serde(default)]
    pub kind: SimSolverKind,
    #[serde(default)]
    pub provenance: SimProvenance,
    #[serde(default = "default_unit")]
    pub unit: String,
    #[serde(default = "default_count")]
    pub count: u32,
    #[serde(default = "default_dt")]
    pub dt: f32,
    #[serde(default = "default_max_substeps")]
    pub max_substeps: u32,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    #[serde(default = "default_sdf_dims")]
    pub sdf_dims: [u32; 3],
    #[serde(default)]
    pub paused: Option<ParamValue>,
    #[serde(default)]
    pub time_scale: Option<ParamValue>,
    #[serde(default)]
    pub params: SimParamsSpec,
    #[serde(default)]
    pub emitters: Vec<EmitterSpec>,
    #[serde(default)]
    pub probes: Vec<ProbeSpec>,
    #[serde(default)]
    pub style: ParticleStyleSpec,
}

/// Signal-bindable physical parameters of a particle advection solver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SimParamsSpec {
    #[serde(default = "default_wind_x")]
    pub wind_x: ParamValue,
    #[serde(default)]
    pub wind_y: ParamValue,
    #[serde(default)]
    pub wind_z: ParamValue,
    #[serde(default = "default_turbulence")]
    pub turbulence: ParamValue,
    #[serde(default)]
    pub gravity: ParamValue,
    #[serde(default = "default_drag")]
    pub drag: ParamValue,
    #[serde(default = "default_buoyancy")]
    pub buoyancy: ParamValue,
    #[serde(default = "default_ambient")]
    pub ambient_temp: ParamValue,
    #[serde(default = "default_curl_freq")]
    pub curl_freq: ParamValue,
    #[serde(default = "default_deflect_radius")]
    pub deflect_radius: ParamValue,
    #[serde(default = "default_noise_speed")]
    pub noise_speed: ParamValue,
    #[serde(default = "default_cooling")]
    pub cooling: ParamValue,
}

fn default_wind_x() -> ParamValue {
    ParamValue::Const(2.0)
}
fn default_turbulence() -> ParamValue {
    ParamValue::Const(1.2)
}
fn default_drag() -> ParamValue {
    ParamValue::Const(1.8)
}
fn default_buoyancy() -> ParamValue {
    ParamValue::Const(0.045)
}
fn default_ambient() -> ParamValue {
    ParamValue::Const(22.0)
}
fn default_curl_freq() -> ParamValue {
    ParamValue::Const(0.16)
}
fn default_deflect_radius() -> ParamValue {
    ParamValue::Const(0.9)
}
fn default_noise_speed() -> ParamValue {
    ParamValue::Const(0.35)
}
fn default_cooling() -> ParamValue {
    ParamValue::Const(0.25)
}

impl Default for SimParamsSpec {
    fn default() -> Self {
        Self {
            wind_x: default_wind_x(),
            wind_y: ParamValue::Const(0.0),
            wind_z: ParamValue::Const(0.0),
            turbulence: default_turbulence(),
            gravity: ParamValue::Const(0.0),
            drag: default_drag(),
            buoyancy: default_buoyancy(),
            ambient_temp: default_ambient(),
            curl_freq: default_curl_freq(),
            deflect_radius: default_deflect_radius(),
            noise_speed: default_noise_speed(),
            cooling: default_cooling(),
        }
    }
}

/// Particle emitter specification inside `SimSpec`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmitterSpec {
    pub origin: [f32; 3],
    #[serde(default = "default_extent")]
    pub extent: [f32; 3],
    #[serde(default = "default_direction")]
    pub direction: [f32; 3],
    #[serde(default = "default_emit_speed")]
    pub speed: ParamValue,
    #[serde(default = "default_spread")]
    pub spread: f32,
    #[serde(default = "default_ambient")]
    pub temperature: ParamValue,
    #[serde(default = "default_lifetime")]
    pub lifetime: f32,
    #[serde(default = "one_f32")]
    pub buoyancy_scale: f32,
    #[serde(default = "one_f32")]
    pub size_scale: f32,
    #[serde(default = "one_f32")]
    pub weight: f32,
}

fn default_extent() -> [f32; 3] {
    [0.2, 0.2, 0.2]
}
fn default_direction() -> [f32; 3] {
    [1.0, 0.0, 0.0]
}
fn default_emit_speed() -> ParamValue {
    ParamValue::Const(1.5)
}
fn default_spread() -> f32 {
    0.25
}
fn default_lifetime() -> f32 {
    8.0
}

/// Spatial probe sampled from the simulation into the local `Store` as
/// `sim/{id}/probe/{name}/speed` and `sim/{id}/probe/{name}/temp`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProbeSpec {
    pub name: String,
    pub at: [f32; 3],
}

/// Visual styling for rendering a particle solver's cloud.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParticleStyleSpec {
    #[serde(default = "default_radius")]
    pub radius: f32,
    #[serde(default = "default_stretch")]
    pub stretch: f32,
    #[serde(default = "default_max_streak")]
    pub max_streak: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_intensity")]
    pub intensity: f32,
    #[serde(default)]
    pub color_by: ParticleColorBySpec,
    #[serde(default = "default_value_min")]
    pub value_min: f32,
    #[serde(default = "default_value_max")]
    pub value_max: f32,
    #[serde(default)]
    pub stops: Vec<(String, f32)>,
}

fn default_radius() -> f32 {
    0.055
}
fn default_stretch() -> f32 {
    0.18
}
fn default_max_streak() -> f32 {
    0.85
}
fn default_opacity() -> f32 {
    0.78
}
fn default_intensity() -> f32 {
    1.8
}
fn default_value_min() -> f32 {
    18.0
}
fn default_value_max() -> f32 {
    85.0
}

impl Default for ParticleStyleSpec {
    fn default() -> Self {
        Self {
            radius: default_radius(),
            stretch: default_stretch(),
            max_streak: default_max_streak(),
            opacity: default_opacity(),
            intensity: default_intensity(),
            color_by: ParticleColorBySpec::Scalar,
            value_min: default_value_min(),
            value_max: default_value_max(),
            stops: Vec::new(),
        }
    }
}

impl ParticleStyleSpec {
    /// Resolves `stops` into four `(sRGB, t)` ramp points, falling back to a cool-to-hot thermal
    /// airflow palette when `stops` is empty or has fewer than 4 valid entries.
    pub fn resolved_stops(&self) -> [([u8; 3], f32); 4] {
        let mut out = [
            ([24, 188, 232], 0.0),
            ([56, 224, 192], 0.25),
            ([250, 176, 48], 0.62),
            ([255, 68, 36], 1.0),
        ];
        if self.stops.len() >= 4 {
            for (i, (hex, t)) in self.stops.iter().take(4).enumerate() {
                if let Some(rgba) = parse_color(hex) {
                    out[i] = ([rgba[0], rgba[1], rgba[2]], *t);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::{Quality, Sample};

    #[test]
    fn sim_spec_round_trips_and_evaluates_signals() {
        let raw = r#"{
            "id": "airflow",
            "provenance": "solver",
            "unit": "m/s · °C",
            "count": 32768,
            "domain_min": [50.0, 36.0, 0.05],
            "domain_max": [130.0, 78.0, 8.5],
            "params": {
                "wind_x": { "signal": "hvac/supply/wind", "default": 2.4, "scale": 1.0, "offset": 0.0 },
                "turbulence": 1.1
            },
            "emitters": [
                {
                    "origin": [54.0, 56.0, 2.5],
                    "extent": [0.4, 14.0, 2.0],
                    "direction": [1.0, 0.0, 0.0],
                    "speed": 2.5,
                    "temperature": { "signal": "hvac/supply/temp", "default": 20.0 }
                }
            ],
            "probes": [
                { "name": "aisle", "at": [88.0, 56.0, 2.4] }
            ]
        }"#;
        let spec: SimSpec = serde_json::from_str(raw).expect("parse SimSpec");
        assert_eq!(spec.id, "airflow");
        assert_eq!(spec.count, 32_768);
        assert_eq!(spec.provenance.label(), "Solver");

        let mut catalog = Catalog::default();
        let mut store = Store::default();
        // Default before signal arrives.
        assert!((spec.params.wind_x.eval(&catalog, &store) - 2.4).abs() < 1e-5);
        assert!((spec.emitters[0].temperature.eval(&catalog, &store) - 20.0).abs() < 1e-5);

        // Live signal overrides default.
        let id = catalog.intern("hvac/supply/wind");
        store.write(&[Sample {
            id,
            value: 5.5,
            time_ns: 100,
            quality: Quality::Good,
        }]);
        assert!((spec.params.wind_x.eval(&catalog, &store) - 5.5).abs() < 1e-5);
    }
}

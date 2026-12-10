//! Field metadata: element kind, domain, provenance and units (record D17).

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// Origin of a field's data, shown wherever the field is displayed (D17).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    Procedural,
    Solver,
    Imported,
    External,
}

impl Provenance {
    pub fn label(self) -> &'static str {
        match self {
            Self::Procedural => "Procedural",
            Self::Solver => "Solver",
            Self::Imported => "Imported",
            Self::External => "External",
        }
    }
}

/// Element storage kind of a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Scalar,
    Vec2,
    Vec3,
    Particles,
}

/// Description of one field produced or consumed by a solver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldDesc {
    pub name: String,
    pub kind: FieldKind,
    pub unit: String,
    pub provenance: Provenance,
    pub domain_min: Vec3,
    pub domain_max: Vec3,
    pub resolution: [u32; 3],
    pub count: u32,
}

/// Description of one scalar parameter accepted by a solver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamDesc {
    pub name: String,
    pub unit: String,
    pub default: f32,
}

/// Description of one spatial probe point sampled by a solver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProbeDesc {
    pub name: String,
    pub position: Vec3,
}

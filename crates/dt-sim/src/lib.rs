//! Field-based simulation module: fixed-step solver scheduler, obstacle SDF bake and GPU compute
//! particle advection (record D17).

pub mod field;
pub mod obstacle;
pub mod particles;
pub mod scheduler;
pub mod solver;

pub use field::{FieldDesc, FieldKind, ParamDesc, ProbeDesc, Provenance};
pub use obstacle::{ObstacleBox, ObstacleSdf};
pub use particles::{
    Emitter, MAX_EMITTERS, MAX_PROBES, ParticleConfig, ParticleRecord, ParticleSolver, ParticleStats, WindParams,
    curl_noise_cpu, evaluate_flow_cpu,
};
pub use scheduler::Scheduler;
pub use solver::{ProbeSample, Solver, SolverDesc, StepCtx};

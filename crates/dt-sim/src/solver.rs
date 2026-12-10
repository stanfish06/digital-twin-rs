//! Solver trait, description and per-step context (docs/architecture.md, Simulation).

use crate::field::{FieldDesc, ParamDesc, ProbeDesc};
use anyhow::Result;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Static description of a solver's parameters, fields and probes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SolverDesc {
    pub name: String,
    pub parameters: Vec<ParamDesc>,
    pub input_fields: Vec<FieldDesc>,
    pub output_fields: Vec<FieldDesc>,
    pub probes: Vec<ProbeDesc>,
}

/// Sample read at one probe point at `sim_time`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProbeSample {
    pub name: String,
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub speed: f32,
    pub temperature: f32,
    pub sim_time: f64,
}

impl ProbeSample {
    pub fn from_vec(name: String, pos: Vec3, vel: Vec3, temperature: f32, sim_time: f64) -> Self {
        Self {
            name,
            position: pos.to_array(),
            velocity: vel.to_array(),
            speed: vel.length(),
            temperature,
            sim_time,
        }
    }
}

/// GPU and parameter context handed to `Solver::step`.
pub struct StepCtx<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub sim_time: f64,
    pub params: &'a HashMap<String, f32>,
}

/// A simulation solver stepped at fixed `dt` by `Scheduler`.
pub trait Solver {
    fn describe(&self) -> SolverDesc;
    fn step(&mut self, ctx: &mut StepCtx<'_>, dt: f32);
    fn checkpoint(&self) -> Vec<u8>;
    fn restore(&mut self, bytes: &[u8]) -> Result<()>;
}

//! GPU compute particle advection solver with curl turbulence, thermal buoyancy, obstacle SDF
//! deflection and async GPU probe readback.

use crate::field::{FieldDesc, FieldKind, ParamDesc, ProbeDesc, Provenance};
use crate::obstacle::{ObstacleBox, ObstacleSdf};
use crate::solver::{ProbeSample, Solver, SolverDesc, StepCtx};
use anyhow::{Result, bail};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use wgpu::util::DeviceExt;

pub const ADVECT_WGSL: &str = include_str!("shaders/advect.wgsl");
pub const PROBE_WGSL: &str = include_str!("shaders/probe.wgsl");

/// Maximum emitters per solver instance.
pub const MAX_EMITTERS: usize = 32;
/// Maximum probes per solver instance.
pub const MAX_PROBES: usize = 32;

/// 48-byte per-particle GPU record shared with `dt-renderer`'s particle display pass.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct ParticleRecord {
    /// xyz: world position (m), w: normalized age [0, 1].
    pub pos_age: [f32; 4],
    /// xyz: world velocity (m/s), w: scalar attribute (temperature degC).
    pub vel_scalar: [f32; 4],
    /// x: unit seed [0, 1], y: emitter index, z: lifetime (s), w: size scale.
    pub info: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct EmitterGpu {
    origin_weight: [f32; 4],
    extent_speed: [f32; 4],
    dir_temp: [f32; 4],
    props: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct AdvectParamsGpu {
    domain_min_dt: [f32; 4],
    domain_max_time: [f32; 4],
    wind_turb: [f32; 4],
    phys: [f32; 4],
    field: [f32; 4],
    grid_count: [u32; 4],
    counts: [u32; 4],
}

/// One particle emitter inside a `ParticleSolver`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Emitter {
    pub origin: Vec3,
    pub extent: Vec3,
    pub direction: Vec3,
    pub speed: f32,
    pub spread: f32,
    pub temperature: f32,
    pub lifetime: f32,
    pub buoyancy_scale: f32,
    pub size_scale: f32,
    pub weight: f32,
}

impl Default for Emitter {
    fn default() -> Self {
        Self {
            origin: Vec3::ZERO,
            extent: Vec3::splat(0.5),
            direction: Vec3::X,
            speed: 2.0,
            spread: 0.3,
            temperature: 22.0,
            lifetime: 6.0,
            buoyancy_scale: 1.0,
            size_scale: 1.0,
            weight: 1.0,
        }
    }
}

/// Dynamic wind and physics parameters updated each step from signals or defaults.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindParams {
    /// Mean wind speed (m/s).
    pub wind_speed: f32,
    /// Mean wind heading in degrees (0 = +X, 90 = +Y).
    pub wind_dir_deg: f32,
    /// 3D curl noise amplitude (m/s).
    pub turbulence: f32,
    /// Downward gravitational acceleration (m/s^2).
    pub gravity: f32,
    /// Aerodynamic drag coupling particle velocity to airflow (1/s).
    pub drag: f32,
    /// Thermal upward buoyancy per degree above ambient (m / (s^2 * degC)).
    pub buoyancy: f32,
    /// Ambient air temperature (degC).
    pub ambient_temp: f32,
    /// Spatial frequency of curl noise (1/m).
    pub curl_scale: f32,
    /// Distance from obstacle surfaces where deflection ramps in (m).
    pub deflect_radius: f32,
    /// Vertical scroll speed of curl noise.
    pub noise_scroll: f32,
    /// Exponential temperature relaxation rate towards ambient (1/s).
    pub cooling: f32,
}

impl Default for WindParams {
    fn default() -> Self {
        Self {
            wind_speed: 3.5,
            wind_dir_deg: 0.0,
            turbulence: 1.1,
            gravity: 0.0,
            drag: 2.4,
            buoyancy: 0.045,
            ambient_temp: 22.0,
            curl_scale: 0.22,
            deflect_radius: 0.85,
            noise_scroll: 0.28,
            cooling: 0.28,
        }
    }
}

impl WindParams {
    pub fn wind_vec(&self) -> Vec3 {
        let a = self.wind_dir_deg.to_radians();
        Vec3::new(a.cos() * self.wind_speed, a.sin() * self.wind_speed, 0.0)
    }
}

/// Construction settings for `ParticleSolver`.
#[derive(Clone, Debug)]
pub struct ParticleConfig {
    pub name: String,
    pub unit: String,
    pub provenance: Provenance,
    pub domain_min: Vec3,
    pub domain_max: Vec3,
    pub grid: [u32; 3],
    pub count: u32,
    pub params: WindParams,
    pub emitters: Vec<Emitter>,
    pub probes: Vec<ProbeDesc>,
}

/// Telemetry summary written to `<view>-sim.json` and diagnostics.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParticleStats {
    pub name: String,
    pub provenance: String,
    pub unit: String,
    pub particle_count: u32,
    pub grid: [u32; 3],
    pub solid_voxels: u32,
    pub steps_run: u64,
    pub sim_time: f64,
    pub probes: Vec<ProbeSample>,
}

enum ProbeReadState {
    Idle,
    Requested(f64),
    Mapping(f64),
}

/// WebGPU compute particle advection solver implementing `Solver`.
pub struct ParticleSolver {
    config: ParticleConfig,
    sdf: ObstacleSdf,
    params: WindParams,
    emitters: Vec<Emitter>,
    step_seed: u32,
    steps_run: u64,
    sim_time: f64,

    params_buf: wgpu::Buffer,
    particles_buf: wgpu::Buffer,
    emitters_buf: wgpu::Buffer,
    advect_pipe: wgpu::ComputePipeline,
    advect_bg: wgpu::BindGroup,

    probe_pipe: wgpu::ComputePipeline,
    probe_bg: wgpu::BindGroup,
    probe_out: wgpu::Buffer,
    probe_read: wgpu::Buffer,
    probe_state: ProbeReadState,
    probe_slot: Arc<Mutex<Option<bool>>>,
    latest_probes: Vec<ProbeSample>,
}

impl ParticleSolver {
    pub fn new(device: &wgpu::Device, mut config: ParticleConfig, obstacles: &[ObstacleBox]) -> Self {
        config.count = config.count.max(64);
        if config.emitters.is_empty() {
            let center = (config.domain_min + config.domain_max) * 0.5;
            config.emitters.push(Emitter {
                origin: Vec3::new(config.domain_min.x + 1.0, center.y, center.z),
                extent: Vec3::new(0.5, (config.domain_max.y - config.domain_min.y) * 0.4, 1.5),
                ..Default::default()
            });
        }
        if config.emitters.len() > MAX_EMITTERS {
            config.emitters.truncate(MAX_EMITTERS);
        }
        if config.probes.len() > MAX_PROBES {
            config.probes.truncate(MAX_PROBES);
        }

        let sdf = ObstacleSdf::bake(config.domain_min, config.domain_max, config.grid, obstacles);
        let emitter_gpu = pack_emitters(&config.emitters);

        // Stagger initial ages across [0, 1) and interleave emitter assignment quasirandomly
        // so both alpha-blending order and prefix samples represent every emitter evenly.
        let mut init = Vec::with_capacity(config.count as usize);
        for i in 0..config.count {
            let unit_seed = (((i as f64) + 0.5) * 0.618_033_988_749_894_9).fract() as f32;
            let em_idx = pick_emitter_idx(&emitter_gpu, unit_seed);
            let em = &emitter_gpu[em_idx];
            let s0 = i.wrapping_mul(11) ^ 0x9e37_79b9;
            let r = Vec3::new(rand01(s0), rand01(s0 + 1), rand01(s0 + 2)) * 2.0 - Vec3::ONE;
            let j = Vec3::new(rand01(s0 + 3), rand01(s0 + 4), rand01(s0 + 5)) * 2.0 - Vec3::ONE;
            let pos = Vec3::from_slice(&em.origin_weight[..3]) + r * Vec3::from_slice(&em.extent_speed[..3]);
            let vel = Vec3::from_slice(&em.dir_temp[..3]) * em.extent_speed[3] + j * em.props[3];
            let life = (em.props[0] * (0.75 + 0.5 * rand01(s0 + 6))).max(0.5);
            let age = rand01(s0 + 7);
            init.push(ParticleRecord {
                pos_age: [pos.x, pos.y, pos.z, age],
                vel_scalar: [vel.x, vel.y, vel.z, em.dir_temp[3]],
                info: [unit_seed, em_idx as f32, life, em.props[2].max(0.2)],
            });
        }

        let params_gpu = build_params_gpu(&config, &config.params, &sdf, 1.0 / 60.0, 0.0, 0);
        let params_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sim params"),
            contents: bytemuck::bytes_of(&params_gpu),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let particles_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sim particles"),
            contents: bytemuck::cast_slice(&init),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        });
        let sdf_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sim obstacle sdf"),
            contents: bytemuck::cast_slice(&sdf.data),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let emitters_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sim emitters"),
            contents: bytemuck::cast_slice(&emitter_gpu),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });

        let advect_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sim advect layout"),
            entries: &[
                uniform_entry(0, size_of::<AdvectParamsGpu>() as u64),
                storage_entry(1, false),
                storage_entry(2, true),
                storage_entry(3, true),
            ],
        });
        let advect_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sim advect"),
            source: wgpu::ShaderSource::Wgsl(ADVECT_WGSL.into()),
        });
        let advect_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("sim advect"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sim advect"),
                bind_group_layouts: &[Some(&advect_layout)],
                immediate_size: 0,
            })),
            module: &advect_module,
            entry_point: Some("advect"),
            compilation_options: Default::default(),
            cache: None,
        });
        let advect_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sim advect bg"),
            layout: &advect_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: particles_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: sdf_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: emitters_buf.as_entire_binding(),
                },
            ],
        });

        let probe_positions: Vec<[f32; 4]> = if config.probes.is_empty() {
            vec![[0.0; 4]]
        } else {
            config
                .probes
                .iter()
                .map(|p| [p.position.x, p.position.y, p.position.z, 0.0])
                .collect()
        };
        let probe_bytes = (probe_positions.len() * 16) as u64;
        let probe_pos_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sim probe pos"),
            contents: bytemuck::cast_slice(&probe_positions),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let probe_out = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sim probe out"),
            size: probe_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let probe_read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sim probe read"),
            size: probe_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let probe_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sim probe layout"),
            entries: &[
                uniform_entry(0, size_of::<AdvectParamsGpu>() as u64),
                storage_entry(1, true),
                storage_entry(2, true),
                storage_entry(3, true),
                storage_entry(4, false),
            ],
        });
        let probe_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sim probe"),
            source: wgpu::ShaderSource::Wgsl(PROBE_WGSL.into()),
        });
        let probe_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("sim probe"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sim probe"),
                bind_group_layouts: &[Some(&probe_layout)],
                immediate_size: 0,
            })),
            module: &probe_module,
            entry_point: Some("sample_probes"),
            compilation_options: Default::default(),
            cache: None,
        });
        let probe_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sim probe bg"),
            layout: &probe_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: sdf_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: emitters_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: probe_pos_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: probe_out.as_entire_binding(),
                },
            ],
        });

        let params = config.params;
        let emitters = config.emitters.clone();
        let latest_probes = evaluate_probes_cpu(&config, &params, &emitters, &sdf, 0.0);

        Self {
            config,
            sdf,
            params,
            emitters,
            step_seed: 1,
            steps_run: 0,
            sim_time: 0.0,
            params_buf,
            particles_buf,
            emitters_buf,
            advect_pipe,
            advect_bg,
            probe_pipe,
            probe_bg,
            probe_out,
            probe_read,
            probe_state: ProbeReadState::Idle,
            probe_slot: Arc::new(Mutex::new(None)),
            latest_probes,
        }
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.particles_buf
    }

    pub fn count(&self) -> u32 {
        self.config.count
    }

    pub fn sdf(&self) -> &ObstacleSdf {
        &self.sdf
    }

    pub fn params(&self) -> WindParams {
        self.params
    }

    pub fn set_params(&mut self, params: WindParams) {
        self.params = params;
    }

    pub fn set_emitters(&mut self, queue: &wgpu::Queue, emitters: &[Emitter]) {
        if emitters.is_empty() {
            return;
        }
        self.emitters.clear();
        self.emitters.extend(emitters.iter().take(MAX_EMITTERS).cloned());
        let packed = pack_emitters(&self.emitters);
        queue.write_buffer(&self.emitters_buf, 0, bytemuck::cast_slice(&packed));
    }

    pub fn latest_probes(&self) -> &[ProbeSample] {
        &self.latest_probes
    }

    pub fn stats(&self) -> ParticleStats {
        ParticleStats {
            name: self.config.name.clone(),
            provenance: self.config.provenance.label().to_string(),
            unit: self.config.unit.clone(),
            particle_count: self.config.count,
            grid: self.sdf.dims,
            solid_voxels: self.sdf.solid_voxels,
            steps_run: self.steps_run,
            sim_time: self.sim_time,
            probes: self.latest_probes.clone(),
        }
    }

    /// Pre-advects the particle buffer for `steps` substeps of `dt` seconds without advancing
    /// `sim_time` or `steps_run`, bringing emitters to steady-state flow before frame 0.
    pub fn warmup(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, steps: u32, dt: f32) {
        if steps == 0 {
            return;
        }
        let gpu = build_params_gpu(&self.config, &self.params, &self.sdf, dt, 0.0, self.step_seed);
        queue.write_buffer(&self.params_buf, 0, bytemuck::bytes_of(&gpu));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("sim warmup"),
        });
        let groups = self.config.count.div_ceil(64);
        for _ in 0..steps {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sim warmup pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.advect_pipe);
            pass.set_bind_group(0, &self.advect_bg, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        queue.submit([encoder.finish()]);
    }

    /// Evaluates the probe points analytically on CPU (used for initial values and tests).
    pub fn sample_probes_cpu(&self) -> Vec<ProbeSample> {
        evaluate_probes_cpu(&self.config, &self.params, &self.emitters, &self.sdf, self.sim_time)
    }

    /// Records GPU probe sampling and staging copy if no readback is currently mapped.
    pub fn encode_probes(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if self.config.probes.is_empty() || !matches!(self.probe_state, ProbeReadState::Idle) {
            return;
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sim probes"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.probe_pipe);
            pass.set_bind_group(0, &self.probe_bg, &[]);
            pass.dispatch_workgroups((self.config.probes.len() as u32).div_ceil(64), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.probe_out, 0, &self.probe_read, 0, self.probe_read.size());
        self.probe_state = ProbeReadState::Requested(self.sim_time);
    }

    /// Starts async map on the probe staging buffer after submitting the command encoder.
    pub fn after_submit(&mut self) {
        let ProbeReadState::Requested(t) = self.probe_state else {
            return;
        };
        let slot = self.probe_slot.clone();
        *slot.lock().expect("probe slot") = None;
        self.probe_read.map_async(wgpu::MapMode::Read, .., move |r| {
            *slot.lock().expect("probe slot") = Some(r.is_ok());
        });
        self.probe_state = ProbeReadState::Mapping(t);
    }

    /// Harvests completed GPU probe readback, if ready, updating `latest_probes`.
    pub fn take_probes(&mut self) -> Option<&[ProbeSample]> {
        let ProbeReadState::Mapping(t) = self.probe_state else {
            return None;
        };
        let ok = (*self.probe_slot.lock().expect("probe slot"))?;
        self.probe_state = ProbeReadState::Idle;
        if !ok {
            return None;
        }
        let n = self.config.probes.len();
        {
            let data = self.probe_read.get_mapped_range(..).ok()?;
            let raw: &[[f32; 4]] = bytemuck::cast_slice(&data[..n * 16]);
            self.latest_probes.clear();
            for (desc, &v) in self.config.probes.iter().zip(raw) {
                self.latest_probes.push(ProbeSample::from_vec(
                    desc.name.clone(),
                    desc.position,
                    Vec3::new(v[0], v[1], v[2]),
                    v[3],
                    t,
                ));
            }
        }
        self.probe_read.unmap();
        Some(&self.latest_probes)
    }

    /// Applies any named overrides present in `params` onto `self.params`.
    fn apply_overrides(&mut self, overrides: &std::collections::HashMap<String, f32>) {
        if let Some(&v) = overrides.get("wind_speed") {
            self.params.wind_speed = v.max(0.0);
        }
        if let Some(&v) = overrides.get("wind_dir") {
            self.params.wind_dir_deg = v;
        }
        if let Some(&v) = overrides.get("turbulence") {
            self.params.turbulence = v.max(0.0);
        }
        if let Some(&v) = overrides.get("gravity") {
            self.params.gravity = v;
        }
        if let Some(&v) = overrides.get("drag") {
            self.params.drag = v.max(0.0);
        }
        if let Some(&v) = overrides.get("buoyancy") {
            self.params.buoyancy = v.max(0.0);
        }
        if let Some(&v) = overrides.get("ambient_temp") {
            self.params.ambient_temp = v;
        }
    }
}

impl Solver for ParticleSolver {
    fn describe(&self) -> SolverDesc {
        SolverDesc {
            name: self.config.name.clone(),
            parameters: vec![
                ParamDesc {
                    name: "wind_speed".into(),
                    unit: "m/s".into(),
                    default: self.config.params.wind_speed,
                },
                ParamDesc {
                    name: "wind_dir".into(),
                    unit: "deg".into(),
                    default: self.config.params.wind_dir_deg,
                },
                ParamDesc {
                    name: "turbulence".into(),
                    unit: "m/s".into(),
                    default: self.config.params.turbulence,
                },
                ParamDesc {
                    name: "buoyancy".into(),
                    unit: "m/(s^2*degC)".into(),
                    default: self.config.params.buoyancy,
                },
            ],
            input_fields: vec![FieldDesc {
                name: format!("{}/obstacles", self.config.name),
                kind: FieldKind::Scalar,
                unit: "m".into(),
                provenance: Provenance::Procedural,
                domain_min: self.config.domain_min,
                domain_max: self.config.domain_max,
                resolution: self.sdf.dims,
                count: self.sdf.data.len() as u32,
            }],
            output_fields: vec![FieldDesc {
                name: format!("{}/particles", self.config.name),
                kind: FieldKind::Particles,
                unit: self.config.unit.clone(),
                provenance: self.config.provenance,
                domain_min: self.config.domain_min,
                domain_max: self.config.domain_max,
                resolution: self.sdf.dims,
                count: self.config.count,
            }],
            probes: self.config.probes.clone(),
        }
    }

    fn step(&mut self, ctx: &mut StepCtx<'_>, dt: f32) {
        self.apply_overrides(ctx.params);
        self.sim_time = ctx.sim_time;
        self.steps_run += 1;
        self.step_seed = self.step_seed.wrapping_add(1);

        let gpu = build_params_gpu(
            &self.config,
            &self.params,
            &self.sdf,
            dt,
            ctx.sim_time as f32,
            self.step_seed,
        );
        ctx.queue.write_buffer(&self.params_buf, 0, bytemuck::bytes_of(&gpu));

        let mut pass = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("sim advect"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.advect_pipe);
        pass.set_bind_group(0, &self.advect_bg, &[]);
        pass.dispatch_workgroups(self.config.count.div_ceil(64), 1, 1);
    }

    fn checkpoint(&self) -> Vec<u8> {
        let state = (self.sim_time, self.steps_run, self.step_seed, self.params);
        bincode_like_encode(&state)
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<()> {
        let (sim_time, steps_run, step_seed, params) = bincode_like_decode(bytes)?;
        self.sim_time = sim_time;
        self.steps_run = steps_run;
        self.step_seed = step_seed;
        self.params = params;
        Ok(())
    }
}

/// Evaluates the analytic wind + curl + obstacle-SDF deflection velocity field on CPU.
/// Matches `advect.wgsl` and `probe.wgsl` so unit tests verify the physical properties directly.
pub fn evaluate_flow_cpu(pos: Vec3, domain_min: Vec3, params: &WindParams, sdf: &ObstacleSdf, sim_time: f32) -> Vec3 {
    let z_above = (pos.z - domain_min.z).max(0.0);
    let boundary = smoothstep(0.0, 0.85, z_above);
    let wind = params.wind_vec() * (0.35 + 0.65 * boundary);
    let curl_pos = pos * params.curl_scale + Vec3::new(0.0, 0.0, -sim_time * params.noise_scroll);
    let mut flow = wind + curl_noise_cpu(curl_pos) * params.turbulence;

    let (n, dist) = sdf.sample(pos);
    let deflect_r = params.deflect_radius.max(0.05);
    if dist < deflect_r {
        let blend = 1.0 - smoothstep(0.0, deflect_r, dist);
        let vn = flow.dot(n);
        if vn < 0.0 {
            flow -= n * (vn * blend);
        }
    }
    flow
}

fn evaluate_probes_cpu(
    config: &ParticleConfig,
    params: &WindParams,
    emitters: &[Emitter],
    sdf: &ObstacleSdf,
    sim_time: f64,
) -> Vec<ProbeSample> {
    let wind_v = params.wind_vec();
    let wind_n = if wind_v.length_squared() > 1e-8 {
        wind_v.normalize()
    } else {
        Vec3::ZERO
    };
    config
        .probes
        .iter()
        .map(|p| {
            let flow = evaluate_flow_cpu(p.position, config.domain_min, params, sdf, sim_time as f32);
            let mut temp = params.ambient_temp;
            for em in emitters {
                let dt = em.temperature - params.ambient_temp;
                if dt > 1.0 {
                    let rel = p.position - em.origin;
                    let dz = rel.z.max(0.0);
                    let shifted = rel - wind_n * (dz * 0.45);
                    let horiz = shifted.truncate().length();
                    let spread = 0.6 + 0.35 * dz;
                    let w = (-(horiz * horiz) / (2.0 * spread * spread)).exp() * (-dz * 0.28).exp();
                    if rel.z >= -0.3 {
                        temp = temp.max(params.ambient_temp + dt * w);
                    }
                }
            }
            ProbeSample::from_vec(p.name.clone(), p.position, flow, temp, sim_time)
        })
        .collect()
}

fn build_params_gpu(
    config: &ParticleConfig,
    params: &WindParams,
    sdf: &ObstacleSdf,
    dt: f32,
    sim_time: f32,
    step_seed: u32,
) -> AdvectParamsGpu {
    let w = params.wind_vec();
    AdvectParamsGpu {
        domain_min_dt: [config.domain_min.x, config.domain_min.y, config.domain_min.z, dt],
        domain_max_time: [config.domain_max.x, config.domain_max.y, config.domain_max.z, sim_time],
        wind_turb: [w.x, w.y, w.z, params.turbulence],
        phys: [params.gravity, params.drag, params.buoyancy, params.ambient_temp],
        field: [
            params.curl_scale,
            params.deflect_radius,
            params.noise_scroll,
            params.cooling,
        ],
        grid_count: [sdf.dims[0], sdf.dims[1], sdf.dims[2], config.count],
        counts: [
            config.emitters.len().min(MAX_EMITTERS) as u32,
            step_seed,
            config.probes.len().min(MAX_PROBES) as u32,
            0,
        ],
    }
}

fn pack_emitters(emitters: &[Emitter]) -> Vec<EmitterGpu> {
    let total_w: f32 = emitters.iter().map(|e| e.weight.max(1e-4)).sum::<f32>().max(1e-4);
    let mut accum = 0.0f32;
    emitters
        .iter()
        .take(MAX_EMITTERS)
        .enumerate()
        .map(|(i, e)| {
            accum += e.weight.max(1e-4) / total_w;
            let w = if i + 1 == emitters.len().min(MAX_EMITTERS) {
                1.0
            } else {
                accum
            };
            let dir = if e.direction.length_squared() > 1e-8 {
                e.direction.normalize()
            } else {
                Vec3::X
            };
            EmitterGpu {
                origin_weight: [e.origin.x, e.origin.y, e.origin.z, w],
                extent_speed: [
                    e.extent.x.max(0.02),
                    e.extent.y.max(0.02),
                    e.extent.z.max(0.02),
                    e.speed,
                ],
                dir_temp: [dir.x, dir.y, dir.z, e.temperature],
                props: [
                    e.lifetime.max(0.5),
                    e.buoyancy_scale.max(0.0),
                    e.size_scale.max(0.2),
                    e.spread.max(0.0),
                ],
            }
        })
        .collect()
}

fn pick_emitter_idx(emitters: &[EmitterGpu], u: f32) -> usize {
    for (i, e) in emitters.iter().enumerate() {
        if u <= e.origin_weight[3] {
            return i;
        }
    }
    emitters.len().saturating_sub(1)
}

fn uniform_entry(binding: u32, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn pcg(v_in: u32) -> u32 {
    let state = v_in.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let shift = (state >> 28).wrapping_add(4);
    let word = ((state >> shift) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

fn rand01(seed: u32) -> f32 {
    (pcg(seed) & 0x00ff_ffff) as f32 / 16_777_216.0
}

fn hash3_cpu(p: [i32; 3], salt: u32) -> f32 {
    let h = pcg(((p[0] as u32).wrapping_mul(374_761_393))
        ^ ((p[1] as u32).wrapping_mul(668_265_263))
        ^ ((p[2] as u32).wrapping_mul(2_147_483_647))
        ^ salt);
    (h & 0x00ff_ffff) as f32 * (2.0 / 16_777_216.0) - 1.0
}

fn noise3_grad_cpu(p: Vec3, salt: u32) -> Vec3 {
    let ix = p.x.floor() as i32;
    let iy = p.y.floor() as i32;
    let iz = p.z.floor() as i32;
    let f = p - Vec3::new(ix as f32, iy as f32, iz as f32);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let du = 30.0 * f * f * (f * (f - 2.0) + 1.0);

    let a = hash3_cpu([ix, iy, iz], salt);
    let b = hash3_cpu([ix + 1, iy, iz], salt);
    let c = hash3_cpu([ix, iy + 1, iz], salt);
    let d = hash3_cpu([ix + 1, iy + 1, iz], salt);
    let e = hash3_cpu([ix, iy, iz + 1], salt);
    let f1 = hash3_cpu([ix + 1, iy, iz + 1], salt);
    let g = hash3_cpu([ix, iy + 1, iz + 1], salt);
    let h = hash3_cpu([ix + 1, iy + 1, iz + 1], salt);

    let k1 = b - a;
    let k2 = c - a;
    let k3 = e - a;
    let k4 = a - b - c + d;
    let k5 = a - c - e + g;
    let k6 = a - b - e + f1;
    let k7 = -a + b + c - d + e - f1 - g + h;

    du * Vec3::new(
        k1 + k4 * u.y + k6 * u.z + k7 * u.y * u.z,
        k2 + k5 * u.z + k4 * u.x + k7 * u.z * u.x,
        k3 + k6 * u.x + k5 * u.y + k7 * u.x * u.y,
    )
}

/// Divergence-free 3D curl noise matching `advect.wgsl`.
pub fn curl_noise_cpu(p: Vec3) -> Vec3 {
    let gx = noise3_grad_cpu(p, 0x9e37_79b9);
    let gy = noise3_grad_cpu(p + Vec3::new(31.4, 17.2, 53.7), 0x85eb_ca6b);
    let gz = noise3_grad_cpu(p + Vec3::new(71.8, 43.1, 19.3), 0xc2b2_ae35);
    Vec3::new(gz.y - gy.z, gx.z - gz.x, gy.x - gx.y)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn bincode_like_encode(state: &(f64, u64, u32, WindParams)) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&state.0.to_le_bytes());
    out.extend_from_slice(&state.1.to_le_bytes());
    out.extend_from_slice(&state.2.to_le_bytes());
    let p = &state.3;
    for v in [
        p.wind_speed,
        p.wind_dir_deg,
        p.turbulence,
        p.gravity,
        p.drag,
        p.buoyancy,
        p.ambient_temp,
        p.curl_scale,
        p.deflect_radius,
        p.noise_scroll,
        p.cooling,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn bincode_like_decode(bytes: &[u8]) -> Result<(f64, u64, u32, WindParams)> {
    const EXPECTED: usize = 8 + 8 + 4 + 11 * 4;
    if bytes.len() != EXPECTED {
        bail!("checkpoint length mismatch: got {}, expected {EXPECTED}", bytes.len());
    }
    let sim_time = f64::from_le_bytes(bytes[0..8].try_into()?);
    let steps_run = u64::from_le_bytes(bytes[8..16].try_into()?);
    let step_seed = u32::from_le_bytes(bytes[16..20].try_into()?);
    let mut f = [0.0f32; 11];
    for (i, slot) in f.iter_mut().enumerate() {
        let off = 20 + i * 4;
        *slot = f32::from_le_bytes(bytes[off..off + 4].try_into()?);
    }
    Ok((
        sim_time,
        steps_run,
        step_seed,
        WindParams {
            wind_speed: f[0],
            wind_dir_deg: f[1],
            turbulence: f[2],
            gravity: f[3],
            drag: f[4],
            buoyancy: f[5],
            ambient_temp: f[6],
            curl_scale: f[7],
            deflect_radius: f[8],
            noise_scroll: f[9],
            cooling: f[10],
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::naga;

    fn validate(label: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(src)));
    }

    #[test]
    fn shaders_validate_for_webgpu_core() {
        validate("advect", ADVECT_WGSL);
        validate("probe", PROBE_WGSL);
    }

    #[test]
    fn mirrored_layouts() {
        assert_eq!(size_of::<ParticleRecord>(), 48);
        assert_eq!(size_of::<EmitterGpu>(), 64);
        assert_eq!(size_of::<AdvectParamsGpu>(), 112);
    }

    #[test]
    fn still_air_stays_still() {
        let sdf = ObstacleSdf::bake(Vec3::ZERO, Vec3::splat(10.0), [8, 8, 8], &[]);
        let still = WindParams {
            wind_speed: 0.0,
            turbulence: 0.0,
            ..Default::default()
        };
        let v = evaluate_flow_cpu(Vec3::new(5.0, 5.0, 2.0), Vec3::ZERO, &still, &sdf, 1.25);
        assert_eq!(v, Vec3::ZERO);
    }

    #[test]
    fn curl_noise_is_divergence_free() {
        let eps = 1e-3f32;
        for p in [
            Vec3::new(1.3, 2.7, 0.9),
            Vec3::new(-4.2, 3.1, 1.5),
            Vec3::new(8.4, -2.6, 5.2),
        ] {
            let dvx = (curl_noise_cpu(p + Vec3::X * eps).x - curl_noise_cpu(p - Vec3::X * eps).x) / (2.0 * eps);
            let dvy = (curl_noise_cpu(p + Vec3::Y * eps).y - curl_noise_cpu(p - Vec3::Y * eps).y) / (2.0 * eps);
            let dvz = (curl_noise_cpu(p + Vec3::Z * eps).z - curl_noise_cpu(p - Vec3::Z * eps).z) / (2.0 * eps);
            let div = dvx + dvy + dvz;
            assert!(div.abs() < 1e-2, "curl noise divergence too large at {p:?}: {div}");
        }
    }

    #[test]
    fn sdf_deflection_removes_inward_wind() {
        let obs = ObstacleBox::new(Vec3::new(4.0, 2.0, 0.0), Vec3::new(6.0, 8.0, 4.0));
        let sdf = ObstacleSdf::bake(Vec3::ZERO, Vec3::splat(10.0), [24, 24, 16], &[obs]);
        let p = WindParams {
            wind_speed: 5.0,
            wind_dir_deg: 0.0,
            turbulence: 0.0,
            deflect_radius: 1.0,
            ..Default::default()
        };
        // Just upwind of the x = 4 face, outward normal points -X, wind points +X.
        let v_near = evaluate_flow_cpu(Vec3::new(3.85, 5.0, 2.0), Vec3::ZERO, &p, &sdf, 0.0);
        let v_far = evaluate_flow_cpu(Vec3::new(1.0, 5.0, 2.0), Vec3::ZERO, &p, &sdf, 0.0);
        assert!(
            v_near.x < v_far.x * 0.4,
            "expected upwind velocity to deflect strongly near wall: near={v_near:?}, far={v_far:?}"
        );
    }

    #[test]
    fn checkpoint_encoding_round_trips() {
        let orig = (12.5, 750u64, 42u32, WindParams::default());
        let bytes = bincode_like_encode(&orig);
        let decoded = bincode_like_decode(&bytes).expect("decode");
        assert_eq!(decoded, orig);
    }
}

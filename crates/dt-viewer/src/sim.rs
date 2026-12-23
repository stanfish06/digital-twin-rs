//! Simulation runtime bridge inside `dt-viewer` (shared with `dt-web` via `Stage`).
//!
//! Extracts solid obstacle AABBs from `RenderScene`, instantiates `dt_sim::ParticleSolver`s from
//! `Document.sim`, evaluates signal-bound parameters each frame, steps solvers before
//! `Renderer::encode`, binds their GPU particle buffers to `Renderer::set_particle_clouds`, and
//! writes async probe readbacks back into `Twin`'s local store.

use crate::assets::Assets;
use crate::twin::Twin;
use dt_data::{ParticleColorBySpec, SimProvenance, SimSpec};
use dt_renderer::{ParticleCloud, ParticleColorBy, RenderScene, Renderer};
use dt_sim::{
    Emitter, ObstacleBox, ParticleConfig, ParticleRecord, ParticleSolver, ProbeDesc, Provenance, Scheduler, Solver,
    StepCtx, WindParams,
};
use glam::{Affine3A, Mat3A, Vec3, Vec3A};
use std::collections::HashMap;
use std::time::Duration;

struct SimEntry {
    spec: SimSpec,
    solver: ParticleSolver,
    /// Grid cells that scans and splats fill.
    scan_cells: usize,
    scheduler: Scheduler,
    warmed: bool,
}

/// Manages active `dt-sim` solvers driven by `Document.sim` and live signals in `Twin`.
pub struct SimManager {
    obstacles: Vec<ObstacleBox>,
    specs: Vec<SimSpec>,
    /// `Assets::revision` the solvers were built with.
    assets: u64,
    entries: Vec<SimEntry>,
    had_clouds: bool,
    /// Time per frame for warming up solvers that run on the CPU, so opening a document does not
    /// stall the page. Their particles are drawn once warm.
    pub warm_budget: Duration,
}

impl SimManager {
    /// Extracts static obstacle boxes once from `scene` (skipping floor slabs, roof trusses and
    /// small fasteners).
    pub fn new(scene: &RenderScene) -> Self {
        let obstacles = extract_obstacles(scene);
        log::info!(
            "sim: extracted {} obstacle boxes from {} instances",
            obstacles.len(),
            scene.instances.len()
        );
        Self {
            obstacles,
            specs: Vec::new(),
            assets: 0,
            entries: Vec::new(),
            had_clouds: false,
            warm_budget: Duration::from_millis(8),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True while at least one solver is active and not paused.
    pub fn has_active(&self) -> bool {
        self.entries.iter().any(|e| !e.scheduler.paused)
    }

    /// Rebuilds solvers whenever `Document.sim` or the scans and splats that block particles
    /// change; no-op otherwise. Waits for files that still load, so that solvers start once.
    pub fn sync(&mut self, device: &wgpu::Device, twin: &mut Twin, assets: &mut Assets) {
        let specs = &twin.world.document.sim;
        if self.specs == *specs && self.assets == assets.revision() {
            return;
        }
        let domain = |s: &SimSpec| (Vec3::from(s.domain_min), Vec3::from(s.domain_max), s.sdf_dims);
        if !specs.is_empty() && !assets.obstacles_ready(&specs.iter().map(domain).collect::<Vec<_>>()) {
            return;
        }
        self.specs = specs.clone();
        self.assets = assets.revision();
        self.entries.clear();

        let now = unix_now_ns();
        let mut initial_signals: Vec<(String, f64)> = Vec::new();
        for spec in &self.specs {
            let params = eval_wind_params(spec, twin);
            let emitters = eval_emitters(spec, twin);
            let cfg = ParticleConfig {
                name: spec.id.clone(),
                unit: spec.unit.clone(),
                provenance: map_provenance(spec.provenance),
                domain_min: Vec3::from(spec.domain_min),
                domain_max: Vec3::from(spec.domain_max),
                grid: spec.sdf_dims,
                count: spec.count.max(64),
                params,
                emitters,
                probes: spec
                    .probes
                    .iter()
                    .map(|p| ProbeDesc {
                        name: p.name.clone(),
                        position: Vec3::from(p.at),
                    })
                    .collect(),
            };
            let mut obstacles = assets.obstacles(&domain(spec));
            let scan_cells = obstacles.len();
            if scan_cells > 0 {
                log::info!("sim '{}': scans and splats fill {scan_cells} grid cells", spec.id);
            }
            obstacles.extend_from_slice(&self.obstacles);
            let solver = ParticleSolver::new(device, cfg, &obstacles);
            let mut scheduler = Scheduler::new(spec.dt, spec.max_substeps);
            if let Some(p) = &spec.paused {
                scheduler.paused = p.eval(&twin.world.catalog, &twin.world.store) >= 0.5;
            }
            if let Some(ts) = &spec.time_scale {
                scheduler.time_scale = ts.eval(&twin.world.catalog, &twin.world.store).clamp(0.0, 10.0);
            }
            let stats = solver.stats();
            log::info!(
                "sim '{}': {} particles, {} solid SDF voxels in {:?}, {} probes",
                spec.id,
                stats.particle_count,
                stats.solid_voxels,
                stats.grid,
                spec.probes.len()
            );
            // Seed probe and metadata signals on load so HUD panels show values immediately.
            for pr in solver.sample_probes_cpu() {
                initial_signals.push((format!("sim/{}/probe/{}/speed", spec.id, pr.name), pr.speed as f64));
                initial_signals.push((format!("sim/{}/probe/{}/temp", spec.id, pr.name), pr.temperature as f64));
            }
            initial_signals.push((format!("sim/{}/particles", spec.id), stats.particle_count as f64));
            initial_signals.push((format!("sim/{}/time", spec.id), 0.0));
            initial_signals.push((format!("sim/{}/steps", spec.id), 0.0));
            initial_signals.push((
                format!("sim/{}/paused", spec.id),
                if scheduler.paused { 1.0 } else { 0.0 },
            ));

            self.entries.push(SimEntry {
                spec: spec.clone(),
                solver,
                scan_cells,
                scheduler,
                warmed: false,
            });
        }
        assets.obstacles_done();
        if !initial_signals.is_empty() {
            let refs: Vec<(&str, f64)> = initial_signals.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            twin.write(refs, now);
        }
    }

    /// Evaluates live parameters, encodes fixed-dt compute steps and probe dispatches into
    /// `encoder`, and binds the particle buffers to `renderer`. Call before `renderer.encode`.
    pub fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        renderer: &mut Renderer,
        twin: &Twin,
        wall_dt: f32,
    ) -> u32 {
        if self.entries.is_empty() {
            if self.had_clouds {
                renderer.set_particle_clouds(device, queue, &[]);
                self.had_clouds = false;
            }
            return 0;
        }
        let empty_params = HashMap::new();
        let mut total_steps = 0u32;
        // The warm-up budget covers all solvers of the frame together.
        let start = web_time::Instant::now();
        for entry in &mut self.entries {
            let wind = eval_wind_params(&entry.spec, twin);
            let emitters = eval_emitters(&entry.spec, twin);
            entry.solver.set_params(wind);
            entry.solver.set_emitters(queue, &emitters);
            if !entry.warmed {
                // Bring particle field to steady-state flow before frame 0 so plumes are developed.
                entry.solver.warmup(device, queue, 100, 0.05);
                entry.warmed = true;
            }
            if entry.solver.warming() {
                while entry.solver.warming() && start.elapsed() < self.warm_budget {
                    entry.solver.warm_step();
                }
                if entry.solver.warming() {
                    continue;
                }
            }
            if let Some(p) = &entry.spec.paused {
                entry.scheduler.paused = p.eval(&twin.world.catalog, &twin.world.store) >= 0.5;
            }
            if let Some(ts) = &entry.spec.time_scale {
                entry.scheduler.time_scale = ts.eval(&twin.world.catalog, &twin.world.store).clamp(0.0, 10.0);
            }
            let ran = entry.scheduler.advance(wall_dt, |sim_time, dt| {
                let mut ctx = StepCtx {
                    device,
                    queue,
                    encoder,
                    sim_time,
                    params: &empty_params,
                };
                entry.solver.step(&mut ctx, dt);
            });
            entry.solver.upload(queue);
            total_steps += ran;
            if ran > 0 {
                entry.solver.encode_probes(encoder);
            }
        }
        self.bind_clouds(device, queue, renderer);
        total_steps
    }

    /// Runs `steps` fixed-dt substeps immediately (used to pre-warm `--shots` with `--frames 0`).
    pub fn warm_steps(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        twin: &mut Twin,
        steps: u32,
    ) {
        if self.entries.is_empty() || steps == 0 {
            return;
        }
        let empty_params = HashMap::new();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("sim warm-up"),
        });
        for entry in &mut self.entries {
            let wind = eval_wind_params(&entry.spec, twin);
            let emitters = eval_emitters(&entry.spec, twin);
            entry.solver.set_params(wind);
            entry.solver.set_emitters(queue, &emitters);
            for _ in 0..steps {
                entry.scheduler.single_step(|sim_time, dt| {
                    let mut ctx = StepCtx {
                        device,
                        queue,
                        encoder: &mut encoder,
                        sim_time,
                        params: &empty_params,
                    };
                    entry.solver.step(&mut ctx, dt);
                });
            }
            entry.solver.upload(queue);
            entry.solver.encode_probes(&mut encoder);
        }
        self.bind_clouds(device, queue, renderer);
        queue.submit([encoder.finish()]);
        self.after_submit(device, twin);
    }

    fn bind_clouds(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, renderer: &mut Renderer) {
        let clouds: Vec<ParticleCloud<'_>> = self
            .entries
            .iter()
            .map(|e| {
                let st = &e.spec.style;
                ParticleCloud {
                    buffer: e.solver.buffer(),
                    count: if e.solver.warming() { 0 } else { e.solver.count() },
                    radius: st.radius,
                    stretch: st.stretch,
                    max_streak: st.max_streak,
                    opacity: st.opacity,
                    intensity: st.intensity,
                    color_by: match st.color_by {
                        ParticleColorBySpec::Speed => ParticleColorBy::Speed,
                        ParticleColorBySpec::Scalar => ParticleColorBy::Scalar,
                    },
                    value_min: st.value_min,
                    value_max: st.value_max,
                    stops: st.resolved_stops(),
                }
            })
            .collect();
        renderer.set_particle_clouds(device, queue, &clouds);
        self.had_clouds = !clouds.is_empty();
    }

    /// Starts async probe readbacks and writes landed probe values & solver telemetry into `twin`.
    pub fn after_submit(&mut self, device: &wgpu::Device, twin: &mut Twin) {
        if self.entries.is_empty() {
            return;
        }
        for entry in &mut self.entries {
            entry.solver.after_submit();
        }
        let _ = device.poll(wgpu::PollType::Poll);

        let now = unix_now_ns();
        let mut updates: Vec<(String, f64)> = Vec::new();
        for entry in &mut self.entries {
            let id = &entry.spec.id;
            if let Some(samples) = entry.solver.take_probes() {
                for pr in samples {
                    updates.push((format!("sim/{id}/probe/{}/speed", pr.name), pr.speed as f64));
                    updates.push((format!("sim/{id}/probe/{}/temp", pr.name), pr.temperature as f64));
                }
            }
            let stats = entry.solver.stats();
            updates.push((format!("sim/{id}/particles"), stats.particle_count as f64));
            updates.push((format!("sim/{id}/time"), stats.sim_time));
            updates.push((format!("sim/{id}/steps"), stats.steps_run as f64));
            updates.push((
                format!("sim/{id}/paused"),
                if entry.scheduler.paused { 1.0 } else { 0.0 },
            ));
        }
        if !updates.is_empty() {
            let refs: Vec<(&str, f64)> = updates.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            twin.write(refs, now);
        }
    }

    /// Encodes a copy of the first `max_samples` GPU particles per solver into staging buffers for
    /// shot-mode verification (`<view>-sim.json`).
    pub fn encode_sample_readback(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        max_samples: u32,
    ) -> Vec<(usize, u32, wgpu::Buffer)> {
        let mut out = Vec::new();
        let stride = std::mem::size_of::<ParticleRecord>() as u64;
        for (idx, entry) in self.entries.iter().enumerate() {
            let n = entry.solver.count().min(max_samples);
            if n == 0 {
                continue;
            }
            let bytes = n as u64 * stride;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sim sample readback"),
                size: bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_buffer_to_buffer(entry.solver.buffer(), 0, &buf, 0, bytes);
            out.push((idx, n, buf));
        }
        out
    }

    /// Builds `<view>-sim.json` combining solver stats, latest probes and sampled GPU particle metrics.
    pub fn build_report(&self, samples: &[(usize, Vec<ParticleRecord>)]) -> serde_json::Value {
        let mut solvers = Vec::with_capacity(self.entries.len());
        for (idx, entry) in self.entries.iter().enumerate() {
            let stats = entry.solver.stats();
            let sdf = entry.solver.sdf();
            let total_voxels = stats.grid[0] * stats.grid[1] * stats.grid[2];
            let probes = if stats.probes.is_empty() {
                entry.solver.sample_probes_cpu()
            } else {
                stats.probes.clone()
            };
            let sample_metrics = samples
                .iter()
                .find(|(i, _)| *i == idx)
                .map(|(_, recs)| summarize_particles(recs, sdf));

            solvers.push(serde_json::json!({
                "id": entry.spec.id,
                "provenance": stats.provenance,
                "unit": stats.unit,
                "particle_count": stats.particle_count,
                "grid": stats.grid,
                "solid_voxels": stats.solid_voxels,
                "scan_cells": entry.scan_cells,
                "total_voxels": total_voxels,
                "steps_run": stats.steps_run,
                "sim_time": stats.sim_time,
                "paused": entry.scheduler.paused,
                "domain_min": entry.spec.domain_min,
                "domain_max": entry.spec.domain_max,
                "emitters": entry.spec.emitters.len(),
                "probes": probes,
                "sample_metrics": sample_metrics,
            }));
        }
        serde_json::json!({ "solvers": solvers })
    }
}

fn summarize_particles(recs: &[ParticleRecord], sdf: &dt_sim::ObstacleSdf) -> serde_json::Value {
    let n = recs.len().max(1) as f64;
    let lo = sdf.domain_min - Vec3::splat(0.25);
    let hi = sdf.domain_max + Vec3::splat(0.25);
    let mut finite = 0usize;
    let mut in_domain = 0usize;
    let mut clipped = 0usize;
    let mut speed_sum = 0.0f64;
    let mut max_speed = 0.0f64;
    let mut min_temp = f64::INFINITY;
    let mut max_temp = f64::NEG_INFINITY;
    let mut sdf_sum = 0.0f64;
    let mut pos_checksum = 0.0f64;

    for r in recs {
        let p = Vec3::new(r.pos_age[0], r.pos_age[1], r.pos_age[2]);
        let v = Vec3::new(r.vel_scalar[0], r.vel_scalar[1], r.vel_scalar[2]);
        let t = r.vel_scalar[3] as f64;
        if p.is_finite() && v.is_finite() && t.is_finite() {
            finite += 1;
            if p.cmpge(lo).all() && p.cmple(hi).all() {
                in_domain += 1;
            }
            let spd = v.length() as f64;
            speed_sum += spd;
            max_speed = max_speed.max(spd);
            min_temp = min_temp.min(t);
            max_temp = max_temp.max(t);
            let (_, d) = sdf.sample(p);
            sdf_sum += d as f64;
            if d < -0.15 {
                clipped += 1;
            }
            pos_checksum += (p.x + p.y + p.z) as f64;
        }
    }
    serde_json::json!({
        "sampled": recs.len(),
        "finite_ratio": finite as f64 / n,
        "in_domain_ratio": in_domain as f64 / n,
        "clipped_ratio": clipped as f64 / n,
        "mean_speed": speed_sum / n,
        "max_speed": max_speed,
        "min_temp": if min_temp.is_finite() { min_temp } else { 0.0 },
        "max_temp": if max_temp.is_finite() { max_temp } else { 0.0 },
        "mean_sdf": sdf_sum / n,
        "pos_checksum": pos_checksum,
    })
}

fn map_provenance(p: SimProvenance) -> Provenance {
    match p {
        SimProvenance::Procedural => Provenance::Procedural,
        SimProvenance::Solver => Provenance::Solver,
        SimProvenance::Imported => Provenance::Imported,
        SimProvenance::External => Provenance::External,
    }
}

fn eval_wind_params(spec: &SimSpec, twin: &Twin) -> WindParams {
    let cat = &twin.world.catalog;
    let st = &twin.world.store;
    let p = &spec.params;
    let wx = p.wind_x.eval(cat, st);
    let wy = p.wind_y.eval(cat, st);
    let wind_speed = wx.hypot(wy);
    let wind_dir_deg = if wind_speed > 1e-4 {
        wy.atan2(wx).to_degrees()
    } else {
        0.0
    };
    WindParams {
        wind_speed,
        wind_dir_deg,
        turbulence: p.turbulence.eval(cat, st).max(0.0),
        gravity: p.gravity.eval(cat, st),
        drag: p.drag.eval(cat, st).max(0.05),
        buoyancy: p.buoyancy.eval(cat, st).max(0.0),
        ambient_temp: p.ambient_temp.eval(cat, st),
        curl_scale: p.curl_freq.eval(cat, st).max(0.01),
        deflect_radius: p.deflect_radius.eval(cat, st).max(0.05),
        noise_scroll: p.noise_speed.eval(cat, st),
        cooling: p.cooling.eval(cat, st).max(0.0),
    }
}

fn eval_emitters(spec: &SimSpec, twin: &Twin) -> Vec<Emitter> {
    let cat = &twin.world.catalog;
    let st = &twin.world.store;
    spec.emitters
        .iter()
        .map(|e| Emitter {
            origin: Vec3::from(e.origin),
            extent: Vec3::from(e.extent),
            direction: Vec3::from(e.direction),
            speed: e.speed.eval(cat, st),
            spread: e.spread,
            temperature: e.temperature.eval(cat, st),
            lifetime: e.lifetime,
            buoyancy_scale: e.buoyancy_scale,
            size_scale: e.size_scale,
            weight: e.weight,
        })
        .collect()
}

/// Computes exact local AABBs from LOD 0 cluster vertices and transforms each substantial scene
/// instance into a world-space `ObstacleBox`.
fn extract_obstacles(scene: &RenderScene) -> Vec<ObstacleBox> {
    let mut mesh_aabbs: Vec<(Vec3, Vec3)> = Vec::with_capacity(scene.meshes.len());
    for mesh in &scene.meshes {
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        if let Some(lod) = scene.lods.get(mesh.lod_offset as usize) {
            let c0 = lod.cluster_offset as usize;
            let c1 = (c0 + lod.cluster_count as usize).min(scene.clusters.len());
            for c in &scene.clusters[c0..c1] {
                let v0 = c.vertex_offset as usize;
                let v1 = (v0 + 128).min(scene.cluster_vertices.len());
                // Decode unique vertex indices referenced by this cluster's triangles.
                let t0 = c.triangle_offset as usize;
                let t1 = (t0 + c.triangle_count as usize).min(scene.cluster_triangles.len());
                for &tri in &scene.cluster_triangles[t0..t1] {
                    for shift in [0u32, 8, 16] {
                        let local = ((tri >> shift) & 0xff) as usize;
                        if let Some(&vi) = scene.cluster_vertices.get(v0 + local).filter(|_| v0 + local < v1)
                            && let Some(v) = scene.vertices.get(vi as usize)
                        {
                            let p = Vec3::new(f32::from_bits(v[0]), f32::from_bits(v[1]), f32::from_bits(v[2]));
                            lo = lo.min(p);
                            hi = hi.max(p);
                        }
                    }
                }
            }
        }
        if !lo.is_finite() || !hi.is_finite() {
            let c = Vec3::new(mesh.sphere[0], mesh.sphere[1], mesh.sphere[2]);
            let r = Vec3::splat(mesh.sphere[3]);
            lo = c - r;
            hi = c + r;
        }
        mesh_aabbs.push((lo, hi));
    }

    let mut boxes = Vec::new();
    for inst in &scene.instances {
        if (inst.mesh & 0x8000_0000) != 0 {
            continue;
        }
        let Some(&(lmin, lmax)) = mesh_aabbs.get(inst.mesh as usize) else {
            continue;
        };
        let r = inst.rows;
        let xf = Affine3A {
            matrix3: Mat3A::from_cols(
                Vec3A::new(r[0][0], r[1][0], r[2][0]),
                Vec3A::new(r[0][1], r[1][1], r[2][1]),
                Vec3A::new(r[0][2], r[1][2], r[2][2]),
            ),
            translation: Vec3A::new(r[0][3], r[1][3], r[2][3]),
        };
        let mut wmin = Vec3::splat(f32::INFINITY);
        let mut wmax = Vec3::splat(f32::NEG_INFINITY);
        for &x in &[lmin.x, lmax.x] {
            for &y in &[lmin.y, lmax.y] {
                for &z in &[lmin.z, lmax.z] {
                    let p = xf.transform_point3(Vec3::new(x, y, z));
                    wmin = wmin.min(p);
                    wmax = wmax.max(p);
                }
            }
        }
        let ext = wmax - wmin;
        // Skip floor slabs (z <= 0.12), high roof trusses (z >= 10), and tiny fasteners (< 0.25 m).
        if wmax.z <= 0.12 || wmin.z >= 10.0 || ext.max_element() < 0.25 {
            continue;
        }
        boxes.push(ObstacleBox::new(wmin, wmax));
    }
    boxes
}

pub(crate) fn unix_now_ns() -> i64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

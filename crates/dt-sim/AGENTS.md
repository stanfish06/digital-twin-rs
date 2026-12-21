# crates/dt-sim

Field-based simulation module: fixed-step solver scheduler, obstacle signed-distance field bake, and WebGPU compute particle advection with curl turbulence, thermal buoyancy, obstacle deflection and probe readback. Read `docs/architecture.md` (Simulation) and records D17 and D38 in `docs/design.md`.

## Layout

- `src/field.rs`: `Provenance`, `FieldKind`, `FieldDesc`, `ParamDesc`, `ProbeDesc`.
- `src/solver.rs`: `SolverDesc`, `StepCtx`, `ProbeSample`, `Solver` trait.
- `src/scheduler.rs`: `Scheduler` fixed-dt accumulator with sub-step cap, pause, single-step, time scale and step budget.
- `src/obstacle.rs`: `ObstacleBox` and `ObstacleSdf` (exact 3-pass Felzenszwalb-Huttenlocher 3D Euclidean distance transform plus central-difference normals packed into `vec4<f32>` for WebGPU core storage reads).
- `src/particles.rs`: `ParticleSolver`, `ParticleConfig`, `ParticleRecord` (48-byte GPU layout), `Emitter`, `WindParams`, `ParticleStats`, CPU field evaluator, async GPU probe readback, and `advect_cpu`, which steps up to `MAX_CPU_PARTICLES` on devices without compute.
- `src/shaders/advect.wgsl`, `src/shaders/probe.wgsl`: WebGPU core compute shaders for particle advection and probe sampling.

## Rules

- `crates/dt-sim/Cargo.toml` pins the workspace GPU and math dependencies. No dependency on `dt-renderer`, `dt-ui` or `dt-data` (`docs/plan.md` (Parallel work)). The viewer wires `dt-data` signals into `StepCtx`, steps `ParticleSolver` and hands its GPU particle buffer to `dt-renderer`.
- Builds for `wasm32`: no threads, no filesystem I/O, no tokio.
- Use only WebGPU core features and default limits (D2): pack SDF normals and distance into a storage buffer (`array<vec4<f32>>`) rather than a filterable 3D float texture. Parenthesize bitwise/multiply expressions for Chromium Tint.
- `advect_cpu` is `advect.wgsl` in Rust (D38). Change both together.
- Every `FieldDesc` carries explicit `provenance` and `unit` (D17).

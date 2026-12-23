# crates/dt-sim

Field-based simulation module: fixed-step solver scheduler, obstacle signed-distance field bake and WebGPU compute particle advection with probe readback; behind the `rigid` feature, rapier3d rigid bodies with contact reports. Read `docs/architecture.md` (Simulation) and records D17, D35, D37, D39 and D47 in `docs/design.md`.

## Layout

- `src/field.rs`: `Provenance`, `FieldKind`, `FieldDesc`, `ParamDesc`, `ProbeDesc`.
- `src/solver.rs`: `SolverDesc`, `StepCtx`, `ProbeSample`, `Solver` trait.
- `src/scheduler.rs`: `Scheduler` fixed-dt accumulator with sub-step cap, pause, single-step, time scale and step budget.
- `src/obstacle.rs`: `occupied_cells` (grid cells that scans and splats fill), `ObstacleBox` and `ObstacleSdf` (exact 3-pass Felzenszwalb-Huttenlocher distance transform, normals and distance packed into `vec4<f32>`).
- `src/particles.rs`: `ParticleSolver` and its config, `ParticleRecord` (48-byte GPU layout), CPU field evaluator, async GPU probe readback, and `advect_cpu` for devices without compute (up to `MAX_CPU_PARTICLES`).
- `src/rigid.rs` (feature `rigid`): `RigidWorld` on rapier3d (`PhysicsWorld`): convex hulls (`add_hull`), static, kinematic and dynamic bodies, ignore rules (`Hooks`), impulses and resets, `apply_forces` (`Force`: push, spring, drag; D37) with `spring_load` for the stability limit, `set_surface` (its contacts push square to the way it moves, `MAX_LEAN`), `hold` and `release` with `held` for the load (D47), `slide` and `drive` (a motor on a prismatic joint), `squeeze` and `set_shape` (D39), `take_out`, `put_in` and `room` (bodies that enter and leave), `step` with the exact touch test (`BEGIN_DIST`, `END_DIST`, `END_STEPS`) returning `ContactEvent`s, `touching`, `loads` (contact force per body), `moved` (dynamic poses to report).
- `src/shaders/advect.wgsl`, `src/shaders/probe.wgsl`: WebGPU core compute shaders for particle advection and probe sampling.

## Rules

- `crates/dt-sim/Cargo.toml` pins the workspace GPU and math dependencies. No dependency on `dt-renderer`, `dt-ui` or `dt-data` (`docs/plan.md` (Parallel work)). The viewer wires `dt-data` signals into `StepCtx`, steps `ParticleSolver` and hands its GPU particle buffer to `dt-renderer`.
- Builds for `wasm32`: no threads, no filesystem I/O, no tokio.
- The `rigid` feature is for the runtime only; `crates/dt-runtime/Cargo.toml` enables it, and browser builds must not pull rapier3d in. rapier3d 0.36 uses glam 0.32 through glamx while the workspace uses glam 0.33: convert through components (`to_pose`, `vec3`, `vector`), never by type.
- `RigidWorld::step` visits only moving bodies (stirred in the last two steps, or awake dynamic bodies); rapier finds contacts from the poses at the start of a step, so a stirred body stays moving one step longer. Compare rotations with `turn`; `angle_between` is about 4e-4 rad off for equal ones in f32.
- `set_shape` replaces the collider: rapier 0.36 keeps the old contact points of a collider whose shape changed while its pose did not.
- Contact forces come from `solved_impulse`, never from rapier's `total_impulse*`, which also counts points the solver left out of the step.
- Use only WebGPU core features and default limits (D2): pack SDF normals and distance into a storage buffer (`array<vec4<f32>>`) rather than a filterable 3D float texture. Parenthesize bitwise/multiply expressions for Chromium Tint.
- `advect_cpu` is `advect.wgsl` in Rust, for WebGL2. Change both together.
- Every `FieldDesc` carries explicit `provenance` and `unit` (D17).

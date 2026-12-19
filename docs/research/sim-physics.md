# Simulation module ("simple physics"): wind, water, rigid bodies

English | [简体中文](sim-physics.zh.md)

**Answer.** Build the module around a field abstraction and a fixed-step solver scheduler, not a physics engine. Version 1: rapier3d 0.36 on CPU for tagged rigid bodies; four in-house wgpu compute solvers (particle advection, procedural plus mass-consistent wind around voxelized obstacles, virtual-pipes shallow water, optional stable-fluids smoke up to 128^3); imported results through vtkio and zarrs, with vdb-rs and FMI co-simulation on native only. Exclude 3D free-surface liquids, lattice Boltzmann, soft bodies and GPU rigid bodies. Main risk: a field that looks like CFD is read as CFD, and pressure to make it accurate turns a small module into a solver product.

Notation: [Vn] = VERIFIED, I read source n. [Vn*] = verified from excerpts of that page returned by a search tool, not the full page. [U] = UNVERIFIED, origin stated. [D] = my arithmetic from verified numbers. Crate versions, dates and licenses: crates.io API [V23]. Releases: GitHub API.

## 1. What platforms ship as "physics"

| Platform | What runs | Class |
|---|---|---|
| Omniverse PhysX 5.9.1 (2026-10-27) [V2] | Rigid and deformable solver; GPU-only PBD particle fluids [V1*] | Live solver |
| Omniverse Flow | Sparse-voxel smoke and fire, "based on stable fluids"; collision "very limited" [V3] | Live solver |
| Warp 1.20.0, Newton 1.8.0 (2026-11) | Python GPU kernel framework [V4]; robotics engine on Warp with MuJoCo, XPBD, VBD and implicit MPM solvers [V5][V6] | Live solver, Python/CUDA |
| PhysicsNeMo 2.3.0 (2026-11-21) | Physics-ML surrogates [V7]. NVIDIA's CAE blueprint trains one on 192 RANS runs; it returns flow fields from geometry and inflow speed [V8*] | Surrogate inference |
| Kit-CAE 3.0 | Reads CGNS, EnSight, OpenFOAM, VTK, NanoVDB on demand [V9*] | Replay |
| Unity HDRP 17.7 water | Wind and current inputs drive 1-3 wave bands that displace a mesh; scripts query height [V10]. FFT basis [U, memory] | Procedural effect |
| Unreal Water | "only provides the Gerstner wave simulation model" [V11*] | Procedural effect |
| Unreal Niagara Fluids | GPU templates: 2D/3D gas and liquid, shallow water; 3D positioned for hero effects [V12] | Live solver (VFX) |
| CesiumJS 1.148 | ParticleSystem; experimental VoxelPrimitive; no wind class [V13]. Blog wind demo is a 2019 guest post [V14*] | Replay / effect |
| iTwin.js 5.16 | Externally computed per-vertex scalar and displacement channels, animated [V15*] | Replay |
| Ansys Twin Builder, Simcenter ROM | ROM and FMU components, co-simulation with Fluent and Simulink [V16*]; ROM export to FMI/ONNX that runs without a solver licence [V17] | ROM evaluated live |
| earth.nullschool, webgl-wind, deck.gl | 1-degree GFS forecast grids interpolated in the browser [V18]; "up to 1 million wind particles at 60fps" [V19]; deck.gl-community ParticleLayer on WebGL2 transform feedback or WebGPU compute, experimental [V20] | Data-driven effect |
| ParaView | File post-processing; Catalyst adds in-situ view and steering [V22*] | Replay / in-situ |

Windy was not checked. No surveyed visualization client solves fluid equations; per-frame solvers exist only in VFX tooling and the PhysX/Flow/Newton stack.

## 2. Rust crates (late 2026)

| Crate | Version (date) | License | Bevy | WASM | Status |
|---|---|---|---|---|---|
| rapier3d | 0.36.1 (2026-10-10) | Apache-2.0 | no (bevy_rapier3d is separate) | yes | CPU only; 0.36.0 added soft bodies and C bindings [V25] |
| parry3d | 0.31.1 (2026-09-18) | Apache-2.0 | no | yes | collision queries |
| avian3d | 0.8.0 (2026-10-20) | MIT/Apache | required: bevy 0.20 is non-optional [V26] | via Bevy | replaces deprecated bevy_xpbd_3d 0.5.0 |
| salva3d | 0.11.0 (2026-11-01) | Apache-2.0 | no | yes | CPU SPH; two releases since 2024-02, the latest a dependency bump [V27] |
| nexus3d | 0.7.0 (2026-10-11) | MIT/Apache | no | yes, not Safari | GPU rigid bodies and sparse-grid MPM in rust-gpu shaders; "under heavy development" [V28] |
| wgcore, wgebra, wgparry3d, wgrapier3d | 0.2.x (2024-11-24) | MIT/Apache | no | yes | superseded by Nexus [V30]; wgsparkl never published; slosh3d 0.10.0 (2026-11-02) is MPM in Slang |
| rolt, joltc-sys | 0.3.1+Jolt-5.0.0 (2024-05-19) | MIT/Apache | no | [U] | "early work in progress"; Jolt C++ is 5.7.0 [V31] |
| physx, physx-sys | 0.19.0, 0.11.5 (2023-10-11) | MIT/Apache | no | no | repo archived [V32] |
| fmi | 0.8.0 (2026-07-28) | MIT/Apache | no | no [D]: loads FMU binaries via libloading | FMI 2.0/3.0 import, model exchange and co-simulation [V33]; the standard is at 3.0.2 [V59]. fmi-sim 0.7.0 is "work-in-progress"; fmu-runner 0.4.4 is FMI 2.0 only |

Rapier determinism [V24]: deterministic on one machine and build by default. Cross-platform needs `enhanced-determinism` (excludes `simd8`, allows `parallel`) and IEEE 754 targets, WASM included. Snapshots from 0.35 do not load in 0.36 [V25].

Nexus vendor numbers [V29]: 505K bodies at about 14 ms/frame on an RTX 5080; MPM coupling is one-way (bodies push particles).

## 3. Methods within a wgpu/WebGPU budget

WebGPU default limits (CR Draft 2026-11-16) [V34]: 3D texture side 2048, storage-buffer binding 128 MiB, buffer 256 MiB, 8 storage buffers and 4 storage textures per stage. wgpu 31.0.1 (2026-12-05): conservative rasterization (Vulkan only) and f64 are native-only; `shader-f16` and `float32-filterable` are optional on the web [V36]. Browsers [V35]: Chrome 113+ (Windows/macOS; Linux only Intel Gen12+ and NVIDIA on Wayland), Firefox 141 (Windows) and 147 (Apple Silicon macOS), Nightly only on Linux; Safari 26. [D]: a 256^3 grid is 64 MiB per f32 channel; four channels exceed one default binding.

| Method | Verified reference point | Estimate, mid-range GPU, 60 Hz |
|---|---|---|
| Shallow water, virtual pipes | lisyarus/webgpu-shallow-water: four buffers per NxN grid, default 256^2, wgpu-native [V37*]. Chentanez and Mueller 2010 add spray particles [V38*] | [D] 1024^2 to 2048^2 |
| Stable fluids (Stam 1999 [U, memory]) | Flow uses it [V3]. GPU Gems 3: fire with 20 Jacobi pressure iterations [V60]. Room-airflow variant: about 50x faster than CFD, less accurate [V39*] | [U, my estimate] 64^3 to 128^3 |
| MLS-MPM, FLIP/APIC | WebGPU-Ocean: about 100k particles on integrated graphics, 300k on "decent GPUs"; scatter uses atomicAdd on fixed point because atomics are 32-bit integers [V40*] | 100k-300k particles |
| SPH, position-based fluids | PBF: 128k particles in 10 ms/frame, 2013 GPU [V41*]. WebGPU-Ocean's SPH stopped at 30k on integrated graphics [V40*] | about 100k |
| Lattice Boltzmann D3Q19 | FluidX3D 3.9 (OpenCL, whole GPU): 55 bytes/cell; 3,124 MLUPs/s on RTX 4060, 4,070 on RTX 3060; licence forbids commercial use [V42]. WebGPU: slowernet/cells, 192x96x96, about 1,400 MLUPS on Apple M5 (README claim) [V43*] | [D] 13M cells at one step per frame on 25% of an RTX 4060 |
| FFT ocean, Gerstner | Noniv/web-ocean: six 256^2 FFT cascades in WebGPU compute [V44*] | low cost; ignores obstacles |
| Mass-consistent wind | QES-Winds: Poisson solve by red-black SOR on GPU; 10 km^2 at 1-3 m in under 1 min [V45*]. WindNinja 4.0.0: mass-only solve 10-35 s on a laptop, 1-3 h with its OpenFOAM momentum solver [V46*] | [D, linear scaling] 256x256x64 in seconds; solve on input change |
| Curl noise (Bridson 2007 [U, memory]) | - | analytic per sample |
| Particle advection | 1M particles at 60 fps in WebGL [V19]; deck.gl WebGPU path with a slider to 1M [V21*] | 1M and up |

Read first: [37], [40], [43], [20].

## 4. Coupling to the framework

- Obstacles. No conservative rasterization in browsers [V36]: voxelize in a compute pass (FluidX3D has a `voxelize_mesh` kernel [V42]) or on CPU with parry3d or mesh_to_sdf 0.4.0 (2024-09-17). Distance field by jump flooding: log2(n) rounds [V47*], 8 at 256^3. Factory geometry is static: bake once per domain, cache by content hash, re-voxelize only tagged movers.
- Inputs. One parameter block per solver, written before each step from bound signals: inlet velocity, wind direction and speed, water level or source rate, valve fraction.
- Outputs. A compute pass samples probe points into one small buffer, read back asynchronously with a few frames of latency [U, not measured]. Publish probes with simulation time.
- Scheduling. Fixed dt with an accumulator, capped sub-steps and render interpolation [V48*]; a rate per solver. Time scale changes the accumulated time, not dt, so stability limits hold.
- Replay. Rapier is bit-reproducible under the rules above. Do not assume that for WGSL compute across GPU vendors [U, general knowledge]; record inputs and periodic field checkpoints.

## 5. Importing results as fields

| Format | Crate, version (date) | Notes |
|---|---|---|
| OpenVDB | vdb-rs 0.6.0 (2024-01-04), MIT | read-only, no point grids; depends on blosc-src (C), so a wasm32 build is doubtful [D] [V49] |
| NanoVDB | nanovdb-rs 0.0.7 (2026-08-30), MPL-2.0 | FloatGrid only, no Vec3f, no BLOSC [V50]. Upstream PNanoVDB.h targets C99/GLSL/HLSL, not WGSL [V51] |
| VTK legacy, XML | vtkio: stable 0.6.3 (2021-03-14), 0.7.0-rc2 (2026-03-21) | default `compression` feature pulls xz2 (C); master depends on a git fork of quick-xml [V52] |
| NetCDF | netcdf 0.12.1 (2026-07-26) | binds netcdf-c, native only [V53]; netcdf-reader 0.13.0 (2026-11-11) is pure Rust and young [V54] |
| GRIB | grib 0.21.0 (2026-11-16) | pure Rust GRIB2 with a browser demo [V55] |
| Zarr | zarrs 0.23.14 (2026-08-14) | V3 and a V2 subset; wasm32 with `--no-default-features` [V56] |
| CGNS, EnSight, OpenFOAM | none established | cgns-sys 0.2.1 (2020); paraviz-io 0.3.4 (2026-12-04, 34 downloads) is untested |
| USD | openusd 0.9.0 (2026-11-20), MIT | no C++; schema features include `physics` and `vol` [V57]. UsdVol fields point to OpenVDB assets [V58] |

For CFD output, convert offline with ParaView/VTK to VTK image data, VDB or Zarr.

## 6. Field data model and display cost

A field is: element type (scalar, vec2, vec3; f32 or f16), storage, time, provenance.

- Storage: Grid2D (height-field, wind slice); dense Grid3D; Sparse (VDB-like bricks, later); Particles; MeshAttribute (per-vertex values on scene geometry, the iTwin and VTK case).
- Time: static; sampled sequence with two resident frames and interpolation; live (solver-owned, double-buffered).
- Provenance: procedural, in-house solver, imported result or external model; plus units.

| Display | GPU cost (my estimates) |
|---|---|
| Mesh attribute colour map | a vertex attribute |
| Slice plane | one filtered 3D sample per covered pixel |
| Particles, streaklets | N sprites plus one field sample per particle per step |
| Streamlines | seeds x steps samples in compute; recompute only when the field changes |
| Height-field surface | one sample per grid vertex |
| Isosurface | ray-march, or marching cubes in compute with prefix-sum compaction |
| Volume ray-march | 8.3M px x 64 steps = 0.53G samples per frame at 4K; render at quarter resolution |

## Recommendation

Version 1 includes:

1. Fields: Grid2D, dense Grid3D, Particles, MeshAttribute. Displays: colour map, slice, particles, height-field surface, quarter-resolution ray-march.
2. In-house WGSL compute solvers inside WebGPU default limits: (a) particle advection through any vector field; (b) wind as uniform flow plus curl noise deflected by the obstacle distance field, then a mass-consistent projection on at most 256x256x64, re-solved when a bound signal changes; (c) virtual-pipes shallow water up to 1024^2 for spills, channels and tank levels; (d) stable-fluids smoke or heat plume up to 128^3, behind a flag.
3. Rigid bodies: rapier3d and parry3d with `enhanced-determinism`. Only parts tagged in the scene file get colliders; signal-driven machinery is kinematic.
4. Scheduler: fixed step, per-solver rate, pause, single-step, time scale, checkpoints.
5. Import: vtkio and zarrs on both targets; vdb-rs and fmi as native-only features of the runtime binary, which serves converted chunks to browser clients through the data API.

Excluded: FLIP/MPM/SPH liquids, lattice Boltzmann, soft bodies, two-way fluid-body coupling, sparse GPU volumes, GRIB/NetCDF (no geospatial requirement yet), Avian (Bevy), Jolt and PhysX bindings, Nexus (revisit when it runs on Safari and its API settles).

Plug-in interface: one trait, three adapters. The scene file declares each solver instance, domain box, resolution, rate, and its signal-to-parameter and probe-to-signal bindings.

```rust
trait Solver {
    fn describe(&self) -> SolverDesc; // parameters, input fields, output fields, probes
    fn step(&mut self, ctx: &mut StepCtx, dt: f32);
    fn checkpoint(&self) -> Vec<u8>;
    fn restore(&mut self, bytes: &[u8]);
}
```

Adapters: GPU (a compute pass graph, in-house or user WGSL); CPU (Rapier or user Rust); External (FMU co-simulation on native, or any process that reads parameters and writes field chunks over the data API).

```mermaid
flowchart LR
  S[Signals in] --> P[Solver parameters]
  G[Scene geometry] --> B[Voxel and SDF bake]
  P --> ST[Solver step, fixed dt]
  B --> ST
  X[Imported or external fields] --> F[Fields]
  ST --> F
  F --> D[Display operators]
  F --> PR[Probes]
  PR --> O[Signals out]
```

Main risk: misread output and scope growth. A wind field driven by live signals looks like a prediction. Mitigation: provenance and units on every field, shown wherever it is displayed; imported results and external models for anything that must be accurate.

Second risk: no measured wgpu numbers. Every throughput figure above comes from OpenCL, CUDA, other hardware or a README, and solvers share the GPU with a renderer targeting 60 fps at 4K. Give solvers a per-frame millisecond budget with step skipping, and measure (b) and (c) on a mid-range GPU, native and in Chrome, before fixing grid sizes.

## Open questions

- Measured cost, next to the renderer, of the wind projection, 1024^2 shallow water, 1M particles and a quarter-resolution ray-march at 4K.
- Collider count for the factory scene. I found no Rapier figures near 1M static colliders; the plan assumes a tagged subset.
- Is a browser session a client of the native runtime or standalone? This decides where vdb-rs, fmi and netcdf can run.
- Which tools produce the results to import (Fluent, OpenFOAM, STAR-CCM+)? This decides between an EnSight/CGNS reader and offline conversion.
- ROM or surrogate inference (ONNX) in the client: not researched.
- Not verified: Unity's FFT basis, the Niagara liquid method, Windy internals, WASM builds of rolt and slosh, wgpu read-back latency, cross-vendor reproducibility of WGSL compute, the stable-fluids grid estimate.

## Sources

- [1] https://docs.omniverse.nvidia.com/kit/docs/omni_physics/latest/dev_guide/particles/particles.html
- [2] https://github.com/NVIDIA-Omniverse/PhysX/releases
- [3] https://docs.omniverse.nvidia.com/extensions/latest/ext_fluid-dynamics/understanding.html
- [4] https://github.com/NVIDIA/warp
- [5] https://github.com/newton-physics/newton
- [6] https://newton-physics.github.io/newton/latest/solvers/index.html
- [7] https://github.com/NVIDIA/physicsnemo
- [8] https://developer.nvidia.com/blog/rapidly-create-real-time-physics-digital-twins-with-nvidia-omniverse-blueprints/
- [9] https://docs.omniverse.nvidia.com/guide-kit-cae/latest/v3/importing-data.html
- [10] https://docs.unity3d.com/Packages/com.unity.render-pipelines.high-definition@17.7/manual/water-water-system-simulation.html
- [11] https://dev.epicgames.com/documentation/unreal-engine/simulating-waves-using-the-water-waves-asset-in-unreal-engine
- [12] https://dev.epicgames.com/documentation/unreal-engine/niagara-fluids-reference-in-unreal-engine
- [13] https://cesium.com/learn/cesiumjs/ref-doc/VoxelPrimitive.html
- [14] https://cesium.com/blog/2019/04/29/gpu-powered-wind/
- [15] https://www.itwinjs.org/learning/geometry/polyfaceauxdata/
- [16] https://ansyshelp.ansys.com/public/Views/Secured/Electronics/v252/en/Subsystems/TwinBuilder/Content/TwinBuilderCoupling.htm
- [17] https://www.siemens.com/en-us/products/simcenter/integration-solutions/reduced-order-modeling/
- [18] https://github.com/cambecc/earth
- [19] https://github.com/mapbox/webgl-wind
- [20] https://visgl.github.io/deck.gl-community/docs/modules/geo-layers/api-reference/particle-layer
- [21] https://visgl.github.io/deck.gl-community/docs/modules/geo-layers/developer-guide/wind-showcase
- [22] https://docs.paraview.org/en/latest/Catalyst/introduction.html
- [23] https://crates.io/api/v1/crates/rapier3d (same endpoint per crate)
- [24] https://rapier.rs/docs/user_guides/rust/determinism/
- [25] https://github.com/dimforge/rapier/blob/master/CHANGELOG.md
- [26] https://github.com/avianphysics/avian/blob/main/crates/avian3d/Cargo.toml
- [27] https://github.com/dimforge/salva
- [28] https://github.com/dimforge/nexus
- [29] https://dimforge.com/blog/2026/10/25/dimforge-Q3-technical-report
- [30] https://dimforge.com/blog/2026/07/01/dimforge-Q2-technical-report
- [31] https://github.com/SecondHalfGames/jolt-rust
- [32] https://github.com/EmbarkStudios/physx-rs
- [33] https://github.com/jondo2010/rust-fmi
- [34] https://www.w3.org/TR/webgpu/
- [35] https://github.com/gpuweb/gpuweb/wiki/Implementation-Status
- [36] https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-types/src/features.rs
- [37] https://github.com/lisyarus/webgpu-shallow-water
- [38] https://matthias-research.github.io/pages/publications/hfFluid.pdf
- [39] https://doi.org/10.1111/j.1600-0668.2008.00559.x
- [40] https://github.com/matsuoka-601/WebGPU-Ocean
- [41] https://dl.acm.org/doi/pdf/10.1145/2461912.2461984
- [42] https://github.com/ProjectPhysX/FluidX3D
- [43] https://github.com/slowernet/cells
- [44] https://github.com/Noniv/web-ocean
- [45] https://gibbs.science/publications/2021/bozorgmehr-etal-2021.pdf
- [46] https://ninjastorm.firelab.org/windninja/howdoes/solvers.html and https://firelab.github.io/windninja/pdf/WindNinja_tutorial1.pdf
- [47] https://www.comp.nus.edu.sg/~tants/jfa/i3d06.pdf
- [48] https://gafferongames.com/post/fix_your_timestep/
- [49] https://github.com/Traverse-Research/vdb-rs
- [50] https://github.com/ototoi/nanovdb-rs
- [51] https://github.com/AcademySoftwareFoundation/openvdb/blob/master/nanovdb/nanovdb/PNanoVDB.h
- [52] https://github.com/elrnv/vtkio
- [53] https://github.com/georust/netcdf
- [54] https://github.com/roteiro-gis/netcdf-rust
- [55] https://github.com/noritada/grib-rs
- [56] https://github.com/zarrs/zarrs/blob/main/zarrs/src/lib.rs
- [57] https://github.com/mxpv/openusd
- [58] https://openusd.org/release/api/usd_vol_page_front.html
- [59] https://github.com/modelica/fmi-standard/releases
- [60] https://developer.nvidia.com/gpugems/gpugems3/part-v-physics-simulation/chapter-30-real-time-simulation-and-rendering-3d-fluids

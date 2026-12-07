# bench-g1 - Gate G1: cluster draw prototype and Bevy baseline

Gate G1 decides design choice 1 (custom wgpu renderer instead of Bevy) and choice 3 (cluster vertex pulling with a visibility buffer). See `design.md`.

## Method

Both benchmarks render the scene from `dt-scenegen` (seed 1, variety 8) and walk the same five views through `g1-common::ViewRunner`. Each view gets 120 warmup frames, 300 measured frames (60/120 in the runs below) and one screenshot frame. Window 1920x1080, no vsync, frames driven in a busy loop.

- GPU time: timestamp queries around each pass, p50 over the measured frames. `cluster` total runs from the first pass start to the last pass end. `bevy` total sums Bevy's top-level `RenderDiagnosticsPlugin` spans.
- Frame time: wall-clock time between consecutive frames, p50.
- Runs where `work_overflow` or `cluster_overflow` is non-zero are invalid (dropped geometry).

```mermaid
flowchart LR
  I[instances] -->|cull_instances: frustum, min_px, LOD pick| W[work list: instance, cluster]
  W -->|cull_clusters: frustum| B[4 lists by cluster size 16/32/64/128]
  B -->|write_draws| D[4 indirect draws]
  D -->|geometry pass| V[visibility buffer: entry, triangle]
  V -->|shade pass| S[swapchain]
```

`bevy` is stock Bevy 0.20.1: GPU preprocessing and indirect draws, 16 shared `StandardMaterial`s, one directional light without shadows, MSAA and tonemapping off, no LOD. `bevy-occl` adds the depth prepass and two-phase occlusion culling.

Commands:

```sh
make g1-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60 --occlusion"
make g1-summary
```

## Results: Radeon 780M (RADV, Vulkan), native

The 10k cluster row and all Bevy rows use 60 to 120 measured frames. Times in ms, p50.

| parts | view | cluster GPU | Bevy GPU | Bevy + occlusion GPU | cluster frame | Bevy frame | Bevy + occlusion frame |
|---:|---|---:|---:|---:|---:|---:|---:|
| 10,000 | overview | 0.33 | 0.93 | 1.66 | 0.40 | 1.81 | 2.84 |
| 10,000 | aisle | 0.61 | 1.06 | 1.50 | 0.66 | 1.74 | 2.97 |
| 10,000 | closeup | 0.78 | 1.01 | 1.48 | 0.83 | 1.68 | 3.07 |
| 10,000 | mezzanine | 0.40 | 0.97 | 1.69 | 0.45 | 1.61 | 2.95 |
| 10,000 | flythrough | 0.48 | 1.02 | 1.88 | 0.54 | 1.69 | 3.27 |
| 100,000 | overview | 1.00 | 5.55 | 11.3 | 1.05 | 6.21 | 12.9 |
| 100,000 | aisle | 1.19 | 3.23 | 4.15 | 1.25 | 3.75 | 5.97 |
| 100,000 | closeup | 1.15 | 2.30 | 3.24 | 1.21 | 3.03 | 5.13 |
| 100,000 | mezzanine | 1.23 | 3.47 | 5.94 | 1.31 | 4.03 | 8.17 |
| 100,000 | flythrough | 1.15 | 3.24 | 5.52 | 1.22 | 4.12 | 7.43 |
| 1,000,000 | overview | 5.08 | 52.1 | 104.1 | 5.60 | 54.8 | 108.5 |
| 1,000,000 | aisle | 3.91 | 15.9 | 19.7 | 4.28 | 16.8 | 22.1 |
| 1,000,000 | closeup | 3.66 | 12.1 | 16.7 | 4.03 | 13.9 | 19.2 |
| 1,000,000 | mezzanine | 4.00 | 16.4 | 27.2 | 4.39 | 17.4 | 29.8 |
| 1,000,000 | flythrough | 3.86 | 16.3 | 26.0 | 4.34 | 18.2 | 28.4 |

Cluster renderer at 1M parts:

| view | visible instances | clusters drawn | LOD triangles | triangle slots | cull ms | geometry ms | shade ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| overview | 253,332 | 253,332 | 1,566,998 | 4,120,864 | 2.50 | 2.18 | 0.37 |
| aisle | 124,264 | 124,272 | 864,453 | 2,135,520 | 2.00 | 1.63 | 0.25 |
| closeup | 91,460 | 91,496 | 663,241 | 1,602,848 | 1.87 | 1.47 | 0.27 |
| mezzanine | 120,746 | 120,754 | 835,446 | 2,072,288 | 1.97 | 1.65 | 0.33 |
| flythrough | 253,332 | 253,332 | 1,566,998 | 4,120,864 | 1.99 | 1.58 | 0.30 |

Bevy passes at 1M parts, ms:

| bench | view | early_mesh_preprocessing | early prepass | late_mesh_preprocessing | main_opaque_pass_3d | total |
|---|---|---:|---:|---:|---:|---:|
| bevy | overview | 26.3 | - | - | 25.0 | 52.1 |
| bevy | aisle | 6.85 | - | - | 8.43 | 15.9 |
| bevy-occl | overview | 54.8 | 22.6 | 0.23 | 24.8 | 104.1 |
| bevy-occl | aisle | 8.46 | 1.08 | 8.04 | 1.22 | 19.7 |

## Findings

- At 1M parts the cluster prototype holds 3.7 to 5.1 ms GPU in every view; Bevy needs 12 to 52 ms.
- The comparison is not like for like. The prototype picks a LOD per instance (1 px error) and skips parts under 1 px, so the overview draws 1.57M triangles; Bevy draws every instance in the frustum at full detail (up to 112M triangles). The gap measures LOD and small-part culling as much as the draw scheme.
- Bevy's `early_mesh_preprocessing` (per-instance GPU culling and transform upload) costs 26 ms for 1M instances in the overview, as much as its opaque pass.
- Bevy occlusion culling cuts the aisle opaque pass from 8.4 to 1.2 ms but adds a late preprocessing pass of the same cost as the early one, so the total rises in every view.
- Cluster padding: the overview draws 4.12M triangle slots for 1.57M real triangles (2.6x). Coarse LODs of the generated meshes give clusters far below 16 triangles.
- The cluster cull (instance plus cluster pass) is the largest cluster cost at 1M parts: 1.9 to 2.5 ms.

## Not measured yet

- Choice 3 comparator: looped indirect draws (one indirect draw per mesh LOD) with the same culling and LOD selection. Without it, these runs do not decide choice 3.
- Chrome (WebGPU) runs of both benchmarks. Choice 1 reverses if Bevy holds 16.6 ms on this scene in Chrome.
- The RTX 3060 reference machine.

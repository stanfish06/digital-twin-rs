# bench-g1 - Gate G1: cluster draw prototype and Bevy baseline

Gate G1 decides design choice 1 (custom wgpu renderer instead of Bevy) and choice 3 (cluster vertex pulling with a visibility buffer). See `design.md`.

## Method

All benchmarks render the scene from `dt-scenegen` (seed 1, variety 8) and walk the same five views through `g1-common::ViewRunner`. Each view gets 120 warmup frames, 300 measured frames (60/120 in the runs below) and one screenshot frame. Window 1920x1080, no vsync, frames driven in a busy loop.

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

`looped` (`bench-cluster --draw looped`) is the choice 3 comparator. It uses the same instance selection (frustum, small-part cull, LOD pick), then groups visible instances by mesh LOD and draws each LOD with one `draw_indexed_indirect` from a vertex and index buffer. The CPU issues one draw per LOD every frame, including LODs with no visible instance. Its geometry pass writes (instance entry, octahedral face normal) instead of (cluster entry, triangle), and the shade pass lights the same way. Screenshots of the two modes differ by at most 1 of 255 levels per channel.

```mermaid
flowchart LR
  I[instances] -->|count_lods: same selection, atomic count per LOD| C[per-LOD counts]
  C -->|prefix_lods: one workgroup scan| A[draw args: instance_count, first_instance]
  I -->|scatter_lods| L[instance ids grouped by LOD]
  A -->|one draw_indexed_indirect per LOD| V[visibility buffer: entry, normal]
  L --> V
  V -->|shade pass| S[swapchain]
```

`bevy` is stock Bevy 0.20.1: GPU preprocessing and indirect draws, 16 shared `StandardMaterial`s, one directional light without shadows, MSAA and tonemapping off, no LOD. `bevy-occl` adds the depth prepass and two-phase occlusion culling.

Commands:

```sh
make g1-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-looped PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60 --occlusion"
make g1-summary
# mesh-count sweep at 1M parts
make g1-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60 --variety 512 --out bench/results/variety/cluster-1000000-v512.json"
make g1-looped PARTS=1000000 ARGS="--frames 120 --warmup 60 --variety 512 --out bench/results/variety/looped-1000000-v512.json"
```

## Results: Radeon 780M (RADV, Vulkan), native

All runs use 120 measured frames. `cluster` and `looped` ran back to back; the Bevy columns come from an earlier session. Times in ms, p50.

| parts | view | cluster GPU | looped GPU | Bevy GPU | Bevy + occlusion GPU | cluster frame | looped frame | Bevy frame | Bevy + occlusion frame |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 | overview | 0.43 | 0.43 | 0.93 | 1.66 | 0.48 | 0.52 | 1.81 | 2.84 |
| 10,000 | aisle | 0.77 | 0.72 | 1.06 | 1.50 | 0.86 | 0.72 | 1.74 | 2.97 |
| 10,000 | closeup | 0.90 | 1.02 | 1.01 | 1.48 | 0.95 | 1.03 | 1.68 | 3.07 |
| 10,000 | mezzanine | 0.46 | 0.48 | 0.97 | 1.69 | 0.50 | 0.51 | 1.61 | 2.95 |
| 10,000 | flythrough | 0.54 | 0.53 | 1.02 | 1.88 | 0.58 | 0.56 | 1.69 | 3.27 |
| 100,000 | overview | 1.15 | 1.02 | 5.55 | 11.3 | 1.22 | 1.09 | 6.21 | 12.9 |
| 100,000 | aisle | 1.34 | 1.36 | 3.23 | 4.15 | 1.51 | 1.67 | 3.75 | 5.97 |
| 100,000 | closeup | 1.40 | 1.47 | 2.30 | 3.24 | 1.45 | 1.55 | 3.03 | 5.13 |
| 100,000 | mezzanine | 1.40 | 1.41 | 3.47 | 5.94 | 1.44 | 1.44 | 4.03 | 8.17 |
| 100,000 | flythrough | 1.26 | 1.24 | 3.24 | 5.52 | 1.33 | 1.29 | 4.12 | 7.43 |
| 1,000,000 | overview | 5.46 | 5.08 | 52.1 | 104.1 | 6.04 | 6.21 | 54.8 | 108.5 |
| 1,000,000 | aisle | 4.53 | 4.15 | 15.9 | 19.7 | 4.95 | 4.45 | 16.8 | 22.1 |
| 1,000,000 | closeup | 4.77 | 4.26 | 12.1 | 16.7 | 5.50 | 4.62 | 13.9 | 19.2 |
| 1,000,000 | mezzanine | 4.31 | 4.29 | 16.4 | 27.2 | 4.74 | 4.72 | 17.4 | 29.8 |
| 1,000,000 | flythrough | 4.44 | 4.14 | 16.3 | 26.0 | 4.99 | 4.70 | 18.2 | 28.4 |

Choice 3 at 1M parts by unique mesh count (`--variety`): 8 gives 153 meshes and 539 LOD draws, 64 gives 816 meshes and 2,460 draws, 512 gives 3,111 meshes and 9,185 draws. GPU ms, p50.

| variety | view | cull cluster | cull looped | geometry cluster | geometry looped | total cluster | total looped | frame cluster | frame looped |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 8 | overview | 2.73 | 2.75 | 2.29 | 1.95 | 5.46 | 5.08 | 6.04 | 6.21 |
| 8 | aisle | 2.36 | 2.45 | 1.85 | 1.43 | 4.53 | 4.15 | 4.95 | 4.45 |
| 8 | closeup | 2.53 | 2.41 | 1.87 | 1.52 | 4.77 | 4.26 | 5.50 | 4.62 |
| 8 | mezzanine | 2.15 | 2.37 | 1.78 | 1.57 | 4.31 | 4.29 | 4.74 | 4.72 |
| 8 | flythrough | 2.29 | 2.37 | 1.77 | 1.42 | 4.44 | 4.14 | 4.99 | 4.70 |
| 64 | overview | 3.07 | 2.61 | 3.30 | 2.13 | 6.92 | 5.20 | 7.50 | 6.32 |
| 64 | aisle | 2.35 | 2.64 | 1.93 | 1.62 | 4.61 | 4.56 | 5.07 | 5.10 |
| 64 | closeup | 2.05 | 2.52 | 1.66 | 1.80 | 4.04 | 4.67 | 4.43 | 5.28 |
| 64 | mezzanine | 2.15 | 2.53 | 1.93 | 1.83 | 4.50 | 4.75 | 4.99 | 5.36 |
| 64 | flythrough | 2.21 | 2.56 | 1.79 | 1.70 | 4.29 | 4.71 | 4.94 | 5.58 |
| 512 | overview | 3.27 | 2.67 | 3.85 | 2.60 | 7.63 | 5.75 | 8.32 | 6.61 |
| 512 | aisle | 2.17 | 2.54 | 2.14 | 1.93 | 4.61 | 4.76 | 4.97 | 5.18 |
| 512 | closeup | 2.08 | 2.60 | 1.88 | 2.61 | 4.29 | 5.59 | 4.67 | 6.19 |
| 512 | mezzanine | 2.12 | 2.64 | 2.70 | 2.91 | 5.19 | 5.93 | 5.81 | 6.57 |
| 512 | flythrough | 2.26 | 2.66 | 2.59 | 2.58 | 5.12 | 5.65 | 5.89 | 6.33 |

Cluster renderer at 1M parts (counters do not depend on the run; pass times from the earlier session):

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

- At 1M parts the cluster prototype holds 4.3 to 5.5 ms GPU in every view; Bevy needs 12 to 52 ms.
- Choice 3: with the default scene (153 meshes), looped draws are as fast or faster in every view at 1M parts (4.1 to 5.1 ms against 4.3 to 5.5 ms). The cull cost is the same; the cluster geometry pass is 0.2 to 0.4 ms slower because of padding.
- With 3,111 meshes (9,185 LOD draws), clusters are faster in four of five views (aisle 4.61 against 4.76, closeup 4.29 against 5.59, mezzanine 5.19 against 5.93, flythrough 5.12 against 5.65). Looped stays faster in the overview (5.75 against 7.63), where the cluster geometry pass draws the most padding.
- The looped geometry cost grows with the number of draws, including empty ones; the cluster cost grows with padding slots. On the 780M (Vulkan) the crossover sits between about 800 and 3,000 unique meshes.
- The comparison is not like for like. The prototype picks a LOD per instance (1 px error) and skips parts under 1 px, so the overview draws 1.57M triangles; Bevy draws every instance in the frustum at full detail (up to 112M triangles). The gap measures LOD and small-part culling as much as the draw scheme.
- Bevy's `early_mesh_preprocessing` (per-instance GPU culling and transform upload) costs 26 ms for 1M instances in the overview, as much as its opaque pass.
- Bevy occlusion culling cuts the aisle opaque pass from 8.4 to 1.2 ms but adds a late preprocessing pass of the same cost as the early one, so the total rises in every view.
- Cluster padding: the overview draws 4.12M triangle slots for 1.57M real triangles (2.6x). Coarse LODs of the generated meshes give clusters far below 16 triangles.
- The cluster cull (instance plus cluster pass) is the largest cluster cost at 1M parts: 1.9 to 2.5 ms.

## Not measured yet

- Looped mode in Chrome. Dawn validates indirect draw arguments, and per-draw cost there can differ from native Vulkan.
- Chrome (WebGPU) runs of both benchmarks. Choice 1 reverses if Bevy holds 16.6 ms on this scene in Chrome.
- The RTX 3060 reference machine.

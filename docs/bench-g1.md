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

## Browser runs: Chromium (WebGPU on Vulkan), Radeon 780M

Both benchmarks build for wasm32 and run in the flake's Chromium. `g1-serve` serves `target/web`, opens the page with a separate profile, and receives the report and screenshots by POST.

```mermaid
sequenceDiagram
  participant M as make g1-web-*
  participant S as g1-serve
  participant B as Chromium page (wasm)
  M->>M: build wasm, wasm-bindgen; bench-cluster --export-scene
  M->>S: start with --open page?args=...
  S->>B: launch dt-browser with bench flags
  B->>S: GET page, wasm, scene file
  B->>S: POST /log, /results/<report and PNGs>
  B->>S: POST /done
  S->>B: close browser, exit
```

- bench-cluster loads the scene prepared natively (meshoptimizer does not build for wasm32). Bevy generates the scene in wasm.
- Chrome caps requestAnimationFrame at the display rate, also with `--disable-gpu-vsync --disable-frame-rate-limit` and under X11. Both benchmarks therefore run frames from `ControlFlow::Poll` (Bevy: `UpdateMode::reactive(0)`). bench-cluster keeps at most 2 frames in flight; Bevy has no such limit.
- `synced_frame_ms`: time between the GPU finishing the work submitted before the first measured frame and the GPU finishing the last measured frame, divided by the frame count. It holds when the CPU runs ahead of the GPU. Bevy exposes no pass timestamps on WebGPU, so this and `frame_ms` are its only metrics.
- `frame_ms` in the browser has 0.1 ms resolution (`performance.now` without cross-origin isolation).
- Screenshots match native: bench-cluster pixel-identical, Bevy visually the same.

```sh
make g1-web-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-web-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60 --draw looped"
make g1-web-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-web-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60 --occlusion"
```

Times in ms, p50 except `synced`. GPU total is the sum of pass timestamps (bench-cluster only).

| parts | view | cluster synced | looped synced | Bevy synced | Bevy + occlusion synced | cluster frame | looped frame | Bevy frame | Bevy + occlusion frame | cluster GPU | looped GPU |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 | overview | 1.91 | 1.97 | 4.53 | 5.30 | 1.20 | 1.50 | 4.50 | 5.20 | 0.75 | 0.76 |
| 10,000 | aisle | 1.97 | 2.00 | 4.28 | 5.05 | 2.70 | 2.60 | 4.30 | 5.00 | 1.04 | 1.03 |
| 10,000 | closeup | 2.04 | 2.17 | 4.20 | 4.82 | 2.90 | 2.90 | 4.10 | 4.60 | 1.21 | 1.32 |
| 10,000 | mezzanine | 1.74 | 2.06 | 4.24 | 4.92 | 1.50 | 1.40 | 4.30 | 4.90 | 0.79 | 0.81 |
| 10,000 | flythrough | 1.84 | 1.95 | 4.26 | 5.10 | 2.80 | 1.80 | 4.20 | 4.90 | 0.93 | 0.93 |
| 100,000 | overview | 2.48 | 2.41 | 11.6 | 12.4 | 3.00 | 3.00 | 11.3 | 12.2 | 1.42 | 1.30 |
| 100,000 | aisle | 2.73 | 2.64 | 9.46 | 10.5 | 3.00 | 3.10 | 8.90 | 9.90 | 1.70 | 1.64 |
| 100,000 | closeup | 2.60 | 2.81 | 9.02 | 9.74 | 3.00 | 3.10 | 8.20 | 8.80 | 1.59 | 1.75 |
| 100,000 | mezzanine | 2.51 | 2.55 | 11.3 | 12.7 | 3.00 | 3.10 | 9.00 | 9.90 | 1.66 | 1.68 |
| 100,000 | flythrough | 2.54 | 2.56 | 13.5 | 14.6 | 3.00 | 3.10 | 10.1 | 10.9 | 1.58 | 1.56 |
| 1,000,000 | overview | 7.46 | 5.98 | 79.0 | 84.5 | 7.10 | 5.90 | 76.2 | 80.7 | 5.49 | 4.47 |
| 1,000,000 | aisle | 5.80 | 5.73 | 71.4 | 75.0 | 5.60 | 5.60 | 50.3 | 51.9 | 4.33 | 4.19 |
| 1,000,000 | closeup | 5.72 | 6.05 | 52.1 | 55.0 | 5.40 | 5.70 | 47.0 | 48.2 | 4.11 | 4.36 |
| 1,000,000 | mezzanine | 6.06 | 6.05 | 186.6 | 199.0 | 5.80 | 5.80 | 49.8 | 51.3 | 4.41 | 4.41 |
| 1,000,000 | flythrough | 6.53 | 6.28 | 227.6 | 254.2 | 6.10 | 5.70 | 59.1 | 65.5 | 4.30 | 4.25 |

Bevy synced values for 1M mezzanine and flythrough (187 to 254 ms) are inflated by the GPU backlog of earlier views: Bevy runs ahead of the GPU without a limit, and the queued work slows later frames. Run alone (`--views mezzanine`), mezzanine measures 51 ms synced and 50 ms frame. Use the frame column for Bevy at 1M.

Choice 3 in the browser at 1M parts with 3,111 meshes (`--variety 512`, 9,185 LOD draws):

| view | geometry cluster | geometry looped | GPU total cluster | GPU total looped | synced cluster | synced looped |
|---|---:|---:|---:|---:|---:|---:|
| overview | 3.39 | 2.19 | 7.04 | 5.30 | 8.89 | 7.13 |
| aisle | 1.98 | 1.75 | 4.69 | 4.80 | 6.27 | 6.59 |
| closeup | 1.76 | 2.39 | 4.34 | 5.50 | 5.97 | 7.26 |
| mezzanine | 2.55 | 2.63 | 5.25 | 5.73 | 7.18 | 7.96 |
| flythrough | 2.38 | 2.26 | 5.26 | 5.37 | 7.55 | 7.50 |

Browser findings:

- Choice 1: Bevy holds 16.6 ms in Chrome at 10k parts (4.1 to 5.3 ms) and 100k parts (8.2 to 14.6 ms), but not at 1M (47 to 81 ms frame time in every view). Occlusion culling is slower in every row. The cluster prototype holds 5.7 to 7.5 ms at 1M.
- For the cluster prototype Chrome adds about 1.2 ms per frame over native at 10k parts (synced 1.7 to 2.0 ms against native frame 0.5 to 1.0 ms) and 1 to 1.5 ms at 1M parts.
- Choice 3 in Chrome follows native: with 153 meshes at 1M parts, looped is equal or faster except in closeup; with 3,111 meshes clusters win in aisle, closeup and mezzanine, looped wins the overview. Per-draw cost in Chrome is not larger than in native Vulkan at 9,185 draws.

## Not measured yet

- The RTX 3060 reference machine.

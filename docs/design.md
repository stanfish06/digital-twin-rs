# Design choices

Each choice states what was chosen, the facts behind it, what it costs, and what would reverse it. Version numbers, measurements and source links are in `research/`. Nothing in this document has been measured on target hardware unless it says so.

## Scope

**Required.**

- Load existing CAD models and keep the part structure.
- Draw text, panels and dashboards on screen and in the 3D scene.
- Render meshes, point clouds and Gaussian splats in one scene.
- Expose API endpoints that take in data and signals, map them to scene and UI elements, and send out UI events.
- Include a simple physics engine for wind, water and similar effects.

**Decided.**

- Targets are native desktop (Vulkan, Metal, DX12) and browser (wasm32 + WebGPU).
- The framework ships as library crates plus a runtime binary driven by a scene file.
- First CAD sources are STEP and IGES, IFC, and tessellated formats (glTF, USD, FBX, OBJ).
- The first twin is a factory or production line: thousands to about 1M parts, live PLC and sensor signals, local coordinates.
- The performance target is 60 fps at 4K (3840x2160) for that scene.
- Team size is not fixed. The work has to split across any number of people (see Parallel work).

**Assumed, not confirmed.**

- The reference GPU is an NVIDIA RTX 3060 Laptop with 6 GB of memory, the card available for testing.
- Point clouds up to about 1B points and splat sets of a few million splats as context for the CAD model.
- 10k to 1M signals at 1 Hz to 1 kHz.
- "Simple physics" means signal-driven fields for visualization and what-if exploration, not certified analysis.

**Out of the first version.** WebGL2, geospatial reference systems and terrain, shadows, a scene editor, CAD import inside the browser, 3D free-surface liquids, XR, server-side pixel streaming.

## Decisions

| # | Choice | Research note |
|---|---|---|
| 1 | Custom renderer on wgpu, not Bevy | `renderer-core.md` |
| 2 | One render path on WebGPU core, native fast paths added on top, no WebGL2 | `renderer-core.md` |
| 3 | Cluster vertex pulling with one indirect draw per bucket, and a visibility buffer | `renderer-core.md` |
| 4 | The wgpu version follows the slowest UI dependency | `ui-layer.md` |
| 5 | Dense scene tables, no ECS | `data-api.md` |
| 6 | Offline converter, packs at runtime, CAD kernel outside the runtime | `io-cad-ingest.md` |
| 7 | Part identity synthesized by the converter, with a rebind report | `io-cad-ingest.md` |
| 8 | COPC point streaming, one hardware-raster point path first | `renderer-pointcloud-splat.md` |
| 9 | Splat passes written in-house as sorted quads | `renderer-pointcloud-splat.md` |
| 10 | Own retained UI layer on taffy, parley and vello_gpu | `ui-layer.md` |
| 11 | The scene file is the control-plane document | `data-api.md` |
| 12 | REST control plane, WebSocket data plane with Arrow IPC batches | `data-api.md` |
| 13 | Protocol adapters run only in the native runtime | `data-api.md` |
| 14 | Latest-value signal table with a dirty list, history on request | `data-api.md` |
| 15 | Bindings are declarative mappings compiled to columnar kernels | `data-api.md` |
| 16 | Events through a bus with bounded queues, write-back off by default | `data-api.md` |
| 17 | Simulation as fields plus fixed-step solvers, rapier3d for rigid bodies | `sim-physics.md` |
| 18 | Browser build runs on one wasm32 thread plus workers | `renderer-core.md` |

### 1. Custom renderer on wgpu, not Bevy

- In wgpu 31.0.1 the browser backend runs `multi_draw_indirect` as a CPU loop of single draws. Indirect count, binding arrays and immediates panic there.
- Bevy 0.20.1 turns on GPU culling only when the adapter reports `INDIRECT_FIRST_INSTANCE` and `IMMEDIATES`. The browser backend does not report immediates, so Bevy in a browser falls back to a mode without GPU frustum or occlusion culling. This comes from reading the source, not from running it.
- Bevy meshlets work on Vulkan and Metal only.
- Bevy's published figures on a mobile RTX 4090: 1.6M cubes all visible take 41.2 ms, and 18.77 ms with 116k in view.
- `bevy_render` depends on `bevy_app`, `bevy_ecs`, `bevy_asset`, `bevy_window` and about 20 more Bevy crates. Each Bevy release, every 3.5 to 5 months, lists 64 to 117 migration items.
- ID picking, section caps, ghosting and f64 transforms are not in Bevy upstream and need custom passes on either route.

Cost: materials, lighting, asset loading and a test matrix over three native backends and three browser engines, all of which Bevy has. Bevy has production users in this field (Foresight Spatial Labs, Nominal) and is the faster route to a first demo.

Reverse if: gate G1 shows Bevy holding 16.6 ms on the benchmark scene in Chrome, or the browser target is limited to small scenes.

### 2. One render path on WebGPU core, no WebGL2

- wgpu's WebGL2 limits set storage buffers and compute to zero, so WebGL2 needs a second, CPU-driven renderer.
- WebGPU covers 86.7% of global browser usage, plus 3.3% partial (caniuse).
- Gaps: Firefox stable has no WebGPU on Linux. Chrome on Linux enables it by default only on Intel Gen12+ and NVIDIA GPUs.

Cost: users in those gaps get no browser view. A native fast path is added only after a measurement shows a gain on a named scene.

### 3. Cluster vertex pulling and a visibility buffer

- Because browser multi-draw is a CPU loop, the draw-call count must not grow with the part count.
- Fixed-size clusters let one indirect draw cover every visible cluster of a bucket.
- A visibility buffer gives picking, selection masks and edge lines from the same two u32 per pixel, and shades each pixel once.
- The research found per-cluster culling running in a browser (nanite-webgpu) but no shipped wgpu project using this draw scheme.

Cost: short clusters pad with degenerate triangles, MSAA is unavailable, and materials must shade from IDs. Reverse if: the G1 prototype costs more than looped indirect draws at the target part count.

### 4. The wgpu version follows the slowest UI dependency

vello_gpu 0.5.0 and egui-wgpu 0.38.0 require wgpu 30. wgpu 31.0.1 was released on 2026-12-05. wgpu ships a breaking release every 3 to 5 months. Start on wgpu 30 and move when vello_gpu does.

### 5. Dense scene tables, no ECS

- Per-instance state has to mirror into GPU storage buffers by range.
- Bevy ECS change detection compares ticks per component, so finding changes scans every component unless a separate dirty list exists.
- An ECS in the public API ties users to its release cycle.

Cost: users cannot attach arbitrary components. They extend through the traits listed in `architecture.md`. Reverse if: user-defined per-node data and systems become a requirement.

### 6. Offline converter, packs at runtime

- Five of seven production pipelines checked (Autodesk APS, HOOPS, iTwin, xeokit, Cesium's database tiler) convert offline into their own format with per-part IDs and a separate property store.
- OCCT exposes names, colors and assembly structure only through its XCAF layer. opencascade-rs 0.3.0 has no XCAF binding and pins OCCT 7.8. cadrum 0.9.3 returns a flat list of solids. A small C++ shim over OCCT 8 is needed.
- OCCT is LGPL-2.1 and C++17. A separate executable that links it dynamically keeps it out of the library crates and the wasm build.
- IFC goes through IfcConvert, which names elements by GlobalId.
- The `gltf` crate (1.4.1, 2024-05-10) rejects files that require quantization, meshopt compression or GPU instancing. The loader uses its JSON types without validation plus `meshopt` decode.
- The intermediate is GLB with ratified extensions and a sidecar property table. `EXT_structural_metadata` is still a draft.

Cost: a C++ shim to build on each platform, and a conversion step before the first view (cached on native). Unknown: OCCT time and memory on assemblies of 100k to 1M parts.

### 7. Part identity synthesized by the converter

- STEP instance numbers are scoped to one file. AP242 edition 4 defines UUIDs, but which CAD systems export them was not verified.
- Autodesk documents its object IDs as unstable across versions of one model. iTwin matches on source identifier plus checksum, and this design copies that.

Cost: renaming or reordering a STEP assembly breaks bindings to it. Each re-import produces a rebind report, and a user-editable mapping table overrides the match.

### 8. COPC point streaming, one point path first

- COPC is one LAZ 1.4 file with an octree, readable by byte range. `copc-streaming` 0.2.0 fetches hierarchy pages and chunks asynchronously and builds for wasm.
- The compute rasterizer of Schuetz et al. draws 1B points in 1.9 ms with LOD on an RTX 3090 at 2560x1140. It needs 64-bit atomic min, which wgpu offers on native only. No 4K or mid-range figure exists.
- The first version draws octree nodes as instanced quads with a point budget and eye-dome lighting on both targets. The research note recommends the compute rasterizer first on native. This design defers it because scans are context in a factory scene and a second point renderer doubles the test matrix.

Reverse if: gate G2 shows the quad path cannot hold a usable point budget.

### 9. Splat passes written in-house

- Each existing Rust implementation is tied to another frame graph (Bevy, Burn, Rerun) or is a single-model viewer without LOD or streaming. Shared depth, picking IDs, clipping and color handling all need changes inside the passes.
- Inputs are PLY, SPZ and glTF `KHR_gaussian_splatting` (ratified 2026-09-03).
- The Khronos extension defines splat color as display-referred and requires blending before any transfer function, hence the separate target.
- Spark's rule of thumb is 1M to 5M splats on a computer. No 4K figure exists.

Cost: a GPU radix sort to port (permissive sources exist) and no LOD tree in the first version, which caps scene size at the splat budget.

### 10. Own retained UI layer

- The scene file already forces a retained UI tree. The open choice is what lays out, shapes and paints it.
- egui 0.38 is immediate mode, re-runs layout every frame and has no BiDi. Slint fits but is GPL, royalty-free with attribution, or commercial. Masonry 0.5 uses the same parts (parley, AccessKit, Vello) but is labelled experimental.
- taffy 0.16 keeps a per-node layout cache. vello_gpu 0.5 draws into a host texture view, which lets one tree target the screen or a world-space panel.
- Labels with a fixed pixel size stay sharp from a plain coverage atlas. Signed-distance text is needed only for text sized in world units.

Cost: widgets, focus, IME and accessibility that a toolkit would supply. The research note estimates 4 to 6 engineer-months to a first usable set (an unsourced estimate). vello_gpu marks its glyph cache experimental. The painter trait stays narrow so the 2D backend can change, and egui serves the developer inspector.

Reverse if: Masonry drops its experimental label and renders into host textures on wasm, or the widget scope outgrows a dashboard set.

### 11. The scene file is the control-plane document

One document model serves the file on disk, `GET /v1/scene` and the Rust builder. The encoding is JSON with a JSON Schema generated from the Rust types. A change made through the API can be saved back as a scene file.

### 12. REST control plane, WebSocket data plane

- gRPC-Web has no client streaming, so Arrow Flight `DoPut` does not work from browsers.
- Foxglove uses JSON control frames and binary data frames on one WebSocket. Rerun sends Arrow IPC inside protobuf over gRPC.
- At 20 bytes per sample, 1M signals at 1 Hz is 20 MB/s and 10k signals at 1 kHz is 200 MB/s. Subscriptions carry a filter and a maximum rate, and the sender conflates.
- The research note recommends a protobuf envelope and a gRPC carrier. This design uses JSON control frames and leaves gRPC out, so JavaScript and Python clients need no generated code.

Cost: a custom protocol needs client libraries. MQTT topics and a JSON REST write cover low-rate integrations without one.

### 13. Adapters run only in the native runtime

OPC UA, MQTT and Modbus need raw TCP sockets, which browsers do not provide. The browser build is a client of a runtime. Open: whether it must also run from static hosting with the host page pushing signals.

### 14. Latest-value table with a dirty list

- One latest-value row is 21 bytes, 21 MB for 1M signals.
- 60 s of history at 1 kHz for 10k signals is 7.2 GB, above the 4 GiB wasm32 limit. History exists only per subscribed signal, at display resolution.
- Rerun's documentation warns that many small entities cost far more than one batched entity, so signals are rows in a table and not scene objects.

### 15. Bindings as columnar kernels

- A local benchmark of one expression on one machine: a threshold kernel costs 0.6 ns per element, fasteval 27 ns, cel 0.16 333 ns and Rhai 1.27 434 ns per evaluation. An interpreter handles about 3k evaluations per millisecond.
- AWS IoT TwinMaker, Azure 3D Scenes Studio, Grafana and ThingsBoard all bind as source reference, mapping table and target, with rules shared across elements.
- A CEL expression defines a derived signal and runs once per source change.
- evalexpr is AGPL-3.0-only and is excluded.

### 16. Event bus, write-back off by default

- Hover and camera events conflate to the latest. Other events drop the oldest and count the loss, so a slow sink never blocks the frame.
- An OPC UA write returns a status per node that can report success the device did not verify, and rollback is the client's job. A command therefore succeeds only after the subscribed value reads back.
- Writable signals come from an explicit allow list with range and rate limits. Every command is logged.

### 17. Simulation as fields and fixed-step solvers

- No surveyed visualization client (Cesium, iTwin, deck.gl) solves fluid equations. They replay results or move particles through data.
- rapier3d 0.36.1 is Apache-2.0, has no Bevy dependency, builds for wasm and documents cross-platform determinism. Avian requires Bevy.
- Solvers written in WGSL fit WebGPU default limits (128 MiB per storage binding, and a 256^3 f32 channel is 64 MiB).
- Every throughput figure in the research note comes from OpenCL, CUDA or a README. None was measured on wgpu.
- Excluded: FLIP, MPM and SPH liquids, lattice Boltzmann (FluidX3D's license forbids commercial use), soft bodies, two-way fluid-body coupling.

Cost and main risk: a wind field driven by live signals reads as a prediction. Every field carries provenance and unit, shown wherever it is displayed. Results that must be accurate come from an imported file or an external solver through the `Solver` trait.

### 18. One wasm32 thread plus workers

wasm threads need cross-origin isolation headers on the host page and a nightly Rust toolchain. The browser build does not require them and decodes in Web Workers. wasm32 memory stops at 4 GiB, and memory64 needs nightly Rust for wgpu.

## Frame budget

An initial allocation for 16.6 ms at 4K. These are targets to test against, not measurements.

| Stage | ms |
|---|---|
| Signals, bindings, UI layout | 1.5 |
| Simulation | 2.0 |
| Cull and visibility | 3.5 |
| Shading and post | 3.0 |
| Points | 2.0 |
| Splats | 2.5 |
| Labels and UI paint | 1.5 |
| Headroom | 0.6 |

GPU memory on the reference card is 6 GB. The pools for meshes, points, splats, fields and UI textures share about 4 GB. The rest covers 4K render targets (about 0.5 GB) and the desktop. This split is also an allocation, not a measurement.

## Risks

1. **Scope.** The renderer, the UI layer, the data layer and the simulation module are each a project, and team size is not fixed. The slices below bound what must be finished before something runs, and the parallel-work rules let more people shorten the schedule.
2. **No measurements.** Every performance claim comes from other hardware, other APIs or vendor text.
3. **Unproven draw scheme.** Choice 3 has no shipped wgpu precedent.
4. **STEP identity.** Bindings on STEP models depend on synthesized IDs.
5. **Young dependencies.** vello_gpu 0.5 (experimental glyph cache), copc-streaming 0.2, async-opcua 0.19 (no PubSub, OpenSSL), srad 0.7, rumqttc (last release 2025-11-21).
6. **wgpu churn.** A breaking release every 3 to 5 months, with UI crates trailing.
7. **Simulation read as CFD.** See choice 17.

## Measurement gates

Each gate runs on the reference GPU, natively and in Chrome, before the choice it tests is built out. 4K frames render offscreen at 3840x2160 and GPU time comes from timestamp queries, so the gates need no 4K display.

| Gate | Measure | Decides |
|---|---|---|
| G1 | A generated factory scene at 10k, 100k and 1M parts: Bevy 0.20, and a prototype of the cluster draw scheme | Choices 1 and 3 |
| G2 | Points per frame inside 2 ms at 4K with instanced quads | Whether the compute rasterizer is needed (choice 8) |
| G3 | Splats per frame inside 2.5 ms at 4K | The splat budget (choice 9) |
| G4 | vello_gpu cost of a 4K dashboard with 50 widgets and 5k glyphs | Choice 10 |
| G5 | OCCT 8 read and tessellation time and peak memory at 10k and 100k parts | Converter design (choice 6) |
| G6 | 1M advected particles, 1024^2 shallow water and a 256x256x64 wind projection next to the renderer | Solver grid sizes (choice 17) |
| G7 | wasm bundle size with arrow-ipc and cel | Whether the browser build keeps both (choices 12, 15) |

## Parallel work

Team size is not fixed, so the plan has to work for one person and for many. Three rules make that possible.

1. **Contracts first.** The contracts listed in `architecture.md` carry every dependency between tracks. They are written and reviewed in stage 0, before the tracks start, and each later change is a versioned change.
2. **Each track tests alone.** Every track has a fixture that stands in for the others, so nobody waits for an integration build.
3. **One integration point.** `dt-renderer`, `dt-ui`, `dt-sim` and `dt-data` never depend on each other, and only `dt-app` joins them. Optional modules sit behind Cargo features, so an unfinished track does not block a release.

| Track | Crates | Stand-alone fixture |
|---|---|---|
| Renderer | `dt-renderer` | Generated scenes, offscreen frames, golden images, frame-time capture |
| Assets | `dt-io`, `dt-convert` | Sample source files, a pack validator, round-trip tests |
| Data and API | `dt-data`, `dt-api` | Signal generator, recorded signal files, headless runtime, protocol tests against the OpenAPI document |
| UI | `dt-ui` | Widget gallery drawn to a texture, golden images |
| Simulation | `dt-sim` | Offscreen solver runs checked against analytic cases (still water stays still, mass is conserved) |
| Adapters | `dt-adapters` | Local MQTT broker, OPC UA simulator server |
| Browser | `dt-web` | A recorded server session replayed to the client |

## Build order

Stage 0 is shared and comes first. After it, every track can start. Each slice is a working build that is demonstrated and reviewed before the next slice starts.

```mermaid
flowchart LR
  S0["Stage 0: gate G1, contracts, workspace skeleton, CI"]
  S0 --> R1["Renderer core"] --> R2["Point and splat passes"] --> R3["Field display passes"]
  S0 --> A1["glTF to pack, streaming"] --> A2["STEP, IGES, IFC conversion, COPC, splat readers"]
  S0 --> D1["Store, bindings, events, API, MQTT"] --> D2["OPC UA, Sparkplug B, Modbus, commands"]
  S0 --> U1["UI tree, widgets, labels"]
  S0 --> M1["Fields, scheduler, solvers"]
  R1 --> SL1["Slice 1: model colored by live signals, pick events out"]
  A1 --> SL1
  D1 --> SL1
  SL1 --> SL2["Slice 2: dashboard, labels, scene file"]
  U1 --> SL2
  SL2 --> SL3["Slice 3: browser client"]
  R2 --> SL4["Slice 4: CAD, scans and splats in one scene"]
  A2 --> SL4
  SL3 --> SL4
  R3 --> SL5["Slice 5: wind and water driven by signals"]
  M1 --> SL5
  SL4 --> SL5
  D2 --> SL6["Slice 6: industrial protocols and commands"]
  SL3 --> SL6
```

One person follows the critical path: stage 0, renderer core, glTF to pack, data and API (slice 1), UI (slice 2), browser (slice 3), then slices 4 to 6 in any order. More people start all five tracks after stage 0 and meet at the slices.

## Open questions

- Is the RTX 3060 Laptop the reference GPU, or should the gates use a faster card?
- Must the browser build work without a native runtime behind it?
- Is write-back to PLCs in the first version, or are UI events out enough?
- Is 1 kHz needed on screen, or only in recordings?
- Which PLC families and protocols does the first factory scene use?
- Which tools produce the simulation results to import (Fluent, OpenFOAM, STAR-CCM+)?
- Is right-to-left or bidirectional text required?
- Which CAD systems export the STEP files, and do they write AP242 edition 4 UUIDs?

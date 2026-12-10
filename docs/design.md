# Design decisions

Each record states the context, the decision, the alternatives considered and the consequences. `architecture.md` shows how the pieces fit together, and `testing.md` (Measurement gates) lists the gates that can reverse a record. To change a decision, edit its record and say what replaced what. `agentdoc index` rebuilds the table below from the records.

Version numbers, measurements and source links are in `research/`. Nothing in this document has been measured on target hardware unless it says so.

| ID | Decision | Instead of |
| --- | --- | --- |
| D1 | Custom renderer on wgpu, not Bevy | Bevy |
| D2 | One render path on WebGPU core, no WebGL2 | A WebGL2 fallback renderer |
| D3 | Cluster vertex pulling and a visibility buffer | Looped indirect draws per mesh LOD |
| D4 | The wgpu version follows the slowest UI dependency | The latest wgpu release |
| D5 | Dense scene tables, no ECS | Bevy ECS |
| D6 | Offline converter, packs at runtime | A CAD kernel inside the runtime |
| D7 | Part identity synthesized by the converter | Source-system IDs |
| D8 | COPC point streaming, one point path first | A compute point rasterizer first |
| D9 | Splat passes written in-house | Existing Rust splat renderers |
| D10 | Own retained UI layer | egui, Slint or Masonry |
| D11 | The scene file is the control-plane document | None recorded |
| D12 | REST control plane, WebSocket data plane | Arrow Flight, or protobuf over gRPC |
| D13 | Adapters run only in the native runtime | Adapters in the browser build |
| D14 | Latest-value table with a dirty list | Full history for every signal |
| D15 | Bindings as columnar kernels | An interpreter per bound element |
| D16 | Event bus, write-back off by default | Trusting the device write status |
| D17 | Simulation as fields and fixed-step solvers | Liquid solvers, Avian |
| D18 | One wasm32 thread plus workers | wasm threads |
| D19 | Procedural PBR materials without UVs | UV texture sets per material |
| D20 | Cascaded shadow maps from the cluster cull path | No shadows in the first version |
| D21 | Image-based lighting with the sun extracted from the environment | A fixed analytic sky and ambient term |
| D22 | Khronos PBR Neutral tone mapping | ACES filmic |
| D23 | One event bus with Rust hooks and document rules | Callbacks owned by each widget |
| D24 | World panels as camera-facing textures that fade behind geometry | Panels as fixed planes in the scene |

## D1. Custom renderer on wgpu, not Bevy

Context:

- In wgpu 31.0.1 the browser backend runs `multi_draw_indirect` as a CPU loop of single draws. Indirect count, binding arrays and immediates panic there.
- Bevy 0.20.1 turns on GPU culling only when the adapter reports `INDIRECT_FIRST_INSTANCE` and `IMMEDIATES`. The browser backend does not report immediates, so Bevy in a browser falls back to a mode without GPU frustum or occlusion culling. This comes from reading the source, not from running it.
- Bevy meshlets work on Vulkan and Metal only.
- Bevy's published figures on a mobile RTX 4090: 1.6M cubes all visible take 41.2 ms, and 18.77 ms with 116k in view.
- `bevy_render` depends on `bevy_app`, `bevy_ecs`, `bevy_asset`, `bevy_window` and about 20 more Bevy crates. Each Bevy release, every 3.5 to 5 months, lists 64 to 117 migration items.
- ID picking, section caps, ghosting and f64 transforms are not in Bevy upstream and need custom passes on either route.

Decision: write the renderer directly on wgpu.

Alternatives:

- Bevy: it has materials, lighting, asset loading and a test matrix over three native backends and three browser engines. It has production users in this field (Foresight Spatial Labs, Nominal) and is the faster route to a first demo. Not chosen because its browser path runs without GPU culling, its meshlets are native only, and its release cycle reaches every crate that depends on `bevy_render`.

Consequences: this project builds materials, lighting, asset loading and the backend test matrix itself. Reverse if gate G1 shows Bevy holding 16.6 ms on the benchmark scene in Chrome, or the browser target is limited to small scenes. G1 results are in `bench-g1.md` (Findings).

Sources: [research/renderer-core.md](research/renderer-core.md).

## D2. One render path on WebGPU core, no WebGL2

Context:

- wgpu's WebGL2 limits set storage buffers and compute to zero.
- WebGPU covers 86.7% of global browser usage, plus 3.3% partial (caniuse).
- Gaps: Firefox stable has no WebGPU on Linux. Chrome on Linux enables it by default only on Intel Gen12+ and NVIDIA GPUs.

Decision: every target runs one render path on WebGPU core features and default limits. A native fast path is added on top only after a measurement shows a gain on a named scene.

Alternatives:

- A WebGL2 fallback: without storage buffers and compute it needs a second, CPU-driven renderer.

Consequences: users in those gaps get no browser view.

Sources: [research/renderer-core.md](research/renderer-core.md).

## D3. Cluster vertex pulling and a visibility buffer

Context:

- Because browser multi-draw is a CPU loop (D1), the draw-call count must not grow with the part count.
- Fixed-size clusters let one indirect draw cover every visible cluster of a bucket.
- A visibility buffer gives picking, selection masks and edge lines from the same two u32 per pixel, and shades each pixel once.
- The research found per-cluster culling running in a browser (nanite-webgpu) but no shipped wgpu project using this draw scheme.

Decision: cut meshes into fixed-size clusters, pull vertices in the vertex shader, issue one indirect draw per pipeline bucket, and write a visibility buffer that a full-screen pass shades.

Alternatives:

- Looped indirect draws, one per mesh LOD (the G1 comparator, `bench-cluster --draw looped`): the draw count grows with the number of mesh LODs, and the browser issues each draw from the CPU.

Consequences: short clusters pad with degenerate triangles, MSAA is unavailable, and materials must shade from IDs. Reverse if the G1 prototype costs more than looped indirect draws at the target part count. G1 results are in `bench-g1.md` (Findings).

Sources: [research/renderer-core.md](research/renderer-core.md).

## D4. The wgpu version follows the slowest UI dependency

Context: vello_gpu 0.5.0 and egui-wgpu 0.38.0 require wgpu 30. wgpu 31.0.1 was released on 2026-12-05. wgpu ships a breaking release every 3 to 5 months.

Decision: start on wgpu 30 and move when vello_gpu does.

Alternatives:

- The latest wgpu (31.0.1): vello_gpu and egui-wgpu do not support it yet.

Consequences: the renderer trails the latest wgpu release until the UI crates move.

Sources: [research/ui-layer.md](research/ui-layer.md).

## D5. Dense scene tables, no ECS

Context: per-instance state has to mirror into GPU storage buffers by range.

Decision: the scene is a node tree plus one dense table per renderable kind, with no ECS.

Alternatives:

- Bevy ECS: change detection compares ticks per component, so finding changes scans every component unless a separate dirty list exists. An ECS in the public API also ties users to its release cycle.

Consequences: users cannot attach arbitrary components. They extend through the traits in `architecture.md` (Extension points). Reverse if user-defined per-node data and systems become a requirement.

Sources: [research/data-api.md](research/data-api.md).

## D6. Offline converter, packs at runtime

Context:

- Five of seven production pipelines checked (Autodesk APS, HOOPS, iTwin, xeokit, Cesium's database tiler) convert offline into their own format with per-part IDs and a separate property store.
- OCCT exposes names, colors and assembly structure only through its XCAF layer.
- OCCT is LGPL-2.1 and C++17.
- IFC goes through IfcConvert, which names elements by GlobalId.
- The `gltf` crate (1.4.1, 2024-05-10) rejects files that require quantization, meshopt compression or GPU instancing.

Decision: `dt-convert`, a separate executable, converts every source offline into packs, and the runtime loads packs. It links OCCT dynamically through a small C++ shim over OCCT 8, which keeps the CAD kernel out of the library crates and the wasm build. The intermediate is GLB with ratified extensions and a sidecar property table. The loader reads glTF through the `gltf` crate's JSON types without validation, plus `meshopt` decode.

Alternatives:

- A CAD kernel inside the runtime: the LGPL C++ kernel would enter the library crates and the wasm build.
- opencascade-rs or cadrum as the STEP reader: opencascade-rs 0.3.0 has no XCAF binding and pins OCCT 7.8. cadrum 0.9.3 returns a flat list of solids.
- `EXT_structural_metadata` for part properties: still a draft.

Consequences: a C++ shim to build on each platform, and a conversion step before the first view (cached on native). Unknown: OCCT time and memory on assemblies of 100k to 1M parts, which gate G5 measures.

Sources: [research/io-cad-ingest.md](research/io-cad-ingest.md).

## D7. Part identity synthesized by the converter

Context:

- STEP instance numbers are scoped to one file. AP242 edition 4 defines UUIDs, but which CAD systems export them was not verified.
- Autodesk documents its object IDs as unstable across versions of one model. iTwin matches on source identifier plus checksum.

Decision: the converter synthesizes each PartId and matches re-imports on source identifier plus checksum, as iTwin does. `architecture.md` (Scene model and identity) defines the derivation.

Alternatives:

- Source-system IDs: STEP instance numbers do not survive a re-export, AP242 UUIDs may be absent, and Autodesk object IDs change across versions.

Consequences: renaming or reordering a STEP assembly breaks bindings to it. Each re-import produces a rebind report, and a user-editable mapping table overrides the match.

Sources: [research/io-cad-ingest.md](research/io-cad-ingest.md).

## D8. COPC point streaming, one point path first

Context:

- COPC is one LAZ 1.4 file with an octree, readable by byte range. `copc-streaming` 0.2.0 fetches hierarchy pages and chunks asynchronously and builds for wasm.
- The compute rasterizer of Schuetz et al. draws 1B points in 1.9 ms with LOD on an RTX 3090 at 2560x1140. It needs 64-bit atomic min, which wgpu offers on native only. No 4K or mid-range figure exists.
- Scans are context in a factory scene.

Decision: the first version streams COPC and draws octree nodes as instanced quads with a point budget and eye-dome lighting on both targets.

Alternatives:

- The compute rasterizer first on native, as the research note recommends: it runs on native only, and a second point renderer doubles the test matrix.

Consequences: one point path to test on both targets. Reverse if gate G2 shows the quad path cannot hold a usable point budget.

Sources: [research/renderer-pointcloud-splat.md](research/renderer-pointcloud-splat.md).

## D9. Splat passes written in-house

Context:

- Inputs are PLY, SPZ and glTF `KHR_gaussian_splatting` (ratified 2026-09-03).
- The Khronos extension defines splat color as display-referred and requires blending before any transfer function, so splats need their own blend target.
- Shared depth, picking IDs, clipping and color handling all need changes inside the splat passes.
- Spark's rule of thumb is 1M to 5M splats on a computer. No 4K figure exists.

Decision: write the splat passes in-house as sorted quads.

Alternatives:

- Existing Rust implementations: each is tied to another frame graph (Bevy, Burn, Rerun) or is a single-model viewer without LOD or streaming.

Consequences: a GPU radix sort to port (permissive sources exist) and no LOD tree in the first version, which caps scene size at the splat budget that gate G3 measures.

Sources: [research/renderer-pointcloud-splat.md](research/renderer-pointcloud-splat.md).

## D10. Own retained UI layer

Context:

- The scene file already forces a retained UI tree. The open choice is what lays out, shapes and paints it.
- taffy 0.16 keeps a per-node layout cache. vello_gpu 0.5 draws into a host texture view, which lets one tree target the screen or a world-space panel.
- Labels with a fixed pixel size stay sharp from a plain coverage atlas. Signed-distance text is needed only for text sized in world units.

Decision: build the UI layer on taffy (layout), parley (text) and vello_gpu (paint). egui serves the developer inspector.

Alternatives:

- egui 0.38: immediate mode, re-runs layout every frame and has no BiDi.
- Slint: fits, but is GPL, royalty-free with attribution, or commercial.
- Masonry 0.5: uses the same parts (parley, AccessKit, Vello) but is labelled experimental.

Consequences: widgets, focus, IME and accessibility that a toolkit would supply. The research note estimates 4 to 6 engineer-months to a first usable set (an unsourced estimate). vello_gpu marks its glyph cache experimental. The painter trait stays narrow so the 2D backend can change. Reverse if Masonry drops its experimental label and renders into host textures on wasm, or the widget scope outgrows a dashboard set.

Sources: [research/ui-layer.md](research/ui-layer.md).

## D11. The scene file is the control-plane document

Context: three inputs describe a scene: the file on disk, `GET /v1/scene` and the Rust builder.

Decision: one document model serves all three. The encoding is JSON with a JSON Schema generated from the Rust types.

Alternatives: none recorded.

Consequences: a change made through the API can be saved back as a scene file.

Sources: [research/data-api.md](research/data-api.md).

## D12. REST control plane, WebSocket data plane

Context:

- At 20 bytes per sample, 1M signals at 1 Hz is 20 MB/s and 10k signals at 1 kHz is 200 MB/s.
- Foxglove uses JSON control frames and binary data frames on one WebSocket. Rerun sends Arrow IPC inside protobuf over gRPC.

Decision: the control plane is REST with JSON. The data plane is one WebSocket per client with JSON control frames and Arrow IPC signal batches. Subscriptions carry a filter and a maximum rate, and the sender conflates.

Alternatives:

- Arrow Flight: gRPC-Web has no client streaming, so `DoPut` does not work from browsers.
- A protobuf envelope over gRPC, as the research note recommends: JavaScript and Python clients would need generated code.

Consequences: a custom protocol needs client libraries. MQTT topics and a JSON REST write cover low-rate integrations without one. Gate G7 decides whether the browser build keeps `arrow-ipc`.

Sources: [research/data-api.md](research/data-api.md).

## D13. Adapters run only in the native runtime

Context: OPC UA, MQTT and Modbus need raw TCP sockets, which browsers do not provide.

Decision: protocol adapters run only in the native runtime. The browser build is a client of a runtime.

Alternatives:

- Adapters in the browser build: not possible without raw TCP sockets.

Consequences: the browser build needs a runtime behind it. Open: whether it must also run from static hosting with the host page pushing signals (`architecture.md` Open questions).

Sources: [research/data-api.md](research/data-api.md).

## D14. Latest-value table with a dirty list

Context:

- One latest-value row is 21 bytes, 21 MB for 1M signals.
- 60 s of history at 1 kHz for 10k signals is 7.2 GB, above the 4 GiB wasm32 limit.
- Rerun's documentation warns that many small entities cost far more than one batched entity.

Decision: the store keeps the latest value of every signal in a table with a dirty list. History exists only per subscribed signal, at display resolution. Signals are rows in a table, not scene objects.

Alternatives:

- Full history for every signal: 7.2 GB in the case above.
- Signals as scene objects: the many-small-entities cost that Rerun warns about.

Consequences: a chart or recorder has to subscribe to a signal before any history exists for it.

Sources: [research/data-api.md](research/data-api.md).

## D15. Bindings as columnar kernels

Context:

- A local benchmark of one expression on one machine: a threshold kernel costs 0.6 ns per element, fasteval 27 ns, cel 0.16 333 ns and Rhai 1.27 434 ns per evaluation. An interpreter handles about 3k evaluations per millisecond.
- AWS IoT TwinMaker, Azure 3D Scenes Studio, Grafana and ThingsBoard all bind as source reference, mapping table and target, with rules shared across elements.

Decision: bindings are declarative mappings compiled to columnar kernels. A CEL expression defines a derived signal and runs once per source change.

Alternatives:

- An interpreter per bound element (fasteval, cel, Rhai): 27 to 434 ns per evaluation against 0.6 ns per element for a kernel.
- evalexpr: AGPL-3.0-only, excluded.

Consequences: a new mapping kind is a new kernel through the `Mapping` trait. Gate G7 decides whether the browser build keeps cel.

Sources: [research/data-api.md](research/data-api.md).

## D16. Event bus, write-back off by default

Context:

- A slow event sink must never block the frame.
- An OPC UA write returns a status per node that can report success the device did not verify, and rollback is the client's job.

Decision: events go through a bus with a bounded queue per sink. Hover and camera events conflate to the latest. Other events drop the oldest and count the loss. Write-back is off by default: writable signals come from an explicit allow list with range and rate limits, a command succeeds only after the subscribed value reads back, and every command is logged.

Alternatives:

- Trusting the write status: it can report success the device did not verify.

Consequences: a signal outside the allow list cannot be written, and a command needs a subscription on the signal it writes.

Sources: [research/data-api.md](research/data-api.md).

## D17. Simulation as fields and fixed-step solvers

Context:

- No surveyed visualization client (Cesium, iTwin, deck.gl) solves fluid equations. They replay results or move particles through data.
- Solvers written in WGSL fit WebGPU default limits (128 MiB per storage binding, and a 256^3 f32 channel is 64 MiB).
- rapier3d 0.36.1 is Apache-2.0, has no Bevy dependency, builds for wasm and documents cross-platform determinism.
- Every throughput figure in the research note comes from OpenCL, CUDA or a README. None was measured on wgpu.

Decision: simulation is a set of fields stepped by fixed-step solvers, with rapier3d for rigid bodies.

Alternatives:

- Avian for rigid bodies: requires Bevy.
- FLIP, MPM and SPH liquids, lattice Boltzmann (FluidX3D's license forbids commercial use), soft bodies, two-way fluid-body coupling: excluded.

Consequences: the main risk is that a wind field driven by live signals reads as a prediction. Every field carries provenance and unit, shown wherever it is displayed. Results that must be accurate come from an imported file or an external solver through the `Solver` trait. Gate G6 sets the solver grid sizes.

Sources: [research/sim-physics.md](research/sim-physics.md).

## D18. One wasm32 thread plus workers

Context: wasm threads need cross-origin isolation headers on the host page and a nightly Rust toolchain. wasm32 memory stops at 4 GiB, and memory64 needs nightly Rust for wgpu.

Decision: the browser build runs on one wasm32 thread and decodes in Web Workers.

Alternatives:

- wasm threads: need isolation headers on the host page and nightly Rust.
- memory64: needs nightly Rust for wgpu.

Consequences: host pages need no isolation headers, and GPU and CPU pools stay below the 4 GiB wasm32 limit.

Sources: [research/renderer-core.md](research/renderer-core.md).

## D19. Procedural PBR materials without UVs

Context:

- Tessellated CAD parts carry positions and normals but rarely UVs, and the converter cannot invent useful ones for 1M parts.
- Industrial surfaces read as real through microstructure: orange peel on paint, spangle on galvanized steel, brush grain on stainless, aggregate in concrete. A flat color with one roughness value reads as plastic.
- Texture sets per material cost memory and bindings; WebGPU core gives 16 sampled textures per stage.

Decision: a material is a 64-byte record (base color, metallic, roughness, pattern, pattern scale and strength, color and roughness variation, anisotropy, clear coat, grain axis). The shading pass evaluates the pattern in object space from the reconstructed position: gradient noise with analytic derivatives for bump, Voronoi for spangle, stretched noise for brushed grain and wood. Detail fades as the pixel footprint grows, and the slope variance it loses moves into roughness, so distant parts do not shimmer. The BRDF is GGX with height-correlated Smith visibility, Burley anisotropy, a Kelemen clear coat and multiple-scattering energy compensation. Presets cover paint, cast paint, galvanized, stainless, aluminum, zinc plated, black oxide, cast iron, concrete, rubber, wood and plastic.

Alternatives:

- UV texture sets per material: need UVs the source data lacks, plus texture memory and bindings per material.
- Triplanar image textures: three samples per layer, visible blending seams on curved parts, and still texture memory per material.

Consequences: materials cost no texture memory and render the same at any distance. Printed content (logos, labels, signs) has no path yet; a UV texture path will be added when packs carry UVs. Pattern cost is per shaded pixel and has not been measured at 4K.

Sources: [research/renderer-shading.md](research/renderer-shading.md).

## D20. Cascaded shadow maps from the cluster cull path

Context:

- Without sun shadows parts float above the floor and depth is hard to read. Shadows were listed as out of the first version; the product owner made them required.
- WebGPU core has `depth32float` 2D-array textures and comparison samplers, but no ray tracing and no sparse textures.
- The cluster cull path (D3) already culls and selects LODs for any view-projection.

Decision: four cascades of 2048x2048 in one `depth32float` array. The cascades span only the view depths that hold scene geometry, capped at `Settings::shadow_distance` (150 m), with a 0.75 log-linear split. Each cascade is fitted with a bounding sphere, its radius quantized and its origin snapped to whole texels, so shadows do not swim as the camera moves. Each cascade runs the same cull path in orthographic mode with LOD and minimum size measured in shadow texels, using its own list set at half the main capacity, then draws depth only with both faces and a slope bias. The shading pass samples a 12-tap Poisson disc rotated per pixel, offsets along the normal and blends between cascades.

Alternatives:

- No shadows in the first version: rejected by the product owner.
- Virtual shadow maps: need sparse residency or atomics-based page tables beyond what the core path does cheaply.
- Ray-traced shadows: not available in WebGPU.

Consequences: four extra cull and depth passes per frame, not yet measured on the reference GPU; the frame budget in `architecture.md` has no row for them yet. Texel density in the first cascade drops as the scene gets deeper, so close-up shadows soften in large halls.

Sources: [research/renderer-shading.md](research/renderer-shading.md).

## D21. Image-based lighting with the sun extracted from the environment

Context:

- Metals have no diffuse color: they look like what they reflect. In the first renders under a flat sky, stainless rollers and galvanized steel read as grey paint.
- Captured HDR environments contain the sun as a few very bright texels. Left in the image it lights through image-based lighting without shadows; removed, the scene has no sun.
- `rgba32float` is not filterable in WebGPU core.

Decision: the environment is an equirectangular image, either a Radiance `.hdr` file or a procedural clear sky. At load it is baked on the GPU into a 512 cube map (2x2 supersampled with manual bilinear reads), a 256 GGX-prefiltered cube with 6 mips (filtered importance sampling) and a 128 DFG table. Diffuse irradiance is a 9-coefficient spherical harmonic projection computed on the CPU. Specular uses split-sum with Lagarde specular occlusion and horizon occlusion. `EnvImage::extract_sun` finds the sun as the region more than 200 times the median luminance, integrates it into a direction and an illuminance for the shadowed analytic sun, and replaces it with the surrounding sky. A yaw rotates the environment.

Alternatives:

- A fixed analytic sky and ambient term: metals have nothing to reflect.
- Reflection probes placed in the scene: need a probe bake pass and placement rules; one global environment comes first.

Consequences: any `.hdr` file lights the scene at load. One environment lights the whole scene, so interiors lit by lamps are approximated by an environment captured in a similar hall; there are no local lights yet. The bake time at load has not been measured.

Sources: [research/renderer-shading.md](research/renderer-shading.md).

## D22. Khronos PBR Neutral tone mapping

Context: digital twins show brand and safety colors (RAL yellow, signal red) and status colors from bindings. A tone mapper that shifts hue or desaturates mid-tones changes those colors.

Decision: the HDR buffer (`rgba16float`) is scaled by exposure and mapped with Khronos PBR Neutral into an `rgba8unorm-srgb` target, then FXAA writes the output. PBR Neutral leaves base colors under normal exposure unchanged up to 0.76 and compresses only highlights.

Alternatives:

- ACES filmic: shifts hues and darkens and desaturates mid-tones, so a status color does not match its legend.
- AgX: better highlight roll-off than ACES, but also changes mid-tone saturation.

Consequences: colors match their legends under normal exposure. Highlights desaturate towards white, which a film look would handle with more contrast.

Sources: [research/renderer-shading.md](research/renderer-shading.md).

## D23. One event bus with Rust hooks and document rules

Context: the twin mixes realistic parts with virtual panels and HUDs. A click on a part has to do something local (select it, open a panel) and something remote (tell external systems). Panels show external signals and also values other components produce, such as an operator's acknowledgement. The behavior has to be set by Rust code in an app and by the runtime's document, natively and in the browser alike.

Decision: each viewer has one event queue, `dt_data::Bus`. Input and components emit events with CloudEvents names (`dt.part.click`, `dt.ui.button`, `dt.key.down`). `Bus::dispatch` runs the hooks whose type pattern matches each queued event, in the order they were added. Events a hook emits join the queue and run in the same dispatch, as gpui flushes its effect queue; at most `MAX_DISPATCH` events run per call. Every dispatched event then goes to the runtime connection. Rust code adds hooks with `Bus::on`. The document adds `rules` (`on`, `select`, `do`), and the viewer runs them from a built-in hook. Actions are `open`, `close`, `set` and `toggle`. `set` and `toggle` write to the viewer's signal store, so panels, counts and bindings read component-written values exactly like external signals.

Alternatives:

- Callbacks owned by each widget: behavior would live in code only, the runtime could not change it, and a value one widget produces would have no path to another widget or to a binding.

Consequences: one place sees every event, in order, for both local behavior and the outside sinks. Rules cover the common cases without code; anything else is a Rust hook. Values written by actions stay in the viewer: they are not sent to the runtime as signal writes, which keeps D16 (no write-back by default). External systems learn about them from the `dt.ui.button` events.

Sources: [research/ui-layer.md](research/ui-layer.md) (section 8).

## D24. World panels as camera-facing textures that fade behind geometry

Context: a panel opened on a part has to stay readable from any camera angle, stay attached to the part when the camera moves, and still show that the part is behind something.

Decision: `dt-ui` paints each panel with vello into its own texture, only when its content changed. `dt_renderer::Renderer::encode_overlays` draws the textures after FXAA as screen rectangles. A world panel faces the camera, sits above and right of its anchor point (flipped to stay on screen) and keeps its pixel size up to `FULL_SIZE_DISTANCE` (12 m), shrinking beyond to half size. Its depth is the anchor's, moved up to 0.5 m towards the camera; where the scene depth buffer is closer, the panel is drawn at `OCCLUDED_ALPHA` (25%). HUD panels sit at a screen corner with no depth test. Input tests HUD panels, then world panels nearest first, then the scene pick.

Alternatives:

- Panels as fixed planes in the scene: readable only from the front and unreadable at a distance.
- Always on top: hides which part is in front of which.

Consequences: panels stay readable and attached; text is sampled from a texture painted at device pixel scale, so it stays sharp while the panel is at full size. A panel behind a pillar shows through at 25%. Panels are not lit and cast no shadows.


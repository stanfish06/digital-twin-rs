# Design decisions

English | [简体中文](design.zh.md)

Each record states the context, the decision, the alternatives considered and the consequences. `architecture.md` shows how the pieces fit together, and `testing.md` (Measurement gates) lists the gates that can reverse a record. To change a decision, edit its record and say what replaced what. `agentdoc index` rebuilds the table below from the records.

Version numbers, measurements and source links are in `research/`. Nothing in this document has been measured on target hardware unless it says so. Claim fences encode the implemented subset of each decision, with literal pointers to source. Decisions without a fence can still describe planned work.

| ID | Decision | Instead of |
| --- | --- | --- |
| D1 | Custom renderer on wgpu, not Bevy | Bevy |
| D2 | One render path on WebGPU core | A separate WebGL2 renderer |
| D3 | Cluster vertex pulling and a visibility buffer | Looped indirect draws per mesh LOD |
| D4 | The wgpu version follows the slowest UI dependency | The latest wgpu release |
| D5 | Dense scene tables, no ECS | Bevy ECS |
| D6 | Offline converter, packs at runtime | A CAD kernel inside the runtime |
| D7 | Part identity synthesized by the converter | Source-system IDs |
| D8 | Large scans streamed as fitted disks by byte range | COPC streaming, or a compute point rasterizer |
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
| D25 | Per-signal history rings for charts and trails | keeping only the latest value per signal |
| D26 | Declarative widget tree laid out with taffy | fixed label and value rows |
| D27 | Scene overlays as GPU ribbons and outlines from bindings | drawing overlays into panel textures |
| D28 | Panel effects: glow, backdrop blur, gradients, springs, fade | flat panels with instant value changes |
| D29 | Liquid glass as a panel material | CSS backdrop-filter or an SVG displacement map |
| D30 | Embed the viewer as a custom element over a page-driven wasm Viewer | Run the dt-viewer winit app in the page |
| D31 | Declarative part motion over the instance buffer | A scene graph with per-frame transforms from the app |
| D32 | Complex panel geometry via silhouette SDFs, curved widgets and procedural 3D surface grids | Rounded rectangles with hardcoded shader shapes |
| D33 | Part model as a containment graph walked in one topological order | A mount tree walked with per-client server state |
| D34 | Snapshots rendered by the runtime on a GPU thread | A connected viewer renders snapshots on request |
| D35 | Rigid-body contacts in the runtime with rapier3d and an exact distance check | Contact detection in each viewer |
| D36 | Named panel looks: Material 3, ordered dither, color ramps and a device face | One instrument style with free fields only |
| D37 | Forces from document entries, and contact forces from the solver | A route that applies a force for one step |
| D38 | WebGL2 fallback with CPU culling over data textures | A second renderer for WebGL2 |
| D39 | Presses as driven slides, and parts that yield to a mesh per stage | Deforming the mesh from the contact |
| D40 | Crates enter from a pool and leave by zones | Creating and deleting parts |
| D41 | Live layers: shapes that a program sends, drawn as splats | Shader or script code from the agent |
| D42 | Studies run scenarios side by side without a server | Runs through a live runtime and its API |
| D43 | Agents find and read parts in short text, over HTTP and MCP | Screenshots and clicks, as computer-use agents work |
| D44 | Agents of the twin run in a TypeScript package next to the runtime | a general agent framework connected over MCP |
| D45 | Point clouds as oriented Gaussian disks, drawn without sorting | Converting points to splats and sorting them |
| D46 | Site maps: a mesh file drawn inside a panel | The site in the main scene, with a second camera |
| D47 | Belts as moving surfaces and grippers as compliant holds with a limit | Attaching a held part by setting its parent |
| D48 | Stations run the line by steps in the document | A controller script over the API |
| D55 | One device draws both scenes of a transition, and jumps leave stops to go back to | A second viewer under a CSS fade |
| D56 | See-through parts in layers of their own, peeled and blended over the solid scene | Dithering away pixels of the solid scene |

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

```claim
fun renderer_backend() -> api
decision D1
  infer renderer_backend(wgpu)
  forbid renderer_backend(bevy)
  infer benchmark_comparator(bevy)
  at bench/bench-bevy/Cargo.toml "bevy ="
  at bench/bench-bevy/src/main.rs "fn main"
  at bench/g1-common/src/lib.rs "pub struct ViewRunner"
  at crates/dt-renderer/Cargo.toml "wgpu.workspace = true"
```

## D2. One render path on WebGPU core

Context:

- wgpu's WebGL2 limits set storage buffers and compute to zero.
- WebGPU covers 86.7% of global browser usage, plus 3.3% partial (caniuse).
- Gaps: Firefox stable has no WebGPU on Linux. Chrome on Linux enables it by default only on Intel Gen12+ and NVIDIA GPUs.

Decision: every target with WebGPU, Vulkan, Metal or DX12 runs one render path on WebGPU core features and default limits. A native fast path is added on top only after a measurement shows a gain on a named scene. This record first ruled out WebGL2 as well; D38 replaces that part.

Alternatives:

- A separate WebGL2 renderer with its own passes and shaders: every material, shadow and overlay change would be made twice.

Consequences: a new pass must run within WebGPU core limits, and D38 says what it needs to run on WebGL2 too.

Sources: [research/renderer-core.md](research/renderer-core.md).

```claim
fun device_limits() -> policy
decision D2
  infer device_limits(webgpu_default)
  at crates/dt-viewer/src/gpu.rs "required_features: wgpu::Features::empty()"
  at crates/dt-viewer/src/gpu.rs "device_with(&adapter, wgpu::Limits::default())"
```

## D3. Cluster vertex pulling and a visibility buffer

Context:

- Because browser multi-draw is a CPU loop (D1), the draw-call count must not grow with the part count.
- Fixed-size clusters let one indirect draw cover every visible cluster of a bucket.
- A visibility buffer gives picking, selection masks and edge lines from the same two u32 per pixel, and shades each pixel once.
- The research found per-cluster culling running in a browser (nanite-webgpu) but no shipped wgpu project using this draw scheme.

Decision: cut meshes into fixed-size clusters, pull vertices in the vertex shader, issue one indirect draw per cluster size class (16, 32, 64 or 128 triangles), and write a visibility buffer that a full-screen pass shades.

Alternatives:

- Looped indirect draws, one per mesh LOD (the G1 comparator, `bench-cluster --draw looped`): the draw count grows with the number of mesh LODs, and the browser issues each draw from the CPU.

Consequences: short clusters pad with degenerate triangles, MSAA is unavailable, and materials must shade from IDs. Reverse if the G1 prototype costs more than looped indirect draws at the target part count. G1 results are in `bench-g1.md` (Findings).

Sources: [research/renderer-core.md](research/renderer-core.md).

```claim
fun mesh_draw_scheme() -> scheme
decision D3
  infer mesh_draw_scheme(cluster_vertex_pulling)
  infer mesh_geometry_ids(visibility_buffer)
  require mesh_geometry_ids(visibility_buffer) => device_limits(webgpu_default)
  forbid mesh_draw_scheme(per_mesh_indirect)
  infer benchmark_comparator(looped_indirect)
  at bench/bench-cluster/Cargo.toml
  at bench/bench-cluster/src/main.rs "fn main"
  at bench/bench-cluster/src/render.rs "pub enum DrawMode"
  at bench/bench-cluster/src/prep.rs "pub fn build"
  at crates/dt-renderer/src/scene.rs "MAX_CLUSTER_TRIS: usize = 128"
  at crates/dt-renderer/src/shaders/cull.wgsl "array<u32, 4>(16u, 32u, 64u, 128u)"
  at crates/dt-renderer/src/shaders/raster.wgsl "fn cluster_corner"
  at crates/dt-renderer/src/renderer.rs "pass.draw_indirect"
  at crates/dt-renderer/src/shaders/shade.wgsl "fn ray_bary"
```

## D4. The wgpu version follows the slowest UI dependency

Context: vello_gpu 0.5.0 and egui-wgpu 0.38.0 require wgpu 30. wgpu 31.0.1 was released on 2026-12-05. wgpu ships a breaking release every 3 to 5 months.

Decision: start on wgpu 30 and move when vello_gpu does.

Alternatives:

- The latest wgpu (31.0.1): vello_gpu and egui-wgpu do not support it yet.

Consequences: the renderer trails the latest wgpu release until the UI crates move.

Sources: [research/ui-layer.md](research/ui-layer.md).

```claim
fun wgpu_major() -> version
decision D4
  infer wgpu_major(30)
  at Cargo.toml "wgpu = \"30.0.2\""
  at crates/dt-ui/Cargo.toml "vello ="
```

## D5. Dense scene tables, no ECS

Context: per-instance state has to mirror into GPU storage buffers by range.

Decision: the scene is a node tree plus one dense table per renderable kind, with no ECS.

Alternatives:

- Bevy ECS: change detection compares ticks per component, so finding changes scans every component unless a separate dirty list exists. An ECS in the public API also ties users to its release cycle.

Consequences: users cannot attach arbitrary components. They extend through the traits in `architecture.md` (Extension points). Reverse if user-defined per-node data and systems become a requirement.

Sources: [research/data-api.md](research/data-api.md).

```claim
fun instance_storage() -> layout
decision D5
  infer instance_storage(dense_table)
  forbid instance_storage(ecs)
  at crates/dt-data/src/state.rs "pub states: Vec<InstanceState>"
  at crates/dt-renderer/src/scene.rs "pub fn to_bytes"
```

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

## D8. Large scans streamed as fitted disks by byte range

Context:

- COPC is one LAZ 1.4 file with an octree, readable by byte range. `copc-streaming` 0.2.0 fetches hierarchy pages and chunks asynchronously and builds for wasm.
- The compute rasterizer of Schuetz et al. draws 1B points in 1.9 ms with LOD on an RTX 3090 at 2560x1140. It needs 64-bit atomic min, which wgpu offers on native only. No 4K or mid-range figure exists.
- Scans are context in a factory scene.
- D45 draws disks, and a disk takes a fit over the 16 nearest neighbours of its point: about 1.5M points a second on an Apple M1 Pro with all cores.

Decision: `scan-convert` fits a scan once and writes a tree of disks into one `.dtscan` file, and the viewer reads the parts of that file which the camera needs, on both targets, through the disk passes of D45. The first plan was to stream COPC and fit its nodes in the viewer.

- **Tree.** Leaves hold runs of up to 4,096 disks along a Z-order curve. Every 8 neighbours merge into one coarser chunk of at most 4,096 disks, one per filled cell of the finest grid that allows it, up to one root. A merged disk stands on a measured point, so a click names one from afar too. Children replace their parent, and the coarser levels add about 14% to the file.
- **File.** The index is at the end; a chunk is 16 bytes a disk and 4 bytes for its point's number in the source. The viewer reads the head, the index and then chunks, neighbours in one request.
- **Converter.** Up to 12M points are fitted in memory. A larger cloud is read twice: once for its box and density, once to sort the points into tiles on disk, which are fitted one after the other with the points around them.
- **Choice.** Each frame the CPU walks from the roots to the chunks whose disks project to at most 1.5 pixels, or coarser ones when the view needs more than 2M disks. A parent is drawn until all its children in view have arrived, so detail appears without holes. Chunks live in a pool of 256 MB, and those unseen the longest make room.
- **Particles.** A simulation loads the level with 10 points across a grid cell, whatever the camera sees.

Alternatives:

- COPC, as first planned: the viewer would decode LAZ and fit disks for each node while the camera moves, in the browser on one thread (D18). COPC files are LAZ files, so `scan-convert` reads them.
- The compute rasterizer first on native, as the research note recommends: it runs on native only, and a second point renderer doubles the test matrix.

Consequences: one point path to test on both targets. Measured on an Apple M1 Pro with a simulated scan of 100M points: `scan-convert` takes 68 s and 4.7 GB of memory; a view inside the hall loads in 0.4 s, reads 7% of the file and draws 2M disks at 25 ms a frame (p95). The file is large: 23 bytes a point, 2.3 GB where the LAZ file has 0.2 GB. A web server must answer range requests; from one that does not, only files up to 512 MB load. Sources have at most 2^32 points. Reverse if gate G2 shows the quad path cannot hold a usable point budget.

Sources: [research/renderer-pointcloud-splat.md](research/renderer-pointcloud-splat.md).

```claim
decision D8
  at crates/dt-io/src/tree.rs "fn merge"
  at crates/dt-io/src/convert.rs "fn fit_tiles"
  at crates/dt-renderer/src/scan.rs "fn choose"
  at crates/dt-viewer/src/stream.rs "async fn read_run"
```

## D9. Splat passes written in-house

Context:

- Inputs are PLY, SPZ and glTF `KHR_gaussian_splatting` (ratified 2026-09-03).
- The Khronos extension defines splat color as display-referred and requires blending before any transfer function, so splats need their own blend target.
- Shared depth, picking IDs, clipping and color handling all need changes inside the splat passes.
- Spark's rule of thumb is 1M to 5M splats on a computer. No 4K figure exists.

Decision: write the splat passes in-house, for trained splats only; point clouds take the unsorted path of D45.

- **Files.** `dt-io` reads all three formats into one 32-byte form, in chunks of 4,096 neighbors that are ordered by what each splat adds to the picture (opacity times area). Color coefficients up to degree 3 take 48 bytes more.
- **Order.** When the camera, the picture size or a placement changes, a compute pass projects the splats of visible chunks and writes a 20-bit distance key; a 4-bit radix sort ported from the PlayCanvas engine (MIT) orders all placements together. Until the next change the draw reads the same list again. It needs at most 5 storage buffers, no subgroups and no waiting between workgroups.
- **Color.** Splats blend back to front in display color, as in training, in a target of their own. The result goes over the scene before tone mapping: one pass tone-maps the scene color behind it, mixes, and stores the color that the tone curve (D22) turns into the mix. Bloom, particles and panels then treat splats like any surface.
- **Depth.** Opaque parts and scans hide splats per pixel. Where splats cover more than half of a pixel, their mean depth hides paths, particles and panels.
- **Budget.** At most `Settings.splat_budget` splats are drawn, 2M by default. Past it every chunk leaves out the same share, its least visible splats first.
- **Updates.** `SplatBuffers::write_chunk` replaces one chunk of a placement without touching the others, so that splats can arrive while the scene is on screen.
- **Document.** `splats` lists a file with the placement of D45, a `visible` value or signal, and `obstacle`: grid cells of a simulation (D17) are solid where splats at least half opaque cover a tenth of a cell face, so a stray splat blocks nothing.
- **Pick.** `dt.splat.click` names the splat that adds the most light to the pixel, by its index in the source file.

Alternatives:

- The radix sorts of `wgpu_sort` and `web-splat`: a workgroup spins until earlier ones finish, which WebGPU does not promise on Apple and ARM GPUs, and they need more workgroup memory than the default limit.
- Existing Rust implementations: each is tied to another frame graph (Bevy, Burn, Rerun) or is a single-model viewer without LOD or streaming.

- Compositing after tone mapping, planned here at first: particles and panels in front of splats would need a second path after it.
- One instance of six vertices per splat: 3.9M splats took 63 ms a frame, against 46 ms with indexed batches of 1,024.

Consequences: on an Apple M1 Pro at 1600 x 900 the median frame is 13 ms without splats, 17 ms with 1.0M, 26 ms with 1.9M and 46 ms with 3.9M drawn. The sort takes 3 ms of the last one; vertices and blending take the rest. At 1920 x 1080 1.5M drawn splats add 5.3 ms while the camera stands still and 8.2 ms while it moves. There is no LOD tree: the budget only drops small splats, so a scene far above it loses detail near the camera too. Splats show the light of their photos, cast no shadows and take none. Views that the photos do not cover show wrong colors. The browser unpacks a file on its main thread: 0.2 s for 194,000 splats with the download, so files of millions stop the page for seconds. WebGL2 (D38) draws no splats, as projecting and sorting them take compute shaders.

Sources: [research/renderer-pointcloud-splat.md](research/renderer-pointcloud-splat.md).

```claim
decision D9
  at crates/dt-io/src/splat.rs "pub fn sh_basis"
  at crates/dt-renderer/src/sort.rs "pub(crate) struct RadixSort"
  at crates/dt-renderer/src/splat.rs "pub fn write_chunk"
  at crates/dt-renderer/src/splat.rs "seen_from: Option<Eye>"
  at crates/dt-renderer/src/shaders/splat.wgsl "fn fs_composite"
  at crates/dt-data/src/splat.rs "pub struct SplatSpec"
  at crates/dt-viewer/src/splat.rs "pub fn describe"
```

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

```claim
fun ui_backend(operation) -> library
decision D10
  infer ui_backend(layout, taffy)
  infer ui_backend(text, parley)
  infer ui_backend(paint, vello)
  at crates/dt-ui/Cargo.toml
  at crates/dt-ui/src/lib.rs "fn paint_panel"
```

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

```claim
fun transport(plane) -> protocol
decision D12
  infer transport(control, rest_json)
  infer transport(data, websocket)
  infer batch_encoding(arrow_ipc)
  at crates/dt-api/src/server.rs "pub fn router"
  at crates/dt-api/src/wire.rs "arrow_ipc::writer::StreamWriter"
```

## D13. Adapters run only in the native runtime

Context: OPC UA, MQTT and Modbus need raw TCP sockets, which browsers do not provide.

Decision: protocol adapters run only in the native runtime. The browser can be a client of a runtime. D30 adds direct data input from the host page.

Alternatives:

- Adapters in the browser build: not possible without raw TCP sockets.

Consequences: the browser needs a native runtime for protocol adapter access. A static host can feed its own signals through the embedding API in D30. Protocol adapters are planned.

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

```claim
fun signal_storage() -> policy
decision D14
  infer signal_storage(latest_value)
  infer signal_dirty_list(deduplicated)
  infer older_sample_policy(ignore)
  at crates/dt-data/src/signal.rs "s.time_ns < self.time_ns[i]"
  at crates/dt-data/src/signal.rs "self.dirty.push(s.id)"
```

## D15. Bindings as columnar kernels

Context:

- A local benchmark of one expression on one machine: a threshold kernel costs 0.6 ns per element, fasteval 27 ns, cel 0.16 333 ns and Rhai 1.27 434 ns per evaluation. An interpreter handles about 3k evaluations per millisecond.
- AWS IoT TwinMaker, Azure 3D Scenes Studio, Grafana and ThingsBoard all bind as source reference, mapping table and target, with rules shared across elements.

Decision: bindings are declarative mappings compiled to columnar kernels. A CEL expression defines a derived signal and runs once per source change. The current implementation resolves bindings into pairs indexed by signal, compiles color maps at resolve time and applies them to dirty signals. Grouping by mapping and target and CEL-derived signals remain planned.

Alternatives:

- An interpreter per bound element (fasteval, cel, Rhai): 27 to 434 ns per evaluation against 0.6 ns per element for a kernel.
- evalexpr: AGPL-3.0-only, excluded.

Consequences: a new mapping kind currently extends the `Mapping` enum and its evaluator. Gate G7 decides whether the browser build keeps cel.

Sources: [research/data-api.md](research/data-api.md).

```claim
decision D15
  infer binding_input(dirty_signals)
  infer binding_output(instance_state)
  require binding_input(dirty_signals) => signal_dirty_list(deduplicated)
  forbid binding_output(runtime_write)
  at crates/dt-data/src/binding.rs "by_signal: Vec<Vec<(u16, u32)>>"
  at crates/dt-data/src/binding.rs "pub fn apply"
```

## D16. Event bus, write-back off by default

Context:

- A slow event sink must never block the frame.
- An OPC UA write returns a status per node that can report success the device did not verify, and rollback is the client's job.

Decision: events go through a bus with a bounded queue per sink. Hover and camera events conflate to the latest. Other events drop the oldest and count the loss. Write-back is off by default: writable signals come from an explicit allow list with range and rate limits, a command succeeds only after the subscribed value reads back, and every command is logged.

Alternatives:

- Trusting the write status: it can report success the device did not verify.

Consequences: a signal outside the allow list cannot be written, and a command needs a subscription on the signal it writes.

Sources: [research/data-api.md](research/data-api.md).

```claim
decision D16
  infer event_delivery(bounded_queue)
  infer event_overflow(drop_oldest)
  forbid action_write_scope(runtime)
  at crates/dt-data/src/event.rs "self.dropped += 1"
  at crates/dt-viewer/src/twin.rs "self.store.write(&[sample])"
```

## D17. Simulation as fields and fixed-step solvers

Context:

- No surveyed visualization client (Cesium, iTwin, deck.gl) solves fluid equations. They replay results or move particles through data.
- Solvers written in WGSL fit WebGPU default limits (128 MiB per storage binding, and a 256^3 f32 channel is 64 MiB).
- rapier3d 0.36.1 is Apache-2.0, has no Bevy dependency, builds for wasm and documents cross-platform determinism.
- Every throughput figure in the research note comes from OpenCL, CUDA or a README. None was measured on wgpu.

Decision: simulation is a set of fields stepped by fixed-step solvers, with rapier3d for rigid bodies. D35 places rigid bodies in the runtime with a document `physics` entry, in place of parts tagged in the scene file, and outside the `Solver` trait.

Alternatives:

- Avian for rigid bodies: requires Bevy.
- FLIP, MPM and SPH liquids, lattice Boltzmann (FluidX3D's license forbids commercial use), soft bodies, two-way fluid-body coupling: excluded.

Consequences: the main risk is that a wind field driven by live signals reads as a prediction. Every field carries provenance and unit, shown wherever it is displayed. Results that must be accurate come from an imported file or an external solver through the `Solver` trait. Gate G6 sets the solver grid sizes.

Sources: [research/sim-physics.md](research/sim-physics.md).

```claim
decision D17
  infer solver_step(fixed_dt)
  infer solver_frame_steps(capped)
  infer particle_solver(gpu)
  at crates/dt-sim/src/scheduler.rs "while self.accumulator >= dt && steps < self.max_substeps"
  at crates/dt-sim/src/particles.rs "impl Solver for ParticleSolver"
  at crates/dt-sim/src/shaders/advect.wgsl
```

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

```claim
decision D19
  infer material_coordinates(object_space)
  infer material_parameters(procedural)
  at crates/dt-renderer/src/material.rs "pub struct Material"
  at crates/dt-renderer/src/shaders/pattern.wgsl "fn eval_pattern"
```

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

```claim
decision D20
  infer shadow_cull(cluster)
  infer shadow_cascades(4)
  require shadow_cull(cluster) => mesh_draw_scheme(cluster_vertex_pulling)
  at crates/dt-renderer/src/shadow.rs "CASCADES: usize = 4"
  at crates/dt-renderer/src/renderer.rs "cull(encoder, k + 1);"
```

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

```claim
decision D21
  infer lighting(environment_map)
  infer lighting(analytic_sun)
  at crates/dt-renderer/src/env.rs "pub fn extract_sun"
  at crates/dt-renderer/src/env.rs "pub fn bake"
```

## D22. Khronos PBR Neutral tone mapping

Context: digital twins show brand and safety colors (RAL yellow, signal red) and status colors from bindings. A tone mapper that shifts hue or desaturates mid-tones changes those colors.

Decision: the HDR buffer (`rgba16float`) is scaled by exposure and mapped with Khronos PBR Neutral into an `rgba8unorm-srgb` target, then FXAA writes the output. PBR Neutral leaves base colors under normal exposure unchanged up to 0.76 and compresses only highlights.

Alternatives:

- ACES filmic: shifts hues and darkens and desaturates mid-tones, so a status color does not match its legend.
- AgX: better highlight roll-off than ACES, but also changes mid-tone saturation.

Consequences: colors match their legends under normal exposure. Highlights desaturate towards white, which a film look would handle with more contrast.

Sources: [research/renderer-shading.md](research/renderer-shading.md).

```claim
fun tone_mapper() -> algorithm
decision D22
  infer tone_mapper(pbr_neutral)
  at crates/dt-renderer/src/shaders/tone.wgsl "fn pbr_neutral"
```

## D23. One event bus with Rust hooks and document rules

Context: the twin mixes realistic parts with virtual panels and HUDs. A click on a part has to do something local (select it, open a panel) and something remote (tell external systems). Panels show external signals and also values other components produce, such as an operator's acknowledgement. The behavior has to be set by Rust code in an app and by the runtime's document, natively and in the browser alike.

Decision: each viewer has one event queue, `dt_data::Bus`. Input and components emit events with CloudEvents names (`dt.part.click`, `dt.ui.button`, `dt.key.down`). `Bus::dispatch` runs the hooks whose type pattern matches each queued event, in the order they were added. Events a hook emits join the queue and run in the same dispatch, as gpui flushes its effect queue; at most `MAX_DISPATCH` events run per call. Every dispatched event then goes to the runtime connection. Rust code adds hooks with `Bus::on`. The document adds `rules` (`on`, `select`, `do`), and the viewer runs them from a built-in hook. Actions are `open`, `close`, `set` and `toggle`. `set` and `toggle` write to the viewer's signal store, so panels, counts and bindings read component-written values exactly like external signals.

Alternatives:

- Callbacks owned by each widget: behavior would live in code only, the runtime could not change it, and a value one widget produces would have no path to another widget or to a binding.

Consequences: one place sees every event, in order, for both local behavior and the outside sinks. Rules cover the common cases without code; anything else is a Rust hook. Values written by actions stay in the viewer: they are not sent to the runtime as signal writes, which keeps D16 (no write-back by default). External systems learn about them from the `dt.ui.button` events. The runtime's physics thread is one such reader: it runs the actions of a pressed button that set an input of its own forces, surfaces and holds (D37, D47).

Sources: [research/ui-layer.md](research/ui-layer.md) (section 8).

```claim
fun action_write_scope() -> scope
decision D23
  infer action_write_scope(viewer)
  infer event_hooks(dispatch_before_send)
  require event_hooks(dispatch_before_send) => event_delivery(bounded_queue)
  at crates/dt-data/src/event.rs "while done.len() < MAX_DISPATCH"
  at crates/dt-viewer/src/twin.rs "self.bus.dispatch(&mut self.world)"
```

## D24. World panels as camera-facing textures that fade behind geometry

Context: a panel opened on a part has to stay readable from any camera angle, stay attached to the part when the camera moves, and still show that the part is behind something.

Decision: `dt-ui` paints each panel with vello into its own texture, only when its content changed. `dt_renderer::Renderer::encode_overlays` draws the textures after FXAA as screen rectangles. A world panel faces the camera, sits above and right of its anchor point (flipped to stay on screen) and keeps its pixel size up to `FULL_SIZE_DISTANCE` (12 m), shrinking beyond to half size. Its depth is the anchor's, moved up to 0.5 m towards the camera; where the scene depth buffer is closer, the panel is drawn at `OCCLUDED_ALPHA` (25%). HUD panels sit at a screen corner with no depth test. Input tests HUD panels, then world panels nearest first, then the scene pick.

Alternatives:

- Panels as fixed planes in the scene: readable only from the front and unreadable at a distance.
- Always on top: hides which part is in front of which.

Consequences: panels stay readable and attached; text is sampled from a texture painted at device pixel scale, so it stays sharp while the panel is at full size. A panel behind a pillar shows through at 25%. Panels are not lit and cast no shadows.

```claim
decision D24
  infer world_panel_occlusion(fade)
  infer panel_hit_priority(hud_first)
  at crates/dt-ui/src/lib.rs "OCCLUDED_ALPHA: f32 = 0.25"
  at crates/dt-ui/src/lib.rs "pub fn hit"
  at crates/dt-renderer/src/shaders/overlay.wgsl "fn fs_overlay"
```

## D25. Per-signal history rings for charts and trails

Context: launch and fleet HUDs plot the last seconds or minutes of a signal (altitude against mission time, an AGV's trail). The signal store (D14) keeps only the newest value per signal, so a chart would start empty each time a panel opens.

Decision: `dt_data::History` keeps a bounded ring (`DEFAULT_CAPACITY`, 3600 samples) per tracked signal. The viewer records every batch and every action write into it. A signal is tracked when a chart or trail first reads it, and at document load and on catalog growth through glob patterns taken from the document's chart and trail signals (`{n}`, `{part}` and `{family}` become `*`), so history starts before a panel opens. `Resolver::series` returns (seconds before the newest sample, value); `Resolver::series_by` pairs a signal with another written at the same times (a mission clock, a distance) and returns (newest x minus x, value).

Alternatives:

- Keeping only the latest value per signal: charts would show only what arrived while the panel was open.
- History on the runtime, fetched over REST: adds a round trip and a server query per chart; the viewer already receives every sample.

Consequences: memory grows with tracked signals only (about 58 KB per signal at full capacity). History starts at connection; older data needs the runtime's history endpoint, which does not exist yet. Charts use the producer's clock, so a viewer with a skewed clock still draws the newest sample at the right edge.

```claim
fun history_storage() -> policy
decision D25
  infer history_storage(tracked_rings)
  infer history_capacity(default, 3600)
  require history_storage(tracked_rings) => signal_storage(latest_value)
  at crates/dt-data/src/signal.rs "DEFAULT_CAPACITY: usize = 3600"
  at crates/dt-viewer/src/twin.rs "fn history_patterns"
```

## D26. Declarative widget tree laid out with taffy

Context: a SpaceX-style webcast bar or an FSD-style status column needs gauges, tapes, charts and timelines arranged in rows, columns and grids. The label and value rows of D10 could not express that, and app code should not be needed to build a HUD.

Decision: a panel in the document has `body` (or the older `rows`), a tree of `dt_data::Node`. Containers are `row`, `column` and `grid`; widgets are readout, gauge, tape, bar, chart, timeline, status, signal, count, bound, button, field, text and divider. Each variant is told apart by its one required key, and shared box fields (gap, padding, width, height, grow, align, justify) sit next to it. The viewer resolves the tree to `dt_ui::Node`s with values, and `dt-ui` lays it out with taffy (flexbox and grid). Leaves have fixed intrinsic sizes from their text and kind, so there is no measure callback. A `theme` in the document gives the default `style`, and each panel's style is layered over it. Button events carry the node's index path (`"node": [0, 2]`).

Alternatives:

- Fixed label and value rows: cannot place gauges side by side or a chart under a clock.
- Rendering HTML in a webview: not available natively, and the panel texture path (D24) would need a second renderer.

Consequences: documents describe complete HUDs; `launch.json` and `factory.json` are the examples. Text-measured leaves keep layout deterministic across native and browser, since only the embedded fonts are used. A panel repaints in full when any value in it changes.

```claim
decision D26
  infer panel_content(widget_tree)
  require panel_content(widget_tree) => ui_backend(layout, taffy)
  at crates/dt-data/src/ui.rs "pub enum Node"
  at crates/dt-ui/src/widgets.rs "fn container_style"
```

## D27. Scene overlays as GPU ribbons and outlines from bindings

Context: an FSD-style view draws in the scene: planned paths and trails on the floor, rings under objects, flow along a conveyor, and outlines on parts in a state. These must sit in 3D, be hidden by geometry and stay cheap at 60 Hz.

Decision: the document's `scene` lists `path`, `trail` and `marker` entries whose coordinates and colors come from signals. The viewer turns them into `dt_renderer::Path` ribbons each frame (`set_paths`): flat ribbons lifted 2 cm or camera-facing lines, with width, glow, an animated dash moved by `settings.time` on the GPU, and an `intensity` above 1 for bloom. A `marker` with `on` repeats under every part the selector picks, filtered by `when`. Outlines are a binding target: `outline` maps a value to a color in `InstanceState.outline`, and the renderer's outline pass draws the silhouette of those parts additively into HDR, grouped by color.

Alternatives:

- Drawing overlays into panel textures: no depth, no perspective, and nothing ties them to the floor.
- Extra meshes in the scene: rebuilding meshes for moving paths costs more than one ribbon buffer, and outlines would need per-part mesh copies.

Consequences: paths and outlines are depth-tested and get bloom like lit geometry. Geometry is rebuilt every frame on the CPU (632 points in the factory document); paths past 65536 vertices are dropped whole. Outlines need the visibility buffer, so they follow the renderer's culling.

```claim
decision D27
  infer scene_marks(gpu_ribbons)
  infer outline_input(visibility_buffer)
  require outline_input(visibility_buffer) => mesh_geometry_ids(visibility_buffer)
  at crates/dt-renderer/src/renderer.rs "pub fn set_paths"
  at crates/dt-renderer/src/shaders/outline.wgsl
  at crates/dt-data/src/binding.rs "Target::Outline =>"
```

## D28. Panel effects: glow, backdrop blur, gradients, springs, fade

Context: HUD panels over a moving scene need contrast without hiding it, and values that jump at 30 Hz are hard to read.

Decision: `PanelStyle` sets per-panel effects, all off by default. `blur` blurs the scene behind the panel's rounded box (from the bloom mip chain with a 3x3 tent); `glow` adds a soft halo outside the box, for which the texture gets a margin of ceil(glow) + 2 logical px; `background` takes a solid color or a vertical gradient. `spring` animates numbers with a critically damped spring (response time T, stiffness (2 pi / T)^2, substeps of at most 1/240 s), keyed by node path. `fade` fades a panel in with smoothstep over its first seconds. `Ui::tick` advances springs and fades and reports whether anything still moves, so the viewer redraws only then.

Alternatives:

- Flat panels with instant value changes: numbers flicker at 30 Hz and panels are hard to read over a bright scene.
- CSS-like transitions on every property: more than these panels need; springs on numbers and a fade cover the cases in the example documents.

Consequences: effects cost GPU time per panel (the blur reads the existing mip chain; glow takes 24 taps). Screenshots tick the UI by 10 s first, so springs and fades are settled in shots.

```claim
decision D28
  infer panel_animation(springs_and_fade)
  infer backdrop_source(bloom_mips)
  at crates/dt-ui/src/lib.rs "pub fn tick"
  at crates/dt-renderer/src/shaders/post.wgsl "fn fs_downsample"
```

## D29. Liquid glass as a panel material

Context: the owner asked for the liquid-glass look (github.com/bilalgursen/liquid-glass) on panels: frosted glass whose rim bends what is behind it, with a tint, a rim light and a shadow. Panels are textures over a 3D frame (D24), not DOM elements, so the reference's React components and page snapshot do not apply.

Decision: `style.glass` in a document turns a panel's background into liquid glass. `kind: card` (default) pulls the scene towards the centre at the rim under a frost, a saturation boost and a dark tint, with a light line inside the rim and an outline on the edge; `kind: lens` bends the scene through a bevel, splits its colours and adds a rim light, inner shading and a caustic. Every optic is a field with the kind's default (`GlassSpec::resolved`). The renderer draws it in the overlay pass from the backdrop blur chain (D28): `dt_renderer::Glass` on `Backdrop`, with the overlay quad grown to fit the drop shadow. `dt-ui` skips the panel's own background and border when a panel has glass.

Alternatives:

- CSS `backdrop-filter` or an SVG displacement map (the reference's fallback): there is no DOM behind a panel, only the rendered frame.
- A full port of the reference engine (32-tap frost, reflections of neighbouring glass, droplets, cohesion): costs too much per pixel at panel sizes, and panels have no presses or neighbours to react to.

Consequences: glass costs one to three blurred reads of nine taps per panel pixel plus the shadow's SDF, inside the overlay pass. The frost reads half-resolution levels, so a sharp lens (`frost` 0) looks slightly soft. Text colours stay the theme's; a light tint needs dark text in the theme.

```claim
decision D29
  infer glass_composition(renderer_overlay)
  require glass_composition(renderer_overlay) => backdrop_source(bloom_mips)
  at crates/dt-data/src/ui.rs "pub fn resolved(&self) -> GlassLook"
  at crates/dt-renderer/src/shaders/overlay.wgsl "fn liquid_glass"
```

## D30. Embed the viewer as a custom element over a page-driven wasm Viewer

Context: the owner wants the twin inside their own web applications, including React apps. The app feeds signals and the document itself (no runtime needed), receives the twin's events, and can also point the twin at a runtime.

Decision: `dt-viewer` becomes a library plus binary. `Stage` (`crates/dt-viewer/src/stage.rs`) holds the renderer, panels, twin, orbit camera and input state and renders into any texture view; the winit app and the browser both drive it. `dt-web` is a wasm-bindgen cdylib whose `Viewer` draws into a canvas the page owns and takes JSON over the boundary: `load` (document), `write` (values by path), `emit`, `select`, `focus`, `take_events`, `panels`, `part_id`, `parts`. `Twin` gained the matching app-fed calls; with `collect_events` it keeps every dispatched event in an outbox. `packages/web` wraps the module in `<digital-twin>`: it fetches the scene, sizes the canvas with a `ResizeObserver` in device pixels, forwards pointer, wheel and key input, calls `frame` from requestAnimationFrame (which renders only when `Stage::wants_frame`), drains the outbox into `twin-event` DOM events validated with effect Schema, and queues calls made before the viewer is ready. `packages/react` is a thin `<DigitalTwin>` component over the element.

Alternatives:

- Run the dt-viewer winit app in the page: winit appends its own canvas and owns the event loop, so the page cannot size the canvas, mount several twins or call into the twin.
- A React-only component: Vue, Svelte and plain pages would need their own wrappers; a custom element works in all of them, and the React wrapper is 80 lines.
- Typed bindings through serde-wasm-bindgen: JSON strings keep the Rust side free of JS types; the TypeScript side validates what comes back.

Consequences: one wasm module (8.5 MB, 2.3 MB gzipped) serves every twin on a page; each element has its own device and scene. A twin with no runtime, no animation and no input renders no frames. Selection from the app can target a part out of view; `focus` turns the camera to it, since world pop-ups only draw where their anchor is on screen. Events and values cross as JSON each frame, which is negligible next to the frame itself.

```claim
fun frame_driver(target) -> implementation
decision D30
  infer frame_driver(native, stage)
  infer frame_driver(browser, stage)
  infer frame_driver(?target, stage) and device_limits(webgpu_default) => common_frame_path(?target)
  infer browser_input(page_or_runtime)
  infer browser_idle_frame(skip)
  require frame_driver(browser, stage) => device_limits(webgpu_default)
  at crates/dt-viewer/src/stage.rs "pub fn wants_frame"
  at crates/dt-web/src/web.rs "if !self.show.wants_frame()"
  at packages/web/src/element.ts "this.#queue.splice(0)"
  at packages/react/src/index.tsx "createElement(\"digital-twin\""
```

## D31. Declarative part motion over the instance buffer

Context: the owner wants every part to be able to move: constant motion, rotation, oscillation, and motion driven by external signals, with realistic examples (rollers at belt speed, robot joints, cabinet doors). Scale was explicitly deferred. The renderer culls on the GPU from each instance's transform, so rewriting an instance's transform moves it, its shadow and its pick.

Decision: motion is part of the document. A `motions` entry selects parts (family, mesh-name glob, part ids) and lists steps in the part's frame: `rotate` about an axis and pivot by `angle` degrees, `translate` along an axis by `distance`, or `position` and `heading` in world space. Each amount is a number or `offset + scale * source`, where the source is a signal (its smoothed value, or with `integrate` its running integral, for speeds), `rate` per second, or a `wave`. Signal paths take `{n}`, `{part}`, `{family}`, `{parent.n}`, `{root.n}` and `{depth}`. Scene instances carry an optional parent (`dt_scenegen::Instance::parent`, written into the scene file meta as `parents`); a part's pose is its parent's motion applied to its rest pose, then its own steps, so carried parts (bolts on a link, a handle on a door) follow without entries of their own. `dt_data::Motions` resolves and evaluates the entries; `Twin::animate` runs once a frame after `update`, updates poses and bounding spheres (markers, selection, panel anchors) and rewrites the moved instances with `Renderer::set_instances`, one write per run of nearby instances. World panels opened on a part keep their anchor in the part's frame.

Alternatives:

- A scene graph with per-frame transforms from the app: the app would compute kinematics and push transforms every frame across the wasm boundary; documents could not describe motion, and the runtime path would need a transform stream next to signals.
- A GPU motion pass that evaluates steps in a compute shader: scales to millions of moving parts, but signals, smoothing and integration live on the CPU, and the owner deferred scale.

Consequences: the twin keeps rest and current transforms for every instance (96 bytes each) and re-evaluates every moving part and its descendants each frame on the CPU; the factory document moves about 7,000 of 20,000 parts at a web frame p50 of 15 ms. A document with motions renders every frame. Mesh-specific geometry still matters: a door turns about its hinge because its mesh origin is on the hinge edge, and a robot joint because each link's origin is on its joint axis. Scene bounds are not updated, so a part that moves far outside the scene's bounds may lose shadows.

```claim
decision D31
  infer pose_order(parent_first)
  infer motion_output(instance_transform)
  require motion_output(instance_transform) => instance_storage(dense_table)
  at crates/dt-data/src/motion.rs "world[p] * rest[p].inverse() * rest[i]"
  at crates/dt-viewer/src/twin.rs "renderer.set_instances(queue, first, &run)"
```

## D32. Complex panel geometry via silhouette SDFs, curved widgets and procedural 3D surface grids

Context: panels were limited to rounded rectangles (`RoundedRect` in `dt-ui` and `round_rect` in `overlay.wgsl`), flat flexbox/grid containers, straight timelines, and flat screen quads. A SpaceX-style launch HUD needs a parabolic bottom dome, a curved ascent trajectory timeline, angled/chamfered side panels, and curved cockpit or world-space 3D surfaces without hardcoding one shape per effect.

Decision: extend panel geometry along three orthogonal axes that compose with existing backdrop blur, liquid glass (D29), glow and hit testing:

- **2D silhouettes (`PanelStyle.shape` / `dt_ui::Shape`).** Presets (`rect`, `pill`, `chamfer`, `arch` with `rise`, `edge` and `shoulder`, `polygon`) and arbitrary SVG `path` (`d` + `view_box`) compile to a `kurbo::BezPath` for background fills, silhouette clipping, border strokes and winding-number hit tests (`crates/dt-ui/src/shape.rs`). When backdrop blur or liquid glass uses a non-rect shape, `dt-ui` bakes a compact `R16Float` Euclidean SDF texture (capped at 128 px on the long side, cached by shape, size, margin and scale so 30 Hz value updates skip SDF work) and binds it at binding 5 of `overlay.wgsl`. `round_rect` stays the fast path for `rect` and `pill`.
- **Curved widgets and internal layout (`Node`).** `Timeline` takes `curve` for a parabolic trajectory arc with de Casteljau elapsed fill and a tangent vehicle marker; `Stack` overlays children in a 1x1 taffy grid cell; `Arc` lifts row children along a parabola across their horizontal span; `Vector` draws styled SVG path layers; `BoxSpec.offset` shifts any child post-layout.
- **3D curved and perspective surfaces (`PanelSpec.surface` / `dt_ui::Surface`).** `overlay.wgsl` draws each panel as a procedural `TriangleList` grid (`cols * rows * 6` vertices, no vertex buffer). `Screen3d` bends (`bend`, `curve_y`) and tilts (`pitch`, `yaw`) screen-docked HUDs in perspective; `World3d` (`world_size`, optional `rotation`) projects curved 3D meshes through `view_proj * panel_model` with per-pixel reverse-Z scene depth occlusion. `dt_ui::surface::unproject_uv` inverts the projected grid for pointer hit testing.

Alternatives:

- Rounded rectangles with hardcoded shader shapes: every new silhouette (parabola, chamfer, notched polygon, SVG path) would need a separate WGSL SDF function and could not accept arbitrary vector paths from documents.
- Tessellating custom 3D panel vertex buffers on the CPU: adds per-panel GPU buffer management when a procedural grid in `vs_overlay` handles flat (`1x1`, 6 vertices) and curved (`32x4`, 768 vertices) panels uniformly.

Consequences: backdrop blur, liquid glass refraction/bevels/shadows and hit tests conform to any 2D silhouette, and `launch.json` runs at 13.1 ms frame p50 / 2.0 ms UI paint p50 natively (14.5 ms / 2.0 ms in Chromium). Very sharp concave corners on wide panels are slightly smoothed by the 128 px SDF cap. World-space 3D surfaces fade to `OCCLUDED_ALPHA` per pixel behind scene geometry rather than writing depth.

```claim
decision D32
  infer arbitrary_silhouette(sdf)
  infer curved_panel_hit(inverse_projection)
  at crates/dt-ui/src/shape.rs "MAX_SDF_DIM: f32 = 128.0"
  at crates/dt-ui/src/surface.rs "pub fn unproject_uv"
  at crates/dt-renderer/src/shaders/overlay.wgsl "fn vs_overlay"
```

## D33. Part model as a containment graph walked in one topological order

Context: external catalogs and semantic databases need every part and group of the twin once, with names, properties and relations, and they need subsystem queries: an object and everything below it, cut at a depth when the twin is large (issue #2). The only stored relation was `Instance::parent`, the mount tree that motion uses (D31). A station belongs to its line and to a floor zone, and two subsystems can share a part, so one parent per node cannot express membership. How large twins get is open, so a page must cost about the same at any size, and the server should not hold memory per walking client.

Decision: the runtime serves a part model whose nodes are parts (key `part/<PartId>`) and groups (string keys such as `line/3`), joined by `contains` edges into a directed acyclic graph.

- **Edges.** Three sources: the scene's groups (the generator's hall, floor, structure, lines, stations and zones; the converter's assembly tree later), the document's `groups` (members by node key, mesh family, mesh glob or PartIds), and mounts, so a part contains what is mounted on it. A document whose groups form a cycle or name an unknown node is refused with 422, and the graph stays as it was.
- **Graph.** `dt_data::Graph` stores members and containers as compressed sparse rows plus one topological order (Kahn's algorithm, groups first) and each node's rank in it. A walk of the whole twin is a slice of that order, so a page costs O(limit). A subsystem walk is a breadth-first search from the root with a visited bitset and an optional depth limit, sorted by rank; the hub keeps the last 8 subsystem walks so later pages skip the search. Every record lists the keys of its containers, so a client that stores incoming edges gets each edge once, and in walk order it has seen every container before its members.
- **Cursors and generations.** A page's `next` cursor carries the generation, root, depth, offset, page size and fields, so it alone fetches the next page; `limit` or `fields` sent with it replace its own. The server keeps no walk state. A generation is an FNV-1a hash of the model and the document's groups. Each graph is immutable. A document that changes the groups makes a new graph current, publishes `dt.model.changed`, and keeps up to 8 earlier graphs while their walks fetch pages at least every 10 minutes; a cursor to a dropped graph gets 410.
- **Fields.** Each record always carries what costs a lookup: key, kind, name, containers, member count, properties and the box around the node and everything below it at rest; for parts also PartId, family, `{n}`, mesh, mount and the part's own box. `fields=` adds `rest`, `pose`, `state` and `signals`, which need the bindings and motions evaluated. Meshes come separately: a list with counts, and one mesh as binary glTF.
- **Live values.** The runtime resolves the document's bindings and motions against the model as a viewer does (`dt_data::Live`), on its own copy of the signals those read, and evaluates them when a request asks for live fields. Selection and “local/” values stay in each viewer and are not reported.
- **Encoding.** JSON in snake_case. Arrow pages wait until a measurement shows JSON is the limit.

Alternatives:

- A mount tree walked with per-client server state: one parent per node cannot put a station in both a line and a zone, and a server-side iterator per client needs expiry and memory per client. An immutable graph per generation with an opaque cursor needs neither.
- Depth-first preorder from each root: lists a shared node once per path, or needs a visited set carried across pages.
- Offset paging over a mutable graph: a group change between pages shifts offsets, so nodes are skipped or repeated. Pinning the cursor to its generation keeps a walk consistent.

Consequences: on the development machine (Apple M1 Pro, release build), `make model-check` on a 100 000-part factory (1482 groups, 102 836 edges) walks all 101 482 nodes in 224 ms at 5000 nodes a page: 21 pages, 10 ms median per page, 39.5 MB of JSON, about 390 bytes a node. The `line/0` subsystem (2532 nodes) takes 6 ms. Pages of one walk come from one graph, but live values are read when each page is served, not at one instant; each page reports the signal store's `epoch`. Integrated motions such as belt rollers run on the runtime's clock, so their angles differ from a viewer's. D34 renders image snapshots of a node or subsystem.

```claim
fun model_relationship() -> kind
fun model_walk_order() -> order
decision D33
  infer model_relationship(containment_dag)
  infer model_walk_order(topological)
  infer cursor_consistency(generation)
  infer model_relationship(containment_dag) and model_walk_order(topological) and cursor_consistency(generation) => retained_graph_pages(stable_membership)
  infer model_live_pose(shared_motion)
  require model_live_pose(shared_motion) => pose_order(parent_first)
  forbid model_relationship(single_parent_tree)
  at crates/dt-data/src/model.rs "g.order = g.topological()?"
  at crates/dt-api/src/model_api.rs "inner.graph(c.generation, now)"
  at crates/dt-api/tests/model.rs "fn model_walks_live_fields_meshes_and_generations"
```

## D34. Snapshots rendered by the runtime on a GPU thread

Context: issue #2 also asks for images: an external program wants a picture of the twin, or of one subsystem in its current state, without a person keeping a viewer open. The runtime was headless; rendering lived in `dt-viewer` (window and offscreen `--shots`) and `dt-web`. A snapshot has to show what a viewer shows (binding colors, motion poses, panels) and say which state and which camera it shows, so a caller can repeat or compare shots.

Decision: `dt-runtime --render` (with `--parts`) starts a render thread that owns a wgpu device, a `Renderer` over the factory scene the viewers draw (`dt_viewer::prepare`) and a `Twin`. The thread reads the hub in process: `Hub::changes` gives catalog additions and samples since the last copy, `Hub::subscribe_document` the document.

- **API.** `GET /v1/snapshots` reports the renderer's status (`starting`, `ready`, `failed`) and the named views with their cameras. `POST /v1/snapshots` takes a JSON body and answers `image/png`. The subject is `root` and `depth`, resolved to the parts a walk with the same root and depth lists (D33), so a subsystem's image and its walk agree. The camera is a named `view`, an explicit `camera` (eye, target, field of view) or a `fit` (yaw, pitch, field of view, margin; the default with a root). Image up is +Z, or +Y for a camera looking straight down or up (`dt_renderer::Camera::up`). `others` shows, fades or hides the parts outside the subject; `highlight` tints the subject; `overlays` draws the document's panels and scene marks. Width and height run from 16 to 4096 (default 1280 x 720).
- **Headers.** `x-dt-camera` (the camera used, to repeat the shot), `x-dt-subject` (pixel rectangle of the subject's posed mesh boxes), `x-dt-parts`, `x-dt-generation`, `x-dt-epoch` (the signal store epoch the values were copied at, as in walk pages) and `x-dt-render-ms`.
- **Fit.** For the asked direction, the eye nearest the subject that keeps every corner of the subject's posed mesh boxes within 1 / margin of the image. In the camera's basis each image side is a constraint linear in the eye position, so the tightest corner per side gives the eye directly; on the axis that does not set the distance, bisection centers the projected corners.
- **Queue.** One shot renders at a time and 8 may wait; more answer 503 `RENDER_BUSY`. Between shots the thread copies signals and advances motions every 100 ms, so chart history and integrated motions such as belt rollers step at that interval whatever the time between shots.
- **Styles.** Each shot writes every instance's style: the bindings' style, with the subject highlighted and the other parts faded or hidden. `Renderer::set_styles` uploads hidden-bit changes as contiguous runs from a CPU copy of the instance buffer, so hiding most of a 100 000-part scene is a few buffer writes; one write per instance took about 110 ms at 20 000 parts.
- **Fade.** Pale grey at 85% over the material, opaque. The renderer has no transparent pass.

Alternatives:

- A connected viewer renders snapshots on request: an external program cannot count on a viewer being open, browsers throttle hidden tabs, and the request would need a reply path through the event bus to one chosen viewer. The runtime already holds the signals and the part model.
- A viewer process per request (`dt-viewer --shots`): a process start, device and scene upload per image, against 10 to 30 ms per shot in a warm thread.
- Transparent ghosting of the other parts: needs a sorted transparent pass in the renderer; fade gives the subject contrast without one.

Consequences: on the development machine (Apple M1 Pro, release build), `make snapshot-check` at 1280 x 720 renders at a median of 17 ms a shot (max 28 ms) on the 20 000-part factory and 27 ms (max 33 ms) on 100 000 parts; the renderer is ready 70 to 150 ms after the model. A runtime with `--render` needs a GPU and links `dt-viewer`, `dt-renderer`, `dt-ui` and wgpu; without the flag `/v1/snapshots` answers 503 `NO_RENDERER`. Shots show the runtime's state: selection and values with the “local/” prefix stay in each viewer, and integrated motions run on the runtime's clock (D33). The subject rectangle bounds mesh boxes, not silhouettes; on a robot the drawn pixels span about 90% of it on each axis.

```claim
fun snapshot_owner() -> process
decision D34
  infer snapshot_owner(runtime)
  infer snapshot_subject(model_walk)
  infer snapshot_subject(model_walk) and model_relationship(containment_dag) => snapshot_membership(shared_model)
  infer snapshot_queue_capacity(8)
  require snapshot_subject(model_walk) => model_relationship(containment_dag)
  require snapshot_subject(model_walk) => model_walk_order(topological)
  require snapshot_subject(model_walk) => snapshot_owner(runtime)
  at crates/dt-runtime/src/main.rs "render::spawn(hub.clone(), p, queue)"
  at crates/dt-runtime/src/render.rs "queue.jobs.recv_timeout(IDLE_SYNC)"
  at crates/dt-api/src/snapshot.rs "models.parts_under(&root, depth)"
  at crates/dt-api/src/snapshot.rs "const QUEUE: usize = 8"
```

## D35. Rigid-body contacts in the runtime with rapier3d and an exact distance check

Context: a twin has to notice when parts touch (an arm reaching through its fence, a crate falling off a rack), and programs act on it, so a contact is an event, not a picture in one viewer. Parts are static, moved by motions (D31), or free bodies. Convex hulls and millimeter tolerance are enough. D17 chose rapier3d.

Decision: the runtime (with `--parts`) simulates a document's `physics` entry on its own thread with rapier3d through `dt_sim::rigid::RigidWorld`, outside the `Solver` trait (its step context carries GPU handles), and publishes contacts on the event bus.

- **Bodies.** Entries select parts like motions and set `static`, `kinematic`, `dynamic` or `auto` (kinematic when a motion moves the part). Shapes are mesh convex hulls. Motions set kinematic poses before each step; a part and its mount never touch.
- **Touch test.** After each step, pairs near a moving body get an exact `parry` contact query on the end-of-step poses. A pair begins touching at 1 mm or less, or when the solver applied an impulse (a speculative contact can stop a falling body 6 mm short). It ends after 3 steps more than 4 mm apart, so settling does not flicker. The same inputs give the same events.
- **Outputs.** `dt.contact.begin` and `dt.contact.end` on the hub (Events). `physics.rules` run `set` and `toggle` into the hub's store. Contact counts and dynamic poses go out as signals. A `pose` motion step moves free bodies in viewers and snapshots through the same path as signal-driven parts.

Alternatives:

- Contact detection in each viewer: every viewer would report the same contact, a throttled background tab would miss it, and rules would run once per viewer. The runtime holds the signals and the model whether or not a viewer is open.
- Rapier's manifolds alone: they use start-of-step poses, so begins come a step late and deep kinematic overlaps reported stale depths.
- Trimesh shapes: parry has no trimesh-trimesh contact query, and hulls are within the tolerance needed.
- A new instance-transform message for poses: signals reuse the store, batches and the motion path.

Consequences: only moving bodies are visited, and an idle step skips rapier (0.01 ms). On an Apple M1 Pro (release), the 20 000-part factory with `documents/physics.json` has 2 532 bodies; with all 32 robots moving and 20 crates falling a step takes 0.41 ms p50 back to back and 2.2 to 2.4 ms p50 (4 to 5 ms p95) at the runtime's pace, as the CPU wakes from the 16 ms sleep with a lower clock and cold caches. A fence grid is a solid panel, and kinematic bodies pass through static parts while reporting the contact. Motions that run on time (`rate`, `wave`, `integrate`) follow the runtime's clock in the contact test and each viewer's own clock on screen, so such a body can be drawn away from where its contacts are found; drive a body whose contacts matter with signals. The browser build does not link rapier: only `dt-runtime` enables the `dt-sim` `rigid` feature.

```claim
fun physics_owner() -> process
decision D35
  infer physics_owner(runtime)
  infer contact_report(event_bus)
  infer contact_test(exact_query)
  infer free_body_pose(signals)
  require free_body_pose(signals) => motion_output(instance_transform)
  at crates/dt-runtime/src/main.rs "physics::spawn(hub.clone(), hub.model().expect(\"the hub has the model\"), link)"
  at crates/dt-sim/src/rigid.rs "query::contact(c1.position(), c1.shape(), c2.position(), c2.shape(), QUERY_DIST)"
  at crates/dt-runtime/src/physics.rs "fn run_rules("
  at crates/dt-data/src/physics.rs "pub fn pose_motions"
  at crates/dt-api/src/server.rs ".route(\"/v1/physics:impulse\", axum::routing::post(physics::impulse))"
```

## D36. Named panel looks: Material 3, ordered dither, color ramps and a device face

Context: every panel had the instrument look of D26 and D28 (thin gauges, beveled buttons), varied by color, blur and glass. A document that wanted a product-style panel or a pixel look had to set a dozen fields and still got the same widgets.

Decision: a style names a `preset` (`material`, `dither`, `gradient`, `device`). A preset is a set of default fields (`Preset::style`), so any field a document sets wins. A preset on a panel replaces the theme except its `seed` and `mode`, and a Material panel in a glass document gets no glass. Without a preset nothing changes.

- **Material.** Color roles come from one `seed` color through the `material-colors` crate (HCT, tonal spot scheme, 2021 spec), for a `dark` or `light` `mode`. Widgets follow the Material 3 sizes: 40 px buttons, connected button groups, progress indicators with a gap and a stop dot, and its type scale. The face stays Geist, as no second font is embedded. Threshold and series colors of a document keep their hue and move to tone 80 (dark) or 40 (light), so amber stays legible on a light panel.
- **Dither.** Fills, the background gradient, the scene behind the panel and the opening are thresholded per square cell with one 8x8 Bayer matrix, counted from the panel's corner. vello paints fills and background as nearest-sampled images with one texel per cell; the overlay shader draws the scene in a few tones and the opening. Text is never dithered.
- **Gradient.** `ramp` is a list of colors over a widget's whole scale, so the color at the end of an arc or bar tells its level. A widget with its own colors keeps them. The default ramp gets lighter with the value and reads without color vision.
- **Device.** Panels look like a physical instrument: a metal plate with grain and screws, a dial with a needle, recessed screens, LED bars, lamps and keys that move down when pressed. `device.finish` is `brushed` or `painted`; the background color is the color of the plate. Numbers are drawn as seven-segment digits where every character has a segment form, and as text otherwise. The grain is one generated tile per finish, so no image files are shipped.
- **Controls.** `choice` is a row of joined buttons that write one of several values to a signal. Material, dithered, ramp and device buttons show hover and press, also when selected; instrument buttons keep their look.

Alternatives:

- Free fields only: Material widgets differ in shape and size, which no color field expresses.
- Material colors written by hand per document: tones and contrast would be checked by eye, and a new brand color would mean picking nine colors again.
- Dithering the finished panel texture in the shader: it breaks up text and thin lines.
- Blue noise or error diffusion: noise needs a texture and has no visible pattern at 2 px cells; diffusion runs in sequence and crawls when a value moves.

Consequences: `documents/styles.json` shows one panel in every look, `documents/styles-widgets.json` the other widgets, and [design-panel-styles.html](design-panel-styles.html) has images of both (`make styles-page` renders them again). Text and label colors of each preset have a contrast of at least 4.5 on its background colors, on the lightest dithered scene tone and on the darkest and lightest shade of a device plate, by unit test; a document's own colors are not checked. Dithered panels are drawn on whole pixels, except world panels that distance shrinks and panels on a `surface`, whose cells are resampled. Material, device and dithered fills ignore `ramp`. The Bayer matrix exists twice, in `dither.rs` and `overlay.wgsl`, and has to stay the same in both.

```claim
decision D36
  infer panel_look(preset)
  infer dither_threshold(bayer8)
  infer material_colors(seed)
  require panel_look(preset) => panel_content(widget_tree)
  at crates/dt-data/src/ui.rs "pub fn layered("
  at crates/dt-ui/src/material.rs "pub fn from_seed("
  at crates/dt-ui/src/dither.rs "pub fn threshold("
  at crates/dt-renderer/src/shaders/overlay.wgsl "fn dithered_scene("
  at crates/dt-ui/src/widgets.rs "fn ramp_fill("
  at crates/dt-ui/src/device.rs "fn plate("
  at crates/dt-viewer/src/present.rs "fn preset_text_reads_on_every_color_its_panel_can_show"
```

## D37. Forces from document entries, and contact forces from the solver

Context: a production line is simulated by parts acting on each other: a push moves a crate, a gripper loses one that is too heavy, a press yields a blank past a force. D35 reports contacts but nothing in a document can push a body, and a contact does not say how hard it is.

Decision: a document's `physics` entry lists `forces` on dynamic bodies, evaluated by the runtime before each step, and every contact carries the normal force the solver applied.

- **Laws.** An entry selects parts and gives one of `push` (N, world or part axes), `spring` (stiffness and damping to a world point or another body, which feels the opposite force) and `drag` (quadratic, toward a flow). Amounts are constants, signals, rates or waves, as in motion steps (D31).
- **Stability.** Forces are held constant over a step, so a stiff spring gains energy each step. An entry whose springs exceed `MAX_SPRING_LOAD` on a body is refused with the ratio. At 60 Hz a spring at the center of mass may reach 3 600 N/m per kg. Drag too strong for the step is scaled down to approach its balance without passing it. Stiffer ties belong in the solver as joints.
- **Sleep.** A body wakes when its total force changes, so a crate held by friction under a steady push sleeps. A body that nothing carries stays awake until its forces balance within 0.01 m/s² and its torques within 0.01 rad/s².
- **Readings.** `force` on `dt.contact.begin` and in `/v1/physics/contacts`, and their sum per body as `physics/{part}/force`: the weight of a crate at rest. A body entry's `force_limit` emits `dt.force.over`, and `dt.force.clear` below 90% of it; `physics.rules` run on both.
- **Control.** Viewers send `dt.ui.button` but keep what the button writes (D23). The physics thread looks the button up in its own document and runs only the actions that set an input of a force, a surface or a hold (D47). No other signal is written, so D16 holds.

Alternatives:

- A route that applies a force for one step, like `:impulse`: a client would have to call it 60 times per second, and the force would stop with the connection. An entry with a signal keeps acting.
- Sending viewer writes to the runtime: every `set` and `toggle` would reach the hub, which D16 rules out.
- Rapier's `total_impulse_magnitude` as the reading: it adds manifold points the solver left out of the step, which keep an older impulse. A crate that had slid read 13% over its weight.

Consequences: contacts end on time after a bounce, because old impulses no longer hold them. An impact is averaged over one step, so its peak depends on `rate_hz`. Friction is not part of the reading. A crate on an undamped spring swings and stays awake, which costs one body per step. Static and kinematic bodies ignore forces, so an entry that selects one is refused.

```claim
fun force_owner() -> process
decision D37
  infer force_owner(runtime)
  infer force_reading(solved_impulse)
  infer force_input(button_event)
  require force_owner(?p) => physics_owner(?p)
  at crates/dt-data/src/force.rs "pub fn resolve("
  at crates/dt-sim/src/rigid.rs "pub fn apply_forces("
  at crates/dt-sim/src/rigid.rs "fn solved_impulse("
  at crates/dt-runtime/src/physics.rs "fn check_springs("
  at crates/dt-runtime/src/physics.rs "fn buttons(&mut self)"
```

## D38. WebGL2 fallback with CPU culling over data textures

Context: the viewer and the `<digital-twin>` element failed to start in a browser without WebGPU (the gaps listed in D2, and any page not served over https or from localhost). The owner asked for a WebGL2 fallback: the 3D scene first, panels after it. This replaces the part of D2 that ruled WebGL2 out. WebGL2 has no storage buffers, no compute and no indirect draws, which the cull, the particle solver and the panel painter (vello) use.

Decision: one renderer with two tiers. `Tier::of` reads the tier from the device limits.

- **Tables.** Shaders read instances, meshes, clusters, vertices, triangles, materials and the visible list through `load_*` functions. `Tier::Core` links `fetch_storage.wgsl` (storage buffers), `Tier::WebGl2` `fetch_texture.wgsl` (integer textures 2048 texels wide). The raster, shading and outline shaders are the same source on both.
- **Culling.** `cull.rs` runs the tests of `select.wgsl` and `cull.wgsl` on the CPU (frustum, minimum size, LOD, cluster frustum) for the camera and every cascade, and writes one visible list. It runs again only when a view or an instance changed. Each pass then draws once per cluster size class.
- **Other passes.** The environment bake, ambient occlusion and picking are fragment passes on both tiers.
- **Depth.** wgpu's GL backend gives a depth texture GL's default mipmapped filter, which leaves it incomplete, so `textureLoad` returns 0. Shaders that run on WebGL2 read depth with `textureSampleLevel` through a non-filtering nearest sampler.
- **Particles.** Without compute, `ParticleSolver` steps at most 16 384 particles on the CPU with a port of `advect.wgsl`. Warm-up is spread over frames at 8 ms each.
- **Choice of backend.** `dt_viewer::gpu::Gpu::open` takes `auto`, `webgpu` or `webgl`. `auto` tries WebGPU and falls back with a warning in the log. The option is `--backend` in the viewer and the `backend` attribute on the element. A canvas keeps the first context type it is given, so the WebGPU surface is made only after a device exists, and the element makes a new canvas on each restart. Natively `webgl` runs the WebGL2 code path on the platform's API.

Alternatives:

- A second renderer for WebGL2: two sets of material, shadow and overlay shaders to keep equal.
- One draw per mesh with instancing: draw count grows with meshes and LODs, and the cluster shading path could not be shared.
- Uniform buffers for the tables: WebGL2 guarantees 16 KB per binding, 256 instances.
- Transform feedback for particles: wgpu does not expose it.
- A second wasm module with only WebGL2: saves WebGPU users the download below, but both builds have to be published and picked before loading.

Consequences: UI panels are not drawn on WebGL2 and `panels()` returns an empty list; their painter needs a replacement without compute. The overlay shader still reads depth with `textureLoad` and has to follow the depth rule then. The dt-web module grows from 9.2 to 13.3 MB (2.4 to 3.6 MB gzipped) for every browser. On the development machine (Apple M1 Pro, Chrome, camera orbiting, so the CPU culls every frame) the median frame at 1920x1080 is 8.3 ms at 20 000 parts and 8.7 ms at 100 000, the same as WebGPU within 0.2 ms. At 3840x2160 it is 30 and 34 ms, against 24 and 28 ms with WebGPU. The cull takes about 1 ms of CPU time a frame at 20 000 parts and 4 ms at 100 000. GL maps clip depth from [-1, 1], which loses most of the reverse-Z precision far away: by calculation a recovered distance is off by up to 5 mm at 100 m and 84 mm at 400 m, so surfaces closer together than that can flicker and picked positions carry the same error. `make webgl-check` compares the named views: at most 0.02% of pixels differ by more than 8 of 255 from WebGPU.

```claim
fun cull_processor(tier) -> processor
fun scene_table(tier) -> storage
decision D38
  infer cull_processor(core, gpu)
  infer cull_processor(webgl2, cpu)
  infer scene_table(core, storage_buffer)
  infer scene_table(webgl2, data_texture)
  infer browser_fallback(webgl2)
  infer cpu_particle_limit(16384)
  forbid panel_painter(webgl2)
  at crates/dt-renderer/src/table.rs "pub fn of(device: &wgpu::Device) -> Self"
  at crates/dt-renderer/src/cull.rs "pub struct CpuCull"
  at crates/dt-renderer/src/renderer.rs "fn shaders_translate_for_webgl2"
  at crates/dt-sim/src/particles.rs "pub const MAX_CPU_PARTICLES: u32 = 16_384"
  at crates/dt-viewer/src/gpu.rs "drawing with WebGL2"
  at packages/web/src/element.ts "this.getAttribute(\"backend\")"
```

## D39. Presses as driven slides, and parts that yield to a mesh per stage

Context: a press flattens a blank once its force passes what the blank can take. The solver moves rigid bodies only (D35) and motions place a part whatever is in the way (D31), so no part could push with a chosen force or change shape.

Decision: two more fields of the `physics` entry, evaluated by the runtime at each step.

- **Slides.** A `slides` entry guides dynamic bodies along one axis of their rest frame within a `range`. A motor drives them to `to` at `speed` with at most `force`; blocked, they push with `force`. Their own weight is balanced, so `force` is what reaches the workpiece. The same entry makes a press ram, a lift or a pusher.
- **Yields.** A `yields` entry lists `stages` by rising force: past `over` N the part takes the scene mesh named `mesh`. Viewers draw it and its convex hull becomes the body's shape. The part keeps its mass and its place, goes through one stage at a time and never back until a reset or a new document.
- **Squeeze.** The force that counts is what contacts at one end of the entry's `axis` push against those at the other: the smaller of the two sums, averaged over 0.1 s. A part at rest, or one that is only knocked away, reads 0.
- **One state for all clients.** The runtime writes the stage to `physics/{part}/shape` and viewers pick the mesh from their copy of the document. A viewer that joins late, a snapshot and the model walk (`shape` beside `pose`) show the same part.
- **Events.** `dt.shape.change` carries `stage`, `mesh`, the `force` and a `reason` (`yield`, `reset`); `physics.rules` run on it.

Alternatives:

- Deforming the mesh from the contact: it needs a finite-element or particle model of the blank and a vertex stream to every viewer. It answers how the part folds; the line only needs which shape leaves the press. Such a solver can write the same signal later.
- Scaling the part along the press axis: instance transforms are rigid (D31), and a flattened crate is not a scaled one.
- The ram as a motion with a force read from its overlap: a kinematic body passes through what it cannot move.
- The contact force sum (D37) as the limit: it counts both sides of a pressed part and the peak of a landing.

Consequences: the modeller supplies a mesh per stage, with the same origin as the part's own. An entry whose mesh the scene lacks is left out and reported in `problems`. Bindings and selectors still match the part's own mesh. Contacts are soft: at 8 kN a ram and a 16 kg crate overlap by up to 2 cm. A landing ram loads a crate for one step with more than its force, which `force_limit` counts and the stages do not. The renderer's cull lists grow when parts take meshes with more clusters than the scene started with. The generated factory's `--cell` adds a press over line 0's conveyor.

```claim
fun shape_owner() -> process
decision D39
  infer shape_owner(runtime)
  infer shape_state(stage_signal)
  infer shape_source(scene_mesh)
  infer squeeze_load(averaged)
  require shape_owner(?p) => physics_owner(?p)
  at crates/dt-data/src/handling.rs "pub struct SlideSpec"
  at crates/dt-data/src/shape.rs "pub struct YieldSpec"
  at crates/dt-sim/src/rigid.rs "pub fn drive("
  at crates/dt-sim/src/rigid.rs "pub fn squeeze("
  at crates/dt-runtime/src/physics.rs "fn crush("
  at crates/dt-viewer/src/twin.rs "fn reshape(&mut self)"
```

## D40. Crates enter from a pool and leave by zones

Context: a throughput study needs crates that keep coming. The part list is fixed: ids, uploads and bindings refer to it (D12, D33), and so do the bodies built from it (D35).

Decision: the `physics` entry says how parts enter and leave, and the runtime does it.

- **Sources.** A `sources` entry takes a pool of dynamic bodies (`take`) out of the world. Out, a body waits at its rest pose, where viewers draw it, and touches nothing. Each part `by` picks is a gate: every `every` seconds, and once there is room, the part that has been out longest goes in at `at`, at rest.
- **Exits.** An `exits` entry takes a pool part out once its center of mass is in `zone` and nothing holds it.
- **Intervals.** `every` is a number, a signal, or a draw (`exponential`, or `lognormal` with `cv`) around a `mean`. Each gate draws from its own stream, seeded by `seed` and the entry's id, so a change elsewhere in the document leaves its draws alone.
- **Readings.** `dt.flow.in` and `dt.flow.out` carry the crate, the count and, on the way out, the `stay` in seconds. `physics/{part}/count` counts at each gate and exit. All times are simulation time, so the same document and signals give the same run at any speed.
- **Starting values.** `defaults` are signals the runtime writes when it builds the world, unless they have a value.
- **Groups.** `select` takes a `group`: a glob on the keys of the source's groups a part is in. The stock's crates have the mesh of those in the racks; only their group tells them apart.

Alternatives:

- Creating and deleting parts: every upload, id and graph would have to change while running, and two runs would name their crates differently.
- Moving a crate back to the start when it leaves: it couples output to input, so a slow end would starve the start.
- Counting in a controller script over the API: its clock is not the simulation's, and a run without a server would have no counts.

Consequences: the pool limits how many crates are on the line; an empty pool delays a gate until a crate comes back. A blocked gate starts its next interval when its crate goes in, so it does not catch up. An impulse on a part that is out answers 409 `BODY_OUT`. A reset or a new document takes every pool part out, sets the counts to 0 and starts the draws again. Rollers carry a crate at the belt's speed within 1% up to 1 m/s; faster ones still throw a crate up now and then (once in 17 km at 1.5 m/s, six times in 21 km at 2 m/s). The generated factory's `--stock N` adds the crates and both hoods to line 0.

```claim
fun flow_owner() -> process
decision D40
  infer flow_owner(runtime)
  infer flow_parts(fixed_pool)
  infer flow_clock(simulation_time)
  require flow_owner(?p) => physics_owner(?p)
  at crates/dt-data/src/flow.rs "pub struct SourceSpec"
  at crates/dt-data/src/chance.rs "pub enum TimeSpec"
  at crates/dt-data/src/groups.rs "pub struct GroupKeys"
  at crates/dt-sim/src/rigid.rs "pub fn take_out("
  at crates/dt-runtime/src/physics.rs "fn pass("
```

## D41. Live layers: shapes that a program sends, drawn as splats

Context: an AI agent should be able to add graphics to a running twin, change them, and learn what the user clicked. It writes JSON well. It should not be able to stop the viewer or run code in it, and it does not know the scene's meshes and materials.

Decision: a layer is a named set of shapes that any program sends over the API. The runtime checks and keeps them, and each viewer turns them into Gaussian splats.

- **Shape.** An id, one form, a place (`at`, `turn`) and a look (`color` or `values`, `opacity`, `shade`, `visible`). The forms are `sphere`, `box`, `cylinder` (also cones), `tube` (pipes, routes, arrows), `sheet` (heat maps, height fields), `mesh`, `cloud` and `points`. A shape is data only; no field holds code.
- **Values.** `values` maps numbers to a color ramp. Each number is a constant or a signal, so a shape follows live data after the program that sent it has gone.
- **Changes.** `PUT /v1/layers/{id}` replaces a layer, `PATCH` sets and removes shapes by id, `DELETE` empties it, and the stream takes the same changes as `layer` messages for motion. A change applies whole or not at all, and the error names the shape and the field. `GET /v1/layers:schema` returns a JSON Schema with descriptions, which an agent can use as a tool definition.
- **Limits.** 64 layers, 4,000 shapes, 1,000,000 list elements (a point of a tube counts 10, a dot 5, a cloud 400), 256 signals per shape and 10,000 in all, 256 colors in a ramp, 8 MB per request. The runtime checks them; viewers follow what it accepted without counting again, as one layer can grow before another shrinks.
- **Drawing.** A surface becomes flat splats, one per cell of about 1/20,000 of its area, but no smaller than its edges or curvature need; long, thin shapes get long cells. Past 1M splats all shapes get coarser. All layers share one buffer; a change rewrites only the chunks that held or get the shape. A frame makes about 20,000 splats and leaves the rest to the next frames, oldest change first, so a large layer fills in while the twin keeps running. Shapes hold still for the frame or two in which a click waits for its answer; otherwise a shape that always moves could not be clicked.
- **Answers.** A click on a shape emits `dt.layer.click` with the layer, the shape and the place. A snapshot (D34) shows the layers, so an agent can look at what it drew.

Alternatives:

- Shader or script code from the agent: it could stall the GPU of every viewer, and needs a sandbox and a review of each piece.
- Triangles in the visibility buffer: cluster builds and material slots for shapes that change 30 times a second, and no soft or translucent ones. Splats give both, and hiding, picking and compositing with CAD exist already (D9).
- Shapes in the document: a `PUT` of the document resolves all bindings and panels again and drops an agent's shapes when a person edits it.
- Splats made in the runtime: a tube of 200 bytes of JSON would travel as 1 MB, on every change.

Consequences: on an Apple M1 Pro at 1600 x 900, a scene of 13 shapes (170,000 splats) with one moving and one following signals at 30 Hz adds 1 to 3 ms to the median frame, and 1,000 more spheres (600,000 splats) another 0.5 ms. Edges are as soft as a cell is wide (0.6 cm or more), which shows from up close. Shapes cast and take no shadows; `shade` darkens faces that look away from the sun. Shapes have no text, which stays in panels, and do not follow moving parts. Layers end with the runtime. WebGL2 draws no splats (D38) and so no layers. Anyone who reaches the API can change them, as the rest of it (D12).

```claim
decision D41
  at crates/dt-data/src/layer.rs "pub fn apply"
  at crates/dt-data/src/layer.schema.json "One thing to draw in the 3D scene"
  at crates/dt-viewer/src/shape.rs "pub fn splats"
  at crates/dt-viewer/src/layer.rs "pub const PER_FRAME"
  at crates/dt-viewer/tests/clicks.rs "fn a_click_finds_a_shape_that_changes_in_every_frame"
  at crates/dt-api/tests/layers.rs "fn changes_reach_viewers_and_bad_shapes_do_not"
```

## D42. Studies run scenarios side by side without a server

Context: the owner compares lines: is a faster press worth more than a second robot? That takes hours of line time per variant, and the variants must differ in nothing else.

Decision: `dt-runtime --study <file>` runs the document's line in several variants and ends.

- **Scenarios.** The study file lists `scenarios`, each with signals to `set` in place of the document's `defaults`, the `seeds` and the `hours`. A signal the defaults do not have is refused, since a misspelled one would change nothing.
- **Same simulation.** Each run is the physics thread's `Sim` with a hub of its own and no clock to wait for. What the viewer shows is what the study counts.
- **Fair comparison.** A run with one seed draws the same times in every scenario (D48), so a difference comes from the change. Several seeds show how much is chance.
- **Warm-up.** The first `warmup_minutes` fill the line and are not counted.
- **Results.** The report has parts out per hour, the change from the first scenario, and each station's share of time busy, blocked, waiting, down and off. The station busy or down longest limits the line. `runs.csv` and `stations.csv` hold every run. A line that stops for the last tenth of a run is reported, not averaged away in silence.

Alternatives:

- Runs through a live runtime and its API: one line per process, paced in real time, and a client that has to be there to count.
- A discrete-event model for studies: far faster, but its times would have to be measured first, and jams would not show.

Consequences: one run is about 65 times real time on an M1 Pro, seven at once about 255 times together, so the example study (three scenarios, two seeds, four hours, one run repeated) takes about 7 minutes. More parts on the line cost more. The numbers repeat exactly on one machine; other processors may round differently.

```claim
decision D42
  infer study_clock(unpaced)
  infer study_seed(shared_per_scenario)
  at crates/dt-runtime/src/study.rs "pub struct Study"
  at crates/dt-runtime/src/physics.rs "pub(crate) fn headless("
```

## D43. Agents find and read parts in short text, over HTTP and MCP

Context: an AI agent, working alone or beside a person at a viewer, has to learn what the twin holds and what happens in it. The model API (D33) is made for catalogs: a walk of 100 000 parts with live fields is 50 MB of JSON, and `GET /v1/signals` returns every path. An agent reads by the token, so it could not get past the first step.

Decision: two calls, `POST /v1/model:find` and `POST /v1/model:read`, that filter and summarize on the server. The same functions answer the HTTP routes, the MCP tools `twin_find` and `twin_read` at `/mcp`, and Rust code in the process (`Hub::find`, `Hub::read`).

- **Find.** Conditions on words, kind, family, properties, place in the model, marks, live signal values and distance, all in one call. Words match whole numbers, so "motor 1" does not find motor 12. An answer without nodes names the condition that ruled everything out, and gives the range of the values when it was a limit.
- **Read.** Up to 20 nodes with position, properties, signals and their trend, contents, and distance and heading from another node, which models compute badly from coordinates. Signals can also be read by path. Without keys it gives an overview: group and signal names with numbers replaced by `*`, families, and how many parts are in each band of each binding.
- **Marked.** A part counts as marked when a binding highlights or outlines it, so the document alone says what an alarm looks like.
- **Trends.** The hub keeps the first, last, smallest, largest and mean value of every 2 s for the last 5 minutes, for at most 4096 signals.
- **Text.** JSON by default, and lines of text for `Accept: text/plain` and MCP. Names from the scene are quoted with control characters escaped, and so are keys, paths, families and ids that are not one plain word, so scene text cannot pose as a line of the answer. An overview lists at most 40 bindings with 10 bands each. The tools and the skill tell the agent to treat them as data.
- **Skill.** The MCP server ships the `twin-use` skill through the Skills extension (SEP-2640): when to use which call, how to read the answers, and worked questions. It is compiled in, so it matches the tools of the same build, and a test parses every call that it shows.
- **Access.** `/mcp` answers only loopback host names and refuses requests with an `Origin`, so a web page cannot use it.

Alternatives:

- Screenshots and clicks, as computer-use agents work: the twin already holds the names, positions and values that a model would have to guess from pixels. Pictures stay for what only a picture shows (D34).
- One MCP tool per route: the agent would page through walks and pay for every node.
- A query language: more ways to be wrong, and errors that are harder to explain.
- A skill file installed by hand: it would describe another version of the tools sooner or later.

Consequences: on an Apple M1 Pro with 100 000 parts, the overview is 1,316 characters and takes 9 ms; a search takes 1 to 3 ms, or 52 ms when words have to be compared with every part. A call holds the model lock, so calls run one after the other. Boxes of groups are measured at rest. Trends start with the runtime. The tools only read; acting, drawing and looking through MCP are still to come.

```claim
decision D43
  at crates/dt-data/src/find.rs "pub fn find"
  at crates/dt-data/src/signal.rs "pub struct Trends"
  at crates/dt-api/src/agent.rs "fn why_nothing"
  at crates/dt-api/src/mcp.rs "enforce_origin_validation"
  at crates/dt-api/src/mcp.rs "fn the_calls_in_the_skill_parse"
  at crates/dt-api/tests/agent.rs "fn mcp_serves_the_tools_and_the_skill"
  at scripts/check-find.ts "OVERVIEW_CHARS"
```

## D44. Agents of the twin run in a TypeScript package next to the runtime

Context: a twin needs agents of its own, one for a robot, a line or the plant, that run without a person and without an outside program such as Claude Code. An outside agent (D43) starts when someone asks. An agent of the twin has to notice by itself, must not cost anything while nothing happens, and must not see or change more than it was given.

Decision: a TypeScript package, `@digital-twin-rs/agent`, that runs as its own process next to the runtime and uses its public API. An app defines an agent as data (name, scope, wake conditions, mode, budget) with either a model, instructions and tools, or a function.

- **Wake.** Limits on signals with a hold time, a value to rearm at and a recovery; events; clicks on the agent's own shapes; fixed intervals. Plain code checks them against the stream, so an idle agent calls no model. A bad or stale sample stops the hold time, and so does a lost connection.
- **Runs.** One at a time. Wakes within the settle time go into one run, and those during a run into the next. A run gets what woke it, with the parts that each signal drives, and the agent's last 5 reports; it does not carry a conversation on. A failed run is repeated twice at most, after 30 s and 60 s, but not when a function of the app was called or the run is code, as that may have changed something outside the twin.
- **Scope.** `find` and `read` take a `scope`, a node that limits the answers to itself and what it contains. The runtime applies it, and the client adds it to each request, so a model cannot leave it. The MCP tools do not list it.
- **Mode.** `watch` reads. `guide` also draws, in one live layer with the agent's name. An agent clears its layer when it starts and stops. Writing signals waits for the runtime's write API.
- **Budget.** Runs per hour, model calls per run and time per run. Wakes beyond it wait for the next free run; a question fails at once, since a person waits.
- **Model.** An adapter gets instructions, a prompt and tools, and returns a text. It owns the loop, because providers differ in how a conversation has to be sent back. The adapter for Claude is a separate entry point with an optional dependency.
- **Report.** The last message of a run. The app gets it as a callback, and the twin as the event `dt.agent.report`, which viewers' apps and other agents can listen to. An agent never wakes on its own events.

Alternatives:

- a general agent framework connected over MCP: it has the loop and the tools, but nothing that watches 10 Hz signals, holds a condition, limits a scope or draws. Those are most of this package. A framework can still be the model adapter.
- Agents inside the runtime in Rust: a slow or failing agent would share a process with the signals, and model providers publish their SDKs for TypeScript and Python first.
- The model polls the twin: each look costs tokens, and a short event falls between two looks.
- One conversation that never ends: it grows until it has to be cut, and each wake pays for all of it.

Consequences: with a hold and a settle time of 1 s each, the report of the example agent comes 2.2 s after the motor passes its limit. Instructions and tools are 14,400 characters, most of them the shape schema. The scope keeps an agent on its task; it is not access control, as the API has none yet (D12). Conditions and reports live in the process, so a restarted agent wakes again for what still holds. Shapes carry no text, so an app has to show the reports.

```claim
decision D44
  at packages/agent/src/wake.ts "export class SignalWatch"
  at packages/agent/src/lifecycle.ts "export function lifecycle"
  at packages/agent/src/model.ts "export type Model"
  at packages/agent/src/start.ts "dt.agent.report"
  at crates/dt-api/src/agent.rs "struct Scope"
  at crates/dt-api/tests/agent.rs "fn a_scope_hides_the_rest_of_the_twin"
  at examples/agent/src/check.ts "a model cannot leave its scope"
```

## D45. Point clouds as oriented Gaussian disks, drawn without sorting

Context: a twin has to show laser scans next to the CAD model: they hide each other, a click returns the scanned point, and particles go around scanned objects. Scans arrive as LAS, LAZ, E57 or PLY: points without a surface. Trained Gaussian splats come from photos and need a sort per frame (D9).

Decision: `dt-io` fits each point with a flat Gaussian disk and `dt-renderer` draws the disks in two passes that need no order.

- **Fit.** The 16 nearest neighbours of a point give a plane, a long axis and the local point spacing. The disk lies in that plane with a standard deviation of 0.6 spacings. Points whose spacing is over 4 times that of their neighbours are dropped, and no disk is over 8 times the median. A disk takes 16 bytes; a chunk holds 4,096 of them, coarse to fine, with the length of the prefix that fills each cell size.
- **Draw.** The first pass writes depth and a disk id. The second moves the disks one radius toward the eye, tests them against that depth and adds weight * color and weight; a full-screen pass divides the two (Botsch et al. 2005). Per chunk the CPU picks the prefix whose cells project to at most 1.5 pixels; past 2M disks all chunks get coarser (D8).
- **Color.** Scan colors are photos of a lit room. The resolve pass inverts the exposure and the tone curve (D22), so that they show as captured. Intensity, height, class and a solid color are shaded by the disk normal instead.
- **Document.** `scans` lists a file, a placement (`at`, `pivot`, `yaw`, `up`, `scale`), what colors it, a `visible` value or signal, and `obstacle`. The placement is computed in f64, as georeferenced scans lie millions of meters from their origin. The document only names files below the viewer's own scan folder; names that lead out of it are refused.
- **Pick.** `dt.scan.click` carries the point's index and coordinates in the source file. The part click of the same press reports no part, so it clears the selection as empty space does.
- **Particles.** Grid cells of a simulation (D17) that hold enough points of an `obstacle` scan are solid; the points must lie closer together than the cells, and the viewer logs a warning when they do not. Hiding a scan does not change the air.

Alternatives:

- Convert the points to splats and use the splat path of D9: disks of a scan are opaque, so the sort buys nothing, and a converted scan scores 19.56 dB PSNR where a trained model reaches 27.43 dB (GARD-GS, MatrixCity Aerial).
- Points as squares with eye-dome lighting, as D8 planned: nearby surfaces fall apart into squares, and there are no normals for shading.
- Mesh reconstruction: it closes openings that the scan left open and drops thin parts such as cables.
- Automatic alignment with the CAD model: left for later; the placement in the document is set by hand.

Consequences: on an Apple M1 Pro at 1600 x 900, 5.6M points in two scans add 1.9 ms to the median frame seen from outside and 4.7 ms from inside the room. The viewer keeps a copy of the chunks in GPU memory for picks; D8 says which are loaded. Scans cast no shadows and take no ambient occlusion. A surface that the scanner missed stays open. WebGL2 (D38) draws no scans, as the disks are read from storage buffers. The embedded viewer loads them from the folder that its `assets` names; the runtime's snapshots do not draw scans yet.

Sources: [research/renderer-pointcloud-splat.md](research/renderer-pointcloud-splat.md).

```claim
decision D45
  at crates/dt-io/src/fit.rs "fn frame"
  at crates/dt-renderer/src/scan.rs "fn keep"
  at crates/dt-renderer/src/shaders/tone.wgsl "fn undo_pbr_neutral"
  at crates/dt-data/src/scan.rs "pub fn placement"
  at crates/dt-sim/src/obstacle.rs "pub fn occupied_cells"
  at crates/dt-viewer/src/assets.rs "fn check_name"
```

## D46. Site maps: a mesh file drawn inside a panel

Context: a panel should show the whole site in 3D from a mesh, such as the export of a planning tool or a model made from aerial photos, and lead the user around the twin. The main scene holds the CAD model in full detail; the site around it is coarse, textured and often in another frame.

Decision: `{ "map": "site.glb" }` is a widget. It draws a glTF file into the panel with its own small pass, apart from the scene.

- **File.** `dt_io::mesh` reads `.glb`: triangles, node names, instances, colors, PNG and JPEG images, unlit materials, quantized positions. It refuses files that need an extension it does not know, and files over 4M vertices, 8M triangles or 268M pixels of images (1 GB decoded), counted before it reserves memory for them. Y up becomes Z up, and positions are kept relative to the middle of the file, so georeferenced files stay exact in f32.
- **Frame.** `at`, `pivot`, `yaw` and `scale` stand the file in the world, as for scans. With none of them the file is in world coordinates.
- **Places.** A place is a set of nodes by name, or a rectangle on the ground where the file has no nodes for its buildings. It has a name on the map, a color from a signal (the mappings of bindings) and actions.
- **Pointer.** Left drag turns the map, right drag moves it, the wheel zooms towards the pointer. The map under the press keeps the drag. A click on a place or its name runs the actions of the place, emits `dt.map.click` and flies the main camera there (D55), unless `fly` is false. A click beside the site shows all of it again.
- **Main camera.** A dot and a cone mark where the main camera stands and looks; it is hidden when the camera is not over the site.
- **Drawing.** `dt_renderer::MapPass`: one vertex and index buffer, 4x multisampling, one light, a texture of colors by object, a uniform list of up to 64 rectangles. It writes sRGB with premultiplied alpha into a texture that vello paints as an image. A map is drawn again only when its view, size or colors change. It uses no storage buffers.

Alternatives:

- The site in the main scene, with a second camera: the renderer would run its culling, shadows and material passes twice, and the scene has no image textures.
- A picture of the site from above: no depth, no turning, and places have to be drawn over it by hand.
- A web map library over the canvas: only in the browser, and outside of panels in the 3D scene.
- 3D Tiles and earth coordinates: needed for cities, not for a site that fits in one file.

Consequences: on an Apple M1 Pro at 1600 x 900, a map of 1.4M triangles at 480 x 330 pixels adds about 1.5 ms to the median frame while it turns and nothing while it stands still. The first map compiles its shaders on a thread, which takes half a second on a machine that has not done so before. Browsers read the file on the page's thread: 0.2 s for that map. The whole file is in memory. A snapshot (D34) shows a note in place of the map, as the runtime has no folder of files. WebGL2 draws no panels (D38), so it shows no maps.

```claim
decision D46
  at crates/dt-io/src/mesh.rs "pub fn from_bytes"
  at crates/dt-data/src/map.rs "pub struct MapSpec"
  at crates/dt-renderer/src/map.rs "pub struct MapPass"
  at crates/dt-viewer/src/map.rs "pub fn click"
  at crates/dt-ui/src/lib.rs "pub fn set_map"
```

## D47. Belts as moving surfaces and grippers as compliant holds with a limit

Context: a line moves parts with conveyors and grippers. Turning every roller as a kinematic body would carry a crate, but a step visits each moving body (D35), so every roller in the hall would count. A gripper that is too weak has to lose its load, so the twin must know the force it carries.

Decision: two more fields of the `physics` entry, evaluated by the runtime before each step.

- **Surfaces.** A body entry's `surface` is a velocity in m/s in the part's axes. The body stays where it is and its contacts drag what touches them at that speed, up to the friction limit. Only static and kinematic bodies take one.
- **Holds.** A `holds` entry names the holders (`by`), what they may take, a `when` signal, a `reach` and optionally a `limit` in N. When the signal goes on, a holder ties the nearest free body within reach to itself with a fixed joint where it is. It lets go when the signal goes off, and when its load passes the limit; then it takes nothing until the signal has gone off.
- **Give.** The joint is a critically damped 10 Hz spring, like pads or suction cups. A held body sags 7 mm under its weight.
- **Load.** The force comes from the balance of the held body: change of momentum less weight, applied forces and contact normal forces. The limit and the `load` signal use its average over 0.1 s.
- **Events.** `dt.hold.begin` and `dt.hold.end` name both parts; the end gives its `reason` (`release`, `over`, `reset`) and the load. `physics.rules` run on both.

Alternatives:

- Attaching a held part by setting its parent, as viewers draw mounts: it could not be too heavy, swing, or be knocked off.
- A rigid joint: a crate still on the belt, pressed 0.1 mm down by the arm, read hundreds of newtons and was dropped at once.
- The joint's own impulse as the reading: the solver keeps only the last substep's, which misses the holder's change of speed.
- The limit on single steps: a controller writes joint signals by its own clock, so some steps get no new target and the next gets two. With 2 of 20 writes late, a 162 N crate peaked at 427 N in one step and 226 N averaged.

Consequences: bodies on a moving surface and held bodies stay awake. The load counts friction on what a held body still touches. An arm does not feel its load; it goes where its signals say. `{root.n}` works in hold signals but not in panels, so a robot's panel opens from its base. The generated factory has a cell to try this on: `--cell` adds two crates and a pallet at robot 0 of line 0, off by default so part ids stay as they were.

```claim
fun hold_owner() -> process
decision D47
  infer hold_owner(runtime)
  infer hold_joint(compliant)
  infer hold_load(averaged)
  infer belt_motion(contact_surface)
  require hold_owner(?p) => physics_owner(?p)
  at crates/dt-data/src/handling.rs "pub struct HoldSpec"
  at crates/dt-sim/src/rigid.rs "fn modify_solver_contacts("
  at crates/dt-sim/src/rigid.rs "const HOLD_HZ: f32 = 10.0;"
  at crates/dt-runtime/src/physics.rs "const LOAD_AVERAGE_S: f32 = 0.1;"
```

## D48. Stations run the line by steps in the document

Context: a throughput study compares lines that differ in a machine or a time (D40). Something has to stop the belts, work the press and move the robots, in simulation time and the same way in each run.

Decision: the `physics` entry holds the line's control, and the physics thread runs it once per step.

- **Sensors.** A `sensors` entry counts the bodies of `take` whose center of mass is in a `zone` at the part `by`, and writes the count to a signal.
- **Stations.** A `stations` entry goes through its `steps` over and over: `set` signals, wait `until` a condition on signals holds, `move` signals to a named pose, or let time pass `for` a while. Times are numbers, signals or draws as in D40. `when` switches a station on, and `each` makes one per set of values.
- **Signals between them.** Stations meet only through signals: belts, slides and grippers read what a station sets, and a neighbor waits on it. What one sets in a step the others see in the next, so their order in the document does not matter. A signal set to another follows it until it is set again, so a belt's speed can change while it runs.
- **Breakdowns.** `fails` counts busy seconds to the next breakdown and stops the station in its step for the repair. Its `set` holds signals meanwhile, such as the station's belt at 0, and puts them back after it; without that, crates ran through a broken press. `physics.rules` run on `dt.station.down` and `dt.station.up`. Each time has a stream of its own by station and step, so two runs with one difference share all other draws.
- **Time spent.** Each station counts seconds waiting, busy, blocked, down and off. A step says which one it is with `as`; `blocked_while` makes a wait count as blocked only while a condition holds, so a part on its way out is work until the next belt stops.
- **One crate at a time.** Belts hand crates over with both at the same speed, and a station takes the next crate when the last one is off it. Crates that touched pushed each other: one crept 6 cm sideways in a queue, out of the gripper's reach.

Alternatives:

- A controller script over the API, as `scripts/cell.ts` is: it runs on its own clock, so a run would depend on the load of the machine and could not go faster than real time.
- A PLC language or an embedded script: more than a study needs, and a second language in the document. Testing real PLC programs is not the goal.
- A discrete-event model without bodies: faster by orders of magnitude, but its times are inputs, while here a crate that jams or slips costs what it costs.

Consequences: `documents/line.json` runs a press and two robots without code. A condition holds at a step's end, so each wait costs up to a step (17 ms at 60 Hz). A station that is switched off finishes its steps first. Poses are taught for one factory layout; `scripts/line.ts --poses` computes them. A contact on a moving surface pushes square to the way it moves: a crate's front edge met the flank of each roller before, which jammed a crate in the press after 420 cycles. A contact whose normal parry returns upside down, which happens when two hulls just touch, is left out; without that, a crate was thrown onto its side and three of the six runs of the example study (D42) stopped, after 0.1 to 2.1 hours.

```claim
fun line_control() -> process
decision D48
  infer line_control(runtime)
  infer station_link(signals)
  infer station_clock(simulation_time)
  require line_control(?p) => physics_owner(?p)
  at crates/dt-data/src/station.rs "pub struct StationSpec"
  at crates/dt-data/src/station.rs "pub struct SensorSpec"
  at crates/dt-runtime/src/physics.rs "fn sense("
  at crates/dt-sim/src/rigid.rs "const MAX_LEAN"
```

## D55. One device draws both scenes of a transition, and jumps leave stops to go back to

Context: a new `scene` tore the viewer down and left a blank canvas until the next one drew, named views cut, and nothing brought back the place that was left. A document could not say where its camera starts.

Decision: `dt_viewer::Show` owns the `Stage` of the open scene, the way to the next one and the way back.

- **Cameras in the document.** `camera` is where the camera starts and `views` are named cameras. A camera is a view's name, `eye` and `target`, angles around a `target` (`yaw`, `pitch` in degrees, `distance`), or a `part`. A place that is restored comes first, then the `view` that the app gave, the document's `camera`, and the first view of the scene file. A later document moves the camera only when its `camera` changed.
- **Actions.** `view` moves the camera, `scene` opens another scene and `back` returns to the last `stop` or to where the last `scene` was left. A scene is a name that the page registered in `scenes`. A document comes from a runtime, so it cannot give a URL.
- **Styles.** `fly` (default), `fade`, `dip` through a color, `dither` in 8 x 8 Bayer cells, `wipe` and `cut`, with `seconds`, `color`, `cell` and `angle`. A document's `transition` sets the style of its scene changes. Moves within a scene fly unless the action names another style. The way back uses the style of the way in, and `wipe` runs the other way.
- **Two scenes on one device.** The old stage stays live while the file loads, and `fly` moves it towards what was clicked. The new stage takes its device, fonts, lighting and signal history. The mix starts when the GPU is done with the new stage's first frame, and `BlendPass` blends two textures of the target's size. A second choice while a scene loads replaces the first. When a scene does not load, the camera flies back and the old scene stays.
- **Flights.** The path is the one of van Wijk and Nuij (2003), which backs off on long ways; the time follows from its length, 0.5 to 2 s. The camera turns the short way and rises on high flights. A drag or the wheel ends the flight.
- **Stops.** A jump by the app or an action leaves a stop: scene, camera, selected part and open panels, by part id. Drags leave none. Signals keep their current values on the way back. The list holds 64 stops and survives a restart of the viewer.
- **Loading.** An animation shows over the canvas while the first scene or the next one loads longer than 0.18 s. The styles are CSS in the element's shadow root, ported from open source loaders, and a `loading` slot takes any other. Those that move only by transform and opacity keep running while the page's thread builds a scene.
- **Less motion.** With `prefers-reduced-motion` every flight becomes a fade of 0.3 s.

Alternatives:

- A picture of the old canvas faded out by CSS over a new viewer: a second device and canvas, a frozen old scene, and no `dither` or flight in the native viewer.
- All scenes in one renderer with visibility per scene: every scene stays in GPU memory, and part ids and bindings of one scene reach into the others.
- Browser history for the way back: it would take the page's own back button.

Consequences: both scenes are in GPU memory, and both are drawn, during a transition. The new scene is built on the page's thread. For the example (20,000 parts, 2,524 in the line) the longest task was 90 ms on an Apple M1 Pro. The native viewer has one scene file and reports `scene` actions in its log. WebGL2 has every style and draws no panels (D38).

```claim
decision D55
  at crates/dt-data/src/view.rs "pub enum CameraSpec"
  at crates/dt-data/src/view.rs "pub struct TransitionSpec"
  at crates/dt-viewer/src/show.rs "pub struct Show"
  at crates/dt-viewer/src/show.rs "pub fn back"
  at crates/dt-viewer/src/camera.rs "pub struct Flight"
  at crates/dt-renderer/src/blend.rs "pub struct BlendPass"
  at packages/web/src/element.ts "openScene("
```

## D56. See-through parts in layers of their own, peeled and blended over the solid scene

Context: walls hide the machines behind them. An app has to be able to make them see-through while the scene runs, by any amount, with solid as the default. Presses have to reach the machine behind the wall, and world panels behind it have to stay readable. The renderer has one visibility buffer with one surface per pixel (D3), and WebGL2 has to show the same picture (D38).

Decision: a document's `see_through` entries choose parts and give each an amount from 0, solid, to 1, invisible.

- **Choice.** An entry names a `material` of the scene file, a `select` as in `motions`, or both, and then both have to match. `*` in a material name matches any text. The last entry that matches a part counts. The names are in `Meta.materials`; a scene file without them can still be chosen from by `select`.
- **Amount.** A number or a signal with a `default`, so an app changes it with `write` and nothing is built again.
- **Layers of their own.** A part with an amount over 0 leaves the solid scene. Its bit in the instance record sends it to a cull view of its own. Two passes draw that view: the first keeps the nearest surfaces in front of the solid scene, the second the nearest ones behind the first. The normal shading runs on both layers and blends them over HDR, the farther one first.
- **Everything else reads the solid scene.** Picks, hover, ambient occlusion and the dimming of hidden world panels use its visibility and depth, so they pass through a see-through part.
- **Shadows stay.** A see-through part casts its full shadow at every amount, so moving a slider does not change the light on the machines.

Alternatives:

- Dithering away pixels of the solid scene: it needs no layer and no sorting, but the pattern is visible at every amount, FXAA blurs it, and it crawls over the surfaces while the camera moves. A pick would hit the wall or not depending on the pixel, and ambient occlusion and panel dimming would read a depth full of holes.
- Weighted blended transparency: one pass for any number of surfaces, but the order of two walls is a guess from their depth, and it needs its own shading pass instead of the visibility buffer's.
- Sorting the parts and blending them: long walls that cross have no right order.

Consequences: only the two nearest see-through surfaces of a pixel are drawn; what is behind those shows without the third. The passes and their targets exist only while a part is see-through. Each layer then takes a geometry pass and a full-screen shading pass, and 12 bytes per pixel. Paths and particles are drawn after the layers, so those behind a see-through wall are not tinted by it. A see-through part cannot be clicked and gets no outline. At amount 1 it is invisible and still casts its shadow; the binding target `visible` removes both.

```claim
decision D56
  at crates/dt-data/src/see_through.rs "pub struct SeeThroughSpec"
  at crates/dt-renderer/src/see_through.rs "pub struct SeeThroughPass"
  at crates/dt-renderer/src/renderer.rs "INSTANCE_SEE_THROUGH"
  at crates/dt-renderer/src/shaders/raster.wgsl "fn fs_see_through"
  at crates/dt-viewer/tests/see_through.rs "fn a_click_passes_through_a_see_through_wall"
```

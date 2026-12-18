# Architecture

The framework renders 3D digital twins. A scene holds CAD-derived meshes, point clouds and Gaussian splats, with screen-space and world-space UI (labels, panels, dashboards) drawn over it. Declarative bindings map live signals from external systems to scene and UI properties. UI events go back out to those systems. A simulation module computes wind, water and rigid-body motion.

Records D1 to D24 in `design.md` give the reason for each choice. `research/` holds the sources. Names with the `dt-` prefix and the `.dtpack` extension are placeholders.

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
- Team size is not fixed. The work has to split across any number of people (see `plan.md`).
- Parts render as close to real materials as the frame budget allows: physically based procedural materials, image-based lighting and cascaded sun shadows (D19 to D22).

**Assumed, not confirmed.**

- The reference GPU is an NVIDIA RTX 3060 Laptop with 6 GB of memory, the card available for testing.
- Point clouds up to about 1B points and splat sets of a few million splats as context for the CAD model.
- 10k to 1M signals at 1 Hz to 1 kHz.
- "Simple physics" means signal-driven fields for visualization and what-if exploration, not certified analysis.

**Out of the first version.** WebGL2, geospatial reference systems and terrain, a scene editor, CAD import inside the browser, 3D free-surface liquids, XR, server-side pixel streaming.

## Processes

Three executables share one set of library crates. A Rust application can also link the crates directly and skip `dt-runtime`.

| Executable | Target | Role |
|---|---|---|
| `dt-convert` | native CLI | Converts source assets into packs and COPC files. It is the only process that links a CAD kernel. |
| `dt-runtime` | native | Loads a scene file, renders in a window or runs headless, serves the API, runs protocol adapters. |
| `dt-web` | wasm32 + WebGPU | Renders in a browser canvas inside a web application, as a client of a `dt-runtime` server or fed by the application (Web embedding). |

```mermaid
flowchart LR
  SRC["CAD files, scans, splat files"] --> CONV["dt-convert"]
  CONV --> STORE[("Packs, COPC, splats")]
  PLC["PLCs, brokers"] --> AD
  subgraph RT["dt-runtime, native"]
    AD["Adapters"] --> SIG["Signal store"]
    SRV["API server"] --> SIG
    SIG --> VIEW["Renderer and UI"]
    VIEW --> BUS["Event bus"]
    BUS --> SRV
  end
  STORE --> VIEW
  STORE -->|"HTTP range"| WEB["dt-web, browser"]
  SRV <-->|"REST and WebSocket"| WEB
  EXT["External applications"] <-->|"REST and WebSocket"| SRV
  BUS -->|"webhook, MQTT"| EXT
```

## Workspace

One Cargo workspace holds every crate.

| Crate | Responsibility | Builds for wasm32 |
|---|---|---|
| `dt-core` | Scene model, identifiers, f64 transforms, scene-file types, capability tiers | yes |
| `dt-renderer` | wgpu renderer for meshes, points, splats, fields and labels; picking and outlines | yes |
| `dt-ui` | Retained UI tree, layout, text shaping, glyph atlas, widgets, charts, 2D painter | yes |
| `dt-io` | Pack reader and builder, glTF loader, COPC streaming, splat and field readers, file and HTTP-range fetch | reader yes, builder native |
| `dt-data` | Signal catalog and store, derived signals, bindings, event bus | yes |
| `dt-sim` | Fields, solver scheduler, compute solvers, rigid bodies | yes |
| `dt-api` | Wire types, API client, API server behind the `server` feature | client yes, server no |
| `dt-adapters` | MQTT and Sparkplug B, OPC UA, Modbus | no |
| `dt-app` | App builder, frame loop, window and input integration | yes |

Two development crates sit outside this graph: `dt-scenegen` generates factory scenes for tests and benchmarks, and `dt-viewer` renders them with `dt-renderer` in a window or to screenshots, natively and in Chromium.

```mermaid
flowchart BT
  renderer["dt-renderer"] --> core["dt-core"]
  ui["dt-ui"] --> core
  io["dt-io"] --> core
  data["dt-data"] --> core
  sim["dt-sim"] --> core
  api["dt-api"] --> data
  adapters["dt-adapters"] --> data
  app["dt-app"] --> renderer
  app --> ui
  app --> io
  app --> data
  app --> sim
  runtime["dt-runtime"] --> app
  runtime --> api
  runtime --> adapters
  web["dt-web"] --> app
  web --> api
  convert["dt-convert"] --> io
```

`dt-renderer`, `dt-ui`, `dt-sim` and `dt-data` do not depend on each other. `dt-app` passes glyph runs and the atlas from `dt-ui` to the label pass, and field resources from `dt-sim` to the field display passes.

### Contracts

These contracts carry every dependency between modules. A change to one is a versioned change.

| Contract | Defined in | Used by |
|---|---|---|
| Scene document: Rust types and JSON Schema | `dt-core` | Scene files, the API, every crate |
| Instance-state table | `dt-core` | `dt-data` writes state, `dt-sim` writes transforms, `dt-renderer` uploads |
| Field description | `dt-core` | `dt-sim` produces, `dt-renderer` displays |
| Pack chunk layout: cluster, vertex and instance records | `dt-core` | `dt-io` builds and reads, `dt-renderer` uploads as is |
| Pack container: manifest and chunk directory | `dt-io` | `dt-convert`, the runtime |
| Wire protocol: OpenAPI document and WebSocket frames | `dt-api` | `dt-web`, external clients, out-of-process adapters |
| Extension traits | The crate each one extends | Adapters, mappings, widgets, solvers, loaders, sinks |

## Scene model and identity

A scene is a node tree plus one dense table per renderable kind: mesh instances, point clouds, splat sets, labels, panels, fields. There is no ECS.

- **Node.** A path such as `line1/robot3/axis2`, a parent, a local transform in f64, tags, and a link to a row of the property table. Nodes come from the CAD assembly tree, the scene file, or the API.
- **PartId (u64).** Stable across loads and re-imports. The converter derives it from the source identifier when the format has one (IFC GlobalId, AP242 edition 4 UUID, USD prim path) and otherwise from the occurrence path of product names plus sibling index.
- **InstanceIndex (u32).** A dense row index assigned at load. It addresses CPU tables and GPU buffers and never leaves the process.
- **Per-instance state.** Visibility, color override, ghost flag, highlight, transform override. Bindings and API calls write it. The CPU keeps it as struct-of-arrays and uploads dirty ranges to a GPU storage buffer.
- **Group.** A key such as `line/3` or `zone/2-1`, a name and properties. Groups come from the scene (the generator's hall, lines, stations and zones) and from the document's `groups`, and contain parts and other groups. Together with mounts (a part contains what is mounted on it), these `contains` edges form the part model's directed acyclic graph (D33). A node can sit in several groups, such as a station in its line and in its floor zone.

Scene files, bindings, API calls and events refer to nodes by path or PartId, never by InstanceIndex.

World space is right-handed, Z-up, in meters. Transforms are f64 on the CPU. The GPU receives f32 positions relative to a camera origin that moves with the camera.

## Frame lifecycle

```mermaid
flowchart TD
  A["1. Input: window events and API control messages"] --> B["2. Signals: drain adapter queues into the store, build the dirty list"]
  B --> C["3. Bindings: update derived signals, run kernels on dirty signals"]
  C --> D["4. Simulation: fixed-step solvers inside a time budget"]
  D --> E["5. UI: lay out dirty nodes, repaint dirty panels"]
  E --> F["6. Streaming: select LOD, schedule loads, upload inside a byte budget"]
  F --> G["7. Render"]
  G --> H["8. Readback: picks and probes become events and signals"]
  H --> A
```

Steps 2 to 6 cost time in proportion to what changed since the last frame, not to scene size.

## Renderer

`dt-renderer` is a GPU-driven renderer on wgpu. Scene data lives in GPU storage buffers and compute passes decide what to draw.

**Capability tiers.** `Core` uses only WebGPU core features and default limits and runs on every target. `Native` turns on a fast path when the adapter reports the feature it needs (indirect count, 64-bit atomics, mesh shaders). Both tiers share one code path, and a fast path replaces a single pass.

**GPU scene.** Storage buffers hold instances (transform, mesh, material, per-instance state), clusters (bounds, offsets, LOD error), quantized vertices, indices and materials. The pack builder cuts each mesh into clusters of at most 128 triangles and builds a chain of simplified LODs.

**Draw scheme.** A compute pass tests each instance against the frustum, a minimum pixel size and the Hi-Z depth pyramid, selects a LOD, and appends the surviving (instance, cluster) pairs to one list per pipeline bucket. Each bucket takes one indirect draw whose instance count is the list length. The vertex shader pulls positions from the storage buffers by cluster and vertex index. The number of draw calls equals the number of buckets (opaque, double-sided, clipped, ghosted) and does not grow with the part count.

**Visibility buffer.** The geometry pass writes two u32 per pixel (instance index, triangle address) and reverse-Z f32 depth. A full-screen pass shades from that buffer. Picking, selection masks and edge lines read the same buffer.

```mermaid
flowchart LR
  CULL["Cull and LOD select, compute"] --> VIS["Visibility and depth"]
  VIS --> HIZ["Hi-Z pyramid for the next cull"]
  CULL --> SHD["Shadow cascades: cull and depth per cascade"]
  SHD --> SHADE
  VIS --> PTS["Point clouds write ID and depth"]
  PTS --> SHADE["Shade opaque, edge lines, ambient occlusion"]
  SHADE --> PAN["World-space panels"]
  PAN --> FLD["Fields: water surface, particles, slices, volumes"]
  FLD --> OIT["Ghosted parts and section caps"]
  OIT --> TONE["Tone map"]
  TONE --> SPL["Splats: sorted, blended, composited"]
  SPL --> OVL["Selection outlines and labels"]
  OVL --> SUI["Screen UI"]
```

- **Picking.** The renderer copies the ID and depth texel under the cursor into a buffer and maps it asynchronously. The result arrives one or more frames later as kind, PartId (or point or splat index) and world position.
- **Ghosting and sections.** Ghosted parts draw with weighted blended order-independent transparency. Section planes discard fragments, and a stencil pass per plane draws the cap.
- **Outlines.** A jump-flood pass grows the selection mask taken from the visibility buffer. Bound outlines (D27) use a separate pass: `InstanceStyle.outline` gives a color per part, and the pass adds a glowing silhouette into the HDR buffer, grouped by color.
- **Paths (D27).** `set_paths` uploads ribbons (flat on the floor or camera-facing) with width, glow, dash and dash speed; the dash moves with `settings.time` on the GPU. Paths are depth-tested and drawn into HDR before bloom.
- **Panel effects (D28, D29).** `Overlay` takes an optional backdrop (blurred scene from the bloom mip chain behind a rounded rect), optionally liquid glass in that rect (`Glass`: bend, colour split, saturation, tint, rim light, lines, drop shadow), and a glow around the panel.
- **Anti-aliasing.** FXAA after tone mapping. The visibility buffer rules out MSAA.

**Shading.** The full-screen pass rebuilds each pixel's position, barycentrics and screen derivatives by intersecting the view ray with the triangle from the visibility buffer, so no attributes are stored per pixel.

- **Materials (D19).** A 64-byte record per material. Procedural object-space patterns supply color variation, bump and roughness; no UVs and no textures.
- **Lighting (D21).** One environment image, baked at load into a prefiltered cube map, a DFG table and spherical-harmonic irradiance, plus one analytic sun taken from the image or set directly.
- **Shadows (D20).** Four cascades, each culled and drawn depth-only by the cluster path in orthographic mode, sampled with rotated Poisson PCF.
- **Ambient occlusion.** GTAO from depth with a depth-aware blur, applied to indirect light only.
- **Tone mapping (D22).** Exposure and Khronos PBR Neutral from an `rgba16float` buffer into `rgba8unorm-srgb`.

## Assets

`dt-convert` turns every source format into one intermediate and then into a pack. The runtime loads packs, COPC files, splat files and plain glTF. On native, a scene file may name a STEP or IFC file directly: the runtime calls `dt-convert` and caches the pack by content hash.

```mermaid
flowchart LR
  S["STEP, IGES"] --> O["OCCT 8 XCAF shim"]
  I["IFC"] --> C["IfcConvert"]
  T["glTF, USD, FBX, OBJ"] --> R["Rust readers"]
  O --> G["Intermediate: GLB with a part index, plus property table"]
  C --> G
  R --> G
  G --> P["Pack builder: instancing, clusters, LOD, spatial chunks"]
  P --> K[".dtpack"]
  P --> RB["Rebind report against the previous pack"]
  L["LAS, LAZ, E57, PCD, PLY"] --> CO["COPC writer"]
```

A pack is one file with a chunk directory, readable through HTTP range requests:

| Section | Content |
|---|---|
| Manifest | Version, units, bounds, chunk directory |
| Node tree | Parent index, names, PartIds |
| Property table | One row per part, columnar (Arrow IPC) |
| Mesh chunks | Quantized positions, packed normals, clusters, LOD chain, meshopt-compressed |
| Instance chunks | Transform, mesh, material, PartId, grouped by spatial cell |

```mermaid
stateDiagram-v2
  [*] --> Declared
  Declared --> Converting: source is not a pack, native only
  Converting --> Indexed: pack written to the cache
  Converting --> Failed: converter error
  Declared --> Indexed: manifest, node tree and property table loaded
  Indexed --> Streaming: chunks requested by screen-space error
  Streaming --> Resident: chunks uploaded to the GPU pool
  Resident --> Streaming: camera moved, more chunks needed
  Resident --> Evicted: pool full, least recently used chunks dropped
  Evicted --> Streaming: chunks needed again
  Failed --> [*]
```

GPU memory is a set of fixed pools with least-recently-used eviction. Uploads stop at a per-frame byte budget.

## Point clouds and splats

- **Points.** The runtime streams COPC: octree nodes are fetched by byte range, decoded on worker threads, and selected each frame by projected point spacing until a point budget is spent. Nodes draw as instanced quads that write ID and depth, followed by eye-dome lighting. A compute rasterizer is a `Native` fast path.
- **Splats.** Readers accept PLY, SPZ and glTF `KHR_gaussian_splatting` and repack into one chunked GPU layout. A compute pass projects, culls and clips splats, a GPU radix sort orders them, and instanced quads blend back to front with depth test against opaque depth and no depth write. Splat color is display-referred, so splats blend in their own target and composite after tone mapping. Ordering between splats and ghosted parts is approximate.
- **Picking.** Points resolve to a point index and the f64 source coordinate. Splats use a separate pass, run on demand, that writes splat ID and depth above an alpha threshold.

## UI

`dt-ui` keeps a retained tree of UI nodes. The scene file and the Rust builder both produce that tree.

```mermaid
flowchart TD
  SF["Scene file or Rust builder"] --> T["Retained UI tree with bindings"]
  D["Bound signal values"] --> T
  IN["Pointer, keyboard, ray-cast hits"] --> T
  T -->|"size changed"| LY["Layout, taffy"]
  T -->|"value changed"| P["Painter"]
  LY --> P
  TX["Text layout, parley"] --> P
  P --> SC["Screen"]
  P --> RT["Texture on a quad in the scene"]
  T --> AK["Accessibility tree"]
```

- **Layout and paint.** A bound value that keeps a node the same size triggers a repaint of that node and no layout. The painter draws rectangles, paths, glyph runs and images through vello into any texture view, so one tree targets the screen or a world-space panel. A panel texture is redrawn only when its subtree is dirty.
- **Built so far.** A panel's `body` is a tree of rows, columns, grids, stacks, parabolic arcs and widgets (readout, gauge, tape, bar, chart, flat or parabolic timeline, vector, status, field, button, text, divider), declared in the document's `panels` with a `theme`, per-panel `style` (including `shape`: rect, pill, chamfer, parabolic arch, polygon or SVG path) and optional 3D curved/perspective `surface` (`bend`, `curve_y`, `pitch`, `yaw`, or `world_size`), resolved from the signal store and history by `dt_data::Resolver` (D25, D26, D32). `dt-ui` lays the tree out with taffy, shapes text with parley (Geist, Geist Mono), paints each changed panel with vello into its own texture (plus a cached `R16Float` silhouette SDF for non-rect blurred/glass shapes), and places world panels next to an anchor point (or as 3D world surfaces) and HUD panels at one of nine docks (D24, D32). Springs, fade-in, glow, backdrop blur and gradients come from the style (D28); `style.glass` makes the background liquid glass (D29). The renderer draws panels in `encode_overlays`. The document's `scene` adds paths, trails and markers drawn by the renderer (D27).
- **Widgets.** Container (flex, grid), scroll, text, value readout, gauge, bar, time-series chart, table, image, button, toggle, slider, select. Charts reduce history to one min and max per pixel column.
- **Labels.** Labels are a renderer pass: instanced glyph quads from a coverage atlas at device pixel size, anchored to nodes, depth-tested or always on top. A screen-space grid drops overlapping labels by priority.
- **Input.** Hit order is screen UI, then world-space panels (pointer mapped to panel coordinates), then the scene pick. A click on a panel button emits `dt.ui.button`.
- **Inspector.** A developer overlay (scene tree, properties, frame timings) uses egui behind a feature flag.

## Data

### Signal store

A catalog gives each signal a dense u32 id and records path, type, unit, source and expected period. The store keeps the latest value of every signal as struct-of-arrays columns: value, time, quality, change epoch. Adapters and API connections write into single-producer queues. The frame loop drains them into the table and a dirty list. History is a ring buffer that exists only for signals a chart or recorder subscribes to. Derived signals form a dependency graph that re-evaluates when an input changes.

```mermaid
stateDiagram-v2
  [*] --> Unknown
  Unknown --> Good: first sample
  Good --> Uncertain: source reports uncertain
  Good --> Bad: source reports bad
  Good --> Stale: no sample inside the expected period
  Uncertain --> Good: good sample
  Bad --> Good: good sample
  Stale --> Good: new sample
```

### Bindings

A binding has four parts.

| Part | Examples |
|---|---|
| Selector | Node paths, tags, a query on the property table |
| Source | A signal path, or a template such as `line1/{part.asset_id}/temp` resolved per selected part |
| Mapping | Thresholds, value map, color scale, linear scale, text format |
| Target | Color, visibility, ghost, transform, label text, chart series, gauge value, alarm state |

Bindings resolve to (signal id, instance or UI node) pairs at load. They are stored grouped by mapping kind and target kind. Each frame one kernel per group walks the dirty signals and writes instance-state ranges or UI node values. An expression (CEL) defines a derived signal, so it runs once per source change and not once per bound part.

### Motion

A document's `motions` entries move parts (D31). Each entry selects parts by family, mesh-name glob or part ids and lists steps in the part's frame: `rotate` (axis, pivot, angle in degrees), `translate` (axis, distance) or `position` and `heading` in world space. An amount is a number, or `offset + scale * source` with a signal (smoothed, or integrated for speeds), a `rate` or a `wave` as source. Scene instances may have a parent; a part's pose is its parent's motion applied to its rest pose, then its own steps.

```mermaid
flowchart LR
  S[signals in Store] --> M[Motions.evaluate]
  T[clock] --> M
  M --> P[poses of moved parts and their children]
  P --> R[Renderer.set_instances]
  P --> C[bounding spheres: markers, selection, panel anchors]
```

`Twin::animate` runs once a frame after `update`. Culling reads transforms on the GPU, so the rewritten instances move with their shadows and picks.

### Events

UI and scene interactions (click, hover, selection, widget action, camera move, alarm acknowledge) enter an event bus. Each sink has a bounded queue with a policy per event type: keep the latest for hover and camera, drop the oldest and count for the rest. Sinks are WebSocket subscriptions, webhooks and MQTT publishes. Event bodies use CloudEvents 1.0 attribute names.

In the viewer the bus runs hooks before the events leave (D23): Rust hooks added with `Bus::on`, and the document's `rules`, which open and close panels and set or toggle signals in the viewer's store.

```mermaid
flowchart LR
  IN["Pointer and keys"] --> PK["Pick or panel hit"]
  PK --> BUS["Bus queue"]
  BUS --> HK["Hooks: select, rules, buttons, app hooks"]
  HK -->|"emit"| BUS
  HK --> ST["Signal store"]
  HK --> OP["Open panels"]
  ST --> BD["Bindings to instance styles"]
  ST --> PN["Panel rows"]
  OP --> PN
  BUS --> WS["Runtime connection and sinks"]
```

| Event | Data |
| --- | --- |
| `dt.part.click` | `part_id` (null on empty space), `instance`, `position`, `pixel` |
| `dt.part.hover` | `part_id`; sent when the hovered part changes |
| `dt.camera.move` | `eye`, `target`; at most 10 per second |
| `dt.ui.button` | `panel`, `node` (index path in the panel body), `label`, `part_id`, `instance` |
| `dt.key.down` | `key`; Escape closes pop-up world panels (those without `at`) |

### API

The control plane is REST with JSON, described by an OpenAPI document. The scene file is the same document model saved to disk.

| Resource | Purpose |
|---|---|
| `/v1/scene` | Read or replace the whole scene document |
| `/v1/assets/{id}` | Add, replace or remove models, point clouds, splats |
| `/v1/nodes/{path}` | Transform, visibility, tags |
| `/v1/signals` | Catalog. `POST /v1/signals:write` accepts low-rate JSON samples |
| `/v1/bindings/{id}`, `/v1/ui/{id}`, `/v1/sim/{id}` | Bindings, panels and widgets, solver instances |
| `/v1/document` | Built so far: the whole document (bindings, panels, rules) as one resource; a `PUT` reaches every viewer |
| `/v1/model`, `/v1/model/nodes` | Built: the part model's summary, and paged walks of its containment graph, of the whole twin or of one subsystem by `root` and `depth`, with optional live fields (D33) |
| `/v1/model/meshes`, `/v1/model/meshes/{name}` | Built: the mesh list with counts and boxes, and one mesh as binary glTF |
| `/v1/snapshots` | Built: `POST` renders a PNG of a named view, a fitted subsystem or a given camera with live state; `GET` lists the views and the renderer's status (D34, runtime started with `--render`) |
| `/v1/sinks/{id}` | Event sinks |
| `/v1/commands` | Write-back allow list and requests |
| `/v1/stream` | WebSocket upgrade for the data plane |

The data plane is one WebSocket per client.

| Frame | Encoding | Content |
|---|---|---|
| Control | Text, JSON | `hello` with the auth token, `subscribe` with a signal filter and maximum rate, `catalog`, `credit`, `command`, `error` |
| Signal batch | Binary: 1-byte opcode, u32 stream id, Arrow IPC message | Columns `signal_id: u32`, `time_ns: i64`, `quality: u8` and one value column per type |
| Event | Text, JSON | `id`, `source`, `type`, `time`, `data` |

Signals reach the store three ways, by rising rate: an MQTT topic rule, `POST /v1/signals:write`, and WebSocket batches. The sender conflates samples to the subscription rate.

External catalogs page through the part model (D33). A walk lists every node once in one topological order, containers before members, and its cursor pins the graph generation it started on. A document that changes the groups makes a new generation and sends `dt.model.changed`, and walks already running finish on their old one. Errors are `{"error": {"code", "message"}}` with a 4xx status.

```mermaid
sequenceDiagram
  participant C as Catalog client
  participant R as dt-runtime
  C->>R: GET /v1/model/nodes?limit=5000
  R-->>C: nodes 0 to 4999 and a next cursor (generation, offset, limit, fields)
  Note over R: PUT /v1/document adds a group: new generation, dt.model.changed
  C->>R: GET /v1/model/nodes?cursor=next
  R-->>C: nodes 5000 to 9999 from the same generation
  C->>R: GET /v1/model/nodes?root=line/3&depth=2&fields=pose,signals
  R-->>C: line/3 and the nodes within 2 edges, with poses and signal values
```

External programs take images through `POST /v1/snapshots` (D34). The API server resolves the subject to part ids with the walk of D33 and queues the shot; the runtime's render thread copies the latest signals and document from the hub, applies bindings and motions, styles the subject and the other parts, places the camera and renders offscreen. The response headers name the camera, the subject's pixel rectangle, the generation and the signal epoch, so a caller can repeat a shot or compare two.

```mermaid
sequenceDiagram
  participant C as Client
  participant S as API server
  participant T as Render thread
  C->>S: POST /v1/snapshots {root: line/0/robot/0, others: hide, fit: {yaw: 150}}
  S->>S: walk the root to part ids (generation)
  S->>T: shot (at most 8 waiting, else 503)
  T->>T: copy signals, bindings and motions, styles, fit, render, read back
  T-->>S: PNG, camera, subject rectangle, epoch
  S-->>C: image/png with x-dt-camera, x-dt-subject, x-dt-epoch
```

### Adapters and commands

Adapters implement one trait and run in the native runtime: MQTT 5 with JSON and Sparkplug B payloads, OPC UA client with monitored items, Modbus TCP polling. An adapter can also run as a separate process that pushes through the API.

Adapters are read-only unless a command resource lists a writable signal with minimum, maximum, step and rate limit. A binding never writes.

```mermaid
stateDiagram-v2
  [*] --> Requested
  Requested --> Rejected: not on the allow list, out of range or rate limited
  Requested --> Expired: no confirmation in time
  Requested --> Confirmed: user confirms in the UI
  Confirmed --> Sent: adapter writes
  Sent --> Verified: subscribed value reads back
  Sent --> Failed: write error or read-back timeout
  Verified --> [*]
  Rejected --> [*]
  Expired --> [*]
  Failed --> [*]
```

## Simulation

`dt-sim` is a set of fields and a scheduler that steps solvers at a fixed rate. It is not a general physics engine.

```mermaid
flowchart LR
  S["Signals in"] --> P["Solver parameters"]
  G["Scene geometry"] --> B["Obstacle voxel and distance-field bake"]
  P --> ST["Solver step, fixed dt"]
  B --> ST
  X["Imported or external fields"] --> F["Fields"]
  ST --> F
  F --> D["Display: color map, slice, particles, surface, volume"]
  F --> PR["Probes"]
  PR --> O["Signals out"]
```

- **Field.** Element type (scalar, vec2, vec3), storage (2D grid, dense 3D grid, particles, per-vertex attribute on scene geometry), time (static, sampled sequence, live), provenance (procedural, solver, imported, external model) and unit. Every display of a field shows its provenance and unit.
- **Solvers.** Particle advection through any vector field. Wind as uniform flow plus curl noise deflected by the obstacle distance field, with a mass-consistent projection that re-solves when a bound signal changes. Shallow water by the virtual-pipes method. Rigid bodies through rapier3d for parts tagged in the scene file. Signal-driven machinery is kinematic.
- **Scheduler.** Fixed dt with an accumulator, capped sub-steps, a rate per solver, pause, single-step and time scale. Solvers share a per-frame time budget and skip steps when over it.
- **Coupling.** Bound signals fill a parameter block before each step. Probe points are sampled on the GPU, read back asynchronously and published as signals stamped with simulation time.

```rust
trait Solver {
    fn describe(&self) -> SolverDesc; // parameters, input fields, output fields, probes
    fn step(&mut self, ctx: &mut StepCtx, dt: f32);
    fn checkpoint(&self) -> Vec<u8>;
    fn restore(&mut self, bytes: &[u8]);
}
```

Three adapters implement the trait: GPU (compute passes in WGSL), CPU (rapier3d or user Rust) and external (a process that reads parameters and writes field chunks through the API).

## Web embedding

Web applications embed the twin with the `<digital-twin>` element (`packages/web`) or the `<DigitalTwin>` React component (`packages/react`); record D30.

| Piece | Role |
|---|---|
| `dt_viewer::Stage` | Renderer, panels, twin and camera; pointer, wheel and key input; renders a frame into a texture view |
| `dt-web` `Viewer` | wasm-bindgen class over `Stage` drawing into a page canvas; JSON in and out |
| `<digital-twin>` | Fetches the wasm module and scene, sizes the canvas, forwards input, runs the frame loop, validates results, dispatches events |

| Direction | Element API |
|---|---|
| Scene and look | attributes `scene` (scene file URL), `view`, `hdr`, `exposure`, `wasm` (module URL override) |
| Data in, from the app | `load(document)`, `write({path: value}, time?)` |
| Data in, from a runtime | attribute `runtime` (stream URL); the runtime sends the document and signals |
| Commands | `select(partId)`, `focusPart(partId)`, `goTo(view)`, `emit(type, data)` |
| Events out | `twin-event` DOM events and `on(pattern, handler)` (`*`, `dt.part.*`, or one type): part clicks (with family and `n`) and hovers, panel buttons, keys, camera moves, app events |
| Queries | `panels()`, `partId(family, n)`, `parts()`, `camera()`, `views()`, `connected()` |

Calls made before the viewer is ready run in order once it is. With a runtime the twin also sends its events to the runtime. The element renders a frame only when input, data, animation or a pending pick needs one.

## Platform differences

| | Native | Browser |
|---|---|---|
| GPU API | Vulkan, Metal, DX12 through wgpu | WebGPU, no WebGL2 fallback |
| Threads | Window thread, async I/O runtime, worker pool for decode | One wasm32 thread plus Web Workers for decode |
| Memory | Host RAM | 4 GiB wasm32 limit, pools sized below it |
| Asset access | Files and HTTP | HTTP range requests |
| CAD sources | Converted through `dt-convert`, cached | Packs and glTF only |
| Signals | Adapters and API server | WebSocket client of a runtime |
| Field import | VTK, Zarr, OpenVDB, FMI co-simulation | VTK and Zarr; other sources as chunks served by the runtime |

## Extension points

| Trait | Adds |
|---|---|
| `Adapter` | A signal source or sink protocol |
| `Mapping` | A binding kernel |
| `Widget` | A UI node type |
| `Solver` | A simulation solver |
| `AssetLoader` | A runtime asset format |
| `EventSink` | An event destination |

## API shape

Both forms build the same scene document. Names are illustrative.

```rust
let mut app = dt::App::new();

app.scene().add_asset("line", "assets/line1.step")?;
app.signals().add_source(Mqtt::new("mqtt://broker:1883").topics(["line1/#"]));

app.scene().bind(
    Binding::select(Selector::tag("motor"))
        .source("line1/{part.asset_id}/temp")
        .map(Mapping::thresholds([(60.0, GREEN), (80.0, AMBER)], RED))
        .target(Target::Color),
);

app.on::<PartClicked>(|event, ctx| ctx.events().emit(event));
app.run()
```

```json
{
  "assets": { "line": { "src": "assets/line1.step" } },
  "sources": [{ "kind": "mqtt", "url": "mqtt://broker:1883", "topics": ["line1/#"] }],
  "bindings": [{
    "select": { "tag": "motor" },
    "source": "line1/{part.asset_id}/temp",
    "map": { "thresholds": [[60, "#77AC30"], [80, "#EDB120"]], "else": "#A2142F" },
    "target": "color"
  }],
  "ui": [{ "panel": "motor-temps", "anchor": "top-right", "children": [
    { "chart": { "series": "line1/*/temp", "window_s": 300 } }
  ]}],
  "sim": [{ "solver": "wind", "domain": "hall-a", "params": { "speed": { "signal": "weather/wind_speed" } } }],
  "sinks": [{ "kind": "webhook", "url": "https://example.invalid/events", "types": ["dt.part.click"] }]
}
```

## Performance

### Frame budget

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

Shadow cascades (D20) have no row yet. G1 reruns with shadows on will decide where their time comes from.

GPU memory on the reference card is 6 GB. The pools for meshes, points, splats, fields and UI textures share about 4 GB. The rest covers 4K render targets (about 0.5 GB) and the desktop. This split is also an allocation, not a measurement.

## Risks

1. **Scope.** The renderer, the UI layer, the data layer and the simulation module are each a project, and team size is not fixed. The build order in `plan.md` bounds what must be finished before something runs, and its parallel-work rules let more people shorten the schedule.
2. **No measurements.** Every performance claim comes from other hardware, other APIs or vendor text.
3. **Unproven draw scheme.** D3 has no shipped wgpu precedent.
4. **STEP identity.** Bindings on STEP models depend on synthesized IDs.
5. **Young dependencies.** vello_gpu 0.5 (experimental glyph cache), copc-streaming 0.2, async-opcua 0.19 (no PubSub, OpenSSL), srad 0.7, rumqttc (last release 2025-11-21).
6. **wgpu churn.** A breaking release every 3 to 5 months, with UI crates trailing.
7. **Simulation read as CFD.** See D17.

## Open questions

Remove an item once a decision record answers it.

1. Is the RTX 3060 Laptop the reference GPU, or should the gates use a faster card?
2. Must the browser build work without a native runtime behind it?
3. Is write-back to PLCs in the first version, or are UI events out enough?
4. Is 1 kHz needed on screen, or only in recordings?
5. Which PLC families and protocols does the first factory scene use?
6. Which tools produce the simulation results to import (Fluent, OpenFOAM, STAR-CCM+)?
7. Is right-to-left or bidirectional text required?
8. Which CAD systems export the STEP files, and do they write AP242 edition 4 UUIDs?

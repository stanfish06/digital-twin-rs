# Architecture

English | [简体中文](architecture.zh.md)

The framework renders 3D digital twins. A scene holds CAD-derived meshes, point clouds and Gaussian splats, with screen-space and world-space UI (labels, panels, dashboards) drawn over it. Declarative bindings map live signals from external systems to scene and UI properties. UI events go back out to those systems. A simulation module computes wind, water and rigid-body motion.

Records D1 to D48 in `design.md` give the reason for each choice. `research/` holds the sources. This document describes the target architecture as well as the current implementation. The working scene path uses the deterministic factory generator and a prepared mesh scene, with live signals, panel documents, part motion, GPU particle simulation, laser scans, trained splats, embedding, model walks and snapshots. The converter, CAD loading, protocol adapters, general field solvers and the illustrative Rust builder are planned. Claim fences describe implemented interfaces and design constraints; they check logical consistency and resolve literal code pointers. Behavioral verification uses the checks in `testing.md`.

## Scope

**Required.**

- Load existing CAD models and keep the part structure.
- Draw text, panels and dashboards on screen and in the 3D scene.
- Render meshes, point clouds and Gaussian splats in one scene.
- Expose API endpoints that take in data and signals, map them to scene and UI elements, and send out UI events.
- Include a simple physics engine for wind, water and similar effects.

**Decided.**

- Targets are native desktop (Vulkan, Metal, DX12) and browser (wasm32 + WebGPU, with WebGL2 as the fallback).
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

**Out of the first version.** Geospatial reference systems and terrain beyond the map of one site (D46), a scene editor, CAD import inside the browser, 3D free-surface liquids, XR, server-side pixel streaming.

## Processes

```claim
section "Processes"
  depends D1
  depends D30
  depends D34
  depends D42
  conclude frame_driver(native, stage)
  conclude frame_driver(browser, stage)
  conclude snapshot_owner(runtime)
  conclude study_clock(unpaced)
```

The target processes share one set of library crates. Today `dt-viewer` owns the native window, `dt-runtime` is the API server with optional offscreen snapshots and rigid-body contacts, and `dt-web` is the browser library; `dt-convert` is planned. A Rust application can also link the crates directly and skip `dt-runtime`.

| Executable | Target | Role |
|---|---|---|
| `dt-convert` | native CLI | Converts source assets into packs and packed scans. It is the only process that links a CAD kernel. |
| `dt-runtime` | native | Serves a document, signals and events, with an optional factory part model, rigid-body contacts and offscreen rendering. With `--study` it compares variants of the document's line and ends (D42). Protocol adapters are planned. |
| `dt-web` | wasm32 + WebGPU or WebGL2 | Renders in a browser canvas inside a web application, as a client of a `dt-runtime` server or fed by the application (Web embedding). |

```mermaid
flowchart LR
  SRC["CAD files, scans, splat files"] --> CONV["dt-convert"]
  CONV --> STORE[("Packs, scans, splats")]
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

One Cargo workspace holds every Rust crate. The table and dependency diagram below describe the intended split; `dt-core`, `dt-adapters` and `dt-app` are planned, and `dt-io` holds the point cloud readers so far.

| Crate | Responsibility | Builds for wasm32 |
|---|---|---|
| `dt-core` | Scene model, identifiers, f64 transforms, scene-file types, capability tiers | yes |
| `dt-renderer` | wgpu renderer for meshes, points, splats, fields and labels; picking and outlines | yes |
| `dt-ui` | Retained UI tree, layout, text shaping, glyph atlas, widgets, charts, 2D painter | yes |
| `dt-io` | Point cloud readers, disk fit and packed scans (D8, D45), splat readers (D9), glTF meshes for site maps (D46). Planned: pack reader and builder, glTF loader, field readers, file and HTTP-range fetch | reader yes, builder native |
| `dt-data` | Signal catalog and store, derived signals, bindings, event bus | yes |
| `dt-sim` | Fields, solver scheduler, compute solvers, rigid bodies | yes |
| `dt-api` | Wire types, API client, API server behind the `server` feature | client yes, server no |
| `dt-adapters` | MQTT and Sparkplug B, OPC UA, Modbus | no |
| `dt-app` | App builder, frame loop, window and input integration | yes |

In the current workspace, `dt-scenegen` generates factory scenes and carries their instance and group metadata. `dt-viewer` integrates `dt-data`, `dt-io`, `dt-renderer`, `dt-ui`, `dt-sim` and the API client in the shared `Stage` used in native and browser views. `dt-runtime` also uses its scene preparation and renderer for snapshots.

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

These are the intended contracts between modules; currently the `dt-data` document and scene-model types, `dt-renderer` scene buffers, and `dt-api` wire types carry the implemented interfaces. A change to one is a versioned change.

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

```claim
section "Scene model and identity"
  depends D5
  depends D31
  depends D33
  conclude instance_storage(dense_table)
  conclude model_relationship(containment_dag)
  conclude pose_order(parent_first)
  at crates/dt-runtime/src/factory.rs "pub fn model"
```

A scene is a node tree plus one dense table per renderable kind: mesh instances, point clouds, splat sets, labels, panels, fields. There is no ECS.

- **Node.** A path such as `line1/robot3/axis2`, a parent, a local transform in f64, tags, and a link to a row of the property table. Nodes come from the CAD assembly tree, the scene file, or the API.
- **PartId (u64).** Stable across loads and re-imports. The converter derives it from the source identifier when the format has one (IFC GlobalId, AP242 edition 4 UUID, USD prim path) and otherwise from the occurrence path of product names plus sibling index.
- **InstanceIndex (u32).** A dense row index assigned at load. It addresses CPU tables and GPU buffers and never leaves the process.
- **Per-instance state.** Visibility, color override, ghost flag, highlight, transform override. Bindings and API calls write it. The CPU stores dense instance records and uploads dirty ranges to a GPU storage buffer.
- **Group.** A key such as `line/3` or `zone/2-1`, a name and properties. Groups come from the scene (the generator's hall, lines, stations and zones) and from the document's `groups`, and contain parts and other groups. Together with mounts (a part contains what is mounted on it), these `contains` edges form the part model's directed acyclic graph (D33). A node can sit in several groups, such as a station in its line and in its floor zone.

Scene files, bindings and model API resources address persistent parts by key or PartId. Viewer event payloads also include the transient instance index (see Events).

World space is right-handed, Z-up, in meters. The current factory uses f32 transforms on the CPU and GPU. f64 transforms and a moving camera origin are planned for larger coordinate ranges.

## Frame lifecycle

```claim
section "Frame lifecycle"
  depends D14
  depends D15
  depends D17
  depends D31
  conclude binding_input(dirty_signals)
  conclude solver_step(fixed_dt)
  conclude motion_output(instance_transform)
  at crates/dt-viewer/src/stage.rs "pub fn render"
```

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

The goal is to bound the work in steps 2 to 6 to changed data. Today the shared stage drains incoming data, applies dirty bindings, uploads styles, evaluates motion, syncs panels and scene marks, steps particle solvers, renders and polls readback. Motion and scene overlays are re-evaluated each frame while active.

## Renderer

```claim
section "Renderer"
  depends D2
  depends D3
  depends D4
  depends D19
  depends D20
  depends D21
  depends D22
  depends D38
  conclude cull_processor(webgl2, cpu)
  conclude scene_table(webgl2, data_texture)
  conclude device_limits(webgpu_default)
  conclude mesh_draw_scheme(cluster_vertex_pulling)
  conclude wgpu_major(30)
  conclude material_coordinates(object_space)
  conclude shadow_cull(cluster)
  conclude lighting(analytic_sun)
  conclude tone_mapper(pbr_neutral)
  at crates/dt-renderer/src/renderer.rs "pub fn encode"
  at crates/dt-renderer/src/see_through.rs "pub fn encode"
```

`dt-renderer` is a GPU-driven renderer on wgpu. Scene data lives in GPU storage buffers and compute passes decide what to draw.

**Capability tiers.** `Core` uses only WebGPU core features and default limits and runs on every target that has them. `WebGl2` is the browser fallback without storage buffers and compute (D38): scene tables are integer textures, the CPU culls, and UI panels are not drawn yet. `Native` is planned and turns on a fast path when the adapter reports the feature it needs (indirect count, 64-bit atomics, mesh shaders). All tiers share the raster and shading shaders, and a fast path replaces a single pass.

**GPU scene.** Storage buffers hold instances (transform, mesh, material, per-instance state), clusters (bounds, offsets, LOD error), quantized vertices, indices and materials. The pack builder cuts each mesh into clusters of at most 128 triangles and builds a chain of simplified LODs.

**Draw scheme.** Compute passes test instances and clusters against the frustum, select LODs and append surviving (instance, cluster) pairs to one list per cluster size class (16, 32, 64 or 128 triangles). Each of the four classes takes one indirect draw whose instance count is the list length. The vertex shader pulls positions from the storage buffers by cluster and vertex index. The number of geometry draw calls is fixed per render pass. Hi-Z occlusion culling and additional material pipeline variants are planned.

**Visibility buffer.** The geometry pass writes two u32 per pixel (instance index, triangle address) and reverse-Z f32 depth. A full-screen pass shades from that buffer. Picking, selection masks and edge lines read the same buffer.

```mermaid
flowchart LR
  CULL["Cull and LOD select, compute"] --> VIS["Visibility and depth"]
  VIS --> HIZ["Hi-Z pyramid for the next cull"]
  CULL --> SHD["Shadow cascades: cull and depth per cascade"]
  SHD --> SHADE
  VIS --> SHADE["Shade opaque, edge lines, ambient occlusion"]
  SHADE --> PTS["Scans: ID and depth, then color"]
  PTS --> SPL["Splats: projected, sorted, blended, composited"]
  SPL --> SEE["See-through parts: two layers, shaded and blended"]
  SEE --> PAN["World-space panels"]
  PAN --> FLD["Fields: water surface, particles, slices, volumes"]
  FLD --> CAP["Section caps"]
  CAP --> TONE["Tone map"]
  TONE --> OVL["Selection outlines and labels"]
  OVL --> SUI["Screen UI"]
```

- **Picking.** The renderer copies the ID and depth texel under the cursor into a buffer and maps it asynchronously. The result arrives one or more frames later as kind, PartId (or point or splat index) and world position.
- **See-through parts (D56).** `InstanceStyle::see_through` takes a part out of the solid scene and draws it over it in two peeled layers. Picks, ambient occlusion and hidden panels read only the solid scene.
- **Sections and snapshot fade.** Section caps are planned. Snapshot fade uses an opaque pale-grey style override (D34).
- **Outlines.** The selection mask comes from the visibility buffer. Bound outlines (D27) use a separate pass: `InstanceStyle.outline` gives a color per part, and the pass adds a glowing silhouette into the HDR buffer, grouped by color.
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

`dt-convert` turns every source format into one intermediate and then into a pack. The runtime loads packs, packed scans, splat files and plain glTF. On native, a scene file may name a STEP or IFC file directly: the runtime calls `dt-convert` and caches the pack by content hash.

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
  L["LAS, LAZ, E57, PCD, PLY"] --> CO["scan-convert"]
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

- **Points (D45).** `dt-io` reads LAS, LAZ, E57 and PLY and fits each point with an oriented Gaussian disk. `scan-convert` writes the result as a packed `.dtscan` file, the only form the browser loads; the native viewer also converts when it loads, in memory and thinned to 20M points. `Renderer::set_scans` takes the disks and their placements. Each frame the CPU culls chunks and picks how many disks of each to draw; one pass writes depth and disk id, one adds weighted colors near that depth, and one writes their mean into HDR.
- **Scans in the viewer.** `ScanManager` follows the document's `scans`: it loads the files in the background, writes `scan/<id>/loaded` and `scan/<id>/points`, and gives `SimManager` the grid cells that scans fill.
- **Streaming (D8).** A `.dtscan` file is a tree of chunks from coarse to fine. Each frame `dt-renderer` picks the chunks that the view needs within a disk budget, draws the parents of those it lacks and lists the missing ones. `ScanManager` reads them by byte range, from the file on a thread or over HTTP in the browser, uploads up to 48 a frame and keeps the copies that picks read. Not built: a compute rasterizer as a `Native` fast path.
- **Splats (D9).** `dt-io` reads PLY, SPZ and glTF `KHR_gaussian_splatting` into one chunked GPU layout, natively and in the browser. `Renderer::set_splats` takes the buffers and their placements. Each frame the CPU culls chunks, a compute pass projects their splats, a GPU radix sort orders them over all placements, and indexed quads blend back to front, hidden by the depth of parts and scans. The result is composited into HDR, and where splats cover most of a pixel their mean depth is written.
- **Splats in the viewer.** `SplatManager` follows the document's `splats` as `ScanManager` does its scans, and writes `splat/<id>/loaded` and `splat/<id>/count`. `Assets` holds both.
- **Live layers (D41).** `dt_data::Layers` holds the shapes that programs send; the hub and each viewer's `World` have one and pass changes on. `LayerManager` turns shapes into splats, a limited number per frame, and draws them all as the last placement of `set_splats`. The runtime's snapshots do the same without the limit.
- **Picking.** Points resolve to the point's index in the source file and its f64 source coordinate. Where splats cover most of the pixel, a pass that runs only for picks lists the splats over it and names the one that adds the most light.

## UI

```claim
section "UI"
  depends D10
  depends D24
  depends D26
  depends D27
  depends D28
  depends D29
  depends D32
  depends D36
  depends D46
  conclude panel_content(widget_tree)
  conclude ui_backend(paint, vello)
  conclude world_panel_occlusion(fade)
  conclude scene_marks(gpu_ribbons)
  conclude panel_animation(springs_and_fade)
  conclude glass_composition(renderer_overlay)
  conclude curved_panel_hit(inverse_projection)
  conclude panel_look(preset)
```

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
- **Built so far.** A panel's `body` is a tree of rows, columns, grids, stacks, parabolic arcs and widgets (readout, gauge, tape, bar, chart, flat or parabolic timeline, vector, status, field, button, choice, text, divider), declared in the document's `panels` with a `theme`, per-panel `style` (including `shape`: rect, pill, chamfer, parabolic arch, polygon or SVG path) and optional 3D curved/perspective `surface` (`bend`, `curve_y`, `pitch`, `yaw`, or `world_size`), resolved from the signal store and history by `dt_data::Resolver` (D25, D26, D32). `dt-ui` lays the tree out with taffy, shapes text with parley (Geist, Geist Mono), paints each changed panel with vello into its own texture (plus a cached `R16Float` silhouette SDF for non-rect blurred/glass shapes), and places world panels next to an anchor point (or as 3D world surfaces) and HUD panels at one of nine docks (D24, D32). Springs, fade-in, glow, backdrop blur and gradients come from the style (D28); `style.glass` makes the background liquid glass (D29). `style.preset` names a look (`material`, `dither`, `gradient`, `device`) that supplies defaults, `dither` and `ramp` can be set on their own, and `documents/styles.json` compares the looks (D36). The renderer draws panels in `encode_overlays`. The document's `scene` adds paths, trails and markers drawn by the renderer (D27).
- **Widgets.** Container (flex, grid), scroll, text, value readout, gauge, bar, time-series chart, table, image, button, toggle, slider, select. Charts reduce history to one min and max per pixel column.
- **Labels.** Labels are a renderer pass: instanced glyph quads from a coverage atlas at device pixel size, anchored to nodes, depth-tested or always on top. A screen-space grid drops overlapping labels by priority.
- **Input.** Hit order is screen UI, then world-space panels (pointer mapped to panel coordinates), then the scene pick. A click on a panel button emits `dt.ui.button`.
- **Site maps (D46).** A `map` node shows a mesh file. `MapManager` in `dt-viewer` loads it, turns pointer input into the map's own view, draws it with `MapPass` into a texture when something on it changed, and hands `dt-ui` the names and the mark of the main camera to paint over it.
- **Inspector.** A developer overlay (scene tree, properties, frame timings) uses egui behind a feature flag.

## Data

### Signal store

```claim
section "Signal store"
  depends D14
  depends D25
  conclude signal_storage(latest_value)
  conclude older_sample_policy(ignore)
  conclude history_storage(tracked_rings)
  at crates/dt-data/src/signal.rs "fn store_keeps_the_newest_sample_and_lists_each_change_once"
```

A catalog gives each signal path a dense u32 id. The store keeps the latest value of every signal as struct-of-arrays columns: value, time, quality, change epoch. It ignores samples older than the current one and records each dirty id once until drained. History keeps bounded rings for tracked signals used by charts and trails. Catalog metadata (type, unit, source and expected period), single-producer adapter queues and a derived-signal dependency graph are planned.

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

```claim
section "Bindings"
  depends D14
  depends D15
  conclude binding_input(dirty_signals)
  conclude binding_output(instance_state)
  at crates/dt-data/src/binding.rs "pub fn resolve"
```

A binding has four parts.

| Part | Examples |
|---|---|
| Selector | Node paths, tags, a query on the property table |
| Source | A signal path, or a template such as `line1/{part.asset_id}/temp` resolved per selected part |
| Mapping | Thresholds, value map, color scale, linear scale, text format |
| Target | Color, visibility, ghost, transform, label text, chart series, gauge value, alarm state |

Bindings resolve to signal-to-instance pairs at document load, compiling color mappings once and indexing pairs by signal id. Each frame the bindings apply to dirty signals and write instance state. The UI resolver reads values and history separately. Grouping kernels by mapping and target kind and CEL-derived signals are planned.

A document's `see_through` entries set how see-through parts are (D56), by the name of their material, by a `select` as in `motions`, or by both:

```json
{ "see_through": [{ "material": "wall", "amount": { "signal": "view/walls", "default": 0.4 } }] }
```

`amount` is 0 for solid to 1 for invisible, as a number or a signal. `element.write({ "view/walls": 0.6 })` changes it while the scene runs. Material names come from the `materials` list in the scene file's metadata.

### Motion

```claim
section "Motion"
  depends D5
  depends D31
  conclude pose_order(parent_first)
  conclude motion_output(instance_transform)
  at crates/dt-data/src/motion.rs "fn children_follow_a_rotating_parent"
```

A document's `motions` entries move parts (D31). Each entry selects parts by family, mesh-name glob or part ids and lists steps in the part's frame: `rotate` (axis, pivot, angle in degrees), `translate` (axis, distance) or `position` and `heading` in world space, or `pose`, a world pose from seven signals `<prefix>/{x,y,z,qx,qy,qz,qw}` that replaces the transform so far (D35 moves free bodies with it). An amount is a number, or `offset + scale * source` with a signal (smoothed, or integrated for speeds), a `rate` or a `wave` as source. Scene instances may have a parent; a part's pose is its parent's motion applied to its rest pose, then its own steps.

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

```claim
section "Events"
  depends D16
  depends D23
  conclude event_delivery(bounded_queue)
  conclude action_write_scope(viewer)
  conclude event_hooks(dispatch_before_send)
  at crates/dt-data/src/event.rs "fn hooks_run_in_order_and_emitted_events_follow_the_queue"
```

UI and scene interactions (click, hover, selection, widget action, camera move, alarm acknowledge) enter an event bus. Each sink has a bounded queue with a policy per event type: keep the latest for hover and camera, drop the oldest and count for the rest. Sinks are WebSocket subscriptions, webhooks and MQTT publishes. Event bodies use CloudEvents 1.0 attribute names.

In the viewer the bus runs hooks before the events leave (D23): Rust hooks added with `Bus::on`, and the document's `rules`, which open and close panels, set or toggle signals in the viewer's store, move the camera (`view`), open another scene (`scene`) and go back (`back`).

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
| `dt.scan.click` | `scan`, `source`, `point` (index in the source file), `source_position`, `position`, `normal`, and `rgb`, `intensity`, `class` where the scan has them |
| `dt.splat.click` | `splats`, `source`, `splat` (index in the source file), `source_position`, `position` (its center), `hit` (the clicked place), `opacity`, `rgb` |
| `dt.layer.click` | `layer`, `shape`, `position` (D41) |
| `dt.map.click` | `panel`, `node`, `map` (the file), `place` and `place_index`, `object` (name of the clicked node), `position`, `source_position` (in the file) (D46) |
| `dt.part.hover` | `part_id`; sent when the hovered part changes |
| `dt.camera.move` | `eye`, `target`; at most 10 per second |
| `dt.scene.open` | `scene`, `from`, `back`; sent when the new scene comes in (D55) |
| `dt.stop.change` | `scene`, `stops` (how many places `back` can return to), `back` (scene of the last one) (D55) |
| `dt.ui.button` | `panel`, `node` (index path in the panel body), `label`, `part_id`, `instance` |
| `dt.key.down` | `key`; Escape closes pop-up world panels (those without `at`) |
| `dt.contact.begin` | From the runtime (D35): `a`, `b` (part id, name, family, `n`, kind, mass of dynamic bodies), `point`, `normal` (a to b), `depth`, `speed`, `force` (N), `sim_time` |
| `dt.contact.end` | From the runtime: `a`, `b`, `duration`, `sim_time` |
| `dt.force.over`, `dt.force.clear` | From the runtime (D37): `body`, `force` and `limit` in N, `sim_time` |
| `dt.hold.begin`, `dt.hold.end` | From the runtime (D47): `by`, `body`, `limit`, `sim_time`; the end adds `reason` (`release`, `over`, `reset`) and `force` |
| `dt.flow.in`, `dt.flow.out` | From the runtime (D40): `at` (the gate or exit), `body`, `count`, `sim_time`; the way out adds `stay` (s) |
| `dt.station.down`, `dt.station.up` | From the runtime (D48): `station`, `failures`, `sim_time`; a breakdown adds `repair` (s) |
| `dt.shape.change` | From the runtime (D39): `body`, `stage` (0 is the part's own shape), `mesh`, `force`, `reason` (`yield`, `reset`), `sim_time` |
| `dt.agent.report` | From an agent (D44), source `agent/<name>`: `agent`, `text`, and what woke it |

### API

```claim
section "API"
  depends D12
  depends D33
  depends D34
  conclude transport(control, rest_json)
  conclude batch_encoding(arrow_ipc)
  conclude model_walk_order(topological)
  conclude cursor_consistency(generation)
  conclude retained_graph_pages(stable_membership)
  conclude snapshot_membership(shared_model)
  conclude snapshot_subject(model_walk)
  conclude snapshot_queue_capacity(8)
  at crates/dt-api/tests/snapshot.rs "fn snapshots_resolve_subjects_check_requests_and_report_headers"
```

The control plane is REST with JSON. The implemented routes are marked built in the table below. The full scene control API and an OpenAPI document are planned; the current binding document is shared by the API and JSON files.

| Resource | Purpose |
|---|---|
| `/v1/scene` | Read or replace the whole scene document |
| `/v1/assets/{id}` | Add, replace or remove models, point clouds, splats |
| `/v1/nodes/{path}` | Transform, visibility, tags |
| `/v1/signals` | Built: catalog. `POST /v1/signals:write` accepts low-rate JSON samples |
| `/v1/bindings/{id}`, `/v1/ui/{id}`, `/v1/sim/{id}` | Bindings, panels and widgets, solver instances |
| `/v1/document` | Built so far: the whole document (bindings, panels, rules) as one resource; a `PUT` reaches every viewer |
| `/v1/model`, `/v1/model/nodes` | Built: the part model's summary, and paged walks of its containment graph, of the whole twin or of one subsystem by `root` and `depth`, with optional live fields (D33) |
| `/v1/model/meshes`, `/v1/model/meshes/{name}` | Built: the mesh list with counts and boxes, and one mesh as binary glTF |
| `/v1/model:find`, `/v1/model:read` | Built: search by words, signal values, alarms and distance, and descriptions of nodes, signals or the whole twin, as JSON or short text (D43) |
| `/mcp` | Built: MCP server with the tools `twin_find` and `twin_read` and the `twin-use` skill (D43) |
| `/v1/snapshots` | Built: `POST` renders a PNG of a named view, a fitted subsystem or a given camera with live state; `GET` lists the views and the renderer's status (D34, runtime started with `--render`) |
| `/v1/physics`, `/v1/physics/contacts` | Built: simulation status and the pairs touching now with their forces; `POST /v1/physics:impulse` and `:reset` act on dynamic bodies (D35) |
| `/v1/layers`, `/v1/layers/{id}`, `/v1/layers:schema` | Built: layers of shapes that a program draws in every viewer: read, replace, change and remove, and the JSON Schema of a shape (D41) |
| `/v1/sinks/{id}` | Event sinks |
| `/v1/commands` | Write-back allow list and requests |
| `/v1/stream` | Built: WebSocket upgrade for the data plane |

The data plane is one WebSocket per client.

| Frame | Encoding | Content |
|---|---|---|
| Control | Text, JSON | `hello` with role, signal filter, event patterns and maximum rate; `write`, `layer` (a change), `catalog`, `document`, `layers` (changes, to viewers), `error` |
| Signal batch | Binary: 1-byte opcode, u32 stream id, Arrow IPC message | Columns `signal_id: u32`, `time_ns: i64`, `quality: u8` and `value: f64` |
| Event | Text, JSON | `id`, `source`, `type`, `time`, `data` |

Signals currently reach the runtime store through `POST /v1/signals:write`, WebSocket JSON writes by path, and WebSocket Arrow batches by catalog id. The sender conflates samples to the requested rate. The MQTT route is planned.

External catalogs page through the part model (D33). A walk lists every node once in one topological order, containers before members, and its cursor pins the graph generation it started on. A document that changes the groups makes a new generation and sends `dt.model.changed`, and walks already running may finish on their old one while that generation is retained. Errors are `{"error": {"code", "message"}}` with a 4xx status.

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

Agents ask instead of paging (D43). `Hub::find` and `Hub::read` run on the current graph and live values under the model lock, and the HTTP routes, the MCP tools and code in the process share them. The hub records a trend of each signal as it is written.

### Agents

An agent of the twin (`packages/agent`, D44) is a process next to the runtime. It listens to the stream as a monitor, checks its wake conditions in plain code, and calls a model or a function only when one is met. `find` and `read` carry its scope, which the runtime applies.

```mermaid
sequenceDiagram
  participant R as Runtime
  participant A as Agent
  participant M as Model or function
  R->>A: samples, events and clicks (/v1/stream)
  A->>A: limit held for 30 s, settle, budget
  A->>M: what woke it, its last 5 reports
  M->>A: twin_find, twin_read, twin_draw
  A->>R: model:find and model:read with scope, its layer
  M-->>A: report
  A->>R: event dt.agent.report
```

### Snapshots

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

```claim
section "Simulation"
  depends D17
  conclude solver_step(fixed_dt)
  conclude solver_frame_steps(capped)
  conclude particle_solver(gpu)
  at crates/dt-viewer/src/sim.rs "pub fn step"
```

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
- **Solvers.** Particle advection through any vector field. Wind as uniform flow plus curl noise deflected by the obstacle distance field, with a mass-consistent projection that re-solves when a bound signal changes. Shallow water by the virtual-pipes method. Rigid bodies through rapier3d in the runtime for the parts a document's `physics` entry selects (Rigid bodies). Signal-driven machinery is kinematic.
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

Three adapters implement the trait: GPU (compute passes in WGSL), CPU (user Rust) and external (a process that reads parameters and writes field chunks through the API).

### Rigid bodies

```claim
section "Rigid bodies"
  depends D31
  depends D35
  depends D37
  depends D47
  depends D39
  depends D40
  depends D48
  conclude physics_owner(runtime)
  conclude contact_report(event_bus)
  conclude contact_test(exact_query)
  conclude free_body_pose(signals)
  conclude force_owner(runtime)
  conclude force_reading(solved_impulse)
  conclude hold_owner(runtime)
  conclude belt_motion(contact_surface)
  conclude shape_owner(runtime)
  conclude shape_state(stage_signal)
  conclude flow_owner(runtime)
  conclude flow_clock(simulation_time)
  conclude line_control(runtime)
  conclude station_link(signals)
  at crates/dt-runtime/src/physics.rs "fn stations_run_the_line_break_down_and_repeat"
  at crates/dt-runtime/src/physics.rs "fn crates_enter_the_line_at_their_interval_leave_at_its_end_and_enter_again"
  at crates/dt-runtime/src/physics.rs "fn a_press_leaves_a_crate_whole_under_its_limit_and_flattens_it_in_stages_over_it"
  at crates/dt-runtime/src/physics.rs "fn a_belt_brings_crates_and_a_gripper_moves_one_and_drops_one_over_its_limit"
  at crates/dt-runtime/src/physics.rs "fn an_arm_swung_through_the_fence_begins_and_ends_contacts_and_latches_the_fence_alarm"
```

With `--parts` and a document `physics` entry, `dt-runtime` runs a physics thread (D35). It evaluates motions into kinematic poses and `forces` on dynamic bodies (D37), moves belt surfaces, opens or closes `holds` (D47) and drives `slides` (D39), lets parts in at `sources` and out at `exits` (D40), reads `sensors` and runs `stations` (D48), steps `dt_sim::rigid::RigidWorld` at a fixed rate, and turns changes of contact and forces over a limit into events, rule writes and signals. A part squeezed past a stage of its `yields` entry takes that stage's mesh in every viewer too. The browser build does not link rapier.

```mermaid
flowchart LR
  SIG["Hub signals"] --> W["RigidWorld.step"]
  CMD["impulse, reset"] --> W
  BTN["dt.ui.button"] -->|"force, belt, hold, slide, source and station inputs"| SIG
  W --> EV["dt.contact.*, dt.force.*, dt.hold.*, dt.shape.*, dt.flow.*, dt.station.*"]
  EV --> RU["rules"]
  W --> OUT["contacts, forces, poses, shapes"]
  RU --> SIG
  OUT --> SIG
```

| `physics` field | Meaning |
|---|---|
| `rate_hz`, `gravity` | Default 60 Hz (at most 1000) and `[0, 0, -9.81]` m/s² |
| `bodies` | `id`, `select` (family, mesh glob, part ids, `group` key glob), `kind` (`auto`, `static`, `kinematic`, `dynamic`), `density`, `friction`, `restitution`, `force_limit` (N), `surface` (three amounts, m/s in the part's axes) |
| `forces` | `id`, `select` (dynamic bodies) and one of `push` (`force`, `frame`, `at`), `spring` (`to` a `point` or `part`, `at`, `length`, `stiffness`, `damping`), `drag` (`flow`, `area`, `cd`, `density`) |
| `holds` | `id`, `by` (holders), `take` (dynamic bodies), `when`, `reach` (m, default 0.02), `limit` (N), `load` (signal path, default `physics/{part}/hold`) |
| `slides` | `id`, `select` (dynamic bodies), `axis`, `range` (m from rest), `to` (m), `speed` (m/s), `force` (N) |
| `yields` | `id`, `select` (dynamic bodies), `axis` (default `z`), `stages` of `over` (N, rising) and `mesh` (name) |
| `sources` | `id`, `take` (the pool, dynamic bodies), `by` (gates), `at`, `every` (s), `gap` (m, default 0.05), `when` |
| `exits` | `id`, `by`, `zone` (`min`, `max` in the part's axes, m), `after` (s in the zone, default 0) |
| `sensors` | `id`, `by`, `take` (dynamic bodies), `zone`, `signal` (path of the count) |
| `stations` | `id`, `each` (sets of values for `{name}`), `when`, `steps`, `fails` (`after` busy s, `for` s, `set`: signals while it is down) |
| `steps` | One of `set` (signals), `until` (`signal` with `at_least` or `below`, `any`, `all`; `blocked_while`), `move` (pose) with `over` (s), `for` (s); `as`: `waiting`, `busy`, `blocked` |
| `poses` | Signal values by pose name |
| `defaults`, `seed` | Signals to write if they have no value; the start of random draws |
| `ignore` | Up to 64 selection pairs that never touch |
| `rules` | `on`, optional `select` (the subject side), `do` with `set` or `toggle` |

Signals: `physics/{part_id}/contacts`, `physics/{part_id}/force` (sum of its contacts' normal forces, N), each hold's `load` (N), `physics/{part_id}/shape` (stage of a yielding part), `physics/{part_id}/count` (parts through a gate or exit), `station/{id}/state` (0 waiting, 1 busy, 2 blocked, 3 down, 4 off), `station/{id}/cycles` and `station/{id}/failures`, and `physics/{part_id}/{x,y,z,qx,qy,qz,qw}` for dynamic bodies, which `Document::all_motions` turns into `pose` motions.

## Web embedding

```claim
section "Web embedding"
  depends D2
  depends D30
  depends D38
  depends D55
  conclude browser_fallback(webgl2)
  conclude common_frame_path(browser)
  conclude frame_driver(browser, stage)
  conclude browser_input(page_or_runtime)
  conclude browser_idle_frame(skip)
  at packages/web/src/element.ts "requestAnimationFrame(tick)"
```

Web applications embed the twin with the `<digital-twin>` element (`packages/web`) or the `<DigitalTwin>` React component (`packages/react`); record D30.

| Piece | Role |
|---|---|
| `dt_viewer::Stage` | Renderer, panels, twin and camera; pointer, wheel and key input; renders a frame into a texture view |
| `dt_viewer::Show` | The open scene's `Stage`, transitions to other scenes and views, stops to go back to (D55) |
| `dt-web` `Viewer` | wasm-bindgen class over `Show` drawing into a page canvas; JSON in and out |
| `<digital-twin>` | Fetches the wasm module and scene, sizes the canvas, forwards input, runs the frame loop, validates results, dispatches events |

| Direction | Element API |
|---|---|
| Scene and look | attributes `scene` (scene file URL or a name in `scenes`; a new one opens with a transition), property `scenes` (`{name: {scene, document?}}`), `assets` (URL of the folder with the document's scan, splat and map files), `view`, `hdr`, `exposure`, `wasm` (module URL override), `backend` (`auto`, `webgpu`, `webgl`), `loader` (loading animation: `squircle`, `ring`, `dots`, `bars`, `grid`, `fold`, `line`, `sheen`, `none`; a child with `slot="loading"` takes its place) |
| Data in, from the app | `load(document)`, `write({path: value}, time?)` |
| Data in, from a runtime | attribute `runtime` (stream URL); the runtime sends the document and signals |
| Commands | `select(partId)`, `focusPart(partId)`, `goTo(camera, transition?)`, `openScene(name, {view, transition, part}?)`, `back("stop" or "scene")`, `emit(type, data)` |
| Events out | `twin-event` DOM events and `on(pattern, handler)` (`*`, `dt.part.*`, or one type): part clicks (with family and `n`) and hovers, panel buttons, keys, camera moves, scene changes, app events |
| Queries | `panels()`, `partId(family, n)`, `parts()`, `camera()`, `views()`, `stops()`, `moving()`, `currentScene`, `connected()`, `activeBackend()` |

Calls made before the viewer is ready run in order once it is. With a runtime the twin also sends its events to the runtime. The element renders a frame only when input, data, animation or a pending pick needs one.

A document says where its camera starts, names further places and sets how its scenes change (D55):

```json
{
  "camera": { "target": [72, 50, 0], "yaw": -130, "pitch": 36, "distance": 105 },
  "views": [{ "name": "press", "camera": { "part": { "family": "motor", "n": 3 }, "pitch": 25 } }],
  "transition": { "style": "dither", "seconds": 0.8, "cell": 6 },
  "rules": [{ "on": "dt.part.click", "select": { "family": "motor" }, "do": [{ "view": { "part": "{part}" } }] }]
}
```

## Platform differences

| | Native | Browser |
|---|---|---|
| GPU API | Vulkan, Metal, DX12 through wgpu | WebGPU, or WebGL2 where it is missing (D38) |
| Threads | Window thread, async I/O runtime, worker pool for decode | One wasm32 thread plus Web Workers for decode |
| Memory | Host RAM | 4 GiB wasm32 limit, pools sized below it |
| Asset access | Files and HTTP | HTTP range requests |
| CAD sources | Converted through `dt-convert`, cached | Packs and glTF only |
| Signals | API server, planned adapters | Runtime WebSocket client or host page |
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
2. **Reference hardware.** The G1 measurements and scripted development checks cover specific development machines. The proposed reference GPU and 4K target still need separate measurements.
3. **Unproven draw scheme.** D3 has no shipped wgpu precedent.
4. **STEP identity.** Bindings on STEP models depend on synthesized IDs.
5. **Young dependencies.** vello_gpu 0.5 (experimental glyph cache), async-opcua 0.19 (no PubSub, OpenSSL), srad 0.7, rumqttc (last release 2025-11-21).
6. **wgpu churn.** A breaking release every 3 to 5 months, with UI crates trailing.
7. **Simulation read as CFD.** See D17.

## Open questions

Remove an item once a decision record answers it.

1. Is the RTX 3060 Laptop the reference GPU, or should the gates use a faster card?
2. Is write-back to PLCs in the first version, or are UI events out enough?
3. Is 1 kHz needed on screen, or only in recordings?
4. Which PLC families and protocols does the first factory scene use?
5. Which tools produce the simulation results to import (Fluent, OpenFOAM, STAR-CCM+)?
6. Is right-to-left or bidirectional text required?
7. Which CAD systems export the STEP files, and do they write AP242 edition 4 UUIDs?

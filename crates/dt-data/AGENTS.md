# crates/dt-data

Signals in, instance state and UI events out: the signal catalog and latest-value store, bindings resolved to per-instance state, and event types with bounded sink queues. Read `docs/architecture.md` (Signal store, Bindings, Motion, Events, Rigid bodies) and records D14 to D16, D23, D25, D26, D31, D33 and D43 in `docs/design.md`.

## Layout

- `src/signal.rs`: `Catalog` (path to dense id), `Store` (struct-of-arrays latest values, dirty list, write epochs), `History` (bounded rings for tracked signals, D25), `Trends` (summaries of the last 5 minutes for agents, D43), `Sample`, `Quality`.
- `src/binding.rs`: `Binding` (the scene-file JSON form), `Selector`, `Mapping` (thresholds, scale), `Target` (color, highlight, visible, outline), `map_color`, and `Bindings` (resolved per signal, applied to dirty signals).
- `src/state.rs`: `InstanceState` and `InstanceStates` with the written range for upload.
- `src/event.rs`: `Event` (CloudEvents attribute names), `Sink` (conflate hover and camera, drop oldest otherwise), `Bus` (event queue with hooks, D23), `rfc3339`.
- `src/motion.rs`: `MotionSpec` (`motions`: selector, steps, amounts), `Motions` (resolved against `MotionPart`s, evaluated into world transforms, parents first), D31. A `pose` step reads seven signals `<prefix>/{x,y,z,qx,qy,qz,qw}` (`POSE_FIELDS`) and replaces the transform once all seven have values.
- `src/sim.rs`: `SimSpec` and its parts (`sim`), `ParamValue` (constant or signal binding).
- `src/scan.rs`, `src/splat.rs`: `ScanSpec`, `SplatSpec`.
- `src/layer.rs`: live layers: `Shape` and `Form` with their checks and limits, `LayerChange`, `Layers` (`apply` with limits, `changes` since a `LayersSeen`, `follow` for those changes elsewhere). `src/layer.schema.json` is the schema that agents read; a test keeps both in step.
- `src/map.rs`: `MapSpec` (`map` nodes): file, stand in the world, first view and `MapPlace`s (nodes or a ground rectangle, color mapping, actions).
- `src/physics.rs`: `PhysicsSpec` (`physics` entry), `resolve` (body kinds, mounted pairs, errors), `pose_motions`.
- `src/force.rs`: `ForceSpec` (the entry's `forces`: `push`, `spring`, `drag`), `Forces` (resolved against the bodies, `evaluate` per step, `signals` that drive it). Amounts are motion `Drive`s.
- `src/model.rs`: the part model (D33): `ModelInput` (meshes, parts with mounts, groups, property sets) checked into `Model` (struct-of-arrays), `GroupSpec` and `Member` (`groups`), `Graph` (containment edges as compressed sparse rows, one topological order, extents, generation; `subgraph` for a root and depth), `NodeRecord` (what a walk reports per node), `Fields`, and `Live` (bindings and motions evaluated on a copy of the signals).
- `src/find.rs`: `find` over a `Graph` and `Live` with a `Query` (D43): words, family, place, properties, marks, signal limits, distance; `Found` counts what each filter let through.
- `src/ui.rs`: `Document` (bindings, panels, rules, scene, motions, sim, scans, splats, theme, groups, physics; `all_motions` adds the physics pose motions), `PanelSpec` with `surface: Option<SurfaceSpec>` and a `Node` tree (`Stack`, `Arc`, `Vector`, curved `Timeline`, D26), `PanelStyle` with `shape: Option<ShapeSpec>`, `Preset`, `DitherSpec`, `DeviceSpec`, `ramp` and `layered`, `SceneSpec` and `LineSpec`, `Rule` and `Action`, `Resolver` (template paths to ids and values, counts, chart series from `History`), `action_sample` (what `set` and `toggle` write).

## Rules

- `crates/dt-data/Cargo.toml` depends only on math, serialization and time crates, never on the renderer, UI or simulation. The viewer converts `InstanceState` to `dt_renderer::InstanceStyle`; the flag bits match.
- Builds for wasm32: no threads, no I/O, no tokio.
- Binding templates: `{n}` is the part's position among the selected parts, `{part}` its PartId. Bindings never write signals (D16).
- Values are f64 for now; booleans are 0 and 1.
- Motion templates: `{n}` counts within the part's family as in panels; `{parent.n}` and `{root.n}` are the parent's and the chain root's `{n}`, `{depth}` the number of parents above the part. `Motions` needs parents before children in the part list.
- Panel and action templates use the binding placeholders plus `{family}`; `{n}` counts within the part's family, which equals a family binding's `{n}`.
- Draw and pose parts from `Document::all_motions` (viewer, snapshot thread, `Live`); only the physics thread resolves `motions` alone.
- Values that actions write stay in the local store; they are not signal writes to the runtime (D16).
- A `Graph` never changes after `build`; a change to the document's groups builds a new one. Node indices are parts first, then the model's groups, then the document's; keys are `part/<PartId>` for parts. The generation hashes everything a walk reports at rest, so add any new static record field to the hash in `Model::new` or `Graph::build`.
- `Member` is untagged like `Node`: each variant has one key (`node`, `family`, `mesh`, `parts`).
- `Node` and `SceneSpec` are untagged: each variant is told apart by its one required key (`gauge`, `chart`, `path`, `marker`, ...). Give a new variant a key no other variant has, and keep the order in the enum, since serde tries variants in order.

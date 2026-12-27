# crates/dt-data

Signals in, instance state and UI events out: the signal store, the document's entries resolved against the parts, and events. Read `docs/architecture.md` (Bindings, Events, Rigid bodies) and records D14 to D16, D23, D31, D33, D43, D55 and D56 in `docs/design.md`.

## Layout

- `src/signal.rs`: `Catalog` (path to dense id), `Store` (struct-of-arrays latest values, dirty list, write epochs), `History` (bounded rings for tracked signals, D25), `Trends` (summaries of the last 5 minutes for agents, D43), `Sample`, `Quality`.
- `src/binding.rs`: `Binding` (the scene-file JSON form), `Selector`, `Mapping` (thresholds, scale), `Target` (color, highlight, visible, outline), `map_color`, and `Bindings` (resolved per signal, applied to dirty signals).
- `src/state.rs`: `InstanceState`, `InstanceStates`.
- `src/event.rs`: `Event`, `Sink` (bounded queue), `Bus` (event queue with hooks, D23), `rfc3339`.
- `src/motion.rs`: `MotionSpec` (`motions`: selector, steps, amounts), `Motions` (resolved against `MotionPart`s, evaluated into world transforms with parents first), D31. A `pose` step replaces the transform once all seven `POSE_FIELDS` signals have values.
- `src/see_through.rs`: `SeeThroughSpec` (`see_through`: material name, selector, amount) and `SeeThrough` (the level each part has now), D56.
- `src/sim.rs`: `SimSpec` and its parts (`sim`).
- `src/scan.rs`, `src/splat.rs`: `ScanSpec`, `SplatSpec`.
- `src/layer.rs`: live layers: `Shape` and `Form` with their checks and limits, `LayerChange`, `Layers` (`apply` with limits, `changes` since a `LayersSeen`, `follow` for those changes elsewhere). `src/layer.schema.json` is the schema that agents read; a test keeps both in step.
- `src/map.rs`: `MapSpec` (`map` nodes): file, stand in the world, first view and `MapPlace`s (nodes or a ground rectangle, color mapping, actions).
- `src/view.rs`: `CameraSpec` (a name, `eye` and `target`, angles, a part), `ViewSpec`, `TransitionSpec`, and the targets of the `view`, `scene` and `back` actions (D55).
- `src/physics.rs`: `PhysicsSpec` (the document's `physics` entry), `resolve` (body kinds, mounted pairs, errors), `pose_motions`.
- `src/force.rs`: `ForceSpec` (the entry's `forces`: `push`, `spring`, `drag`), `Forces` (resolved against the bodies, `evaluate` per step, `signals` that drive it). Amounts are motion `Drive`s.
- `src/find.rs`: `find` over a `Graph` and `Live` with a `Query` (D43): words, family, place, properties, marks, signal limits, distance; `Found` counts what each filter let through.
- `src/handling.rs`: `Surfaces` (belt speeds), `HoldSpec` with `Holds` (grippers) and `SlideSpec` with `Slides` (rams, lifts), resolved and evaluated like `Forces`.
- `src/flow.rs`: `SourceSpec` and `ExitSpec` with `Flow` (which part goes in when, where parts leave, counts). `src/chance.rs`: `TimeSpec`, a duration given or drawn from a seeded stream.
- `src/station.rs`: `SensorSpec` with `Sensors` (what each counts) and `StationSpec` with `Stations` (steps, breakdowns, time per state; `run` returns the signals to write).
- `src/groups.rs`: `GroupKeys` (the groups each part is in, for a selector's `group`).
- `src/shape.rs`: `YieldSpec` and `Yields` (stages of force and mesh, for the runtime), `Shapes` (the mesh each part has now, from `SHAPE_SIGNAL`, for viewers and `Live`).
- `src/model.rs`: the part model (D33): `ModelInput` (meshes, parts with mounts, groups, property sets) checked into `Model`, `GroupSpec` and `Member` (the document's `groups`), `Graph` (containment edges, one topological order, extents, generation, `subgraph`), `NodeRecord` (what a walk reports per node), `Fields`, and `Live` (bindings, motions and shapes evaluated on a copy of the signals).
- `src/ui.rs`: `Document` (`all_motions` adds the physics pose motions), `PanelSpec` with a `Node` tree (laid out by `dt-ui`), `PanelStyle` and its looks (`Preset`, `DitherSpec`, `DeviceSpec`, `ramp`, `layered`), `SceneSpec` and `LineSpec`, `Rule` and `Action`, `Resolver` (template paths to ids and values, counts, chart series from `History`), `action_sample` (what `set` and `toggle` write).

## Rules

- `crates/dt-data/Cargo.toml` depends only on math, serialization and time crates. The viewer converts `InstanceState` to `dt_renderer::InstanceStyle`; the flag bits match.
- Builds for wasm32: no threads, no I/O.
- Binding templates: `{n}` is the part's position among the selected parts, `{part}` its PartId. Bindings never write signals; what actions write stays in the local store (D16).
- Values are f64, booleans 0 and 1.
- Motion templates: `{n}` counts within the part's family as in panels; `{parent.n}` and `{root.n}` are the parent's and the chain root's `{n}`, `{depth}` the number of parents above the part. `Motions` needs parents before children in the part list.
- Panel and action templates use the binding placeholders plus `{family}`; `{n}` counts within the part's family.
- Draw and pose parts from `Document::all_motions` (viewer, snapshot thread, `Live`); only the physics thread resolves `motions` alone.
- A `Graph` never changes after `build`. Node indices are parts first, then the model's groups, then the document's. The generation hashes everything a walk reports at rest, so add any new static field to the hash in `Model::new` or `Graph::build`.
- `Node`, `SceneSpec` and `Member` are untagged: each variant is told apart by its one required key (`gauge`, `chart`, `path`, `marker`, ...). Give a new variant a key no other variant has, and keep the order in the enum, since serde tries variants in order.

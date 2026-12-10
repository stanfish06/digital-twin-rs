# crates/dt-data

Signals in, instance state and UI events out: the signal catalog and latest-value store, bindings resolved to per-instance state, and event types with bounded sink queues. Read `docs/architecture.md` (Data) and records D14 to D16, D23 and D25 to D27 in `docs/design.md`.

## Layout

- `src/signal.rs`: `Catalog` (path to dense id), `Store` (struct-of-arrays latest values, dirty list, write epochs), `History` (bounded rings for tracked signals, D25), `Sample`, `Quality`.
- `src/binding.rs`: `Binding` (the scene-file JSON form), `Selector`, `Mapping` (thresholds, scale), `Target` (color, highlight, visible, outline), `map_color`, and `Bindings` (resolved per signal, applied to dirty signals).
- `src/state.rs`: `InstanceState` and `InstanceStates` with the written range for upload.
- `src/event.rs`: `Event` (CloudEvents attribute names), `Sink` (conflate hover and camera, drop oldest otherwise), `Bus` (event queue with hooks, D23), `rfc3339`.
- `src/ui.rs`: `Document` (bindings, panels, rules, scene, theme), `PanelSpec` with a `Node` tree (D26), `PanelStyle`, `SceneSpec` and `LineSpec` (D27), `Rule` and `Action`, `Resolver` (template paths to ids and values, counts, chart series from `History`), `action_sample` (what `set` and `toggle` write).

## Rules

- No dependency on the renderer, UI or simulation crates (`docs/plan.md` (Parallel work)). The viewer converts `InstanceState` to `dt_renderer::InstanceStyle`; the flag bits match.
- Builds for wasm32: no threads, no I/O, no tokio.
- Binding templates: `{n}` is the part's position among the selected parts, `{part}` its PartId. Bindings never write signals (D16).
- Values are f64 for now; booleans are 0 and 1.
- Panel and action templates use the binding placeholders plus `{family}`; `{n}` counts within the part's family, which equals a family binding's `{n}`.
- Values that actions write stay in the local store; they are not signal writes to the runtime (D16).
- `Node` and `SceneSpec` are untagged: each variant is told apart by its one required key (`gauge`, `chart`, `path`, `marker`, ...). Give a new variant a key no other variant has, and keep the order in the enum, since serde tries variants in order.

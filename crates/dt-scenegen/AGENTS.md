# dt-scenegen

Generates deterministic factory scenes (shared mesh library plus instances, with names, properties and groups) for renderer tests, benchmarks and the runtime's part model. Read `docs/architecture.md` (Scene model and identity), record D33 in `docs/design.md` and `docs/bench-g1.md` (Method).

## Layout

- `src/lib.rs`: `Scene`, `Instance`, `View`, `Surface`, `Group`, `Properties`, the color palette and `role` (readable part type from a mesh name).
- `src/factory.rs`: `factory(&FactoryParams)` lays out the hall and production lines, and names and groups every part.
- `src/detail.rs`: `Scene::detail`: one group and the floor around it as a scene of its own, with the same part ids.
- `src/geom.rs`: part meshes (boxes, prisms, tubes, pipe bends).
- `src/scan.rs`: `scene-scan` (feature `scan`): a simulated laser scanner in the factory, written as LAZ (`make hall-ready`).
- `src/map.rs`: `scene-map` (feature `map`): the factory as a `.glb` site map with named line nodes and a textured ground (`make map-ready`).
- `src/main.rs`: the statistics binary behind `make scene`, declared in `crates/dt-scenegen/Cargo.toml`.

## Rules

- `factory(&FactoryParams)` returns exactly `parts` instances; the same seed gives the same scene.
- Coordinates are Z-up meters. Instance transforms are rigid, with no scale. Triangles wind counter-clockwise seen from outside.
- Every instance carries a `Surface` (paint, galvanized, stainless, zinc plated and so on). `Surface::of` derives it from the mesh family name and color; renderers map it to a material.
- `Instance::parent` is the instance a part is mounted on, always earlier in the list (D31): robot links chain to the base, machine parts hang on the cabinet, handles on doors. Builder code adds children inside `Builder::under`.
- Meshes that move have their origin on their axis: a door leaf (`door_*`) on its hinge edge, a robot link on its joint. The robot base mesh is `robotbase_*`, its own family, so `{n}` of a base counts robots.
- `FactoryParams::cell` adds the handling cell of D47 (`line/0/cell`: two crates on the conveyor, a pallet beside robot 0) and the press of D39 (`line/0/press`, and the crushed crates `crate_<size>_p<height>` in the library, which no part uses at first), and takes its parts from the count's filler; without it the scene is unchanged. `FactoryParams::stock` does the same for a self-running line: `line/0/stock` (small crates on pallets), the hoods `line/0/infeed` and `line/0/outfeed`, a pallet beside robots 1 and 2 (`line/0/bin/<r>`), and the press, over the middle of `line/0/conveyor/4`.
- Every part has a unique name (`<group name> <role> <k>`) and a property set (`type`, `surface`, `color`). Groups: `hall` first, then `hall/floor`, `hall/structure`, `line/<i>` with stations `line/<i>/<kind>/<k>`, and `zone/<x>-<y>` bays under the hall. A station is in its line and one zone. `Group::parts` lists only parts without a mount; mounted parts belong through their mount.
- Naming and grouping draw no random numbers, so adding them left part ids and transforms unchanged; keep it that way.
- `Scene::views` holds the named benchmark views: overview, aisle, closeup, mezzanine, flythrough. The benchmarks walk them by name.
- `make scene PARTS=n` prints scene statistics. `make test` runs the geometry and layout tests.

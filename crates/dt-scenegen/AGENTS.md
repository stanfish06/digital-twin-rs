# dt-scenegen

Generates deterministic factory scenes (shared mesh library plus instances) for renderer tests and benchmarks. Read `docs/architecture.md` (Scene model and identity) and `docs/bench-g1.md` (Method).

## Layout

- `src/lib.rs`: `Scene`, `Instance`, `View`, `Surface` and the color palette.
- `src/factory.rs`: `factory(&FactoryParams)` lays out the hall and production lines.
- `src/geom.rs`: part meshes (boxes, prisms, tubes, pipe bends).
- `src/main.rs`: the statistics binary behind `make scene`.

## Rules

- `factory(&FactoryParams)` returns exactly `parts` instances; the same seed gives the same scene.
- Coordinates are Z-up meters. Instance transforms are rigid, with no scale. Triangles wind counter-clockwise seen from outside.
- Every instance carries a `Surface` (paint, galvanized, stainless, zinc plated and so on). `Surface::of` derives it from the mesh family name and color; renderers map it to a material.
- `Scene::views` holds the named benchmark views: overview, aisle, closeup, mezzanine, flythrough. The benchmarks walk them by name.
- `make scene PARTS=n` prints scene statistics. `make test` runs the geometry and layout tests.

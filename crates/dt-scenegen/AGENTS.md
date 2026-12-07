# dt-scenegen

Generates deterministic factory scenes (shared mesh library plus instances) for renderer tests and benchmarks.

- `factory(&FactoryParams)` returns exactly `parts` instances; the same seed gives the same scene.
- Coordinates are Z-up meters. Instance transforms are rigid, with no scale.
- `Scene::views` holds the named benchmark views: overview, aisle, closeup, mezzanine, flythrough.
- `make scene PARTS=n` prints scene statistics. `make test` runs the geometry and layout tests.

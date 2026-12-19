# bench

G1 gate benchmarks: the GPU-driven cluster prototype against a Bevy baseline on the same generated factory scene. Read records D1 and D3 in `docs/design.md`, `docs/testing.md` (Measurement gates) and `docs/bench-g1.md` (Method).

## Layout

- `g1-common/`: shared CLI flags (`BenchArgs`), the per-view frame schedule (`ViewRunner`: warmup, measure, optional capture frame) and the JSON `Report`. `bench/g1-common/Cargo.toml` defines both binaries: `bench/g1-common/src/summary.rs` prints reports as a Markdown table, and `bench/g1-common/src/serve.rs` serves browser builds and collects reports. `bench/g1-common/src/web.rs` sends reports from the page.
- `bench-cluster/`: wgpu renderer with two draw modes that share instance selection (frustum, small-part cull, LOD pick), a visibility buffer and a full-screen shade pass. Uses WebGPU default limits unless `--native-limits`.
  - `--draw clusters` (report `cluster`): cluster culling, one indirect draw per cluster size class (16/32/64/128 triangles), vertex pulling. Shaders `bench/bench-cluster/src/shaders/cull.wgsl`, `bench/bench-cluster/src/shaders/raster.wgsl`.
  - `--draw looped` (report `looped`): the D3 comparator, one `draw_indexed_indirect` per mesh LOD from vertex and index buffers. Needs `INDIRECT_FIRST_INSTANCE`. Shaders `bench/bench-cluster/src/shaders/looped.wgsl`, `bench/bench-cluster/src/shaders/raster_looped.wgsl`.
  - Shared shader code: `bench/bench-cluster/src/shaders/common.wgsl` (types), `bench/bench-cluster/src/shaders/select.wgsl` (instance selection), `bench/bench-cluster/src/shaders/shade.wgsl` (full-screen pass, lighting).
- `bench-bevy/`: stock Bevy 0.20.1 on the same scene (Z-up rotated to Y-up), 16 shared `StandardMaterial`s, one directional light without shadows, MSAA and tonemapping off. `--occlusion` adds Bevy's depth prepass and two-phase occlusion culling. GPU times come from `RenderDiagnosticsPlugin` spans; `total` sums the top-level spans.
- `bench/web/index.html` loads a browser build; `bench/web/probe.html` reports the WebGPU adapter.
- Reports go to `bench/results/<bench>-<parts>.json` (`<bench>-web-<parts>.json` for browser runs); screenshots to `bench/results/<bench>-<parts>/<view>.png`. The generated reports and screenshots are gitignored; `bench/results/.gitkeep` retains the directory.

## Run

- `make g1-cluster PARTS=n`, `make g1-looped PARTS=n` and `make g1-bevy PARTS=n` run one native benchmark; `make g1-summary` prints the table.
- `make g1-web-cluster` and `make g1-web-bevy` (same `PARTS`/`ARGS`) build for wasm32 into `target/web`, export the scene file for bench-cluster (`--export-scene`), and run `g1-serve`, which opens Chromium and collects the report and screenshots by POST.

## Rules

- Counters `work_overflow` and `cluster_overflow` (cluster mode) must be 0; a non-zero value means dropped geometry and an invalid run.
- Frames are driven from `about_to_wait` with `ControlFlow::Poll`. `RedrawRequested` on Wayland and requestAnimationFrame in the browser are capped at the display rate.
- Compare browser runs on `synced_frame_ms`.
- `wasm-bindgen` in `Cargo.toml` is pinned to the CLI version built in `flake.nix`; change both together.

# bench

G1 gate benchmarks: the GPU-driven cluster prototype against a Bevy baseline on the same generated factory scene.

- `g1-common`: shared CLI flags (`BenchArgs`), the per-view frame schedule (`ViewRunner`: warmup, measure, optional capture frame) and the JSON `Report`. Bin `g1-summary` prints all reports as a Markdown table.
- `bench-cluster`: wgpu renderer with two draw modes that share instance selection (frustum, small-part cull, LOD pick), a visibility buffer and a full-screen shade pass. Uses WebGPU default limits unless `--native-limits`.
  - `--draw clusters` (report `cluster`): cluster culling, one indirect draw per cluster size class (16/32/64/128 triangles), vertex pulling. Shaders `cull.wgsl`, `raster.wgsl`.
  - `--draw looped` (report `looped`): choice 3 comparator, one `draw_indexed_indirect` per mesh LOD from vertex and index buffers. Needs `INDIRECT_FIRST_INSTANCE`. Shaders `looped.wgsl`, `raster_looped.wgsl`.
  - Shared shader code: `common.wgsl` (types), `select.wgsl` (instance selection), `shade.wgsl` (full-screen pass, lighting).
- `bench-bevy`: stock Bevy 0.20.1 on the same scene (Z-up rotated to Y-up), 16 shared `StandardMaterial`s, one directional light without shadows, MSAA and tonemapping off. `--occlusion` adds Bevy's depth prepass and two-phase occlusion culling. GPU times come from `RenderDiagnosticsPlugin` spans; `total` sums the top-level spans.
- Reports go to `bench/results/<bench>-<parts>.json`; screenshots to `bench/results/<bench>-<parts>/<view>.png`. Both are git-ignored.
- Browser builds (wasm32, WebGPU): `make g1-web-cluster` and `make g1-web-bevy` (same `PARTS`/`ARGS`) build into `target/web`, export the scene file for bench-cluster (`--export-scene`), and run `g1-serve` (bin in g1-common), which opens Chromium and collects `<bench>-web-<parts>.json` and screenshots by POST. Page code reports through `g1_common::web`. Frames run from `ControlFlow::Poll`, not requestAnimationFrame (capped at the display rate). Compare browser runs on `synced_frame_ms`.
- `wasm-bindgen` in `Cargo.toml` is pinned to the CLI version built in `flake.nix`; change both together.
- Method and results: `docs/bench-g1.md`.
- `make g1-cluster PARTS=n`, `make g1-looped PARTS=n` and `make g1-bevy PARTS=n` run one benchmark; `make g1-summary` prints the table.
- Counters `work_overflow` and `cluster_overflow` (cluster mode) must be 0; a non-zero value means dropped geometry and an invalid run.
- Frames are driven from `about_to_wait` with `ControlFlow::Poll`; `RedrawRequested` on Wayland is capped at the refresh rate.

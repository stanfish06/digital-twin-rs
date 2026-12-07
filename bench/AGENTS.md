# bench

G1 gate benchmarks: the GPU-driven cluster prototype against a Bevy baseline on the same generated factory scene.

- `g1-common`: shared CLI flags (`BenchArgs`), the per-view frame schedule (`ViewRunner`: warmup, measure, optional capture frame) and the JSON `Report`. Bin `g1-summary` prints all reports as a Markdown table.
- `bench-cluster`: wgpu renderer. GPU instance and cluster culling, one indirect draw per cluster size class (16/32/64/128 triangles), visibility buffer, then a full-screen shade pass. Uses WebGPU default limits unless `--native-limits`.
- `bench-bevy`: stock Bevy 0.20.1 on the same scene (Z-up rotated to Y-up), 16 shared `StandardMaterial`s, one directional light without shadows, MSAA and tonemapping off. `--occlusion` adds Bevy's depth prepass and two-phase occlusion culling. GPU times come from `RenderDiagnosticsPlugin` spans; `total` sums the top-level spans.
- Reports go to `bench/results/<bench>-<parts>.json`; screenshots to `bench/results/<bench>-<parts>/<view>.png`. Both are git-ignored.
- Method and results: `docs/bench-g1.md`.
- `make g1-cluster PARTS=n` and `make g1-bevy PARTS=n` run one benchmark; `make g1-summary` prints the table.
- Counters `work_overflow` and `cluster_overflow` must be 0; a non-zero value means dropped geometry and an invalid run.
- Frames are driven from `about_to_wait` with `ControlFlow::Poll`; `RedrawRequested` on Wayland is capped at the refresh rate.

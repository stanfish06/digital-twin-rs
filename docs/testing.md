# Testing

The testing standard for every module. Commands are `Makefile` targets run from the repo root. Outside the flake dev shell they run through `nix develop`.

## Workflow

```mermaid
flowchart LR
    change["change"] --> check["make check: format check, clippy, unit tests"]
    check --> render{"touches rendering or a benchmark?"}
    render -->|"yes"| bench["benchmark runs with screenshots"]
    render -->|"no"| commit["git commit"]
    bench --> commit
    commit -->|"lefthook pre-commit on .rs files"| hook["cargo fmt --check, clippy"]
```

## Layers

| Layer | Tool | Covers | Command |
| --- | --- | --- | --- |
| Format and lint | rustfmt, clippy with `-D warnings` | Every crate | `make lint` |
| Unit | `cargo test` | Mesh winding and volume, part count and determinism, instance bounds (`dt-scenegen`); cluster coverage of LOD triangles (`bench-cluster`); view schedule and percentiles (`g1-common`) | `make test` |
| Benchmarks | `bench-cluster`, `bench-bevy`, `g1-serve` | GPU and frame time per view, screenshots, native and Chromium | `make g1-cluster`, `make g1-looped`, `make g1-bevy`, `make g1-web-cluster`, `make g1-web-bevy`, `make g1-summary` |
| Docs | agentdoc | Links, section and decision references, module routes | `make docs` |

## Benchmark runs

No runtime binary exists yet, so there are no end-to-end flows. The G1 benchmarks are the only builds that run a full frame loop, natively and in Chromium.

| Run | Passes when |
| --- | --- |
| `make g1-cluster`, `make g1-looped` | A report and one screenshot per view land in `bench/results/`, and `work_overflow` and `cluster_overflow` are 0 |
| `make g1-bevy` | A report and one screenshot per view land in `bench/results/` |
| `make g1-web-cluster`, `make g1-web-bevy` | `g1-serve` receives the report and every screenshot by POST |

## Measurement gates

Each gate runs on the reference GPU, natively and in Chrome, before the decision it tests is built out. 4K frames render offscreen at 3840x2160 and GPU time comes from timestamp queries, so the gates need no 4K display.

| Gate | Measure | Decides |
|---|---|---|
| G1 | A generated factory scene at 10k, 100k and 1M parts: Bevy 0.20, and a prototype of the cluster draw scheme | D1 and D3 |
| G2 | Points per frame inside 2 ms at 4K with instanced quads | Whether the compute rasterizer is needed (D8) |
| G3 | Splats per frame inside 2.5 ms at 4K | The splat budget (D9) |
| G4 | vello_gpu cost of a 4K dashboard with 50 widgets and 5k glyphs | D10 |
| G5 | OCCT 8 read and tessellation time and peak memory at 10k and 100k parts | Converter design (D6) |
| G6 | 1M advected particles, 1024^2 shallow water and a 256x256x64 wind projection next to the renderer | Solver grid sizes (D17) |
| G7 | wasm bundle size with arrow-ipc and cel | Whether the browser build keeps both (D12, D15) |

Gate G1 method and results: `bench-g1.md`.

## Environment

- The flake dev shell (`nix develop`, or direnv through `.envrc`) provides the Rust toolchain, the `wasm-bindgen` CLI and Chromium. `make doctor` prints their versions and the Vulkan device.
- Gates count only on the reference GPU (RTX 3060 Laptop, 6 GB). Runs on the development machine's Radeon 780M compare draw schemes but do not test the 4K target.
- No CI runs yet. lefthook's pre-commit hook runs `cargo fmt --check` and clippy when a commit touches `.rs` files.
- `make docs` needs `agentdoc` on `PATH`. The flake does not provide it, so `make check` does not run it.

## Rules

- A bug fix comes with a test that fails before the fix.
- Assertions state what a requirement, contract or domain rule requires, with inputs from fixtures. A test that copies the implementation's current output proves nothing.
- A flaky test gets fixed or removed in the change that finds it; retries stay at 0.
- A benchmark run with a non-zero `work_overflow` or `cluster_overflow` is invalid: it dropped geometry.
- A rendering change is handed over with the benchmark screenshots of each affected view.

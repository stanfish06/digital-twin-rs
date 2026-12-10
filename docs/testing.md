# Testing

The testing standard for every module. Commands are `Makefile` targets run from the repo root. Outside the flake dev shell they run through `nix develop`.

## Workflow

```mermaid
flowchart LR
    change["change"] --> check["make check: format check, clippy, unit tests"]
    check --> render{"touches rendering or a benchmark?"}
    render -->|"yes"| bench["viewer screenshots, native and Chromium; benchmark runs"]
    render -->|"no"| commit["git commit"]
    bench --> commit
    commit -->|"lefthook pre-commit on .rs files"| hook["cargo fmt --check, clippy"]
```

## Layers

| Layer | Tool | Covers | Command |
| --- | --- | --- | --- |
| Format and lint | rustfmt, clippy with `-D warnings` | Every crate | `make lint` |
| Unit | `cargo test` | Mesh winding and volume, part count and determinism, instance bounds (`dt-scenegen`); cluster coverage of LOD triangles (`bench-cluster`); view schedule and percentiles (`g1-common`); WGSL validation of every shader module with naga, normal packing, vertex welding, scene file round trip, cascade coverage, RGBE parsing, irradiance, sun extraction (`dt-renderer`) | `make test` |
| Integration | `cargo test` over a real socket | Producer writes, viewer receives the document, catalog and batches and sends a click, monitor receives it (`dt-api` `tests/stream.rs`); binding resolution, thresholds, store, event sinks, bus hook order and dispatch cap, rule matching, panel resolution with named states, counts and button-written signals (`dt-data`); world panel placement, edge flip and distance scale (`dt-ui`) | `make test` |
| Visual | `dt-viewer` | Every named view rendered offscreen to PNG, natively and in Chromium | `make viewer-shots`, `make viewer-web-shots` |
| Benchmarks | `bench-cluster`, `bench-bevy`, `g1-serve` | GPU and frame time per view, screenshots, native and Chromium | `make g1-cluster`, `make g1-looped`, `make g1-bevy`, `make g1-web-cluster`, `make g1-web-bevy`, `make g1-summary` |
| Docs | agentdoc | Links, section and decision references, module routes | `make docs` |

## Visual checks

`dt-viewer` renders the generated factory with `dt-renderer`. Material and lighting quality are judged by eye from its screenshots.

| Run | Passes when |
| --- | --- |
| `make viewer-shots` | One PNG per named view lands in `shots/native` |
| `make viewer-web-shots` | One PNG per named view lands in `shots/web` and the page reports no GPU validation error |

`ARGS` passes viewer flags, such as `ARGS="--hdr assets/env/empty_warehouse_01.hdr"` natively or `ARGS="--hdr empty_warehouse_01.hdr"` in the browser, or `--debug N` for the albedo, normal, roughness, AO and shadow views. `make env-assets` downloads the test HDRIs. `make viewer` and `make viewer-web` open the interactive viewer.

naga, which `make test` uses, accepts some WGSL that Chromium's compiler rejects, so a shader change is checked with `make viewer-web-shots` as well.

## Live data checks

The agreed end-to-end check for data in and UI events out:

1. `make runtime` serves the API with `crates/dt-runtime/documents/factory.json` (bindings, panels, rules).
2. `make signal-gen` streams motor temperatures (25 to 95 degC), cabinet alarms and cabinet door states over the WebSocket.
3. A viewer joins with `ARGS="--connect ws://127.0.0.1:8320/v1/stream"` (`make viewer` natively, `make viewer-web` in Chromium). Motors recolor green, amber or red at the 60 and 80 degC thresholds, and cabinets in alarm turn amber.
4. `make events` prints the `dt.part.click`, `dt.part.hover`, `dt.camera.move` and `dt.ui.button` events the viewer sends. A click selects the part (blue).
5. A click on a motor opens its panel with the live temperature; a click on a cabinet opens a panel with door and alarm state and an Acknowledge button. The button sets `local/cabinet/{n}/ack`: the panel shows "Yes", the Line 1 HUD count goes up, and the cabinet is tinted light blue by the `cabinet-ack` binding. A click on empty space or Escape closes the panel. The panel stays next to its part as the camera moves and shows through at 25% where geometry is in front.

Every step has to work natively and in Chromium. `make live-check` and `make live-check-web` script it: they start the runtime, the generator and an event monitor, render the closeup view with `--pick` and pass when the click event arrives and `scripts/check-panels.ts` finds the motor panel in `closeup-picked-ui.json` with a temperature, at a different place in `closeup-moved-ui.json`. `dt-viewer --shots` writes a `<shot>-ui.json` UI tree (panel keys, rects, row text) next to each shot that has panels.

| Run | Passes when |
| --- | --- |
| `make live-check` | `shots/live-native` holds `closeup.png` with recolored motors and the HUD panels, `closeup-picked.png` with the picked motor in blue and its panel, `closeup-moved.png` with the panel still next to the motor, and `events.jsonl` holds the `dt.part.click` event; `check-panels` prints the panel's title, temperature and rects |
| `make live-check-web` | The same in `shots/live-web` from Chromium |

## Benchmark runs

No runtime binary exists yet, so there are no end-to-end flows. The G1 benchmarks measure the draw scheme natively and in Chromium.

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
- The flake provides deno for `scripts/` (signal generator, event monitor, panel check).
- `make docs` needs `agentdoc` on `PATH`. The flake does not provide it, so `make check` does not run it.

## Rules

- A bug fix comes with a test that fails before the fix.
- Assertions state what a requirement, contract or domain rule requires, with inputs from fixtures. A test that copies the implementation's current output proves nothing.
- A flaky test gets fixed or removed in the change that finds it; retries stay at 0.
- A benchmark run with a non-zero `work_overflow` or `cluster_overflow` is invalid: it dropped geometry.
- A rendering change is handed over with viewer screenshots of each affected view, native and Chromium, and benchmark screenshots when it touches the draw scheme.

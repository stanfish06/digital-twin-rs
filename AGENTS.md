# digital-twin-rs

This is a UI framework designed to create high performance digital twin UIs easily. Read `docs/architecture.md` for system architecture, `docs/design.md` for design decisions, `docs/testing.md` for the testing standard, `docs/plan.md` for the build order and `docs/AGENTS.md` for the documentation standard.

## Modules

Read a module's `AGENTS.md` before editing in it.

- `bench/`: G1 gate benchmarks (Rust, wgpu, Bevy, wasm32).
- `crates/dt-scenegen/`: deterministic factory scene generator for tests and benchmarks (Rust).
- `crates/dt-io/`: point cloud and Gaussian splat import: reads LAS, LAZ, E57 and PLY clouds, fits one disk per point and writes `.dtscan` files; reads PLY, SPZ and GLB splats (Rust, wasm32).
- `crates/dt-renderer/`: GPU-driven renderer library: cluster culling, visibility buffer, PBR materials, shadows (Rust, wgpu, WGSL, wasm32).
- `crates/dt-sim/`: fixed-step GPU particle simulation and field probes (Rust, wgpu, WGSL, wasm32).
- `crates/dt-viewer/`: development viewer and screenshot tool for `dt-renderer`, native and browser (Rust, wgpu, winit, wasm32).
- `crates/dt-data/`: signal catalog and store, bindings to instance state, UI events (Rust, wasm32).
- `crates/dt-api/`: wire protocol, WebSocket client for native and browser, REST and WebSocket server (Rust, axum, tokio, Arrow IPC, wasm32).
- `crates/dt-runtime/`: headless runtime that serves the API with a binding document (Rust, tokio).
- `crates/dt-ui/`: UI panels: text layout, vello painting into textures, world and HUD placement, hit testing (Rust, vello, parley, wgpu, wasm32).
- `crates/dt-web/`: browser embedding: a wasm-bindgen `Viewer` drawing into a page canvas, fed by the page or a runtime (Rust, wasm-bindgen, wgpu, wasm32).
- `packages/web/`: the `<digital-twin>` custom element over `dt-web` (TypeScript, Web Components, effect, wasm32).
- `packages/react/`: `<DigitalTwin>` React component over the element (TypeScript, React).
- `examples/embed/`: Vite example app embedding the twin, with the Playwright embedding tests (TypeScript, Vite, React, Playwright).

## Tasks

Run tasks through the `Makefile` from the repo root: `make help` lists the targets. Run `make check` before each commit. `make docs` checks structure, Chinese mirrors, formal claims and code pointers with agentdoc.

Project skills are in `.agents/skills/`; prefer them over global skills.

Agents should ask for approval before editing this file and the root README.md.

## Commits and pull requests

When creating commits, use Git’s configured author and committer identities. Omit `Co-authored-by:` trailers for AI agents and models. When creating pr, no `Generated with ...` in the end for AI agents/models.

When creating pr body, have a `Why the change` section and a `Change outline` section with `diff` blocks to show the changes in project files and critical code spots. Use stacked pr to break large changes to separate prs, see [Quickstart for stacked pull requests](https://docs.github.com/en/pull-requests/get-started/stacked-prs-quickstart) for instruction.

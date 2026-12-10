# Development

How to set up the toolchain, run the viewer, the runtime and the web embedding, and run the checks. `make help` lists every target; `docs/testing.md` says what each check verifies.

## Toolchain

Linux x86_64 with a Vulkan GPU. The Nix flake provides Rust (version in `rust-toolchain.toml`, with the wasm32 target), wasm-bindgen, Deno, Chromium with WebGPU flags (`dt-browser`), lefthook and the Vulkan loader. Make targets enter the flake shell themselves; `nix develop` (or direnv) gives the same shell for running commands by hand.

The TypeScript packages and example need Node and pnpm on `PATH` (outside the flake); `make web-embed` runs `pnpm install`.

```sh
git clone git@github.com:stanfish06/digital-twin-rs.git
cd digital-twin-rs
make doctor        # tool versions and the Vulkan device
lefthook install   # pre-commit format and lint hooks
```

## Viewer

`dt-viewer` renders the generated factory scene (`crates/dt-scenegen`).

```sh
make viewer                 # window; 1 to 5 jump to views, d debug views, l shadows, [ ] exposure
make viewer-shots           # every named view to shots/native
make viewer-web             # the same viewer in Chromium
make env-assets             # optional HDR environments; then ARGS="--hdr assets/env/brick_factory_01.hdr"
```

## Runtime and live data

`dt-runtime` serves a document (bindings, panels, rules, scene overlays) and relays signals and events over WebSocket.

```sh
make runtime                                     # factory.json on ws://127.0.0.1:8320/v1/stream
make signal-gen                                  # synthetic factory signals
make viewer ARGS="--connect ws://127.0.0.1:8320/v1/stream"
make events                                      # UI events the viewer sends
```

`DOCUMENT=crates/dt-runtime/documents/launch.json` with `ARGS="--mode launch"` on `signal-gen` runs the launch HUD instead.

## Web embedding

`packages/web` is the `<digital-twin>` element and `packages/react` the React component; `docs/architecture.md` (Web embedding) lists their API.

```sh
make web-embed     # build the wasm module, the packages and the example's scene
make embed-dev     # example app on http://127.0.0.1:5173; open it with dt-browser
```

Pages: `/` (plain HTML fed by the page), `/react.html` (React), `/runtime.html?runtime=ws://...` (fed by a runtime).

## Checks

```sh
make check         # rustfmt, clippy, oxfmt, oxlint, unit tests; run before each commit
make docs          # agentdoc: links, decision records, module routes
make live-check    # runtime, signals, native viewer: click, panels, overlays (live-check-web in Chromium)
make hud-check     # launch HUD widgets and frame and paint budgets (hud-check-web in Chromium)
make embed-test    # Playwright tests of the element and React component in Chromium
```

Screenshots and UI trees from the checks go to `shots/`.

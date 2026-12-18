# Development

How to set up the toolchain, run the viewer, the runtime and the web embedding, and run the checks. `make help` lists every target; `docs/testing.md` says what each check verifies.

## Toolchain

Linux x86_64 with a Vulkan GPU. The Nix flake provides Rust (version in `rust-toolchain.toml`, with the wasm32 target), wasm-bindgen, Deno, Chromium with WebGPU flags (`dt-browser`), lefthook and the Vulkan loader. Make targets enter the flake shell themselves; `nix develop` (or direnv) gives the same shell for running commands by hand.

The flake also has a shell for macOS on Apple silicon (`aarch64-darwin`) with Rust, wasm-bindgen, Deno and lefthook. wgpu renders through Metal there, so the native viewer, its checks and `make snapshot-check` run. Chromium, `dt-browser` and the Vulkan tools are Linux-only, so the `-web` checks and `make embed-test` need Linux.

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

`make runtime` also serves the part model of the `VIEW_PARTS` factory, the scene the viewers draw by default (D33):

```sh
curl -s http://127.0.0.1:8320/v1/model                                       # totals, root groups, generation
curl -s 'http://127.0.0.1:8320/v1/model/nodes?limit=1000'                    # first page of a walk of the whole twin
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/0&depth=1'           # a line and its stations
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/0/robot/0&fields=pose,signals'
curl -s http://127.0.0.1:8320/v1/model/meshes                                # meshes with counts; one as GLB:
curl -so mesh.glb http://127.0.0.1:8320/v1/model/meshes/bolt_m10x30
make model-check                                                              # scripted check and walk speed
```

`make runtime RENDER=1` also renders PNG snapshots of that factory on the GPU (D34). The response headers carry the camera used (`x-dt-camera`), the subject's pixel rectangle (`x-dt-subject`) and the signal epoch (`x-dt-epoch`):

```sh
curl -s http://127.0.0.1:8320/v1/snapshots                                   # status and named views
curl -so closeup.png -X POST -d '{"view": "closeup", "overlays": true}' http://127.0.0.1:8320/v1/snapshots
curl -so robot.png -D - -X POST -d '{"root": "line/0/robot/0", "others": "hide", "fit": {"yaw": 150, "pitch": 20}}' http://127.0.0.1:8320/v1/snapshots
curl -so line.png -X POST -d '{"root": "line/0", "others": "fade", "width": 1920, "height": 1080}' http://127.0.0.1:8320/v1/snapshots
make snapshot-check                                                           # scripted check and shot times
```

## Particle simulation

`documents/particles.json` runs the `dt-sim` airflow and thermal plume solver over the factory (D17): 65,536 particles deflected around equipment, with probes feeding HUD gauges and charts.

```sh
make particles-viewer     # runtime, signal-gen --mode particles and the native viewer
make particles-check      # four views with timed frames to shots/particles-native
```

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

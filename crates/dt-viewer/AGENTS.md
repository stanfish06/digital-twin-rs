# crates/dt-viewer

Development viewer for `dt-renderer` on the generated factory scene: an interactive window and an offscreen screenshot mode, natively and in Chromium. Read `docs/testing.md` (Visual checks) and records D23 to D28, D30, D31, D34 and D56 in `docs/design.md`.

## Layout

- `src/lib.rs`: the library shared with `dt-web` (D30) and the runtime's render thread (D34): `twin`, `present`, `stage`, and natively `prepare` (the generated factory as a `RenderScene` and `Meta`).
- `src/stage.rs`: `Stage`: renderer, panels, twin, orbit camera and pointer, wheel and key handling; `render` draws a frame into a texture view and `wants_frame` says whether one is needed. `Sky` and `environment` build the environment and lighting.
- `src/camera.rs`: `Orbit`, `resolve` (a document's `CameraSpec` to an `Orbit`) and `Flight` (D55).
- `src/show.rs`: `Show`: the open scene's `Stage`, transitions to views and scenes, and the stops that `back` returns to. The owner loads the scene that `take_request` names and calls `open` or `fail`.
- `src/gpu.rs`: `Backend` (`auto`, `webgpu`, `webgl`), `Gpu::open` with the WebGL2 fallback, and `Screen`, the surface and its configuration.
- `src/main.rs`: arguments, the winit app over `Show`, `render_shots`, and the wasm32 entry point.
- `src/prepare.rs`: `prepare`: materials per surface and palette color, the cluster build and `Meta`; native only.
- `src/twin.rs`: `Twin`: the signal store, document (bindings, panels, rules), open panels, the event bus with the built-in hooks, and the optional runtime connection. `update` runs once a frame before rendering, then `animate` moves the parts of the document's motions (D31) and gives yielding ones their stage's mesh (`dt_data::Shapes`).
- `src/present.rs`: document nodes to `dt_ui::Node`s with values and history (`Ctx`), panel styles to `dt_ui::Look`, scene entries to `dt_renderer::Path` ribbons (`marks`).
- `src/sim.rs`: `SimManager` bridging `Document.sim` to `dt_sim::ParticleSolver`, baking obstacle SDFs from `RenderScene`, stepping GPU solvers before `Renderer::encode`, and writing probe readbacks back into `Twin`.
- `src/assets.rs`: `Assets` (scans, splats and live layers together), `AssetFolder`, and `Library`, which loads the files that a document names in the background.
- `src/stream.rs`: `ScanFile` and `ScanStream`: reads chunks of a packed scan by byte range in the background.
- `src/scan.rs`: `ScanManager`: follows `Document.scans`, hands placements and the chunks it lacks to the renderer, describes picks (`dt.scan.click`), gives `SimManager` the cells that scans fill, and finds the nearest point per pixel on the CPU for `--probe`.
- `src/splat.rs`: `SplatManager`: the same for `Document.splats` (`dt.splat.click`); `reference` renders pixels on the CPU for `--probe`.
- `src/layer.rs`: `LayerManager`: follows `World::layers`, packs the splats of all shapes into one `SplatBuffers`, describes picks (`dt.layer.click`). `src/shape.rs`: a shape to splats.
- `tests/clicks.rs`: a click on a shape that changes in every frame, through `Stage`.
- `tests/see_through.rs`: pictures of and clicks through see-through walls on both tiers.
- `src/map.rs`: `MapManager`: follows the open `map` nodes: files, each map's own view, drawing on change, picks (`dt.map.click`), the `Goal` that the main camera flies to.
- `src/materials.rs`: maps `dt_scenegen::Surface` and the palette color to a `dt_renderer::Material`.

## Rules

- `crates/dt-viewer/Cargo.toml` selects target-specific dependencies for the native and wasm32 clients.
- Natively the viewer builds the scene itself. The browser build loads the scene file written by `--export-scene` from `target/web/scenes` and takes its arguments from the page URL; `make web-viewer` writes both.
- Move the camera through `Show` (or `World::wish` from inside a twin), so a jump leaves a stop. `Stage::jump` and `Stage::fly` leave none.
- `--group KEY` shows one group of the factory and the floor around it (`line/2`), also with `--export-scene`.
- `--hdr` takes a path natively and a file name under `target/web/env` in the browser. `make env-assets` downloads the CC0 test HDRIs into `assets/env` (gitignored).
- With `--hdr`, the sun comes from the image; `--sun-elevation` and `--sun-azimuth` apply only to the procedural sky.
- `--shots` fails on any GPU validation error, so a shader that one compiler rejects cannot pass as blank images.
- `--backend webgl` draws with WebGL2 in the browser and runs the same code path on the platform's API natively. `Stage` has no panels there: `ui` is `None`.
- `--connect URL` joins a runtime. In `--shots` mode the viewer waits up to `--wait-ms` for the document and signals, and `--pick X,Y` clicks a pixel in the first view and also writes `<view>-picked.png` and `<view>-moved.png` (camera turned 25 degrees); `--press PANEL:PATH` then clicks a button of the opened panel and writes `<view>-pressed.png`. `--look EX,EY,EZ,TX,TY,TZ` adds a view named `look`. Each shot with panels also gets `<view>-ui.json` from `dt_ui::Ui::tree`, with scene overlays `<view>-scene.json`, and with motions `<view>-motion.json` (moved parts' rest and current transforms, the signals motions read). `--frames N` renders N frames paced to 60 fps before each shot and writes `<view>-timing.json` (frame and UI paint p50, p95, max); without it the UI is ticked 10 s so springs and fades are settled.
- `--scans DIR` is the folder of scans and splats (`assets/scans` by default; the browser loads `.dtscan` and splat files from `target/web/scans`). The document comes from the runtime, so `check_name` has to refuse every name that leads out of the folder. `--camera NAME:ex,ey,ez,tx,ty,tz` adds a view, and more places after `/` a flight that `--frames` takes; `--probe N` writes `<view>-probe.json` for `scripts/check-scan.ts`, `<view>-splat-probe.json` for `scripts/check-splat.ts` and a `probe` entry in `<view>-layers.json` for `scripts/check-layers.ts`.
- Live layers are the last placement in `set_splats`, so `SplatHit::draw` tells them from the document's splats.
- Hooks and rules work without a connection too; only the document and signals need a runtime. Built-in hooks: a click selects its part, `dt.ui.button` runs the button's actions, Escape closes pop-up world panels (those without `at`); a click opens one pop-up at a time and leaves panels pinned with `at` open, and every event runs the document's rules. Add app hooks with `twin.bus.on` (D23). Without a runtime an app feeds the twin with `load_document`, `write`, `emit` and `select_part`, and with `collect_events` takes dispatched events from `take_events` (D30). A reader in the runtime's process passes the hub's deltas to `receive_catalog` and `receive_batch`.
- Panels take clicks before the scene pick; the pointer over a panel hovers no part.
- Screenshots go to `shots/` (gitignored): `shots/native` and `shots/web` from the Makefile targets.

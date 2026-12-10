# crates/dt-viewer

Development viewer for `dt-renderer` on the generated factory scene: an interactive window and an offscreen screenshot mode, natively and in Chromium. Read `docs/testing.md` (Visual checks) and records D19 to D21, D23 and D24 in `docs/design.md`.

## Layout

- `src/main.rs`: arguments, scene preparation, environment loading, the winit app (orbit camera, key bindings), `render_shots`, and the wasm32 entry point.
- `src/twin.rs`: `Twin`: the signal store, document (bindings, panels, rules), open panels, the event bus with the built-in hooks, and the optional runtime connection. `update` runs once a frame before rendering.
- `src/materials.rs`: maps `dt_scenegen::Surface` and the palette color to a `dt_renderer::Material`.

## Rules

- Natively the viewer builds the scene itself. The browser build loads the scene file written by `--export-scene` from `target/web/scenes` and takes its arguments from the page URL; `make web-viewer` writes both.
- `--hdr` takes a path natively and a file name under `target/web/env` in the browser. `make env-assets` downloads the CC0 test HDRIs into `assets/env` (gitignored).
- With `--hdr`, the sun comes from the image (D21); `--sun-elevation` and `--sun-azimuth` apply only to the procedural sky.
- `--shots` fails on any GPU validation error, so a shader that one compiler rejects cannot pass as blank images.
- `--connect URL` joins a runtime. In `--shots` mode the viewer waits up to `--wait-ms` for the document and signals, and `--pick X,Y` clicks a pixel in the first view and also writes `<view>-picked.png` and `<view>-moved.png` (camera turned 25 degrees). Each shot with panels also gets `<view>-ui.json` from `dt_ui::Ui::tree`.
- Hooks and rules work without a connection too; only the document and signals need a runtime. Built-in hooks: a click selects its part, `dt.ui.button` runs the button's actions, Escape closes world panels, and every event runs the document's rules. Add app hooks with `twin.bus.on` (D23).
- Panels take clicks before the scene pick; the pointer over a panel hovers no part.
- Screenshots go to `shots/` (gitignored): `shots/native` and `shots/web` from the Makefile targets.

# crates/dt-viewer

Development viewer for `dt-renderer` on the generated factory scene: an interactive window and an offscreen screenshot mode, natively and in Chromium. Read `docs/testing.md` (Visual checks) and records D19 to D21 in `docs/design.md`.

## Layout

- `src/main.rs`: arguments, scene preparation, environment loading, the winit app (orbit camera, key bindings), `render_shots`, and the wasm32 entry point.
- `src/live.rs`: `Live`, the runtime connection: applies bindings and signals to instance styles, sends click, hover and camera events.
- `src/materials.rs`: maps `dt_scenegen::Surface` and the palette color to a `dt_renderer::Material`.

## Rules

- Natively the viewer builds the scene itself. The browser build loads the scene file written by `--export-scene` from `target/web/scenes` and takes its arguments from the page URL; `make web-viewer` writes both.
- `--hdr` takes a path natively and a file name under `target/web/env` in the browser. `make env-assets` downloads the CC0 test HDRIs into `assets/env` (gitignored).
- With `--hdr`, the sun comes from the image (D21); `--sun-elevation` and `--sun-azimuth` apply only to the procedural sky.
- `--shots` fails on any GPU validation error, so a shader that one compiler rejects cannot pass as blank images.
- `--connect URL` joins a runtime. In `--shots` mode the viewer waits up to `--wait-ms` for bindings and signals, and `--pick X,Y` clicks a pixel in the first view and also writes `<view>-picked.png`.
- Screenshots go to `shots/` (gitignored): `shots/native` and `shots/web` from the Makefile targets.

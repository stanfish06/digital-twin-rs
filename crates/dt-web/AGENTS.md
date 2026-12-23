# crates/dt-web

Browser embedding of the viewer: a wasm-bindgen `Viewer` that draws a scene into a page canvas, takes the document, signal values and input from the page, and hands back the twin's events. Read `docs/architecture.md` (Web embedding) and records D30, D38 and D55 in `docs/design.md`.

## Layout

- `crates/dt-web/Cargo.toml`: cdylib for wasm and rlib for native tests, with browser dependencies gated on wasm32.
- `src/lib.rs`: `Options` (viewer options JSON), scene file opening, signal value parsing; target-independent so it is unit tested natively.
- `src/web.rs` (wasm32 only): the `Viewer` class and the panic hook and logger set up at module start.

## Rules

- Values cross the boundary as JSON strings (D30). A new method takes and returns JSON or numbers, and `packages/web` gets a matching typed method that validates what comes back with effect Schema.
- Frame, input and twin logic live in `dt_viewer::Stage`, `dt_viewer::Show` and `dt_viewer::Twin`; this crate only adapts them, so the native viewer keeps the same behavior.
- After changing an exported method, run `make web-embed` so `packages/web/wasm` and the TypeScript types are regenerated, then `make embed-test`.

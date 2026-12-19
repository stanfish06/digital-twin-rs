# packages/web

The `<digital-twin>` custom element (`@digital-twin-rs/web`): loads the `dt-web` wasm module and a scene file, drives frames and input, and exposes the app-facing API and DOM events. Read `docs/architecture.md` (Web embedding) and record D30 in `docs/design.md`.

## Layout

- `packages/web/package.json` and `packages/web/tsconfig.json`: package exports, build and generated declaration settings.
- `src/element.ts`: `DigitalTwinElement`: attributes, lifecycle (start, restart on `scene`/`runtime`/`wasm`/`hdr` changes, stop), the call queue before ready, the frame loop, input forwarding and the methods (`load`, `write`, `emit`, `select`, `focusPart`, `goTo`, `on`, `panels`, `partId`, `partSphere`, `parts`, `camera`, `views`, `connected`).
- `src/schema.ts`: effect Schemas for what the wasm module returns (`TwinEvent`, `Camera`, views, parts, part spheres) and the `TwinDocument` and `Signals` input types.
- `src/index.ts`: exports and registers the element.
- `wasm/`: wasm-bindgen output of `crates/dt-web`, written by `make web-embed` (gitignored).

## Rules

- Validate every JSON value from the wasm module with an effect Schema before handing it to the app; no `any`.
- Method names must not shadow `HTMLElement` members (`focus`, `blur`, `click`, ...).
- Do not render from timers; `frame` from requestAnimationFrame decides whether anything changed.
- `make lint` runs oxfmt and oxlint here; `make embed-test` runs the browser tests.

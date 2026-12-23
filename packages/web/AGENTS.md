# packages/web

The `<digital-twin>` custom element (`@digital-twin-rs/web`): loads the `dt-web` wasm module and a scene file, drives frames and input, and exposes the app-facing API and DOM events. Read `docs/architecture.md` (Web embedding) and records D30, D38 and D55 in `docs/design.md`.

## Layout

- `packages/web/package.json` and `packages/web/tsconfig.json`: package exports, build and generated declaration settings.
- `src/element.ts`: `DigitalTwinElement`: attributes, lifecycle (start, a new scene through a transition, restart on `runtime`/`wasm`/`hdr`/`backend` changes, stop), the call queue before ready, the frame loop, input forwarding and the methods (`load`, `write`, `emit`, `select`, `focusPart`, `goTo`, `openScene`, `back`, `stops`, `on`, `panels`, `partId`, `partSphere`, `parts`, `camera`, `views`, `connected`, `activeBackend`).
- `src/schema.ts`: effect Schemas for what the wasm module returns (`TwinEvent`, `Backend`, `Camera`, views, parts, part spheres) and the `TwinDocument` and `Signals` input types.
- `src/loader.ts`: `Loader`, the loading animations (CSS in the shadow root) and the `loading` slot; THIRD_PARTY.md holds the licenses of their sources.
- `src/index.ts`: exports and registers the element.
- `wasm/`: wasm-bindgen output of `crates/dt-web`, written by `make web-embed` (gitignored).

## Rules

- Validate every JSON value from the wasm module with an effect Schema before handing it to the app; no `any`.
- Method names must not shadow `HTMLElement` members (`focus`, `blur`, `click`, ...).
- A restart makes a new canvas, since a canvas keeps its first context type (D38). Read `this.canvas` when it is needed and do not keep it.
- Do not render from timers; `frame` from requestAnimationFrame decides whether anything changed.
- `make lint` runs oxfmt and oxlint here; `make embed-test` runs the browser tests.

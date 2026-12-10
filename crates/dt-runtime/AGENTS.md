# crates/dt-runtime

The runtime binary. For now it is headless: it serves the `dt-api` server with a binding document from a file, and viewers join with `dt-viewer --connect`. Read `docs/architecture.md` (Processes, API) and `docs/testing.md` (Live data checks).

## Layout

- `src/main.rs`: arguments (`--listen`, `--bindings`) and the server start.
- `bindings/factory.json`: example bindings for the generated factory: motor temperature colors, cabinet alarm highlights. `scripts/signal-gen.ts` writes the signals they use.

## Rules

- `make runtime` starts it on 127.0.0.1:8320 with `bindings/factory.json`.
- Rendering in this process (a window, or headless frames) comes later; until then the viewer is the rendering client on both targets.

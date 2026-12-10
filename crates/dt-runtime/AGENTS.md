# crates/dt-runtime

The runtime binary. For now it is headless: it serves the `dt-api` server with a document from a file, and viewers join with `dt-viewer --connect`. Read `docs/architecture.md` (Processes, API) and `docs/testing.md` (Live data checks).

## Layout

- `src/main.rs`: arguments (`--listen`, `--document`) and the server start.
- `documents/factory.json`: example document for the generated factory: motor temperature colors, cabinet alarm highlights, a cabinet tint from a button-written local signal; motor and cabinet panels, two HUD panels; click rules. `scripts/signal-gen.ts` writes the signals it uses.

## Rules

- `make runtime` starts it on 127.0.0.1:8320 with `documents/factory.json` (`DOCUMENT=...` for another).
- Rendering in this process (a window, or headless frames) comes later; until then the viewer is the rendering client on both targets.

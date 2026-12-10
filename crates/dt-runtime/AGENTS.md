# crates/dt-runtime

The runtime binary. For now it is headless: it serves the `dt-api` server with a document from a file, and viewers join with `dt-viewer --connect`. Read `docs/architecture.md` (Processes, API) and `docs/testing.md` (Live data checks).

## Layout

- `src/main.rs`: arguments (`--listen`, `--document`) and the server start.
- `documents/factory.json`: example document for the generated factory: motor temperature colors, cabinet alarm highlights, a cabinet tint from a button-written local signal; motor and cabinet panels, two HUD panels; click rules; AGV label panels pinned to signal coordinates, part outlines, and scene paths, trails and rings; motions (D31) for rollers at belt speed, robot bases and joints from `robot/{n}/j0..j5`, and cabinet doors from their door signal. `scripts/signal-gen.ts` (default `--mode factory`) writes the signals it uses.
- `documents/launch.json`: launch telemetry HUD with no bindings: a webcast bar (gauges, mission clock, timeline), trajectory charts against mission time, and a vehicle panel (engine status, propellant bars, altitude tape). `signal-gen.ts --mode launch` writes its signals; `--met` sets the start time and `--rate` speeds up the clock.

## Rules

- `make runtime` starts it on 127.0.0.1:8320 with `documents/factory.json` (`DOCUMENT=...` for another).
- Rendering in this process (a window, or headless frames) comes later; until then the viewer is the rendering client on both targets.

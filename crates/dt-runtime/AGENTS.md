# crates/dt-runtime

The runtime binary. For now it is headless: it serves the `dt-api` server with a document from a file and, with `--parts`, the part model of the generated factory; viewers join with `dt-viewer --connect`. Read `docs/architecture.md` (Processes, API), record D33 in `docs/design.md` and `docs/testing.md` (Live data checks).

## Layout

- `src/main.rs`: arguments (`--listen`, `--document`, `--parts`, `--seed`, `--variety`) and the server start.
- `src/factory.rs`: the generated factory converted to a `dt_data::ModelInput`.
- `documents/factory.json`: example document for the generated factory: motor temperature colors, cabinet alarm highlights, a cabinet tint from a button-written local signal; motor and cabinet panels, two HUD panels; click rules; AGV label panels pinned to signal coordinates, part outlines, and scene paths, trails and rings; motions (D31) for rollers at belt speed, robot bases and joints from `robot/{n}/j0..j5`, and cabinet doors from their door signal. `scripts/signal-gen.ts` (default `--mode factory`) writes the signals it uses.
- `documents/launch.json`: launch telemetry HUD with no bindings: a webcast bar (gauges, mission clock, timeline), trajectory charts against mission time, and a vehicle panel (engine status, propellant bars, altitude tape). `signal-gen.ts --mode launch` writes its signals; `--met` sets the start time and `--rate` speeds up the clock.
- `documents/scifi.json`: futuristic factory command deck for the generated factory: arched curved bottom command console (`Stack` + `Vector` framing + `Arc` + `time_of_day` clock + curved `Timeline` + precision gauges + beveled mode buttons), angled chamfered top telemetry/operations wings, depth-occluded 3D curved holographic boards (`World3d`) above Machine 2 and the Line 04 aisle, glowing floor corner brackets, 3D leader lines, animated conveyor flow, dock-avoiding AGV tags, and full factory bindings and motions. `signal-gen.ts --mode scifi` writes its signals; `make scifi-check`, `make scifi-check-web`, and `make scifi-viewer` run it with `--cosmic-background`.
- `documents/particles.json`: GPU airflow and thermal plume simulation (`dt-sim` `particle_advection` solver, 65k particles, obstacle SDF deflection around factory equipment, GPU probes feeding HUD gauges and charts, D17 provenance and unit chrome, time-scale and pause controls). `signal-gen.ts --mode particles` writes its signals; `make particles-check`, `make particles-check-web`, and `make particles-viewer` run it.

## Rules

- `make runtime` starts it on 127.0.0.1:8320 with `documents/factory.json` (`DOCUMENT=...` for another) and the model of the `VIEW_PARTS` factory. `--parts`, `--seed` and `--variety` must match the viewers' so part ids and `{n}` agree.
- `make model-check` runs `scripts/check-model.ts` against a `MODEL_PARTS` factory.
- Rendering in this process (a window, or headless frames) comes later; until then the viewer is the rendering client on both targets.

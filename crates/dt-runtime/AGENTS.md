# crates/dt-runtime

The runtime binary. It serves the `dt-api` server with a document from a file and, with `--parts`, the part model of the generated factory; with `--render` it also renders PNG snapshots of that factory on a GPU thread, and with a document `physics` entry it simulates rigid bodies and publishes contacts. Viewers join with `dt-viewer --connect`. Read `docs/architecture.md` (Processes, API, Rigid bodies), and records D34, D35, D37 and D47 in `docs/design.md`.

## Layout

- `src/main.rs`: arguments (`--listen`, `--document`, `--parts`, `--seed`, `--variety`, `--render`) and the server start.
- `src/factory.rs`: the generated factory scene, and the scene converted to a `dt_data::ModelInput`.
- `src/render.rs`: the render thread (D34): `Prepared` (render scene, views, mesh boxes), a `Twin` fed from `Hub::changes`, per-shot styles (highlight, fade, hide), the fit camera, the subject rectangle, readback and PNG encoding.
- `src/physics.rs`: the physics thread (D35, D37, D47): `Sim` evaluates `forces`, belt surfaces and holds, steps `RigidWorld`, publishes contacts, holds and forces over a limit, runs `physics.rules` and viewer buttons that set those inputs, writes counts, forces and poses; tests drive `Sim::tick`.
- `documents/factory.json`: example document for the generated factory: motor temperature colors, cabinet alarm highlights, a cabinet tint from a button-written local signal; motor and cabinet panels, two HUD panels; click rules; AGV label panels pinned to signal coordinates, part outlines, and scene paths, trails and rings; motions for rollers at belt speed, robot bases and joints from `robot/{n}/j0..j5`, and cabinet doors from their door signal. `scripts/signal-gen.ts` (default `--mode factory`) writes the signals it uses.
- `documents/launch.json`: launch telemetry HUD with no bindings: a webcast bar (gauges, mission clock, timeline), trajectory charts against mission time, and a vehicle panel (engine status, propellant bars, altitude tape). `signal-gen.ts --mode launch` writes its signals; `--met` sets the start time and `--rate` speeds up the clock.
- `documents/scifi.json`: futuristic factory command deck for the generated factory: arched curved bottom command console (`Stack` + `Vector` framing + `Arc` + `time_of_day` clock + curved `Timeline` + precision gauges + beveled mode buttons), angled chamfered top telemetry/operations wings, depth-occluded 3D curved holographic boards (`World3d`) above Machine 2 and the Line 04 aisle, glowing floor corner brackets, 3D leader lines, animated conveyor flow, dock-avoiding AGV tags, and full factory bindings and motions. `signal-gen.ts --mode scifi` writes its signals; `make scifi-check`, `make scifi-check-web`, and `make scifi-viewer` run it with `--cosmic-background`.
- `documents/physics.json`: factory rigid bodies (dynamic crates), a push per crate from `force/{part}/push`, fence alarm and crate overload rules, contact bindings, a crate panel with push buttons, rollers at `belt/speed`, robot grippers with load and limit, and their panels.
- `documents/particles.json`: GPU airflow and thermal plume simulation (`dt-sim` `particle_advection` solver, 65k particles, obstacle SDF deflection around factory equipment, GPU probes feeding HUD gauges and charts, provenance and unit chrome, time-scale and pause controls). `signal-gen.ts --mode particles` writes its signals; `make particles-check`, `make particles-check-web`, and `make particles-viewer` run it.

## Rules

- `make runtime` starts it on 127.0.0.1:8320 with `documents/factory.json` (`DOCUMENT=...` for another) and the model of the `VIEW_PARTS` factory. `--parts`, `--seed`, `--variety` and `--cell` must match the viewers' so part ids and `{n}` agree.
- `make model-check` runs `scripts/check-model.ts` against a `MODEL_PARTS` factory; `make snapshot-check` runs `scripts/check-snapshot.ts` against a `--render` runtime with a `SNAPSHOT_PARTS` factory. `make runtime RENDER=1` adds `--render`. `make physics-check` runs `scripts/check-physics.ts` (its header lists the checks) on `documents/physics.json`; `make physics-viewer` opens a window on it. `make cell-check` and `make cell-viewer` run `scripts/cell.ts` on the same document with `--cell`.
- `crates/dt-runtime/Cargo.toml` enables the API server feature and links the native renderer and viewer.
- The render thread is the only GPU user in this process and renders one shot at a time; the API handlers never block on it, they await its reply. It reads the scene once at start, before the scene's meshes move into the model.
- The physics thread needs `--parts` and talks to other threads only through the hub.
- A window in this process comes later; the viewer stays the interactive client on both targets.

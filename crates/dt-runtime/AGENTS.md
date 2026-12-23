# crates/dt-runtime

The runtime binary. It serves the `dt-api` server with a document from a file and, with `--parts`, the part model of the generated factory; with `--render` it also renders PNG snapshots of that factory on a GPU thread, and with a document `physics` entry it simulates rigid bodies and publishes contacts. Viewers join with `dt-viewer --connect`. Read `docs/architecture.md` (Processes, Rigid bodies) and records D35, D40, D42 and D48 in `docs/design.md`.

## Layout

- `src/main.rs`: arguments (`--listen`, `--document`, `--parts`, `--seed`, `--variety`, `--render`, `--study`) and the server start.
- `src/factory.rs`: the generated factory scene, and the scene converted to a `dt_data::ModelInput`.
- `src/render.rs`: the render thread (D34): `Prepared` (render scene, views, mesh boxes), a `Twin` fed from `Hub::changes`, per-shot styles, the fit camera, readback and PNG encoding.
- `src/physics.rs`: the physics thread (D35, D40, D48): `Sim` evaluates `forces`, belt surfaces, holds and slides, steps `RigidWorld`, lets parts in and out of the line, runs its stations, gives squeezed parts their next shape, publishes contacts, holds, shapes, flow and forces over a limit, runs `physics.rules` and viewer buttons that set those inputs, writes counts, forces and poses; tests drive `Sim::tick`, studies `Sim::headless`.
- `src/study.rs`: `--study` (D42): `Study` (the file), `run` (one `Sim` per scenario and seed, on all cores), the report and its CSV files.
- `documents/factory.json`: example document for the generated factory: motor temperature colors, cabinet alarm highlights, a cabinet tint from a button-written local signal; motor and cabinet panels, two HUD panels; click rules; AGV label panels pinned to signal coordinates, part outlines, and scene paths, trails and rings; motions for rollers at belt speed, robot bases and joints from `robot/{n}/j0..j5`, and cabinet doors from their door signal. `scripts/signal-gen.ts` (default `--mode factory`) writes the signals it uses.
- `documents/launch.json`: launch HUD without bindings: a webcast bar, trajectory charts and a vehicle panel. `signal-gen.ts --mode launch` writes its signals; `--met` sets the start time and `--rate` speeds up the clock.
- `documents/styles.json`: one panel in every `preset` look, with motor and cabinet panels; factory signals. `make styles-check`, `styles-check-web` and `styles-viewer-web` run it.
- `documents/styles-widgets.json`: the other widgets; scifi signals. `make styles-page` renders both.
- `documents/scifi.json`: command deck for the generated factory: arched bottom console (`Vector`, `Arc`, clock, curved `Timeline`, gauges, mode buttons), top wings, depth-occluded curved boards (`World3d`), leader lines, conveyor flow, AGV tags, factory bindings and motions. `signal-gen.ts --mode scifi` writes its signals; `make scifi-check`, `scifi-check-web` and `scifi-viewer` run it with `--cosmic-background`.
- `documents/physics.json`: factory rigid bodies (dynamic crates), a push per crate from `force/{part}/push`, fence alarm and crate overload rules, contact bindings, a crate panel with push buttons, rollers at `belt/speed`, robot grippers with load and limit, a press that flattens crates, and their panels.
- `documents/line.json`: a self-running line 0: a source, belts that stop by themselves, the press, two robots (the second off) with a bin each, breakdowns, and panels. `scripts/line.ts --poses` computes the robots' `poses`. `documents/line-study.json` lists the variants `make line-study` compares.
- `documents/particles.json`: GPU airflow and thermal plume (`dt-sim` `particle_advection` solver, 65k particles, probes feeding gauges and charts, time-scale and pause controls). `signal-gen.ts --mode particles` writes its signals; `make particles-check`, `particles-check-web` and `particles-viewer` run it.

## Rules

- `make runtime` starts it on 127.0.0.1:8320 with `documents/factory.json` (`DOCUMENT=...` for another) and the model of the `VIEW_PARTS` factory. `--parts`, `--seed`, `--variety`, `--cell` and `--stock` must match the viewers' so part ids and `{n}` agree.
- `make model-check` runs `scripts/check-model.ts` against a `MODEL_PARTS` factory; `make snapshot-check` runs `scripts/check-snapshot.ts` against a `--render` runtime with a `SNAPSHOT_PARTS` factory. `make runtime RENDER=1` adds `--render`. `make physics-check` runs `scripts/check-physics.ts` (its header lists the checks) on `documents/physics.json`; `make physics-viewer` opens a window on it. `make cell-check` and `make cell-viewer` run `scripts/cell.ts` on the same document with `--cell`, `make line-check` and `make line-viewer` `scripts/line.ts` on `documents/line.json` with `--stock`.
- `crates/dt-runtime/Cargo.toml` enables the API server feature and links the native renderer and viewer.
- The render thread is the only GPU user in this process, one shot at a time; the API handlers never block on it, they await its reply. It reads the scene once at start, before the scene's meshes move into the model.
- The physics thread needs `--parts` and talks to other threads only through the hub.
- A window in this process comes later; the viewer stays the interactive client on both targets.

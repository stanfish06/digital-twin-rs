# Testing

English | [简体中文](testing.zh.md)

The testing standard for every module. Commands are `Makefile` targets run from the repo root. Outside the flake dev shell they run through `nix develop`. On a manually configured host, pass the empty `RUN=` override to Make as described in [Without Nix](development.md#without-nix).

## Workflow

```mermaid
flowchart LR
    change["change"] --> check["make check: format check, clippy, unit tests"]
    check --> render{"touches rendering or a benchmark?"}
    render -->|"yes"| bench["viewer screenshots, native and Chromium; benchmark runs"]
    render -->|"no"| commit["git commit"]
    bench --> commit
    commit -->|"lefthook pre-commit on .rs files"| hook["cargo fmt --check, clippy"]
```

## Layers

| Layer | Tool | Covers | Command |
| --- | --- | --- | --- |
| Format and lint | rustfmt, clippy with `-D warnings` | Every crate | `make lint` |
| Unit | `cargo test` | Mesh winding and volume, part count and determinism, instance bounds (`dt-scenegen`); cluster coverage of LOD triangles (`bench-cluster`); view schedule and percentiles (`g1-common`); WGSL validation of every shader module with naga, normal packing, vertex welding, scene file round trip, cascade coverage, RGBE parsing, irradiance, sun extraction (`dt-renderer`) | `make test` |
| Integration | `cargo test` over a real socket | Producer writes, viewer receives the document, catalog and batches and sends a click, monitor receives it (`dt-api` `tests/stream.rs`); binding resolution, thresholds, store, event sinks, bus hook order and dispatch cap, rule matching, panel resolution with named states, counts and button-written signals (`dt-data`); world panel placement, edge flip and distance scale (`dt-ui`); pictures and clicks through see-through walls on both tiers, on a GPU (`dt-viewer` `tests/see_through.rs`) | `make test` |
| Visual | `dt-viewer` | Every named view rendered offscreen to PNG, natively and in Chromium | `make viewer-shots`, `make viewer-web-shots` |
| Benchmarks | `bench-cluster`, `bench-bevy`, `g1-serve` | GPU and frame time per view, screenshots, native and Chromium | `make g1-cluster`, `make g1-looped`, `make g1-bevy`, `make g1-web-cluster`, `make g1-web-bevy`, `make g1-summary` |
| Docs | agentdoc | Links, section and decision references, language mirrors, claims, code pointers, module routes | `make docs` |

## Visual checks

`dt-viewer` renders the generated factory with `dt-renderer`. Material and lighting quality are judged by eye from its screenshots.

| Run | Passes when |
| --- | --- |
| `make viewer-shots` | One PNG per named view lands in `shots/native` |
| `make viewer-web-shots` | One PNG per named view lands in `shots/web` and the page reports no GPU validation error |
| `make webgl-check` | Each named view drawn with WebGL2 differs from its WebGPU image by more than 8 of 255 in at most 0.05% of pixels, natively and in Chromium; images in `shots/webgl` |

`ARGS` passes viewer flags, such as `ARGS="--hdr assets/env/empty_warehouse_01.hdr"` natively or `ARGS="--hdr empty_warehouse_01.hdr"` in the browser, or `--debug N` for the albedo, normal, roughness, AO and shadow views. `make env-assets` downloads the test HDRIs. `make viewer` and `make viewer-web` open the interactive viewer.

naga, which `make test` uses, accepts some WGSL that Chromium's compiler rejects, so a shader change is checked with `make viewer-web-shots` as well. A change to a shader or pass that WebGL2 also runs (D38) is checked with `make webgl-check`: `make test` only proves that the shaders translate to GLSL ES 3.0, and the native WebGL2 run does not show errors that only a GL driver makes, such as incomplete depth textures.

## Live data checks

The agreed end-to-end check for data in and UI events out:

1. `make runtime` serves the API with `crates/dt-runtime/documents/factory.json` (bindings, panels, rules).
2. `make signal-gen` streams motor temperatures (25 to 95 degC), cabinet alarms and door states, belt speed, robot joint angles and two AGVs (position, speed, battery, state and a planned path) over the WebSocket.
3. A viewer joins with `ARGS="--connect ws://127.0.0.1:8320/v1/stream"` (`make viewer` natively, `make viewer-web` in Chromium). Motors recolor green, amber or red at the 60 and 80 degC thresholds, and cabinets in alarm turn amber.
4. `make events` prints the `dt.part.click`, `dt.part.hover`, `dt.camera.move` and `dt.ui.button` events the viewer sends. A click selects the part (blue).
5. A click on a motor opens its panel with the live temperature; a click on a cabinet opens a panel with door and alarm state and an Acknowledge button. The button sets `local/cabinet/{n}/ack`: the panel shows "Yes", the Line 1 HUD count goes up, and the cabinet is tinted light blue by the `cabinet-ack` binding. A click on empty space or Escape closes the panel. The panel stays next to its part as the camera moves and shows through at 25% where geometry is in front.

6. The aisle view shows the AGV overlays (D27): dashed planned paths, trails and pulsing rings on the floor, an AGV label panel following each AGV, red outlines on cabinets in alarm and amber outlines on motors at 85 degC or more.

Every step has to work natively and in Chromium. `make live-check` and `make live-check-web` script it: they start the runtime, the generator and an event monitor, render the closeup and aisle views with `--pick` and 60 timed frames, and pass when the click event arrives and `scripts/check-panels.ts` finds the motor panel in `closeup-picked-ui.json` with a temperature, at a different place in `closeup-moved-ui.json`, at least 7 scene overlays in `aisle-scene.json`, and the `agv-0` panel placed in `aisle-ui.json`. `dt-viewer --shots` writes a `<shot>-ui.json` UI tree (panel keys, rects, widget values) next to each shot that has panels, and `<shot>-scene.json` (points, color, dash per overlay) when the document has a scene.

The launch HUD check covers the widgets and their cost: `make hud-check` (and `hud-check-web` in Chromium) serves `documents/launch.json`, runs `signal-gen --mode launch` at 30 Hz with the flight clock 40 times faster, and renders the closeup view after 240 frames paced to 60 fps (`--frames`). `scripts/check-hud.ts` passes when the gauges, mission clock and timeline have values, every chart series holds at least 30 points, and `closeup-timing.json` shows frame p95 at most 33 ms, UI paint p95 at most 8 ms and UI paint max at most 50 ms.

| Run | Passes when |
| --- | --- |
| `make live-check` | `shots/live-native` holds `closeup.png` with recolored motors and the HUD panels, `closeup-picked.png` with the picked motor in blue and its panel, `closeup-moved.png` with the panel still next to the motor, and `events.jsonl` holds the `dt.part.click` event; `check-panels` prints the panel's title, temperature and rects |
| `make live-check-web` | The same in `shots/live-web` from Chromium |
| `make hud-check` | `shots/hud-native/closeup.png` shows the webcast bar (two gauge pairs, the T+ clock, the event timeline), the trajectory charts filled from launch and the vehicle panel with tape and bars; `check-hud` prints the widget counts and frame and paint times |
| `make hud-check-web` | The same in `shots/hud-web` from Chromium |

Scans (D45) are checked against a search over every scan point. `make scan-check` (and `scan-check-web` in Chromium) downloads two public scans once (77 MB: a laser-scanned room as E57 and a lidar stadium as LAZ, both CC BY 4.0), converts them, serves `documents/scan.json` and renders three views to `shots/scan-native` with a click on the room. With `--probe 20` the viewer reads a 20 x 20 grid of pixels per view with and without the scans, and finds the nearest scan point in each of those pixels on the CPU. `scripts/check-scan.ts` passes when at most 5% of the pixels with a scan in them show the farther of part and scan; the pixels of the room differ from the file's colors by at most 16 of 255 in the median; the coordinates in `dt.scan.click` lie within 1 mm of that point as `scan-convert --point` reads it from the E57 file, and its scene position within 1 mm of the placement worked out from the document; the scan fills cells of the airflow grid and under 2% of the sampled particles are inside obstacles; at most 2M disks are drawn; and frame p95 is at most 33 ms. `make scan-viewer` opens the same scene interactively.

Streaming (D8) is checked on a scan of 100M points, which `make hall-check` makes without a download: `scene-scan` simulates a laser scanner at 24 places in the generated factory and writes a LAZ file. The run renders four views to `shots/hall-native`, each after 600 timed frames; the last one flies 170 m through the hall in them. It passes on the rules above, except that 5 pixels with both a part and a scan point are enough, and when no view takes over 3 s to load and at most 60% of the file is read. `<view>-scan.json` also counts the frames that lacked a chunk and drew its parent. `make hall-check-web` does the same in Chromium over HTTP ranges; it compares pixels with the nearest points that the native run found, as the page would have to read the whole file. `--no-wait` takes a shot as the last timed frame looked.

Splats (D9) are checked against a CPU rendering of every splat. `make splat-check` (and `splat-check-web` in Chromium) downloads a public seashell once (4 MB, CC0), serves `documents/splat.json` and renders four views to `shots/splat-native` with a click on the shell: from afar, close, from right beside it, and a second shell that the floor cuts. With `--probe 24` the viewer reads a 24 x 24 grid of pixels per view with and without the splats, with FXAA off, and blends all splats over each of those pixels on the CPU. `scripts/check-splat.ts` passes when at most 3% of the pixels with splats in them break a rule: the color is within 6 of 255 of the CPU rendering, splats own the pixel exactly where they cover more than half of it, their depth is within 2 cm plus 1%, and the named splat adds at least a tenth of what the strongest one adds. At least 80% of all picks name the strongest splat, each view has at least 8 pixels with splats, at least 20 pixels in all hold splats that the scene hides, the clicked splat's scene position lies within 1 mm of the placement worked out from the document, under 2% of the sampled particles are inside obstacles, and frame p95 is at most 33 ms. `cargo test -p dt-io` checks that the three file formats give the same splats. `make splat-viewer` opens the same scene interactively.

Live layers (D41) are checked against a ray tracer. `make layers-check` (and `layers-check-web` in Chromium) starts a runtime with a renderer and `scripts/layer-agent.ts`, which plays an AI agent without a model: it draws one shape of every form before the viewer joins, moves a box and writes signals at 30 Hz, and answers a click by marking the place, repainting the clicked shape and removing another. The viewer renders three views to `shots/layers-native` with a click on the cabinet, one of them with a cable wound around a column of the hall. `scripts/check-layers.ts` casts rays through a 30 x 30 grid of pixels per view against the shapes as the API describes them. It passes when at most 2% of the pixels with a shape are wrong (which shape, its distance within 2 cm plus 1%, its color within 14 of 255); pixels within 3 of an edge are not judged. Every form shows up, at least 8 pixels have a shape that CAD hides, the agent got the clicked shape and place, its yellow mark is in the next picture, the box moved, a snapshot shows the shapes and one without overlays does not, and frame p95 is at most 33 ms. `make layers-viewer` runs the agent with an interactive viewer.

Site maps (D46) are checked on a map with known content. `make map-check` (and `map-check-web` in Chromium) writes the generated factory as a `.glb` with a textured ground, serves `documents/site.json` and renders to `shots/map-native`, with a click on line 2 of the map, and a second run that turns the map in every frame. `scripts/check-map.ts` passes when at least 55% of each line's floor shows the hue of its state, the `dt.map.click` event names the line under the click and a position within 1.5 px of it, the main camera then looks at that line and the line's actions have run, a map that nobody moves is drawn at most 8 times in 120 frames and a turning one in at least 90% of them, and frame p95 is at most 33 ms. `make map-viewer` and `make site-viewer` (a photographed mine, 7 MB, CC BY 4.0) open maps to try by hand.

The panel looks (D36) have a pixel check. `make styles-check-web` (and `styles-check` natively) serves `documents/styles.json` with factory signals, clicks a motor and renders closeup and aisle to `shots/styles-web`. `scripts/check-styles.ts` passes when both Material surfaces are one opaque color that is the same in both views, with a title contrast of at least 4.5; the dither panel's padding is whole cells and changes with the scene behind it; the gradient panel has a gradient; the brushed device plate has horizontal grain, the painted one has grain, and both titles have a contrast of at least 4.5 to every color of the plate; and frame p95 is at most 33 ms and UI paint p95 at most 16 ms. Hover, press and the opening are checked by hand with `make styles-viewer-web`.

Motion (D31) has its own scripted check. `make motion-check` (and `motion-check-web` in Chromium) serves `factory.json` with its motions, runs `signal-gen` at 30 Hz (robot joints, door states, belt speed), and renders the aisle and closeup views about a second apart. `dt-viewer --shots` writes `<shot>-motion.json` with each moved part's rest and current transform and the signal values the motions read. `scripts/check-motion.ts` passes when every carried part keeps its rest offset to its parent, at least 90% of robot joints, robot bases and doors are within 10 degrees of their signal, and at least 90% of rollers and robot links moved between the two shots.

| Run | Passes when |
| --- | --- |
| `make motion-check` | `check-motion` prints all checks ok; `shots/motion-native/aisle.png` shows robots off their rest pose and `closeup.png` cabinets with open doors swung out on their hinges |
| `make motion-check-web` | The same in `shots/motion-web` from Chromium |

### Model and snapshot checks

The part model API (D33) has a check without a viewer. `make model-check` starts the runtime on its own port (`MODEL_API`, default 127.0.0.1:8321, and it fails if something already answers there) with a `MODEL_PARTS` (default 100 000) factory and `factory.json`, runs `signal-gen` at 30 Hz, and runs `scripts/check-model.ts` against the API the way a catalog client would. It passes when a walk of the whole twin lists every node once with containers first and matches the summary; every part has a container, a name and a type; extents hold their members' extents; the `line/0` walk matches the nodes and shortest depths the containers lists give, and a depth cut keeps the root and its direct members; a shared station appears in the walks of both its containers; at least 90% of sampled robot joints are within 10 degrees of the signal the walk reports and parts without motion follow their mount; bound motors carry a color; the mesh list matches the walk and one GLB parses; and a document with a new group sends `dt.model.changed` while a walk started before it finishes on its old generation, a cycle gets 422, and the original document restores the original generation.

| Run | Passes when |
| --- | --- |
| `make model-check` | `check-model` prints all checks ok and the walk speed; `shots/model/model.json` holds counts, timings and sizes, `shots/model/page.json` the first 50 records of a walk |

The agent endpoints (D43) are compared with a walk. `make find-check` starts the runtime on its own port (`FIND_API`, default 127.0.0.1:8324) with a `MODEL_PARTS` factory, and `scripts/check-find.ts` writes fixed signal values, so every search has one right answer that it computes from the walk. It passes when searches by family, place, words, signal limit, mark and distance return the same nodes in the right order; an empty answer gives the range of the values; distance, heading and trend match; the overview has the walk's counts in at most 6000 characters; every call's median is under 250 ms; and `/mcp` answers as the HTTP route does and ships its skill. `crates/dt-api/tests/agent.rs` covers errors, text escaping, the skill's digests and refused web origins.

| Run | Passes when |
| --- | --- |
| `make find-check` | `check-find` prints all checks ok, the time and the size of each call; `shots/find/overview.txt` is what an agent reads first |

### Agent checks

The agent SDK (D44) has unit tests for wake conditions, the run cycle, tools and the Claude adapter with a faked API (`make js-test`, part of `make test`). `make agent-check` runs agents against the runtime on its own port (`AGENT_API`, default 127.0.0.1:8326) with 20 000 parts, a simulated plant and no model. It passes when a motor over 80 degrees wakes the agent of its line once, within 3 s at a hold time of 1 s, and not the agent of the next line; the report names the motor and the cabinet in alarm; the marks stand at both and go when the motor cools; a motor without an alarm gets no cause; a click on the agent's shape and a question are answered; the agent wakes again after its connection was cut; a scripted model cannot read outside its scope and is told which field or shape is wrong; and the tools have the fields of the MCP tools.

| Run | Passes when |
| --- | --- |
| `make agent-check` | all checks print ok; `shots/agent/agents.jsonl` is the log of the agents, `shots/agent/agent.json` the wake time |
| `make agent-shots` | `shots/agent/machine.png` shows a yellow arrow at the motor of machine 2 and a red box around its cabinet |

### Snapshot checks

Snapshots (D34) are checked the same way. `make snapshot-check` starts the runtime with `--render` on its own port (`SNAPSHOT_API`, default 127.0.0.1:8322) with a `SNAPSHOT_PARTS` (default `VIEW_PARTS`) factory, runs `signal-gen` at 30 Hz, and runs `scripts/check-snapshot.ts`. Each subject shot is compared with the empty background from the same camera (`root: "hall", depth: 0, others: "hide"`), so the pixels that differ are the subject's. It passes when named views render at the asked size and are not blank; a fitted robot with the other parts hidden, from two directions, draws no pixel outside the reported subject rectangle, spans at least 60% of it on each axis, and fills at least 85% of the image on its longer axis within 3% of center; two shots from the same camera a second apart differ and carry a later epoch; highlight changes a static subject's pixels; fade leaves at most a quarter of the saturated pixels outside the line that `show` has; `x-dt-parts` equals the parts of the walk with the same root and depth; a camera looking straight down draws the line; a bound motor's hue is nearest the binding color the model API reports for it; and bad requests get their error codes.

| Run | Passes when |
| --- | --- |
| `make snapshot-check` | `check-snapshot` prints all checks ok and the shot times; `shots/snapshot/robot-0.png` and `robot-1.png` show the robot alone, centered and filling the image, `line-fade.png` line 0 in color in a pale grey hall, `line-top.png` line 0 from above, `motor.png` a motor in its binding color, `closeup.png` the closeup view with panels; `shots/snapshot/snapshot.json` holds rectangles, coverage and times |

### Physics checks

Rigid bodies (D35) have unit tests against analytic cases (`cargo test -p dt-sim --features rigid rigid`: free fall, a kinematic sweep, ignore rules, impulses, bounces, a held overlap, determinism; and for D37 a push at F/m, a resting weight, the friction limit, a hanging spring, the spring load limit, drag and sleep; and for D47 a belt's speed and grip, a hold's weight and acceleration, a held box pressed on the floor and a turning holder; and for D39 a ram's speed and force, a lift too weak for its load and a pressed box that takes a flatter shape; and for D40 a body taken out and put back, and a belt that carries it the same way each time; and for D48 rollers that carry a box at 1 m/s without lifting it, and 4000 boxes set down within 0.05 mm of touching them, none thrown) and in-process runtime tests on the 20 000-part factory (`cargo test -p dt-runtime physics`). `cargo test --release -p dt-runtime loaded_step_times -- --ignored --nocapture` prints loaded step times.

`make physics-check` starts the runtime with `--render` and `documents/physics.json` on its own port (`PHYSICS_API`, default 127.0.0.1:8323) with a `PHYSICS_PARTS` (default `VIEW_PARTS`) factory and runs `scripts/check-physics.ts` through the API, the event stream and snapshots. It passes when crates settle on their pallets; robot 0's levelled arm swung across the fence stays in contact while held, each robot-fence begin has an end, and the rule latches each hit panel's alarm; a pushed crate lands on the floor faster than 3 m/s, rests on the floor only, its pose signals match the model walk, and a reset puts it back; resting crates read their weight within 2%; a push of 0.9 times the friction limit moves a crate less than 5 mm and one of 1.25 times accelerates it within 10% of (push - friction) / mass; a crate on a spring in the wind hangs within 1 cm of its balance; a spring too stiff is refused; `dt-viewer` clicks the crate and its 400 N button (`--look`, `--pick`, `--press`), and the crate slides; error requests get their codes; and step p95 stays under 8 ms.

`make cell-check` does the same on port 8324 (`CELL_API`) with `--cell` and `scripts/cell.ts`, which writes the belt, joint, gripper and press signals as a line controller would. It passes when the belt carries a crate at its speed within 3% and stops it at the robot; the gripper's load is the crate's weight within 5% and the crate rests on the pallet with that weight; a crate over the gripper's limit stays on the belt, is lifted with a higher limit and drops once the limit falls below its weight; each hold has its begin and its end with the reason; the press leaves the small crate whole at 800 N and flattens it to 0.3 m at 3 kN and 0.2 m at 8 kN, with one `dt.shape.change` per stage, the same mass and the ram's force within 5%, the belt carries it on, and a reset gives it its shape back; `dt-viewer` clicks "Let go", "0.5 m/s" and "3 kN" and all act; and step p95 stays under 8 ms.

`make line-check` starts the runtime on port 8325 (`LINE_API`) with `documents/line.json` and `--stock` (`LINE_STOCK`, default 24). The document's stations run the line (D48); `scripts/line.ts` sets the rate, switches robot 2 on, breaks the press down and watches. It passes when a crate comes in every 9 s within 0.04 s; each crate that leaves was pressed and left from a bin; robot 2 moves nothing until it is on; a breakdown lasts as long as the event says within 0.04 s and the press goes on; the hood and the bins count what passed and the difference is on the line; the conveyor's speed stops every belt; a reset puts every crate back and starts the counts at 0; `dt-viewer` clicks "Stop" on the panels of the infeed and of robot 1 and both act; and step p95 stays under 8 ms while the line runs.

`make line-study` compares lines without a window or a server (D42): `documents/line-study.json` runs `documents/line.json` for 4 simulated hours with two seeds as it is, with a faster press and with a second robot. It prints parts per hour and where each station's time went, and writes `runs.csv` and `stations.csv` to `LINE_OUT` (default `shots/line-study`). It takes about 7 minutes; `LINE_HOURS=1` about 2. `LINE_STUDY` picks another file, for which only the repeat is checked.

| Run | Passes when |
| --- | --- |
| `make cell-check` | all checks ok; `shots/cell/1-belt.png` to `6-dropped.png` show the small crate on the belt, in the gripper and on the pallet, then the large one left on the belt, carried and on the floor; `7-press-800n.png` to `10-press-large.png` show the small crate whole, folded and flat under the ram, then the large one folded with the flat one down the belt; `shots/cell/robot/look-picked.png` shows the robot's panel with 162 N, `shots/cell/belt/look-pressed.png` the conveyor's with 0.50 m/s, `shots/cell/press/look-pressed.png` the press's with 3000 N |
| `make cell-viewer` | manual: the cycle repeats in a window; the base opens the gripper's panel, a roller the belt's, the grey ram the press's |
| `make line-check` | all checks ok; `shots/line/1-stock.png` shows the full stock beside the green infeed, `2-press.png` the ram on a crate, `3-robot.png` robot 1 between the belt and its bin; `shots/line/infeed/look-pressed.png` and `shots/line/robot/look-pressed.png` show their panels with the counts |
| `make line-viewer` | manual: the press flattens crates and robot 1 puts them in its bin; a hood opens its panel, a roller the belt's, the grey ram the press's, a robot's base the robot's ("Start" on robot 2 brings it in) |
| `make line-study` | the first run repeated gives the same numbers; the report names robot 1 as the station busy or down longest in the baseline and with the faster press, and the press with two robots; the faster press gives no more than the time robot 1 waited in the baseline, plus 1%; the second robot gives at least 15% more |
| `make physics-check` | all checks ok; `shots/physics/robot-at-fence.png` shows the touching link red, the touched panel outlined blue and hit panels orange; `storage-before.png`, `storage-after-fall.png`, `storage-after-reset.png` show the top crate on its pallet, on the floor and back; `storage-hoisted.png` shows it hanging over the rack; `shots/physics/viewer/look-picked.png` and `look-pressed.png` show its panel with the weight, then with 400 N and the crate moved |
| `make physics-viewer` | manual: a window opens in front of a rack crate; a click opens its panel, the buttons push it and the contact force follows |

## Embedding checks

`make embed-test` builds the element (`make web-embed`), type-checks `examples/embed`, starts the runtime with `factory.json` and the signal generator, and runs the Playwright tests in the nix Chromium on Linux (headed, WebGPU on Vulkan) or the installed Google Chrome on macOS; `DT_CHROMIUM` names another executable. `make embed-dev` serves the example on http://127.0.0.1:5173 for manual checks; open it with `dt-browser`, and add `?backend=webgl` to force WebGL2. The tests run on three pages: plain HTML and React with WebGPU, and the plain page under the host name `twin.test`, which is not a secure context, so the browser offers no WebGPU and the element falls back to WebGL2. Panel assertions are left out there (D38).

| Test | Passes when |
| --- | --- |
| renders | `activeBackend()` reports the expected API, the `line` HUD panel's Speed gauge shows the value the page wrote, and `shots/embed/<page>.png` shows the scene with the panel |
| page write | moving the speed slider and unchecking Running change the gauge to 95, then 0 |
| click | a click on the scene puts a `dt.part.click` event with a part id in the page's log |
| app selection | `select` and `focusPart` on motor 3 come back as a click event with `source: app`, and the `motor-info` panel opens titled "Motor 3" with a temperature (`shots/embed/<page>-selected.png`) |
| motion | writing `plant/robot/0/yaw` 0 then 90 turns robot 0's first link 90 degrees about its base (`partSphere`), shown in `shots/embed/<page>-robot-0.png` and `-robot-90.png` |
| no freeze | no long task reaches 500 ms from page load through orbit, zoom and slider moves |
| fallback | with `requestAdapter` returning null or `requestDevice` failing the element draws with WebGL2; `backend="webgpu"` without WebGPU rejects `ready` with the reason |
| backend switch | changing the `backend` attribute from WebGL2 to WebGPU and back restarts the twin, and a click still reports a part each time |
| runtime | the runtime page connects, the runtime's `line` panel shows signal values, and a click reaches the page (`shots/embed/runtime.png`) |
| site map | on `/site.html` a click on the map in the panel gives a `dt.map.click` event and moves the camera, a drag turns the map and leaves the camera, and no long task reaches 500 ms |
| scenes | on `/scenes.html` every transition style opens the second scene and comes back to the same camera, selection and panels; the document's `camera` is the first view and its `view`, `scene` and `back` actions work by mouse; a scene that fails to load leaves the old one; no picture is blank and no long task reaches 500 ms; WebGL2 has the transitions (`shots/embed/scenes-*.png`) |
| see-through | on the plain page, with WebGPU and with WebGL2, a click in the middle hits a cabinet door; with the "See-through cabinets" slider at 60 it hits a part behind the cabinet, and back at 0 the door again (`shots/embed/see-through-*.png`) |
| loading | every loading animation shows and moves until the first picture, and the animation shows over the old scene while the next one loads (`shots/embed/loader-*.png`) |

## Benchmark runs

The G1 benchmarks isolate the draw scheme from the runtime and measure it natively and in Chromium.

| Run | Passes when |
| --- | --- |
| `make g1-cluster`, `make g1-looped` | A report and one screenshot per view land in `bench/results/`, and `work_overflow` and `cluster_overflow` are 0 |
| `make g1-bevy` | A report and one screenshot per view land in `bench/results/` |
| `make g1-web-cluster`, `make g1-web-bevy` | `g1-serve` receives the report and every screenshot by POST |

## Measurement gates

Each gate runs on the reference GPU, natively and in Chrome, before the decision it tests is built out. 4K frames render offscreen at 3840x2160 and GPU time comes from timestamp queries, so the gates need no 4K display.

| Gate | Measure | Decides |
|---|---|---|
| G1 | A generated factory scene at 10k, 100k and 1M parts: Bevy 0.20, and a prototype of the cluster draw scheme | D1 and D3 |
| G2 | Points per frame inside 2 ms at 4K with instanced quads | Whether the compute rasterizer is needed (D8) |
| G3 | Splats per frame inside 2.5 ms at 4K | The splat budget (D9) |
| G4 | vello_gpu cost of a 4K dashboard with 50 widgets and 5k glyphs | D10 |
| G5 | OCCT 8 read and tessellation time and peak memory at 10k and 100k parts | Converter design (D6) |
| G6 | 1M advected particles, 1024^2 shallow water and a 256x256x64 wind projection next to the renderer | Solver grid sizes (D17) |
| G7 | wasm bundle size with arrow-ipc and cel | Whether the browser build keeps both (D12, D15) |

Gate G1 method and results: `bench-g1.md`.

## Environment

- The flake dev shell (`nix develop`, or direnv through `.envrc`) provides the Rust toolchain and the `wasm-bindgen` CLI. On Linux it also provides Chromium; `make doctor` prints tool versions and the Vulkan device. See [development setup](development.md) for platform-specific commands.
- Gates count only on the reference GPU (RTX 3060 Laptop, 6 GB). Runs on the development machine's Radeon 780M compare draw schemes but do not test the 4K target.
- No CI runs yet. lefthook's pre-commit hook runs `cargo fmt --check` and clippy when a commit touches `.rs` files.
- The flake provides deno for `scripts/` (signal generator, event monitor, panel check).
- `make docs` needs AgentDoc 0.2.0 with its Lean checker on `PATH` (see [development setup](development.md)). The flake does not provide it, so `make check` does not run it. Claim fences check the documented theory and literal source anchors. The tests above exercise the implementation.

## Rules

- A bug fix comes with a test that fails before the fix.
- Assertions state what a requirement, contract or domain rule requires, with inputs from fixtures. A test that copies the implementation's current output proves nothing.
- A flaky test gets fixed or removed in the change that finds it; retries stay at 0.
- A benchmark run with a non-zero `work_overflow` or `cluster_overflow` is invalid: it dropped geometry.
- A rendering change is handed over with viewer screenshots of each affected view, native and Chromium, and benchmark screenshots when it touches the draw scheme.

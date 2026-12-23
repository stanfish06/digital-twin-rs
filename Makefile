# Run tasks inside the flake dev shell. Inside `nix develop` or direnv, commands run directly.
RUN := $(if $(IN_NIX_SHELL),,nix develop -c)
CARGO := $(RUN) cargo

# Scene size for single runs, e.g. `make scene PARTS=1000000`.
PARTS ?= 100000
# Extra benchmark flags, e.g. `make g1-cluster ARGS="--views aisle --frames 600"`.
ARGS ?=

.DEFAULT_GOAL := help

.PHONY: help
help: ## List targets
	@grep -hE '^[a-zA-Z0-9_-]+:.*## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "}; {printf "  %-14s %s\n", $$1, $$2}'

.PHONY: doctor
doctor: ## Print tool versions and the Vulkan device
	@$(RUN) bash -c 'rustc --version; cargo --version; chromium --version; echo "VK_DRIVER_FILES=$${VK_DRIVER_FILES:-unset}"; vulkaninfo --summary 2>/dev/null | grep -E "deviceName|driverName" | head -4'

.PHONY: fmt
fmt: ## Format Rust and TypeScript code
	$(CARGO) fmt --all
	pnpm exec oxfmt $(JS_DIRS)

.PHONY: lint
lint: js-lint ## Check formatting and run clippy, oxlint and oxfmt
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings

# TypeScript packages and examples (pnpm workspace).
JS_DIRS := packages examples

.PHONY: js-lint
js-lint: ## Check TypeScript formatting (oxfmt) and lint (oxlint)
	pnpm install --frozen-lockfile --silent
	pnpm exec oxfmt --check $(JS_DIRS)
	pnpm exec oxlint --deny-warnings $(JS_DIRS)

.PHONY: test
test: js-test ## Run unit tests
	$(CARGO) test --workspace

.PHONY: js-test
js-test: ## Typecheck and test the agent SDK (packages/agent)
	pnpm install --frozen-lockfile --silent
	pnpm --filter @digital-twin-rs/agent typecheck
	pnpm --filter @digital-twin-rs/agent test

.PHONY: check
check: lint test ## Lint and test; run before each commit

.PHONY: docs
docs: ## Check docs with agentdoc (links, decision records, module routes); not part of check
	agentdoc check --walk

.PHONY: scene
scene: ## Print statistics of the generated factory scene (PARTS=...)
	$(CARGO) run -q --release -p dt-scenegen -- --parts $(PARTS)

.PHONY: g1-cluster
g1-cluster: ## G1 cluster prototype benchmark with screenshots (PARTS=..., ARGS=...)
	$(CARGO) run --release -p bench-cluster -- --parts $(PARTS) --screenshots $(ARGS)

.PHONY: g1-looped
g1-looped: ## G1 looped-indirect comparator for D3 (bench-cluster --draw looped) with screenshots (PARTS=..., ARGS=...)
	$(CARGO) run --release -p bench-cluster -- --parts $(PARTS) --screenshots --draw looped $(ARGS)

.PHONY: g1-bevy
g1-bevy: ## G1 Bevy baseline benchmark with screenshots (PARTS=..., ARGS=..., e.g. ARGS=--occlusion)
	$(CARGO) run --release -p bench-bevy -- --parts $(PARTS) --screenshots $(ARGS)

# Browser builds: wasm-bindgen output and scene files under target/web, served by g1-serve.
WEB := target/web
WASM_OUT := target/wasm32-unknown-unknown/release

.PHONY: web-cluster
web-cluster: ## Build bench-cluster for the browser into target/web/cluster
	$(CARGO) build --release --target wasm32-unknown-unknown -p bench-cluster
	$(RUN) wasm-bindgen --target web --no-typescript --out-name bench --out-dir $(WEB)/cluster $(WASM_OUT)/bench-cluster.wasm
	cp bench/web/index.html $(WEB)/cluster/

.PHONY: g1-web-cluster
g1-web-cluster: web-cluster ## G1 cluster benchmark in Chromium (PARTS=..., ARGS=..., e.g. ARGS="--draw looped")
	$(CARGO) run --release -p bench-cluster -- --parts $(PARTS) $(ARGS) --export-scene $(WEB)/scenes
	$(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "cluster/?args=--parts $(PARTS) --screenshots $(ARGS)"

.PHONY: web-bevy
web-bevy: ## Build bench-bevy for the browser into target/web/bevy
	$(CARGO) build --release --target wasm32-unknown-unknown -p bench-bevy
	$(RUN) wasm-bindgen --target web --no-typescript --out-name bench --out-dir $(WEB)/bevy $(WASM_OUT)/bench-bevy.wasm
	cp bench/web/index.html $(WEB)/bevy/

.PHONY: g1-web-bevy
g1-web-bevy: web-bevy ## G1 Bevy baseline in Chromium (PARTS=..., ARGS=..., e.g. ARGS=--occlusion)
	$(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "bevy/?args=--parts $(PARTS) --screenshots $(ARGS)"

# Live data: dt-runtime serves the API; scripts write signals and print UI events.
API := 127.0.0.1:8320
STREAM := ws://$(API)/v1/stream
DOCUMENT ?= crates/dt-runtime/documents/factory.json
DENO := $(RUN) deno run --allow-net
CHECK_PANELS := $(RUN) deno run --allow-read scripts/check-panels.ts
CHECK_HUD := $(RUN) deno run --allow-read scripts/check-hud.ts
CHECK_SCIFI := $(RUN) deno run --allow-read scripts/check-scifi.ts
CHECK_PARTICLES := $(RUN) deno run --allow-read scripts/check-particles.ts
CHECK_STYLES := $(RUN) deno run --allow-read scripts/check-styles.ts
CHECK_SCAN := $(RUN) deno run --allow-read scripts/check-scan.ts
CHECK_SPLAT := $(RUN) deno run --allow-read scripts/check-splat.ts
CHECK_LAYERS := $(RUN) deno run --allow-read --allow-net --allow-write scripts/check-layers.ts
COMPARE_SHOTS := $(RUN) deno run --allow-read scripts/compare-shots.ts
LAUNCH := crates/dt-runtime/documents/launch.json
SCIFI := crates/dt-runtime/documents/scifi.json
PARTICLES := crates/dt-runtime/documents/particles.json
STYLES := crates/dt-runtime/documents/styles.json
SCAN := crates/dt-runtime/documents/scan.json
SPLAT := crates/dt-runtime/documents/splat.json
STYLES_WIDGETS := crates/dt-runtime/documents/styles-widgets.json
# The live checks: the closeup with a click, then the aisle with the AGVs; timed frames fill charts.
LIVE_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views closeup,aisle --frames 60 --connect $(STREAM) --pick $(PICK)
LIVE_CHECK = --marks-view aisle --marks 7 --follow aisle:agv-0
# Motion checks: two views rendered about a second apart, 60 timed frames each.
MOTION_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views aisle,closeup --frames 60 --connect $(STREAM)
CHECK_MAP := $(RUN) deno run --allow-read scripts/check-map.ts
CHECK_MOTION := $(RUN) deno run --allow-read scripts/check-motion.ts
# Model checks: the runtime generates this many parts and serves their model (D33) on its own
# port, so a running `make runtime` is left alone and never answers for it.
MODEL_PARTS ?= 100000
MODEL_API ?= 127.0.0.1:8321
CHECK_MODEL := $(RUN) deno run --allow-net --allow-write scripts/check-model.ts --url http://$(MODEL_API)
# Agent endpoint checks (D43) over the MODEL_PARTS factory on their own port. The script writes the signals.
FIND_API ?= 127.0.0.1:8324
CHECK_FIND := $(RUN) deno run --allow-net --allow-write scripts/check-find.ts --url http://$(FIND_API)
# Snapshot checks: the runtime renders the SNAPSHOT_PARTS factory (D34) on its own port.
SNAPSHOT_PARTS ?= $(VIEW_PARTS)
SNAPSHOT_API ?= 127.0.0.1:8322
CHECK_SNAPSHOT := $(RUN) deno run --allow-net --allow-write scripts/check-snapshot.ts --url http://$(SNAPSHOT_API)
# Physics checks: the runtime simulates documents/physics.json (D35) over the PHYSICS_PARTS factory on its own port.
PHYSICS_PARTS ?= $(VIEW_PARTS)
PHYSICS_API ?= 127.0.0.1:8323
PHYSICS_DOC ?= crates/dt-runtime/documents/physics.json
CHECK_PHYSICS := $(RUN) deno run --allow-net --allow-write scripts/check-physics.ts --url http://$(PHYSICS_API)
CHECK_PHYSICS_VIEWER := $(RUN) deno run --allow-net --allow-read --allow-write scripts/check-physics.ts --url http://$(PHYSICS_API)
CELL_API ?= 127.0.0.1:8324
CELL := $(RUN) deno run --allow-net --allow-write scripts/cell.ts --url http://$(CELL_API)
CELL_VIEWER := $(RUN) deno run --allow-net --allow-read --allow-write scripts/cell.ts --url http://$(CELL_API)
CELL_VIEW = --parts $(PHYSICS_PARTS) --cell --connect ws://$(CELL_API)/v1/stream
LINE_API ?= 127.0.0.1:8325
LINE_DOC ?= crates/dt-runtime/documents/line.json
# Crates in the stock of line 0, for the line runs.
LINE_STOCK ?= 24
LINE := $(RUN) deno run --allow-net --allow-read --allow-write scripts/line.ts --url http://$(LINE_API)
LINE_SCENE = --parts $(PHYSICS_PARTS) --stock $(LINE_STOCK)
# Variants the line study compares, the hours each run simulates (the file's when empty) and its folder.
LINE_STUDY ?= crates/dt-runtime/documents/line-study.json
LINE_HOURS ?=
LINE_OUT ?= shots/line-study
LINE_VIEW = $(LINE_SCENE) --connect ws://$(LINE_API)/v1/stream
CELL_SHOT = --width 1280 --height 720 --views look --pick 640,360 --frames 30
PHYSICS_VIEW = --parts $(PHYSICS_PARTS) --connect ws://$(PHYSICS_API)/v1/stream
# The launch HUD: the flight clock runs 40 times faster so 4 s of frames cover the ascent.
HUD_GEN = --mode launch --hz 30 --met -12 --rate 40 --seconds 40
HUD_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views closeup --frames 240 --connect $(STREAM)
# The sci-fi command deck: curved cockpit HUD, 3D holographic boards, glowing floor brackets, cosmic sky.
SCIFI_GEN = --mode scifi --hz 30 --seconds 60
SCIFI_VIEWS ?= closeup,aisle,mezzanine,overview
SCIFI_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --cosmic-background --views $(SCIFI_VIEWS) --frames 120 --connect $(STREAM)
# The GPU particle simulation: 65k airflow + thermal plume particles deflecting around factory obstacles.
PARTICLES_GEN = --mode particles --hz 30 --seconds 60
PARTICLES_VIEWS ?= closeup,aisle,mezzanine,overview
PARTICLES_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views $(PARTICLES_VIEWS) --frames 90 --connect $(STREAM)
# The panel style presets (D36): one panel in every look, and a click on a motor.
STYLES_GEN = --mode factory --hz 30 --seconds 60
# Two scans in the factory: a room (E57) on the free floor and a site model (LAZ) beside it.
SCAN_VIEWS ?= room,inside,site
SCAN_CAMERAS = --camera room:93.5,59,3.4,102.5,69,0.9 --camera inside:97.2,65.8,1.7,104,70,1.0 --camera site:113,76,6,120,69,0.5
SCAN_PICK ?= 735,512
SCAN_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 $(SCAN_CAMERAS) --views $(SCAN_VIEWS) --frames 90 --probe 20 --connect $(STREAM) --pick $(SCAN_PICK)
SCAN_ROOM := assets/scans/tls-smf/stage2_no_wall
SCAN_SITE := assets/scans/pdal/stadium-utm
# A hall scanned from 24 places, 100 million points by default, beside the factory: seen from inside,
# across the border to the factory, from above, and at the end of a flight through it.
HALL_POINTS ?= 100000000
HALL_VIEWS ?= station,border,above,flight
HALL_CAMERAS = --camera station:246,46,2,212,45,1.2 --camera border:198,52,3.5,160,46,0.5 --camera above:140,-35,45,255,55,0 --camera flight:150,40,6,190,45,3/215,46,2.5,245,46,1.5/270,50,2.5,300,52,1.5/320,66,3,290,90,1
HALL_PICK ?= 800,600
HALL_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 $(HALL_CAMERAS) --views $(HALL_VIEWS) --frames 600 --probe 20 --connect $(STREAM) --pick $(HALL_PICK)
SCAN_HALL := assets/scans/hall/hall
HALL := crates/dt-runtime/documents/scan-hall.json
SCAN_CONVERT = $(CARGO) run -q --release -p dt-io --features convert --bin scan-convert --
# Reads the clicked point of events.jsonl in shots/$(1) from the source file and checks the run.
define scan_verdict
	p=$$(sed -n 's/.*"point":\([0-9]*\).*/\1/p' shots/$(1)/events.jsonl | head -1); \
	at=$$($(SCAN_CONVERT) $(SCAN_ROOM).e57 --point $$p); \
	$(CHECK_SCAN) shots/$(1) --document $(SCAN) --views $(SCAN_VIEWS) --point "$$at"
endef
define hall_verdict
	p=$$(sed -n 's/.*"point":\([0-9]*\).*/\1/p' shots/$(1)/events.jsonl | head -1); \
	at=$$($(SCAN_CONVERT) $(SCAN_HALL).laz --point $$p); \
	$(CHECK_SCAN) shots/$(1) --document $(HALL) --reference shots/hall-native --views $(HALL_VIEWS) --most-read 0.6 --contested 5 --point "$$at"
endef
# Trained splats (record D9): a seashell in the airflow, seen from afar, close and from right beside it,
# and a second one that the floor cuts.
SPLAT_VIEWS ?= front,close,beside,sunk
SPLAT_CAMERAS = --camera front:97.5,62.5,2.4,102.5,68.3,1.2 --camera close:100.9,66.8,1.9,102,68.5,1.35 --camera beside:101.75,67.35,1.5,102.75,69,1.45 --camera sunk:105.4,65.27,0.72,106,66,0.05
SPLAT_PICK ?= 760,480
SPLAT_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 $(SPLAT_CAMERAS) --views $(SPLAT_VIEWS) --frames 90 --probe 24 --connect $(STREAM) --pick $(SPLAT_PICK)
SPLAT_SHELL := assets/scans/seashell/seashell_v4.spz
# Live layers (record D41): shapes that scripts/layer-agent.ts draws, seen from above, from the side and
# from behind a column.
LAYERS_VIEWS ?= scene,low,behind
LAYERS_CAMERAS = --camera scene:99.7,64.4,2.7,102.6,68.1,0.8 --camera low:102.4,64.4,1.3,102.4,68.2,0.9 --camera behind:94.6,73.5,1.6,99.5,69.04,1.1
LAYERS_PICK ?= 850,430
LAYERS_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 $(LAYERS_CAMERAS) --views $(LAYERS_VIEWS) --frames 90 --probe 30 --connect $(STREAM) --pick $(LAYERS_PICK)
# Runtime that also renders snapshots, and the agent, which draws before a viewer joins.
define layers_agent
	./target/release/dt-runtime --listen $(API) --parts $(VIEW_PARTS) --render & rt=$$!; \
	trap 'kill $$ag $$rt 2>/dev/null || true' EXIT; \
	$(CHECK_SNAPSHOT) --url http://$(API) --wait; \
	$(DENO) --allow-write scripts/layer-agent.ts --api http://$(API) $(1) & ag=$$!; \
	sleep 2
endef
# Runtime, signals and event log of a map run into shots/$(1).
define map_run
	./target/release/dt-runtime --listen $(API) --document $(MAP) & rt=$$!; \
	trap 'kill $$rt $$gen $$ev 2>/dev/null || true' EXIT; sleep 2; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(MAP_GEN) > /dev/null & gen=$$!; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.map.click --count 1 --seconds 120 > shots/$(1)/events.jsonl & ev=$$!; \
	sleep 2
endef
define map_verdict
	$(CHECK_MAP) shots/$(1) --turned shots/$(1)/turned --map $(SITE_MAP) --pick $(MAP_PICK)
endef
MAP := crates/dt-runtime/documents/site.json
SITE_MAP := assets/scans/map/factory.glb
# A pixel of the map on line 2.
SITE_SCAN := assets/scans/site/arenberg.glb
MAP_PICK ?= 1245,236
MAP_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views closeup --frames 120 --connect $(STREAM)
MAP_GEN = --mode site --hz 30 --seconds 120
STYLES_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views closeup,aisle --frames 120 --connect $(STREAM) --pick $(PICK)
# Pixel on a motor in the closeup view at 1600x900, for the scripted click.
PICK ?= 770,335

.PHONY: runtime
runtime: ## API server with the example document (DOCUMENT=...) and the model of the VIEW_PARTS factory at /v1/model; RENDER=1 adds PNG snapshots at /v1/snapshots; viewers join with ARGS="--connect ws://127.0.0.1:8320/v1/stream"
	$(CARGO) run --release -p dt-runtime -- --listen $(API) --document $(DOCUMENT) --parts $(VIEW_PARTS) $(if $(filter 1,$(RENDER)),--render)

.PHONY: signal-gen
signal-gen: ## Stream synthetic factory signals (or ARGS="--mode launch" for the launch HUD) to the runtime (ARGS=..., e.g. ARGS="--hz 30")
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(ARGS)

.PHONY: events
events: ## Print UI events from the runtime (ARGS=..., e.g. ARGS="--types dt.part.click")
	$(DENO) scripts/events.ts --url $(STREAM) $(ARGS)

.PHONY: live-check
live-check: ## Scripted run: runtime, signals, native viewer shots with a click; passes when the click event arrives, the motor panel opens and follows the camera, and the AGV overlays draw
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/live-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) & rt=$$!; \
	trap 'kill $$rt $$gen $$ev 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --hz 30 --seconds 40 > /dev/null & gen=$$!; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.part.click --count 1 --seconds 25 > shots/live-native/events.jsonl & ev=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(LIVE_ARGS) --shots shots/live-native $(ARGS); \
	wait $$ev; echo "click event:"; cat shots/live-native/events.jsonl; \
	$(CHECK_PANELS) shots/live-native $(LIVE_CHECK)

.PHONY: motion-check
motion-check: ## Scripted run: runtime, signals, native viewer shots of moving parts; passes when children follow their parents, signal-driven joints and doors match their signals and parts move between shots (shots/motion-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/motion-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --hz 30 --seconds 40 > /dev/null & gen=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(MOTION_ARGS) --shots shots/motion-native $(ARGS); \
	$(CHECK_MOTION) shots/motion-native

.PHONY: model-check
model-check: ## Model API run: runtime with a MODEL_PARTS factory, signals at 30 Hz; passes when walks list every node once with containers first, subsystems and depth cuts match, live poses follow joint signals, meshes export, and a document change keeps old cursors and refuses cycles (shots/model)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/model
	@set -e; \
	$(CHECK_MODEL) --free; \
	./target/release/dt-runtime --listen $(MODEL_API) --document $(DOCUMENT) --parts $(MODEL_PARTS) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; \
	$(CHECK_MODEL) --wait; \
	kill -0 $$rt; \
	$(DENO) scripts/signal-gen.ts --url ws://$(MODEL_API)/v1/stream --hz 30 --seconds 120 > /dev/null & gen=$$!; \
	$(CHECK_MODEL) --parts $(MODEL_PARTS) --out shots/model $(ARGS)

.PHONY: find-check
find-check: ## Agent endpoint run: runtime with a MODEL_PARTS factory and fixed signals; passes when searches by words, place, signal, alarm and distance match a full walk, the overview fits its size, calls stay fast, and /mcp answers the same and ships its skill (shots/find)
	$(CARGO) build --release -p dt-runtime
	@set -e; \
	$(CHECK_MODEL) --url http://$(FIND_API) --free; \
	./target/release/dt-runtime --listen $(FIND_API) --document $(DOCUMENT) --parts $(MODEL_PARTS) & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; \
	$(CHECK_MODEL) --url http://$(FIND_API) --wait; \
	kill -0 $$rt; \
	$(CHECK_FIND) $(ARGS)

.PHONY: snapshot-check
snapshot-check: ## Snapshot API run: runtime with --render and a SNAPSHOT_PARTS factory, signals at 30 Hz; passes when views render at size, a fitted robot alone fills and centers its reported box against the empty background, moves between shots, highlight and fade change the right pixels, subjects match walks, and a motor shows its binding color (shots/snapshot)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/snapshot
	@set -e; \
	$(CHECK_SNAPSHOT) --free; \
	$(RUN) ./target/release/dt-runtime --listen $(SNAPSHOT_API) --document $(DOCUMENT) --parts $(SNAPSHOT_PARTS) --render & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; \
	$(CHECK_SNAPSHOT) --wait; \
	kill -0 $$rt; \
	$(DENO) scripts/signal-gen.ts --url ws://$(SNAPSHOT_API)/v1/stream --hz 30 --seconds 120 > /dev/null & gen=$$!; \
	sleep 2; \
	$(CHECK_SNAPSHOT) --out shots/snapshot $(ARGS)

.PHONY: physics-check
physics-check: ## Rigid-body run: runtime with documents/physics.json, --render and a PHYSICS_PARTS factory; passes when crates settle on their pallets, a levelled robot arm swung across the fence begins and ends contacts and latches the fence alarm rule, a pushed crate falls to the floor and resets, crates read their weight and slide past the friction limit at the pushed acceleration, a spring holds one in the wind, a viewer's panel button pushes one, errors answer with their codes and step p95 stays under 8 ms, half the 60 Hz period (shots/physics)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/physics/viewer
	@set -e; \
	$(CHECK_PHYSICS) --free; \
	$(RUN) ./target/release/dt-runtime --listen $(PHYSICS_API) --document $(PHYSICS_DOC) --parts $(PHYSICS_PARTS) --render & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; \
	$(CHECK_PHYSICS) --wait; \
	kill -0 $$rt; \
	$(CHECK_PHYSICS) --out shots/physics $(ARGS); \
	look=$$($(CHECK_PHYSICS) --look); \
	$(RUN) ./target/release/dt-viewer $(PHYSICS_VIEW) --look="$$look" --width 1280 --height 720 --views look --pick 640,360 --press crate:2.3 --frames 30 --shots shots/physics/viewer; \
	$(CHECK_PHYSICS_VIEWER) --viewer --out shots/physics

.PHONY: physics-viewer
physics-viewer: ## Interactive rigid bodies: runtime with documents/physics.json and a viewer window in front of a rack crate; click a crate to read its contact force and push it
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	$(CHECK_PHYSICS) --free; \
	$(RUN) ./target/release/dt-runtime --listen $(PHYSICS_API) --document $(PHYSICS_DOC) --parts $(PHYSICS_PARTS) --render & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; \
	$(CHECK_PHYSICS) --wait; \
	look=$$($(CHECK_PHYSICS) --look); \
	$(RUN) ./target/release/dt-viewer $(PHYSICS_VIEW) --look="$$look" $(ARGS)

.PHONY: cell-check
cell-check: ## Handling cell run: runtime with documents/physics.json and a PHYSICS_PARTS factory with --cell, driven over the API; passes when the belt brings a crate at its speed, the robot puts it on the pallet and its gripper reads the weight, a crate over the gripper's limit stays on the belt or drops, the press flattens a crate only over its force limit, and a viewer's panel buttons open the gripper, start the belt and drive the press (shots/cell)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/cell/robot shots/cell/belt shots/cell/press
	@set -e; \
	$(CELL) --free; \
	$(RUN) ./target/release/dt-runtime --listen $(CELL_API) --document $(PHYSICS_DOC) --parts $(PHYSICS_PARTS) --cell --render & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; \
	$(CELL) --wait; \
	kill -0 $$rt; \
	$(CELL) --out shots/cell $(ARGS); \
	look=$$($(CELL) --look robot); \
	$(RUN) ./target/release/dt-viewer $(CELL_VIEW) --look="$$look" $(CELL_SHOT) --press gripper:2.2 --shots shots/cell/robot; \
	look=$$($(CELL) --look belt); \
	$(RUN) ./target/release/dt-viewer $(CELL_VIEW) --look="$$look" $(CELL_SHOT) --press belt:1.2 --shots shots/cell/belt; \
	look=$$($(CELL) --look press); \
	$(RUN) ./target/release/dt-viewer $(CELL_VIEW) --look="$$look" $(CELL_SHOT) --press press:2.2 --shots shots/cell/press; \
	$(CELL_VIEWER) --viewer --out shots/cell

.PHONY: cell-viewer
cell-viewer: ## Interactive handling cell: the cycle repeats in a viewer window; click the robot's base for its gripper's load and limit, a roller for the belt's speed, the press's grey ram for its force
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	$(CELL) --free; \
	$(RUN) ./target/release/dt-runtime --listen $(CELL_API) --document $(PHYSICS_DOC) --parts $(PHYSICS_PARTS) --cell --render & rt=$$!; \
	trap 'kill $$rt $$play 2>/dev/null || true' EXIT; \
	$(CELL) --wait; \
	look=$$($(CELL) --look robot); \
	$(CELL) --play & play=$$!; \
	$(RUN) ./target/release/dt-viewer $(CELL_VIEW) --look="$$look" $(ARGS)

.PHONY: line-check
line-check: ## Self-running line: runtime with documents/line.json and a PHYSICS_PARTS factory with a LINE_STOCK of crates; passes when crates come in at the set interval, the press flattens them, robots put them in their bins, a breakdown stops the press for its repair, a reset puts all back, and a viewer's buttons stop the infeed and a robot (shots/line)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/line/infeed shots/line/robot
	@set -e; \
	$(LINE) --free; \
	$(RUN) ./target/release/dt-runtime --listen $(LINE_API) --document $(LINE_DOC) $(LINE_SCENE) --render & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; \
	$(LINE) --wait; \
	kill -0 $$rt; \
	$(LINE) --out shots/line $(ARGS); \
	look=$$($(LINE) --look infeed); \
	$(RUN) ./target/release/dt-viewer $(LINE_VIEW) --look="$$look" $(CELL_SHOT) --press infeed:2.0 --shots shots/line/infeed; \
	look=$$($(LINE) --look robot); \
	$(RUN) ./target/release/dt-viewer $(LINE_VIEW) --look="$$look" $(CELL_SHOT) --press robot:2.0 --shots shots/line/robot; \
	$(LINE) --viewer --out shots/line

.PHONY: line-viewer
line-viewer: ## Interactive line: it runs by itself in a viewer window; click a hood for its count and the infeed's rate, a roller for the belt's speed, the press's grey ram or a robot's base for what it did and its buttons
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	$(LINE) --free; \
	$(RUN) ./target/release/dt-runtime --listen $(LINE_API) --document $(LINE_DOC) $(LINE_SCENE) --render & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; \
	$(LINE) --wait; \
	look=$$($(LINE) --look infeed); \
	$(RUN) ./target/release/dt-viewer $(LINE_VIEW) --look="$$look" $(ARGS)

.PHONY: line-study
line-study: ## Compare variants of the line without a window: LINE_STUDY's scenarios over LINE_HOURS simulated hours each; prints parts per hour and where each station's time went, writes runs.csv and stations.csv to LINE_OUT, and passes when a run repeats exactly and only the change at the busiest station raises output
	$(CARGO) build --release -p dt-runtime
	$(RUN) ./target/release/dt-runtime --document $(LINE_DOC) $(LINE_SCENE) --study $(LINE_STUDY) $(if $(LINE_HOURS),--hours $(LINE_HOURS)) --repeat --out $(LINE_OUT)
	$(if $(filter crates/dt-runtime/documents/line-study.json,$(LINE_STUDY)),deno run --allow-read scripts/check-study.ts --dir $(LINE_OUT))

.PHONY: motion-check-web
motion-check-web: web-viewer ## motion-check with the viewer in Chromium (shots/motion-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/motion-web
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --hz 30 --seconds 50 > /dev/null & gen=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(MOTION_ARGS) --shots motion-web $(ARGS)"; \
	$(CHECK_MOTION) shots/motion-web

.PHONY: live-check-web
live-check-web: web-viewer ## live-check with the viewer in Chromium; shots and events in shots/live-web
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/live-web
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) & rt=$$!; \
	trap 'kill $$rt $$gen $$ev 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --hz 30 --seconds 50 > /dev/null & gen=$$!; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.part.click --count 1 --seconds 35 > shots/live-web/events.jsonl & ev=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(LIVE_ARGS) --shots live-web $(ARGS)"; \
	wait $$ev; echo "click event:"; cat shots/live-web/events.jsonl; \
	$(CHECK_PANELS) shots/live-web $(LIVE_CHECK)

.PHONY: hud-check
hud-check: ## Launch HUD run: runtime with documents/launch.json, launch signals at 30 Hz, 240 timed native frames; passes when widgets show values, charts hold history and frame and UI paint times stay in budget (shots/hud-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/hud-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(LAUNCH) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(HUD_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(HUD_ARGS) --shots shots/hud-native $(ARGS); \
	$(CHECK_HUD) shots/hud-native

.PHONY: hud-check-web
hud-check-web: web-viewer ## hud-check with the viewer in Chromium (shots/hud-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/hud-web
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(LAUNCH) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(HUD_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(HUD_ARGS) --shots hud-web $(ARGS)"; \
	$(CHECK_HUD) shots/hud-web

.PHONY: scifi-check
scifi-check: ## Sci-fi command deck run: runtime with documents/scifi.json, scifi signals at 30 Hz, 120 timed native frames per view with cosmic sky (shots/scifi-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/scifi-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SCIFI) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(SCIFI_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(SCIFI_ARGS) --shots shots/scifi-native $(ARGS); \
	$(CHECK_SCIFI) shots/scifi-native --views $(SCIFI_VIEWS)

.PHONY: scifi-check-web
scifi-check-web: web-viewer ## scifi-check with the viewer in Chromium (shots/scifi-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/scifi-web
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SCIFI) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(SCIFI_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(SCIFI_ARGS) --shots scifi-web $(ARGS)"; \
	$(CHECK_SCIFI) shots/scifi-web --views $(SCIFI_VIEWS)

.PHONY: scifi-viewer
scifi-viewer: ## Interactive sci-fi command deck: starts runtime, signal-gen and native viewer with cosmic sky
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SCIFI) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --mode scifi --hz 30 > /dev/null & gen=$$!; \
	sleep 1; \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) --cosmic-background --connect $(STREAM) $(ARGS)

.PHONY: styles-check
styles-check: ## Panel style run: runtime with documents/styles.json, factory signals at 30 Hz, native frames with a click; passes when Material surfaces have their scheme's color, text contrast holds, the dither panel is whole cells in few tones, the gradient and device panels have their ramp and grain, and frame and UI paint stay in budget (shots/styles-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/styles-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(STYLES) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(STYLES_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(STYLES_ARGS) --shots shots/styles-native $(ARGS); \
	$(CHECK_STYLES) shots/styles-native

.PHONY: styles-check-web
styles-check-web: web-viewer ## styles-check with the viewer in Chromium (shots/styles-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/styles-web
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(STYLES) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(STYLES_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(STYLES_ARGS) --shots styles-web $(ARGS)"; \
	$(CHECK_STYLES) shots/styles-web

.PHONY: styles-page
styles-page: ## Render the panel images of docs/design-panel-styles.html again, at two pixels per logical pixel
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	for run in "$(STYLES) factory line" "$(STYLES_WIDGETS) scifi widgets"; do \
	  set -- $$run; dir=shots/styles-page-$$3; mkdir -p $$dir; \
	  ./target/release/dt-runtime --listen $(API) --document $$1 & rt=$$!; \
	  trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	  $(DENO) scripts/signal-gen.ts --url $(STREAM) --mode $$2 --hz 30 --seconds 60 > /dev/null & gen=$$!; \
	  sleep 4; \
	  $(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) --width 3200 --height 1800 --scale 2 --views closeup --frames 90 --connect $(STREAM) --shots $$dir; \
	  kill $$rt $$gen 2>/dev/null || true; wait $$rt $$gen 2>/dev/null || true; \
	  $(RUN) deno run --node-modules-dir=none --allow-read --allow-write scripts/styles-page.ts $$dir $$3; \
	done

.PHONY: styles-viewer-web
styles-viewer-web: web-viewer ## Interactive panel styles in Chromium: starts runtime, signal-gen and the browser viewer (DOCUMENT is documents/styles.json; hover and click the buttons, click a motor or a cabinet)
	$(CARGO) build --release -p dt-runtime
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(STYLES) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --mode factory --hz 30 > /dev/null & gen=$$!; \
	sleep 1; \
	$(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=--parts $(VIEW_PARTS) --connect $(STREAM) $(ARGS)"

.PHONY: particles-check
particles-check: ## GPU particle simulation run: runtime with documents/particles.json, 65k airflow + thermal plume particles deflecting around factory obstacles (shots/particles-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/particles-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(PARTICLES) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(PARTICLES_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(PARTICLES_ARGS) --shots shots/particles-native $(ARGS); \
	$(CHECK_PARTICLES) shots/particles-native --views $(PARTICLES_VIEWS)

.PHONY: particles-check-web
particles-check-web: web-viewer ## particles-check with the viewer in Chromium WebGPU (shots/particles-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/particles-web
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(PARTICLES) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(PARTICLES_GEN) > /dev/null & gen=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(PARTICLES_ARGS) --shots particles-web $(ARGS)"; \
	$(CHECK_PARTICLES) shots/particles-web --views $(PARTICLES_VIEWS)

.PHONY: particles-viewer
particles-viewer: ## Interactive GPU particle simulation: starts runtime, signal-gen and native viewer
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(PARTICLES) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --mode particles --hz 30 > /dev/null & gen=$$!; \
	sleep 1; \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) --connect $(STREAM) $(ARGS)

# Point clouds (record D45). Downloads land in assets/scans (gitignored).
$(SCAN_ROOM).e57:
	@mkdir -p $(@D)
	curl -fL --retry 3 -o $@.part "https://zenodo.org/records/22590752/files/stage2_no_wall.e57?download=1" && mv $@.part $@

$(SCAN_SITE).laz:
	@mkdir -p $(@D)
	curl -fL --retry 3 -o $@.part https://media.githubusercontent.com/media/PDAL/data/main/autzen/stadium-utm.laz && mv $@.part $@

.PHONY: scan-assets
scan-assets: $(SCAN_ROOM).e57 $(SCAN_SITE).laz ## Download the test scans into assets/scans: a laser-scanned room (74 MB, Zenodo 22590752) and a lidar stadium (3 MB, PDAL), both CC BY 4.0

.PHONY: scan-convert
scan-convert: ## Fit a point cloud with disks for the browser: SRC=file.e57|.las|.laz|.ply [ARGS="--spacing 0.005"]; writes a .dtscan beside it
	@test -n "$(SRC)" || { echo 'usage: make scan-convert SRC=path/to/cloud.e57'; exit 2; }
	$(SCAN_CONVERT) $(SRC) $(ARGS)

.PHONY: scan-ready
scan-ready: scan-assets
	$(SCAN_CONVERT) $(SCAN_ROOM).e57
	$(SCAN_CONVERT) $(SCAN_SITE).laz

.PHONY: scan-check
scan-check: scan-ready ## Scans in the factory: runtime with documents/scan.json, native shots with a click; passes when CAD and scan hide each other, the click names the right source point, particles avoid the scan and frames stay in budget (shots/scan-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/scan-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SCAN) & rt=$$!; \
	trap 'kill $$rt $$ev 2>/dev/null || true' EXIT; sleep 2; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.scan.click --count 1 --seconds 120 > shots/scan-native/events.jsonl & ev=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(SCAN_ARGS) --shots shots/scan-native $(ARGS); \
	wait $$ev; \
	$(call scan_verdict,scan-native)

.PHONY: scan-check-web
scan-check-web: scan-ready web-viewer ## scan-check with the viewer in Chromium (shots/scan-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/scan-web $(WEB)/scans/tls-smf $(WEB)/scans/pdal
	@ln -f $(SCAN_ROOM).dtscan $(WEB)/scans/tls-smf/ && ln -f $(SCAN_SITE).dtscan $(WEB)/scans/pdal/
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SCAN) & rt=$$!; \
	trap 'kill $$rt $$ev 2>/dev/null || true' EXIT; sleep 2; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.scan.click --count 1 --seconds 240 > shots/scan-web/events.jsonl & ev=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(SCAN_ARGS) --shots scan-web $(ARGS)"; \
	wait $$ev; \
	$(call scan_verdict,scan-web)

# Large scans that load as the camera needs them (record D8).
$(SCAN_HALL).laz:
	$(CARGO) run --release -p dt-scenegen --features scan --bin scene-scan -- $@ --points $(HALL_POINTS) --parts $(VIEW_PARTS)

$(SCAN_HALL).dtscan: $(SCAN_HALL).laz
	$(SCAN_CONVERT) $<

.PHONY: hall-ready
hall-ready: $(SCAN_HALL).dtscan ## Make the large test scan with a simulated laser scanner in the generated factory: HALL_POINTS points (100 million: 2 minutes, 2.5 GB in assets/scans/hall, 5 GB more while it converts); delete the folder to make it anew

.PHONY: hall-check
hall-check: hall-ready ## A scan of 100 million points beside the factory: runtime with documents/scan-hall.json, native shots with a click and a flight; passes like scan-check, when no view loads for more than 3 s and at most 60% of the file is read (shots/hall-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/hall-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(HALL) & rt=$$!; \
	trap 'kill $$rt $$ev 2>/dev/null || true' EXIT; sleep 2; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.scan.click --count 1 --seconds 120 > shots/hall-native/events.jsonl & ev=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(HALL_ARGS) --shots shots/hall-native $(ARGS); \
	wait $$ev; \
	$(call hall_verdict,hall-native)

.PHONY: hall-check-web
hall-check-web: hall-ready web-viewer $(if $(wildcard shots/hall-native/flight-probe.json),,hall-check) ## hall-check with the viewer in Chromium, which reads parts of the file over HTTP (shots/hall-web); compares pixels with the points that hall-check found in them and runs that first when it has not run
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/hall-web $(WEB)/scans/hall
	@ln -f $(SCAN_HALL).dtscan $(WEB)/scans/hall/
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(HALL) & rt=$$!; \
	trap 'kill $$rt $$ev 2>/dev/null || true' EXIT; sleep 2; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.scan.click --count 1 --seconds 240 > shots/hall-web/events.jsonl & ev=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(HALL_ARGS) --shots hall-web $(ARGS)"; \
	wait $$ev; \
	$(call hall_verdict,hall-web)

.PHONY: hall-viewer
hall-viewer: hall-ready ## Interactive viewer with the scan of 100 million points: starts runtime and native viewer (fly in with the right mouse button and the wheel)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(HALL) & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; sleep 2; \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) $(HALL_CAMERAS) --view station --connect $(STREAM) $(ARGS)

.PHONY: scan-viewer
scan-viewer: scan-ready ## Interactive viewer with the two scans: starts runtime and native viewer (click a scan point, hide the room with the panel button)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SCAN) & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; sleep 2; \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) $(SCAN_CAMERAS) --view room --connect $(STREAM) $(ARGS)

$(SPLAT_SHELL):
	@mkdir -p $(@D)
	curl -fL --retry 3 -o $@.part https://raw.githubusercontent.com/raymondyfei/SharedTestModels/main/seashell_v4.spz && mv $@.part $@

.PHONY: splat-assets
splat-assets: $(SPLAT_SHELL) ## Download the test splats into assets/scans: a photographed seashell (4 MB, 193,984 splats, CC0)

.PHONY: splat-check
splat-check: splat-assets ## Trained splats in the factory: runtime with documents/splat.json, native shots with a click; passes when pixels match a CPU rendering, CAD and splats hide each other, the click names the right splat, particles avoid the splats and frames stay in budget (shots/splat-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/splat-native
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SPLAT) & rt=$$!; \
	trap 'kill $$rt $$ev 2>/dev/null || true' EXIT; sleep 2; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.splat.click --count 1 --seconds 180 > shots/splat-native/events.jsonl & ev=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer $(SPLAT_ARGS) --shots shots/splat-native $(ARGS); \
	wait $$ev; \
	$(CHECK_SPLAT) shots/splat-native --document $(SPLAT) --views $(SPLAT_VIEWS)

.PHONY: splat-check-web
splat-check-web: splat-assets web-viewer ## splat-check with the viewer in Chromium (shots/splat-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/splat-web $(WEB)/scans/seashell
	@ln -f $(SPLAT_SHELL) $(WEB)/scans/seashell/
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SPLAT) & rt=$$!; \
	trap 'kill $$rt $$ev 2>/dev/null || true' EXIT; sleep 2; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.splat.click --count 1 --seconds 300 > shots/splat-web/events.jsonl & ev=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(SPLAT_ARGS) --shots splat-web $(ARGS)"; \
	wait $$ev; \
	$(CHECK_SPLAT) shots/splat-web --document $(SPLAT) --views $(SPLAT_VIEWS)

.PHONY: splat-viewer
splat-viewer: splat-assets ## Interactive viewer with the two seashells: starts runtime and native viewer (click a splat, hide the first with the panel button)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(SPLAT) & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; sleep 2; \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) $(SPLAT_CAMERAS) --view front --connect $(STREAM) $(ARGS)

.PHONY: layers-check
layers-check: ## Shapes that an agent draws in the running twin (D41): runtime, scripts/layer-agent.ts as the agent, native shots with a click; passes when pixels show the shapes that a ray tracer finds, CAD and shapes hide each other, the agent answers the click, a snapshot shows the shapes and frames stay in budget (shots/layers-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/layers-native
	@set -e; \
	$(call layers_agent,--log shots/layers-native/agent.jsonl); \
	$(RUN) ./target/release/dt-viewer $(LAYERS_ARGS) --shots shots/layers-native $(ARGS); \
	$(CHECK_LAYERS) shots/layers-native --api http://$(API) --views $(LAYERS_VIEWS) --pick $(LAYERS_PICK)

.PHONY: layers-check-web
layers-check-web: web-viewer ## layers-check with the viewer in Chromium (shots/layers-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/layers-web
	@set -e; \
	$(call layers_agent,--log shots/layers-web/agent.jsonl); \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(LAYERS_ARGS) --shots layers-web $(ARGS)"; \
	$(CHECK_LAYERS) shots/layers-web --api http://$(API) --views $(LAYERS_VIEWS) --pick $(LAYERS_PICK)

.PHONY: layers-viewer
layers-viewer: ## Interactive viewer in which a scripted agent draws: click a shape and the agent answers (send your own shapes to http://127.0.0.1:8320/v1/layers, described at /v1/layers:schema)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	$(call layers_agent); \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) $(LAYERS_CAMERAS) --view scene --connect $(STREAM) $(ARGS)

.PHONY: map-ready
map-ready: ## Write the generated factory as a textured site map (assets/scans/map/factory.glb), the test data of the map targets
	@mkdir -p $(dir $(SITE_MAP))
	$(CARGO) run -q --release -p dt-scenegen --features map --bin scene-map -- $(SITE_MAP) --parts $(VIEW_PARTS)

.PHONY: map-check
map-check: map-ready ## 3D site map in a panel (D46): runtime with documents/site.json, signal-gen, native shots with a click on the map; passes when each line on the map has the color of its state, the click names the line and sends the camera there, a still map is not drawn again and frames stay in budget while it turns (shots/map-native)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/map-native/turned
	@set -e; \
	$(call map_run,map-native); \
	$(RUN) ./target/release/dt-viewer $(MAP_ARGS) --pick $(MAP_PICK) --shots shots/map-native $(ARGS); \
	$(RUN) ./target/release/dt-viewer $(MAP_ARGS) --turn-maps --shots shots/map-native/turned $(ARGS); \
	wait $$ev; \
	$(call map_verdict,map-native)

.PHONY: map-check-web
map-check-web: map-ready web-viewer ## map-check with the viewer in Chromium (shots/map-web)
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/map-web/turned $(WEB)/scans/map
	@ln -f $(SITE_MAP) $(WEB)/scans/map/
	@set -e; \
	$(call map_run,map-web); \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(MAP_ARGS) --pick $(MAP_PICK) --shots map-web $(ARGS)"; \
	DT_RESULTS=shots/map-web $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=$(MAP_ARGS) --turn-maps --shots turned $(ARGS)"; \
	wait $$ev; \
	$(call map_verdict,map-web)

$(SITE_SCAN):
	@mkdir -p $(@D)
	curl -fL --retry 3 -o $@.part "https://zenodo.org/records/10235021/files/39177f2a8fbc40ee979bf4612faac3b5.glb?download=1" && mv $@.part $@

.PHONY: site-assets
site-assets: $(SITE_SCAN) ## Download a real site for the map into assets/scans: a mine photographed from the air (7 MB, "Site minier d'Arenberg" by nicolas-lissarrague, Zenodo 10235021, CC BY 4.0)

.PHONY: site-viewer
site-viewer: site-assets ## map-viewer with the photographed site: buildings are areas with the color of a signal (documents/site-scan.json)
	$(MAKE) map-viewer MAP=crates/dt-runtime/documents/site-scan.json

.PHONY: map-viewer
map-viewer: map-ready ## Interactive viewer with a 3D map of the factory in a panel: drag turns the map, right drag moves it, the wheel zooms, a click flies the camera there (MAP=... for another document)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(MAP) & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --mode site --hz 30 > /dev/null & gen=$$!; \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) --view closeup --connect $(STREAM) $(ARGS)

# Agents that live in the twin (packages/agent, record D44), with the example in examples/agent.
AGENT_API ?= 127.0.0.1:8326
AGENT_CAMERA := --camera machine:23.4,4.6,3.6,28,10.8,1.6

.PHONY: agent-build
agent-build: ## Build the agent SDK (packages/agent)
	pnpm install --frozen-lockfile --silent
	pnpm --filter @digital-twin-rs/agent build

.PHONY: agent-check
agent-check: agent-build ## Agents of the SDK in a running twin, without a model: they wake on a hot motor, find the cause, mark it, answer a click, keep to their scope, come back after a lost connection and clean up (shots/agent)
	$(CARGO) build --release -p dt-runtime
	pnpm --filter agent-example typecheck
	@set -e; \
	$(CHECK_MODEL) --url http://$(AGENT_API) --free; \
	./target/release/dt-runtime --listen $(AGENT_API) --document $(DOCUMENT) --parts 20000 & rt=$$!; \
	trap 'kill $$rt 2>/dev/null || true' EXIT; \
	$(CHECK_MODEL) --url http://$(AGENT_API) --wait; \
	kill -0 $$rt; \
	pnpm --filter agent-example check --url http://$(AGENT_API) $(ARGS)

# The shell gives background commands no input, so the agent gets the terminal through 3.
define agent_run
	exec 3<&0; \
	$(CHECK_MODEL) --url http://$(API) --free; \
	./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) --parts 20000 & rt=$$!; \
	trap 'kill $$ag $$rt 2>/dev/null || true' EXIT; \
	$(CHECK_MODEL) --url http://$(API) --wait; \
	kill -0 $$rt; \
	node examples/agent/src/main.ts --url http://$(API) $(if $(filter 1,$(CLAUDE)),--claude) $(1) <&3 & ag=$$!
endef

.PHONY: agent-demo
agent-demo: agent-build ## Viewer with an agent that looks after line 0: machine 2 fails after 5 s, the agent marks the cause, and a click on a mark is answered in this terminal (CLAUDE=1 lets Claude do it, which costs money)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@set -e; \
	$(call agent_run,--quiet); \
	$(RUN) ./target/release/dt-viewer --parts 20000 $(AGENT_CAMERA) --view machine --connect $(STREAM) $(ARGS)

.PHONY: agent-shots
agent-shots: agent-build ## Screenshots of agent-demo after the first failure (shots/agent)
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/agent
	@set -e; \
	$(call agent_run,--quiet); sleep 18; \
	$(RUN) ./target/release/dt-viewer --parts 20000 --width 1600 --height 900 $(AGENT_CAMERA) --views machine --frames 90 --connect $(STREAM) --shots shots/agent $(ARGS)

# Viewer: dt-renderer on the generated factory. Screenshots land in shots/ (gitignored).
VIEW_PARTS ?= 20000
HDRI_URL := https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/2k
HDRIS := brick_factory_01 empty_warehouse_01

.PHONY: env-assets
env-assets: ## Download CC0 test HDRIs from Poly Haven into assets/env
	@mkdir -p assets/env
	@for h in $(HDRIS); do test -f assets/env/$$h.hdr || curl -fsSL -o assets/env/$$h.hdr $(HDRI_URL)/$${h}_2k.hdr; done
	@ls assets/env

.PHONY: viewer
viewer: ## Interactive viewer window (VIEW_PARTS=..., ARGS=..., e.g. ARGS="--hdr assets/env/brick_factory_01.hdr")
	$(CARGO) run --release -p dt-viewer -- --parts $(VIEW_PARTS) $(ARGS)

.PHONY: viewer-shots
viewer-shots: ## Render every named view to shots/native (VIEW_PARTS=..., ARGS=...)
	$(CARGO) run --release -p dt-viewer -- --parts $(VIEW_PARTS) --shots shots/native $(ARGS)

.PHONY: web-viewer
web-viewer: ## Build dt-viewer for the browser into target/web/viewer, with its scene and HDRIs
	$(CARGO) build --release --target wasm32-unknown-unknown -p dt-viewer
	$(RUN) wasm-bindgen --target web --no-typescript --out-name bench --out-dir $(WEB)/viewer $(WASM_OUT)/dt-viewer.wasm
	cp bench/web/index.html $(WEB)/viewer/
	$(CARGO) run --release -p dt-viewer -- --parts $(VIEW_PARTS) --export-scene $(WEB)/scenes
	@mkdir -p $(WEB)/env && if [ -d assets/env ]; then cp assets/env/*.hdr $(WEB)/env/; fi

# Web embedding: dt-web compiled into packages/web/wasm, the TypeScript packages built, and the
# example app's scene file in examples/embed/public/scenes.
EMBED := examples/embed

.PHONY: web-embed
web-embed: map-ready ## Build the <digital-twin> element (dt-web wasm, packages/web, packages/react) and the example's scene and site map
	$(CARGO) build --release --target wasm32-unknown-unknown -p dt-web
	$(RUN) wasm-bindgen --target web --out-dir packages/web/wasm $(WASM_OUT)/dt_web.wasm
	pnpm install --frozen-lockfile --silent
	pnpm -r --filter './packages/**' build
	$(CARGO) run --release -p dt-viewer -- --parts $(VIEW_PARTS) --export-scene $(EMBED)/public/scenes
	mv $(EMBED)/public/scenes/viewer-$(VIEW_PARTS)-s1-v8.bin $(EMBED)/public/scenes/factory.bin
	$(CARGO) run --release -p dt-viewer -- --parts $(VIEW_PARTS) --group line/2 --export-scene $(EMBED)/public/scenes
	mv $(EMBED)/public/scenes/viewer-$(VIEW_PARTS)-s1-v8-line-2.bin $(EMBED)/public/scenes/line.bin
	@mkdir -p $(EMBED)/public/scans/map
	ln -f $(SITE_MAP) $(EMBED)/public/scans/map/

.PHONY: embed-dev
embed-dev: web-embed ## Serve the embedding example on http://127.0.0.1:5173 (/ plain HTML, /react.html React); open it with dt-browser
	pnpm --dir $(EMBED) exec vite --host 127.0.0.1

.PHONY: embed-test
embed-test: web-embed ## Type-check the example and run its Playwright tests in Chromium (app-fed pages, and one against a runtime with signal-gen); screenshots in shots/embed
	pnpm --dir $(EMBED) exec tsc --noEmit
	$(CARGO) build --release -p dt-runtime
	@set -e; \
	./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) > /dev/null 2>&1 & rt=$$!; \
	trap 'kill $$rt $$gen 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --hz 30 --seconds 120 > /dev/null 2>&1 & gen=$$!; \
	DT_RUNTIME_URL=$(STREAM) $(RUN) pnpm --dir $(EMBED) exec playwright test

.PHONY: viewer-web
viewer-web: web-viewer ## Interactive viewer in Chromium (VIEW_PARTS=..., ARGS=..., e.g. ARGS="--hdr brick_factory_01.hdr")
	$(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=--parts $(VIEW_PARTS) $(ARGS)"

.PHONY: viewer-web-shots
viewer-web-shots: web-viewer ## Render every named view in Chromium to shots/web (VIEW_PARTS=..., ARGS=...)
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=--parts $(VIEW_PARTS) --shots web $(ARGS)"

.PHONY: webgl-check
webgl-check: web-viewer ## Render every named view with WebGPU and with WebGL2, natively (the WebGL2 code path on the native API) and in Chromium; passes when each pair is nearly the same picture (shots/webgl)
	@rm -rf shots/webgl
	@set -e; for b in webgpu webgl; do \
	  $(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) --width 1600 --height 900 --backend $$b --shots shots/webgl/native-$$b $(ARGS); \
	  DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=--parts $(VIEW_PARTS) --width 1600 --height 900 --backend $$b --shots webgl/web-$$b $(ARGS)"; \
	done
	$(COMPARE_SHOTS) shots/webgl/native-webgpu shots/webgl/native-webgl
	$(COMPARE_SHOTS) shots/webgl/web-webgpu shots/webgl/web-webgl

.PHONY: g1-summary
g1-summary: ## Print a Markdown table of all G1 reports in bench/results
	$(CARGO) run -q --release -p g1-common --bin g1-summary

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
test: ## Run unit tests
	$(CARGO) test --workspace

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
LAUNCH := crates/dt-runtime/documents/launch.json
SCIFI := crates/dt-runtime/documents/scifi.json
PARTICLES := crates/dt-runtime/documents/particles.json
# The live checks: the closeup with a click, then the aisle with the AGVs; timed frames fill charts.
LIVE_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views closeup,aisle --frames 60 --connect $(STREAM) --pick $(PICK)
LIVE_CHECK = --marks-view aisle --marks 7 --follow aisle:agv-0
# Motion checks: two views rendered about a second apart, 60 timed frames each.
MOTION_ARGS = --parts $(VIEW_PARTS) --width 1600 --height 900 --views aisle,closeup --frames 60 --connect $(STREAM)
CHECK_MOTION := $(RUN) deno run --allow-read scripts/check-motion.ts
# Model checks: the runtime generates this many parts and serves their model (D33) on its own
# port, so a running `make runtime` is left alone and never answers for it.
MODEL_PARTS ?= 100000
MODEL_API ?= 127.0.0.1:8321
CHECK_MODEL := $(RUN) deno run --allow-net --allow-write scripts/check-model.ts --url http://$(MODEL_API)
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
web-embed: ## Build the <digital-twin> element (dt-web wasm, packages/web, packages/react) and the example's scene
	$(CARGO) build --release --target wasm32-unknown-unknown -p dt-web
	$(RUN) wasm-bindgen --target web --out-dir packages/web/wasm $(WASM_OUT)/dt_web.wasm
	pnpm install --frozen-lockfile --silent
	pnpm -r --filter './packages/**' build
	$(CARGO) run --release -p dt-viewer -- --parts $(VIEW_PARTS) --export-scene $(EMBED)/public/scenes
	mv $(EMBED)/public/scenes/viewer-$(VIEW_PARTS)-s1-v8.bin $(EMBED)/public/scenes/factory.bin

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

.PHONY: g1-summary
g1-summary: ## Print a Markdown table of all G1 reports in bench/results
	$(CARGO) run -q --release -p g1-common --bin g1-summary

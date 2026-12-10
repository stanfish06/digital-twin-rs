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
fmt: ## Format Rust code
	$(CARGO) fmt --all

.PHONY: lint
lint: ## Check formatting and run clippy
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings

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
# Pixel on a motor in the closeup view at 1600x900, for the scripted click.
PICK ?= 770,335

.PHONY: runtime
runtime: ## API server with the example document (DOCUMENT=...); viewers join with ARGS="--connect ws://127.0.0.1:8320/v1/stream"
	$(CARGO) run --release -p dt-runtime -- --listen $(API) --document $(DOCUMENT)

.PHONY: signal-gen
signal-gen: ## Stream synthetic motor temperatures and cabinet alarms to the runtime (ARGS=..., e.g. ARGS="--hz 30")
	$(DENO) scripts/signal-gen.ts --url $(STREAM) $(ARGS)

.PHONY: events
events: ## Print UI events from the runtime (ARGS=..., e.g. ARGS="--types dt.part.click")
	$(DENO) scripts/events.ts --url $(STREAM) $(ARGS)

.PHONY: live-check
live-check: ## Scripted run: runtime, signals, a native viewer shot with a click; passes when the click event arrives and the motor panel opens and follows the camera
	$(CARGO) build --release -p dt-runtime -p dt-viewer
	@mkdir -p shots/live-native
	@set -e; \
	$(RUN) ./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) & rt=$$!; \
	trap 'kill $$rt $$gen $$ev 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --seconds 30 > /dev/null & gen=$$!; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.part.click --count 1 --seconds 25 > shots/live-native/events.jsonl & ev=$$!; \
	sleep 2; \
	$(RUN) ./target/release/dt-viewer --parts $(VIEW_PARTS) --width 1600 --height 900 --views closeup --connect $(STREAM) --pick $(PICK) --shots shots/live-native $(ARGS); \
	wait $$ev; echo "click event:"; cat shots/live-native/events.jsonl; \
	$(CHECK_PANELS) shots/live-native

.PHONY: live-check-web
live-check-web: web-viewer ## live-check with the viewer in Chromium; shots and events in shots/live-web
	$(CARGO) build --release -p dt-runtime
	@mkdir -p shots/live-web
	@set -e; \
	$(RUN) ./target/release/dt-runtime --listen $(API) --document $(DOCUMENT) & rt=$$!; \
	trap 'kill $$rt $$gen $$ev 2>/dev/null || true' EXIT; sleep 1; \
	$(DENO) scripts/signal-gen.ts --url $(STREAM) --seconds 40 > /dev/null & gen=$$!; \
	$(DENO) scripts/events.ts --url $(STREAM) --types dt.part.click --count 1 --seconds 35 > shots/live-web/events.jsonl & ev=$$!; \
	sleep 2; \
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=--parts $(VIEW_PARTS) --width 1600 --height 900 --views closeup --connect $(STREAM) --pick $(PICK) --shots live-web $(ARGS)"; \
	wait $$ev; echo "click event:"; cat shots/live-web/events.jsonl; \
	$(CHECK_PANELS) shots/live-web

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

.PHONY: viewer-web
viewer-web: web-viewer ## Interactive viewer in Chromium (VIEW_PARTS=..., ARGS=..., e.g. ARGS="--hdr brick_factory_01.hdr")
	$(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=--parts $(VIEW_PARTS) $(ARGS)"

.PHONY: viewer-web-shots
viewer-web-shots: web-viewer ## Render every named view in Chromium to shots/web (VIEW_PARTS=..., ARGS=...)
	DT_RESULTS=shots $(CARGO) run -q --release -p g1-common --bin g1-serve -- --open "viewer/?args=--parts $(VIEW_PARTS) --shots web $(ARGS)"

.PHONY: g1-summary
g1-summary: ## Print a Markdown table of all G1 reports in bench/results
	$(CARGO) run -q --release -p g1-common --bin g1-summary

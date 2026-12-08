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

.PHONY: g1-summary
g1-summary: ## Print a Markdown table of all G1 reports in bench/results
	$(CARGO) run -q --release -p g1-common --bin g1-summary

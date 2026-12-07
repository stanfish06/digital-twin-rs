# Run tasks inside the flake dev shell. Inside `nix develop` or direnv, commands run directly.
RUN := $(if $(IN_NIX_SHELL),,nix develop -c)
CARGO := $(RUN) cargo

# Scene size for single runs, e.g. `make scene PARTS=1000000`.
PARTS ?= 100000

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

.PHONY: scene
scene: ## Print statistics of the generated factory scene (PARTS=...)
	$(CARGO) run -q --release -p dt-scenegen -- --parts $(PARTS)

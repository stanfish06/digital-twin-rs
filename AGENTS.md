# digital-twin-rs

This is a UI framework designed to create high performance digital twin UIs easily. Read `docs/architecture.md` for system architecture, `docs/design.md` for design decisions, `docs/testing.md` for the testing standard, `docs/plan.md` for the build order and `docs/AGENTS.md` for the documentation standard.

## Modules

Read a module's `AGENTS.md` before editing in it.

- `bench/`: G1 gate benchmarks (Rust, wgpu, Bevy, wasm32).
- `crates/dt-scenegen/`: deterministic factory scene generator for tests and benchmarks (Rust).

## Tasks

Run tasks through the `Makefile` from the repo root: `make help` lists the targets. Run `make check` before each commit. `make docs` checks the docs with agentdoc.

Project skills are in `.agents/skills/`; prefer them over global skills.

Agents should ask for approval before editing this file and the root README.md.

## Commits and pull requests

When creating commits, use Git’s configured author and committer identities. Omit `Co-authored-by:` trailers for AI agents and models. When creating pr, no `Generated with ...` in the end for AI agents/models.

When creating pr body, have a `Why the change` section and a `Change outline` section with `diff` blocks to show the changes in project files and critical code spots. Use stacked pr to break large changes to separate prs, see [Quickstart for stacked pull requests](https://docs.github.com/en/pull-requests/get-started/stacked-prs-quickstart) for instruction.

# examples/agent

A supervisor of line 0, built with `packages/agent`, with a simulated plant that fails now and then, and the check of the SDK against a runtime. Read `docs/testing.md` (Agent checks) and record D44 in `docs/design.md`.

## Layout

- `src/supervisor.ts`: the agent, as rules or with a model. `src/plant.ts`: motor temperatures and cabinet alarms. `src/main.ts`: both together, for `make agent-demo`.
- `src/check.ts`: `make agent-check`.

## Rules

- The check calls no model. `--claude` in `src/main.ts` does, and costs money.
- Take keys and positions from the twin, not from constants: the check compares the marks with what the twin says.

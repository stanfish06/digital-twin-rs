# packages/agent

SDK for agents that live in the twin: they wake on signals, events, clicks and time, read the twin, draw in a layer of their own and report. Read `docs/architecture.md` (Agents) and records D41, D43 and D44 in `docs/design.md`.

## Layout

- `src/agent.ts`: `defineAgent`, the definition's types, modes and budget. `src/start.ts`: connects an agent to a runtime and runs it.
- `src/wake.ts`: wake conditions and `SignalWatch`, which checks them in plain code. `src/lifecycle.ts`: the xstate machine for when a run starts (settle, budget, retries).
- `src/twin.ts`: the runtime's API with a scope and a layer. `src/stream.ts`: signals and events over WebSocket, with reconnection. `src/shapes.ts`: types of live layer shapes.
- `src/tools.ts`: `defineTool` and the built-in `twin_find`, `twin_read`, `twin_draw`. `src/prompt.ts`: what a model is told.
- `src/model.ts`: the interface of a model adapter. `src/claude.ts`: the adapter for Claude, exported as `@digital-twin-rs/agent/claude`.
- `test/`: unit tests on Node's test runner, run by `make js-test`. `examples/agent` checks the SDK against a runtime.

## Rules

- Nothing outside `src/claude.ts` may import a model provider; its SDK is an optional peer dependency (D44).
- A wake condition never calls a model, and an idle agent makes no requests.
- Every request to the runtime goes through `Twin`, which adds the scope. A tool must not take a scope from the model.
- The fields of `FindRequest` and `ReadRequest` are those of `crates/dt-api/src/agent.rs`; `make agent-check` compares them.
- Text from the plant goes into a prompt only through `quote` or `ident` in `src/prompt.ts`.
- Signals are not written here until the runtime has its write API.
- Tests call no model. Test an adapter with a client whose `fetch` is faked.

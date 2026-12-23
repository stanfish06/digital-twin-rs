# crates/dt-api

The data-plane protocol and both ends of it: wire types, Arrow IPC signal batches, a WebSocket client with one interface natively and in the browser, and the REST and WebSocket server behind the `server` feature. Read `docs/architecture.md` (API, Rigid bodies) and records D12, D33 to D35 and D43 in `docs/design.md`.

## Layout

- `src/wire.rs`: `ClientMsg` and `ServerMsg` (JSON text frames tagged by `type`), `encode_batch` and `decode_batch` (binary frame: opcode 1, u32 stream id, one Arrow IPC stream with `signal_id`, `time_ns`, `quality`, `value`).
- `src/client.rs`: `Connection`: a socket thread over tungstenite natively, `web_sys::WebSocket` in wasm32. `poll` never blocks.
- `src/server.rs`: `Hub` and `serve`: `GET /v1/signals`, `POST /v1/signals:write`, `GET` and `PUT /v1/document`, `GET /v1/stream`, the model routes, `/v1/snapshots` and `/v1/physics`. `Hub::with_model` adds a part model, `Hub::with_snapshots` a renderer, `Hub::with_physics` the physics thread's link; `Hub::changes`, `Hub::subscribe_document`, `Hub::subscribe_events` and `Hub::value` serve in-process readers such as the runtime's render and physics threads.
- `src/model_api.rs`: the model routes (D33): `GET /v1/model`, `/v1/model/nodes` (walk pages with cursors), `/v1/model/meshes` and `/v1/model/meshes/{name}` (GLB). `Models` holds the current graph, earlier generations, the subsystem walk cache and `Live`.
- `src/agent.rs`: `Hub::find` and `Hub::read` (D43), their request and answer types, and the text form of the answers. The routes `/v1/model:find` and `/v1/model:read` and the MCP tools call them.
- `src/mcp.rs`: the MCP server at `/mcp`: tools and the Skills extension, over `rmcp`.
- `skills/twin-use/`: the skill that the MCP server ships, compiled in.
- `src/snapshot.rs`: the snapshot routes (D34): request checks (`Shot`, `Aim`, `Others`), subjects resolved to part ids through the walk, response headers, and `queue`, which pairs the hub's `Snapshots` with the render thread's `ShotQueue` (8 waiting shots).
- `src/physics.rs`: the physics routes (D35): `GET /v1/physics` (`Status`), `/v1/physics/contacts` (`ContactNow`, with the contact force), `POST /v1/physics:impulse` and `:reset`. `link` pairs the hub's `Physics` (command sender, last status and contacts) with the thread's `PhysicsLink` (command receiver, `publish`); a command waits at most 2 s for its reply.
- `src/layers.rs`: the live layer routes. `Hub::layer_changes` hands changes to connections and the render thread.
- `tests/layers.rs`: layer changes over REST and the stream, a late viewer, a first frame over 16 MB, refused shapes.
- `tests/stream.rs`: producer, viewer and monitor over a real socket.
- `tests/model.rs`: summary, walks, live fields, meshes, errors and a generation change over a real socket.
- `tests/agent.rs`: find and read over HTTP and MCP, errors, the skill's digests, a refused web origin.
- `tests/snapshot.rs`: the snapshot routes with a stub renderer: subjects, aims, headers, errors and the full queue.

## Rules

- A connection starts with `hello` (role, signal filter, event patterns, maximum rate). Viewers get the document (bindings, panels, rules) first, then the live layers; catalog additions always precede batches that use their ids.
- The server conflates signals per connection to its rate and fans events out through one bounded `Sink` per connection.
- No authentication yet: the runtime listens on 127.0.0.1 by default. The `hello` token in `docs/architecture.md` (API) is still to do.
- The client must build for wasm32; keep tokio and axum behind the `server` feature in `crates/dt-api/Cargo.toml`.
- `PUT /v1/document` returns 422 when the document's groups do not fit the model; the document then stays as it was. A change to the graph publishes `dt.model.changed`.
- dt-api simulates nothing either: the physics thread lives in `dt-runtime` and answers `Request`s from `PhysicsLink::commands`. Keep rapier3d out of dt-api.
- dt-api renders nothing: the render thread lives in `dt-runtime`, which owns the GPU, and takes `Job`s from `ShotQueue`. Keep wgpu and the viewer crates out of dt-api.
- A change to `FindRequest` or `ReadRequest` changes the MCP tools: field comments become the parameter descriptions that agents read. Keep `skills/twin-use` in step. Its frontmatter holds `name` and `description`, one line each; list a new file in `SKILL_FILES`.
- Write text from the scene or the document into text answers only through `quoted` (names) or `ident` (keys, paths, families, ids), so it cannot start a line.
- Errors of the model routes are `{"error": {"code", "message"}}` (`ApiError`). Walk pages are built in `spawn_blocking`. Take the model lock before the signal lock, never the other way.

# crates/dt-api

The data-plane protocol and both ends of it: wire types, Arrow IPC signal batches, a WebSocket client with one interface natively and in the browser, and the REST and WebSocket server behind the `server` feature. Read `docs/architecture.md` (API) and records D12, D33 and D34 in `docs/design.md`.

## Layout

- `src/wire.rs`: `ClientMsg` and `ServerMsg` (JSON text frames tagged by `type`), `encode_batch` and `decode_batch` (binary frame: opcode 1, u32 stream id, one Arrow IPC stream with `signal_id`, `time_ns`, `quality`, `value`).
- `src/client.rs`: `Connection`: a socket thread over tungstenite natively, `web_sys::WebSocket` in wasm32. `poll` never blocks.
- `src/server.rs`: `Hub` and `serve`: `GET /v1/signals`, `POST /v1/signals:write`, `GET` and `PUT /v1/document`, `GET /v1/stream`, the model routes and `/v1/snapshots`. `Hub::with_model` adds a part model, `Hub::with_snapshots` a renderer; `Hub::changes` and `Hub::subscribe_document` feed an in-process reader such as the runtime's render thread.
- `src/model_api.rs`: the model routes (D33): `GET /v1/model`, `/v1/model/nodes` (walk pages with cursors), `/v1/model/meshes` and `/v1/model/meshes/{name}` (GLB). `Models` holds the current graph, earlier generations, the subsystem walk cache and `Live`.
- `src/snapshot.rs`: the snapshot routes (D34): request checks (`Shot`, `Aim`, `Others`), subjects resolved to part ids through the walk, response headers, and `queue`, which pairs the hub's `Snapshots` with the render thread's `ShotQueue` (8 waiting shots).
- `tests/stream.rs`: producer, viewer and monitor over a real socket.
- `tests/model.rs`: summary, walks, live fields, meshes, errors and a generation change over a real socket.
- `tests/snapshot.rs`: the snapshot routes with a stub renderer: subjects, aims, headers, errors and the full queue.

## Rules

- A connection starts with `hello` (role, signal filter, event patterns, maximum rate). Viewers get the document (bindings, panels, rules) first; catalog additions always precede batches that use their ids.
- The server conflates signals per connection to its rate and fans events out through one bounded `Sink` per connection.
- No authentication yet: the runtime listens on 127.0.0.1 by default. The `hello` token in `docs/architecture.md` (API) is still to do.
- The client must build for wasm32; keep tokio and axum behind the `server` feature in `crates/dt-api/Cargo.toml`.
- `PUT /v1/document` returns 422 when the document's groups do not fit the model; the document then stays as it was. A change to the graph publishes `dt.model.changed`.
- dt-api renders nothing: the render thread lives in `dt-runtime`, which owns the GPU, and takes `Job`s from `ShotQueue`. Keep wgpu and the viewer crates out of dt-api.
- Errors of the model routes are `{"error": {"code", "message"}}` (`ApiError`). Walk pages are built in `spawn_blocking`. Take the model lock before the signal lock, never the other way.

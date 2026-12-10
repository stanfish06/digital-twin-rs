# crates/dt-api

The data-plane protocol and both ends of it: wire types, Arrow IPC signal batches, a WebSocket client with one interface natively and in the browser, and the REST and WebSocket server behind the `server` feature. Read `docs/architecture.md` (API) and record D12 in `docs/design.md`.

## Layout

- `src/wire.rs`: `ClientMsg` and `ServerMsg` (JSON text frames tagged by `type`), `encode_batch` and `decode_batch` (binary frame: opcode 1, u32 stream id, one Arrow IPC stream with `signal_id`, `time_ns`, `quality`, `value`).
- `src/client.rs`: `Connection`: a socket thread over tungstenite natively, `web_sys::WebSocket` in wasm32. `poll` never blocks.
- `src/server.rs`: `Hub` and `serve`: `GET /v1/signals`, `POST /v1/signals:write`, `GET` and `PUT /v1/document`, `GET /v1/stream`.
- `tests/stream.rs`: producer, viewer and monitor over a real socket.

## Rules

- A connection starts with `hello` (role, signal filter, event patterns, maximum rate). Viewers get the document (bindings, panels, rules) first; catalog additions always precede batches that use their ids.
- The server conflates signals per connection to its rate and fans events out through one bounded `Sink` per connection.
- No authentication yet: the runtime listens on 127.0.0.1 by default. The `hello` token in `docs/architecture.md` (API) is still to do.
- The client must build for wasm32; keep tokio and axum behind the `server` feature.

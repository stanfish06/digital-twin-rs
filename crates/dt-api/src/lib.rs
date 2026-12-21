//! The data-plane protocol of `docs/architecture.md` (Data, API): one WebSocket per client with
//! JSON control frames ([`ClientMsg`], [`ServerMsg`]) and binary Arrow IPC signal batches
//! ([`encode_batch`], [`decode_batch`]).
//!
//! [`Connection`] is the client on both targets: a socket thread natively, the browser's
//! WebSocket in wasm32. The server, with the model endpoints of record D33, the snapshot
//! endpoints of record D34 and the physics endpoints of record D35, is behind the `server`
//! feature.

mod client;
mod wire;

#[cfg(feature = "server")]
mod model_api;
#[cfg(feature = "server")]
pub mod physics;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "server")]
pub mod snapshot;

pub use client::{Connection, Incoming};
pub use wire::{BATCH_OPCODE, ClientMsg, Role, ServerMsg, WriteSample, decode_batch, encode_batch};

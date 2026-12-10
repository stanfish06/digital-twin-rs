//! The data-plane protocol of `docs/architecture.md` (Data, API): one WebSocket per client with
//! JSON control frames ([`ClientMsg`], [`ServerMsg`]) and binary Arrow IPC signal batches
//! ([`encode_batch`], [`decode_batch`]).
//!
//! [`Connection`] is the client on both targets: a socket thread natively, the browser's
//! WebSocket in wasm32. The server is behind the `server` feature.

mod client;
mod wire;

#[cfg(feature = "server")]
pub mod server;

pub use client::{Connection, Incoming};
pub use wire::{BATCH_OPCODE, ClientMsg, Role, ServerMsg, WriteSample, decode_batch, encode_batch};

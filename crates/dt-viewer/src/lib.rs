//! The viewer core shared by the `dt-viewer` binary, the browser embedding (`dt-web`) and the
//! runtime's snapshot renderer (`dt-runtime --render`): the twin (signals, document, panels,
//! events), the document-to-UI mapping, the frame and input logic, and natively the preparation of
//! the generated factory for the renderer.

pub mod gpu;
#[cfg(not(target_arch = "wasm32"))]
mod materials;
#[cfg(not(target_arch = "wasm32"))]
mod prepare;
pub mod present;
pub mod scan;
pub mod sim;
pub mod stage;
pub mod twin;

pub use gpu::{Backend, Gpu, Screen, request_device};
#[cfg(not(target_arch = "wasm32"))]
pub use prepare::prepare;
pub use scan::{ScanFolder, ScanManager};
pub use sim::SimManager;
pub use stage::{Button, Meta, Orbit, Sky, Stage, environment, new_ui, overlays, parse_meta};
pub use twin::Twin;

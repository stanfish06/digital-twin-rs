//! The viewer core shared by the `dt-viewer` binary, the browser embedding (`dt-web`) and the
//! runtime's snapshot renderer (`dt-runtime --render`): the twin (signals, document, panels,
//! events), the document-to-UI mapping, the frame and input logic, and natively the preparation of
//! the generated factory for the renderer.

pub mod assets;
pub mod layer;
#[cfg(not(target_arch = "wasm32"))]
mod materials;
#[cfg(not(target_arch = "wasm32"))]
mod prepare;
pub mod present;
pub mod scan;
mod shape;
pub mod sim;
pub mod splat;
pub mod stage;
mod stream;
pub mod twin;

pub use assets::{AssetFolder, Assets};
pub use layer::LayerManager;
#[cfg(not(target_arch = "wasm32"))]
pub use prepare::prepare;
pub use scan::ScanManager;
pub use sim::SimManager;
pub use splat::SplatManager;
pub use stage::{Button, Meta, Orbit, Sky, Stage, environment, overlays, parse_meta, request_device};
pub use twin::Twin;

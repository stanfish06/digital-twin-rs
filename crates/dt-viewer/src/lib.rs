//! The viewer core shared by the `dt-viewer` binary, the browser embedding (`dt-web`) and the
//! runtime's snapshot renderer (`dt-runtime --render`): the twin (signals, document, panels,
//! events), the document-to-UI mapping, the frame and input logic, and natively the preparation of
//! the generated factory for the renderer.

pub mod assets;
pub mod camera;
pub mod gpu;
pub mod layer;
pub mod map;
#[cfg(not(target_arch = "wasm32"))]
mod materials;
#[cfg(not(target_arch = "wasm32"))]
mod prepare;
pub mod present;
pub mod scan;
mod shape;
pub mod show;
pub mod sim;
pub mod splat;
pub mod stage;
mod stream;
pub mod twin;

pub use assets::{AssetFolder, Assets};
pub use camera::{Ease, Flight, Orbit};
pub use gpu::{Backend, Gpu, Screen, request_device};
pub use layer::LayerManager;
pub use map::MapManager;
#[cfg(not(target_arch = "wasm32"))]
pub use prepare::prepare;
pub use scan::ScanManager;
pub use show::{Arrival, Request, Show, Stop, Trail};
pub use sim::SimManager;
pub use splat::SplatManager;
pub use stage::{Button, Meta, Sky, Stage, environment, new_ui, overlays, parse_meta, show_panels};
pub use twin::Twin;

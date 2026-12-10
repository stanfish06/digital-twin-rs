//! The viewer core shared by the `dt-viewer` binary and the browser embedding (`dt-web`): the twin
//! (signals, document, panels, events), the document-to-UI mapping, and the frame and input logic.

pub mod present;
pub mod sim;
pub mod stage;
pub mod twin;

pub use sim::SimManager;
pub use stage::{Button, Meta, Orbit, Sky, Stage, environment, overlays, parse_meta, request_device};
pub use twin::Twin;

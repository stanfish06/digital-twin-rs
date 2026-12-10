//! Data layer: signals in, instance state and UI events out. Builds for native and wasm32.
//!
//! - [`Catalog`] and [`Store`]: dense signal ids and the latest value of each signal, with a
//!   dirty list of what changed since the last frame.
//! - [`Binding`]: the scene-file form of "this signal drives that property of these parts".
//!   [`Bindings::resolve`] turns a binding document into per-signal lists of instances, and
//!   [`Bindings::apply`] writes the dirty signals into an [`InstanceStates`] table.
//! - [`Event`] and [`Sink`]: UI events in CloudEvents attribute names, and the bounded queue
//!   each event consumer reads from.

mod binding;
mod event;
mod signal;
mod state;

pub use binding::{Binding, Bindings, Mapping, PartInfo, Selector, Target, parse_color};
pub use event::{Event, Sink, rfc3339};
pub use signal::{Catalog, Quality, Sample, SignalId, Store};
pub use state::{InstanceState, InstanceStates};

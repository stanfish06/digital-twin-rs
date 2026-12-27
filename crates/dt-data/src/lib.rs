//! Data layer: signals in, instance state and UI events out. Builds for native and wasm32.
//!
//! - [`Catalog`] and [`Store`]: dense signal ids and the latest value of each signal, with a
//!   dirty list of what changed since the last frame.
//! - [`Binding`]: the scene-file form of "this signal drives that property of these parts".
//!   [`Bindings::resolve`] turns a binding document into per-signal lists of instances, and
//!   [`Bindings::apply`] writes the dirty signals into an [`InstanceStates`] table.
//! - [`Event`] and [`Sink`]: UI events in CloudEvents attribute names, and the bounded queue
//!   each event consumer reads from. [`Bus`]: the viewer's event queue with hooks.
//! - [`Motions`]: document motion entries resolved to parts; moves parts and their children.
//! - [`SeeThrough`]: parts that viewers draw see-through, and how much (record D56).
//! - [`Layers`]: shapes that programs draw while the twin runs (record D41).
//! - [`Document`]: bindings, panels and rules; [`Resolver`] fills panel templates from the
//!   store.
//! - [`Model`] and [`Graph`]: parts and groups in a containment graph that external systems
//!   walk (record D33); [`Live`] evaluates bindings and motions for what the walk reports.
//! - [`find`]: search over that graph by words, signal values and distance (record D43).

mod binding;
mod chance;
mod event;
mod find;
mod flow;
mod force;
mod groups;
mod handling;
mod layer;
mod map;
mod model;
mod motion;
mod physics;
mod scan;
mod see_through;
mod shape;
mod signal;
mod sim;
mod splat;
mod state;
mod station;
mod ui;
mod view;

pub use binding::{Binding, Bindings, Mapping, PartInfo, Selector, Target, map_color, parse_color};
pub use chance::{Law, RandomSpec, TimeSpec};
pub use event::{Bus, Emitter, Event, HookId, MAX_DISPATCH, Sink, rfc3339};
pub use find::{Found, Hit, Near, Order, Query, SignalTest, center, find, gap, is_marked, node_box};
pub use flow::{COUNT_SIGNAL, ExitSpec, Flow, SourceSpec, ZoneSpec};
pub use force::{DragSpec, EndNow, ForceNow, ForceSpec, Forces, Frame, PushSpec, SpringEnd, SpringSpec};
pub use groups::GroupKeys;
pub use handling::{HOLD_SIGNAL, HoldNow, HoldSpec, Holds, SlideNow, SlideSpec, Slides, Surfaces};
pub use layer::{Form, LayerChange, Layers, LayersSeen, MAX_PATH, SHAPE_SCHEMA, Shape, Values};
pub use map::{MapArea, MapFrom, MapPlace, MapSpec};
pub use model::{
    Aabb, Fields, Graph, GroupSpec, Key, KeyList, Live, Member, Model, ModelGroup, ModelInput, ModelMesh, ModelPart,
    NodeRecord, PartRecord, Properties, SignalRecord, StateRecord, Subgraph, Totals, rows,
};
pub use motion::{Axis, Drive, DriveSpec, MotionPart, MotionSelect, MotionSpec, Motions, POSE_FIELDS, StepSpec, Wave};
pub use physics::{
    Body as PhysicsBody, BodyKind, BodySpec, CONTACTS_SIGNAL, FORCE_SIGNAL, IgnoreSpec, KindSpec, MAX_IGNORE,
    POSE_SIGNAL, PhysicsSpec, Resolved as PhysicsBodies,
};
pub use scan::{ScanColorSpec, ScanSpec, UpAxis, ramp_stops};
pub use see_through::{SeeThrough, SeeThroughSpec};
pub use shape::{SHAPE_SIGNAL, Shapes, StageSpec, YieldSpec, Yields};
pub use signal::{Catalog, History, Quality, Sample, SignalId, Store, Trend, Trends};
pub use sim::{
    EmitterSpec, ParamValue, ParticleColorBySpec, ParticleStyleSpec, ProbeSpec, SimParamsSpec, SimProvenance,
    SimSolverKind, SimSpec,
};
pub use splat::SplatSpec;
pub use state::{InstanceState, InstanceStates};
pub use station::{
    Condition, FailSpec, Failure, Poses, SensorSpec, Sensors, StationSpec, StationState, StationStep, StationTotals,
    Stations,
};
pub use ui::{
    Action, Align, ArchEdge, BoxSpec, ButtonVariant, Coord, DeviceSpec, DitherSpec, Dock, Document, Finish, GlassKind,
    GlassLook, GlassSpec, Justify, LineSpec, MISSING, MarkerShape, Mode, Node, NumberFormat, Paint, PanelSpec,
    PanelStyle, Place, Preset, Resolver, Rule, SceneSpec, SeriesSpec, ShapeSpec, Subject, SubjectFrom, SurfaceSpec,
    TextSize, VectorLayer, VectorSpec, action_sample, expand, format_value, glob,
};
pub use view::{
    BackTo, CameraSpec, EyeSpec, OrbitSpec, PartRef, PartViewSpec, SceneLink, TransitionSpec, TransitionStyle,
    ViewLink, ViewSpec,
};

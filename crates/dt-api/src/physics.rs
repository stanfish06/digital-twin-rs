//! Rigid-body routes (record D35), served when the runtime simulates the document's `physics`
//! entry:
//!
//! - `GET /v1/physics`: the simulation's status: state, rate, steps and simulation time, bodies
//!   by kind, step times, the number of touching pairs and problems with the entry.
//! - `GET /v1/physics/contacts`: the pairs touching now.
//! - `POST /v1/physics:impulse`: `{"part_id", "impulse": [x, y, z], "point"?: [x, y, z]}` adds
//!   an impulse in N s to a dynamic body, at a world point or its center of mass.
//! - `POST /v1/physics:reset`: `{"part_ids"?: [...]}` puts dynamic bodies (all when absent)
//!   back at rest where the document placed them.
//!
//! Contacts also go out on the event stream as `dt.contact.begin` and `dt.contact.end`, and bodies
//! over their `force_limit` as `dt.force.over` and `dt.force.clear` (record D37). The
//! simulation thread lives in the runtime; it takes `Request`s from `PhysicsLink::commands`
//! between steps and publishes its status and contacts through the link.

use crate::model_api::ApiError;
use crate::server::Hub;
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a command waits for the simulation thread, which takes commands between steps.
const REPLY_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Impulse {
    pub part_id: u64,
    pub impulse: [f32; 3],
    #[serde(default)]
    pub point: Option<[f32; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reset {
    #[serde(default)]
    pub part_ids: Option<Vec<u64>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Impulse(Impulse),
    Reset(Reset),
}

#[derive(Clone, Debug, PartialEq)]
pub enum CommandError {
    /// No body has this part id.
    UnknownBody(u64),
    /// The body is static or kinematic.
    NotDynamic(u64),
    /// The body is out of the line (record D40).
    Out(u64),
    /// The document has no physics entry, or it was refused.
    NotRunning(String),
}

pub struct Request {
    pub command: Command,
    pub reply: tokio::sync::oneshot::Sender<Result<(), CommandError>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct BodyCounts {
    #[serde(rename = "static")]
    pub fixed: usize,
    pub kinematic: usize,
    pub dynamic: usize,
    /// Dynamic bodies not sleeping.
    pub awake: usize,
}

/// Step times in milliseconds over a recent window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct StepTimes {
    pub p50: f32,
    pub p95: f32,
    pub max: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Status {
    /// "starting", "running", or "off" (no physics entry, or it was refused).
    pub state: String,
    pub rate_hz: f32,
    pub steps: u64,
    /// Seconds of simulation time.
    pub sim_time: f64,
    pub bodies: BodyCounts,
    pub step_ms: StepTimes,
    /// Pairs touching now.
    pub contacts: usize,
    /// Why the entry was refused, and entries that select no part.
    pub problems: Vec<String>,
}

/// A body as events and the contact list name it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BodyRef {
    pub part_id: u64,
    pub name: String,
    pub family: String,
    /// Position among the parts of its family (`{n}`).
    pub n: u32,
    /// "static", "kinematic" or "dynamic".
    pub kind: &'static str,
    /// kg, for dynamic bodies: an impulse of `mass * dv` changes the velocity by `dv`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mass: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContactNow {
    pub a: BodyRef,
    pub b: BodyRef,
    /// World point on a's surface at the deepest point, meters.
    pub point: [f32; 3],
    /// Unit normal from a toward b.
    pub normal: [f32; 3],
    /// Penetration in meters; negative is a gap.
    pub depth: f32,
    /// Normal force between them in N; 0 for pairs without a dynamic body.
    pub force: f32,
    /// Simulation time the pair began touching, seconds.
    pub since: f64,
}

#[derive(Default)]
struct Shared {
    status: Status,
    contacts: Vec<ContactNow>,
}

/// The hub's end: commands out, status and contacts in.
pub struct Physics {
    commands: Mutex<Sender<Request>>,
    shared: Arc<Mutex<Shared>>,
}

/// The simulation thread's end.
pub struct PhysicsLink {
    pub commands: Receiver<Request>,
    shared: Arc<Mutex<Shared>>,
}

impl PhysicsLink {
    pub fn publish(&self, status: Status, contacts: Vec<ContactNow>) {
        let mut s = self.shared.lock().expect("physics status lock");
        s.status = status;
        s.contacts = contacts;
    }
}

/// A connected pair: give `Physics` to `Hub::with_physics` and the link to the thread.
pub fn link() -> (Physics, PhysicsLink) {
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = Arc::new(Mutex::new(Shared {
        status: Status {
            state: "starting".into(),
            ..Status::default()
        },
        contacts: Vec::new(),
    }));
    (
        Physics {
            commands: Mutex::new(tx),
            shared: shared.clone(),
        },
        PhysicsLink { commands: rx, shared },
    )
}

fn no_physics() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "NO_PHYSICS",
        "the runtime simulates physics only with a part model (--parts)",
    )
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "BAD_PHYSICS", message)
}

pub(crate) async fn status(State(hub): State<Hub>) -> Response {
    let Some(p) = &hub.physics else {
        return no_physics().into_response();
    };
    let s = p.shared.lock().expect("physics status lock").status.clone();
    Json(s).into_response()
}

pub(crate) async fn contacts(State(hub): State<Hub>) -> Response {
    let Some(p) = &hub.physics else {
        return no_physics().into_response();
    };
    let c = p.shared.lock().expect("physics status lock").contacts.clone();
    Json(serde_json::json!({ "contacts": c })).into_response()
}

async fn send(hub: &Hub, command: Command) -> Result<StatusCode, ApiError> {
    let p = hub.physics.as_ref().ok_or_else(no_physics)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let sent = p
        .commands
        .lock()
        .expect("physics command lock")
        .send(Request { command, reply: tx });
    let gone = || {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "PHYSICS_STOPPED",
            "the simulation thread stopped",
        )
    };
    sent.map_err(|_| gone())?;
    let reply = tokio::time::timeout(REPLY_WAIT, rx)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "PHYSICS_BUSY",
                "the simulation did not answer in 2 s",
            )
        })?
        .map_err(|_| gone())?;
    match reply {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(CommandError::UnknownBody(id)) => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "UNKNOWN_BODY",
            format!("part {id} is not a physics body"),
        )),
        Err(CommandError::NotDynamic(id)) => Err(bad(format!("part {id} is not a dynamic body"))),
        Err(CommandError::Out(id)) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "BODY_OUT",
            format!("part {id} is out of the line: no source has put it in"),
        )),
        Err(CommandError::NotRunning(m)) => Err(ApiError::new(StatusCode::CONFLICT, "PHYSICS_OFF", m)),
    }
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    let body = if body.iter().all(u8::is_ascii_whitespace) {
        b"{}".as_slice()
    } else {
        body
    };
    serde_json::from_slice(body).map_err(|e| bad(e.to_string()))
}

pub(crate) async fn impulse(State(hub): State<Hub>, body: Bytes) -> Response {
    let r = async {
        let i: Impulse = parse(&body)?;
        if !i.impulse.iter().chain(i.point.iter().flatten()).all(|v| v.is_finite()) {
            return Err(bad("impulse and point must be finite"));
        }
        send(&hub, Command::Impulse(i)).await
    };
    match r.await {
        Ok(s) => s.into_response(),
        Err(e) => e.into_response(),
    }
}

pub(crate) async fn reset(State(hub): State<Hub>, body: Bytes) -> Response {
    let r = async {
        let r: Reset = parse(&body)?;
        send(&hub, Command::Reset(r)).await
    };
    match r.await {
        Ok(s) => s.into_response(),
        Err(e) => e.into_response(),
    }
}

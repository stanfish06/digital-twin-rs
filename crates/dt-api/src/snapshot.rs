//! Image snapshots (record D34), served when the runtime renders (`dt-runtime --render`):
//!
//! - `GET /v1/snapshots`: the renderer's status (`starting`, `ready` or `failed`), the named
//!   views with their cameras, and the largest image side.
//! - `POST /v1/snapshots`: renders one PNG with live state. The JSON body picks the subject
//!   (`root`, `depth`: the parts a walk of `/v1/model/nodes` with the same root and depth
//!   lists), the camera (`view`, `fit` or `camera`), the size (`width`, `height`), what
//!   happens to the other parts (`others`: `show`, `fade` or `hide`), `highlight` and
//!   `overlays` (the document's panels and scene marks, and the live layers). Response headers carry the camera used,
//!   the subject's pixel rectangle, the graph generation and the signal epoch.
//!
//! The render thread lives in the runtime, which owns the GPU; it takes `Job`s from a
//! `ShotQueue` one at a time. This module checks requests and resolves subjects to part ids.

use crate::model_api::ApiError;
use crate::server::Hub;
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

/// Largest image side in pixels.
pub const MAX_SIDE: u32 = 4096;
const MIN_SIDE: u32 = 16;
/// Shots that may wait for the render thread; more answer 503 `RENDER_BUSY`.
const QUEUE: usize = 8;
const DEFAULT_SIZE: (u32, u32) = (1280, 720);
/// Default `fit`: from the side the named views look from, 30 degrees above the floor.
const FIT_YAW: f32 = -120.0;
const FIT_PITCH: f32 = 30.0;
const FIT_FOV: f32 = 40.0;
const FIT_MARGIN: f32 = 1.1;

/// Where the camera goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Aim {
    /// A named view of the scene.
    View(String),
    /// Looks at the center of the subject's bounds from `yaw_deg` (from +X towards +Y) and
    /// `pitch_deg` (above the floor), at the distance that fits the bounds' sphere `margin` times.
    Fit {
        yaw_deg: f32,
        pitch_deg: f32,
        fov_y_deg: f32,
        margin: f32,
    },
    Camera(CameraSpec),
}

/// A camera in scene coordinates (Z up, meters).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraSpec {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    #[serde(default = "fit_fov")]
    pub fov_y_deg: f32,
}

fn fit_fov() -> f32 {
    FIT_FOV
}

/// What happens to the parts outside the subject.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Others {
    #[default]
    Show,
    /// Drawn in flat pale grey, so the subject's colors stand out. Not transparent.
    Fade,
    /// Not drawn, and cast no shadows.
    Hide,
}

/// One shot for the render thread.
#[derive(Clone, Debug)]
pub struct Shot {
    /// Part ids of the subject; `None` when the request names no root.
    pub subject: Option<Vec<u64>>,
    pub aim: Aim,
    pub width: u32,
    pub height: u32,
    pub others: Others,
    /// Tint the subject with the highlight color.
    pub highlight: bool,
    /// Draw the document's panels and scene marks.
    pub overlays: bool,
}

/// A rendered shot.
pub struct Image {
    pub png: Vec<u8>,
    /// The camera used, so a later shot can repeat it.
    pub camera: CameraSpec,
    /// Pixel rectangle `[x0, y0, x1, y1]` of the subject parts' boxes on screen, clipped to the
    /// image; `None` without a subject or when it is off screen.
    pub subject_rect: Option<[u32; 4]>,
    /// Signal store epoch the shot's values were copied at, as `epoch` in walk pages.
    pub epoch: u64,
    pub render_ms: f64,
}

pub enum ShotError {
    /// No named view has this name.
    NoView(String),
    /// `fit` with a subject that has no parts.
    EmptySubject,
    Render(String),
}

pub struct Job {
    pub shot: Shot,
    pub reply: tokio::sync::oneshot::Sender<Result<Image, ShotError>>,
}

/// A named view and its camera, as `GET /v1/snapshots` lists it.
#[derive(Clone, Debug, Serialize)]
pub struct ViewInfo {
    pub name: String,
    pub camera: CameraSpec,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Starting,
    Ready,
    Failed(String),
}

/// The hub's end of the renderer: queues jobs and reads the status.
pub struct Snapshots {
    jobs: SyncSender<Job>,
    views: Vec<ViewInfo>,
    status: Arc<Mutex<Status>>,
}

impl Snapshots {
    pub(crate) fn view_names(&self) -> Vec<String> {
        self.views.iter().map(|v| v.name.clone()).collect()
    }
}

/// The render thread's end: takes jobs and reports the status.
pub struct ShotQueue {
    pub jobs: Receiver<Job>,
    status: Arc<Mutex<Status>>,
}

impl ShotQueue {
    pub fn set_status(&self, s: Status) {
        *self.status.lock().expect("snapshot status") = s;
    }
}

/// A queue for a renderer that draws `views`, starting in `Status::Starting`.
pub fn queue(views: Vec<ViewInfo>) -> (Snapshots, ShotQueue) {
    let (tx, rx) = std::sync::mpsc::sync_channel(QUEUE);
    let status = Arc::new(Mutex::new(Status::Starting));
    (
        Snapshots {
            jobs: tx,
            views,
            status: status.clone(),
        },
        ShotQueue { jobs: rx, status },
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    root: Option<String>,
    depth: Option<u32>,
    view: Option<String>,
    fit: Option<FitBody>,
    camera: Option<CameraSpec>,
    width: Option<u32>,
    height: Option<u32>,
    #[serde(default)]
    others: Others,
    #[serde(default)]
    highlight: bool,
    #[serde(default)]
    overlays: bool,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FitBody {
    yaw: Option<f32>,
    pitch: Option<f32>,
    fov_y_deg: Option<f32>,
    margin: Option<f32>,
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "BAD_SNAPSHOT", message)
}

fn no_renderer(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "NO_RENDERER", message)
}

fn check_fov(fov: f32) -> Result<f32, ApiError> {
    if fov.is_finite() && (1.0..=170.0).contains(&fov) {
        Ok(fov)
    } else {
        Err(bad("fov_y_deg must be 1 to 170"))
    }
}

/// The shot a body asks for, without its subject; `first_view` is the default without a root.
fn parse(b: &Body, first_view: Option<&str>) -> Result<Shot, ApiError> {
    let (width, height) = (b.width.unwrap_or(DEFAULT_SIZE.0), b.height.unwrap_or(DEFAULT_SIZE.1));
    if !(MIN_SIDE..=MAX_SIDE).contains(&width) || !(MIN_SIDE..=MAX_SIDE).contains(&height) {
        return Err(bad(format!("width and height must be {MIN_SIDE} to {MAX_SIDE}")));
    }
    if b.root.is_none() && (b.depth.is_some() || b.fit.is_some() || b.highlight || b.others != Others::Show) {
        return Err(bad("depth, fit, highlight and others need a root"));
    }
    let aims = [b.view.is_some(), b.fit.is_some(), b.camera.is_some()];
    if aims.iter().filter(|&&x| x).count() > 1 {
        return Err(bad("give at most one of view, fit and camera"));
    }
    let aim = if let Some(v) = &b.view {
        Aim::View(v.clone())
    } else if let Some(c) = b.camera {
        let finite = c.eye.iter().chain(&c.target).all(|x| x.is_finite());
        if !finite || c.eye == c.target {
            return Err(bad("camera eye and target must be finite and apart"));
        }
        check_fov(c.fov_y_deg)?;
        Aim::Camera(c)
    } else if b.root.is_some() {
        let f = b.fit.unwrap_or_default();
        let pitch_deg = f.pitch.unwrap_or(FIT_PITCH);
        let margin = f.margin.unwrap_or(FIT_MARGIN);
        let yaw_deg = f.yaw.unwrap_or(FIT_YAW);
        if !yaw_deg.is_finite() || !pitch_deg.is_finite() || pitch_deg.abs() > 89.0 {
            return Err(bad("fit yaw must be finite and pitch -89 to 89"));
        }
        if !(0.5..=20.0).contains(&margin) {
            return Err(bad("fit margin must be 0.5 to 20"));
        }
        Aim::Fit {
            yaw_deg,
            pitch_deg,
            fov_y_deg: check_fov(f.fov_y_deg.unwrap_or(FIT_FOV))?,
            margin,
        }
    } else {
        Aim::View(
            first_view
                .ok_or_else(|| bad("the scene has no named views; give a camera"))?
                .to_owned(),
        )
    };
    Ok(Shot {
        subject: None,
        aim,
        width,
        height,
        others: b.others,
        highlight: b.highlight,
        overlays: b.overlays,
    })
}

pub(crate) async fn status(State(hub): State<Hub>) -> Response {
    let Some(s) = &hub.snapshots else {
        return no_renderer("start the runtime with --render").into_response();
    };
    let (status, error) = match &*s.status.lock().expect("snapshot status") {
        Status::Starting => ("starting", None),
        Status::Ready => ("ready", None),
        Status::Failed(e) => ("failed", Some(e.clone())),
    };
    Json(serde_json::json!({
        "status": status,
        "error": error,
        "views": s.views,
        "max_side": MAX_SIDE,
    }))
    .into_response()
}

pub(crate) async fn shoot(State(hub): State<Hub>, body: Bytes) -> Response {
    match render(hub, body).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

async fn render(hub: Hub, body: Bytes) -> Result<Response, ApiError> {
    let snaps = hub
        .snapshots
        .clone()
        .ok_or_else(|| no_renderer("start the runtime with --render"))?;
    if let Status::Failed(e) = &*snaps.status.lock().expect("snapshot status") {
        return Err(no_renderer(format!("the renderer failed to start: {e}")));
    }
    let b: Body = serde_json::from_slice(&body).map_err(|e| bad(e.to_string()))?;
    let mut shot = parse(&b, snaps.views.first().map(|v| v.name.as_str()))?;
    let generation = match (&b.root, &hub.models) {
        (Some(root), Some(models)) => {
            let (models, root, depth) = (models.clone(), root.clone(), b.depth);
            let (generation, parts) = tokio::task::spawn_blocking(move || models.parts_under(&root, depth))
                .await
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", e.to_string()))??;
            shot.subject = Some(parts);
            Some(generation)
        }
        (Some(_), None) => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "NO_MODEL",
                "the runtime has no part model",
            ));
        }
        (None, models) => models.as_ref().map(|m| m.generation()),
    };
    let parts = shot.subject.as_ref().map(Vec::len);
    let (tx, rx) = tokio::sync::oneshot::channel();
    match snaps.jobs.try_send(Job { shot, reply: tx }) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "RENDER_BUSY",
                format!("{QUEUE} shots are already waiting; retry later"),
            ));
        }
        Err(TrySendError::Disconnected(_)) => return Err(no_renderer("the render thread has stopped")),
    }
    let image = rx
        .await
        .map_err(|_| no_renderer("the render thread has stopped"))?
        .map_err(|e| match e {
            ShotError::NoView(v) => {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "BAD_VIEW", format!("no view {v:?}"))
            }
            ShotError::EmptySubject => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "EMPTY_SUBJECT",
                "the subject has no parts to fit; give a view or a camera",
            ),
            ShotError::Render(m) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", m),
        })?;
    let mut headers = vec![
        (header::CONTENT_TYPE, "image/png".to_owned()),
        (header::CACHE_CONTROL, "no-store".to_owned()),
        (
            HeaderName::from_static("x-dt-camera"),
            serde_json::to_string(&image.camera).unwrap_or_default(),
        ),
        (HeaderName::from_static("x-dt-epoch"), image.epoch.to_string()),
        (
            HeaderName::from_static("x-dt-render-ms"),
            format!("{:.1}", image.render_ms),
        ),
    ];
    if let Some(g) = generation {
        headers.push((HeaderName::from_static("x-dt-generation"), format!("{g:016x}")));
    }
    if let Some(n) = parts {
        headers.push((HeaderName::from_static("x-dt-parts"), n.to_string()));
    }
    if let Some([x0, y0, x1, y1]) = image.subject_rect {
        headers.push((HeaderName::from_static("x-dt-subject"), format!("{x0},{y0},{x1},{y1}")));
    }
    let mut response = image.png.into_response();
    for (k, v) in headers {
        if let Ok(v) = HeaderValue::from_str(&v) {
            response.headers_mut().insert(k, v);
        }
    }
    Ok(response)
}

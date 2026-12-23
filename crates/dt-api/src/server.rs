//! REST and WebSocket server holding the signal catalog and store, the document and the
//! event bus.
//!
//! - `GET /v1/signals`: catalog with latest values.
//! - `POST /v1/signals:write`: `{"samples": [{"path", "value", "time_ns"?, "quality"?}]}`.
//! - `GET /v1/document`, `PUT /v1/document`: the document (bindings, panels, rules); a PUT reaches
//!   every viewer.
//! - `/v1/layers`, `/v1/layers/{id}`: shapes drawn while the twin runs (`crate::layers`).
//! - `GET /v1/stream`: the WebSocket data plane (`ClientMsg`, `ServerMsg`, signal batches).
//! - `GET /v1/model`, `/v1/model/nodes`, `/v1/model/meshes`, `/v1/model/meshes/{name}`: the part
//!   model and its containment graph, when the hub has a model (`crate::model_api`).
//! - `POST /v1/model:find`, `/v1/model:read`: search and descriptions for agents (`crate::agent`),
//!   and `/mcp`: the same as MCP tools (`crate::mcp`).
//! - `GET` and `POST /v1/snapshots`: PNG snapshots, when the runtime renders (`crate::snapshot`).
//! - `GET /v1/physics`, `/v1/physics/contacts`, `POST /v1/physics:impulse`, `/v1/physics:reset`:
//!   rigid bodies, when the runtime simulates them (`crate::physics`).
//!
//! Each connection sends signals conflated to its `max_rate_hz`: on every tick it sends the
//! latest value of each signal written since its previous tick. Events fan out through a
//! broadcast channel into one bounded `Sink` per connection, flushed on the same tick.

use crate::agent;
use crate::layers;
use crate::mcp;
use crate::model_api::{self, ApiError, Models};
use crate::physics::{self, Physics};
use crate::snapshot::{self, Snapshots};
use crate::wire::{ClientMsg, Role, ServerMsg, WriteSample, decode_batch, encode_batch};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use dt_data::{
    Catalog, Document, Event, LayerChange, Layers, LayersSeen, Model, Quality, Sample, Shape, SignalId, Sink, Store,
    Trends,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, broadcast, watch};

const EVENT_QUEUE: usize = 1024;

#[derive(Default)]
pub(crate) struct Signals {
    pub(crate) catalog: Catalog,
    pub(crate) store: Store,
    pub(crate) trends: Trends,
}

impl Signals {
    fn write(&mut self, samples: &[Sample]) {
        self.store.write(samples);
        self.trends.record(samples);
    }
}

#[derive(Clone)]
pub struct Hub {
    pub(crate) signals: Arc<Mutex<Signals>>,
    document: watch::Sender<Document>,
    pub(crate) layers: Arc<Mutex<Layers>>,
    events: broadcast::Sender<Event>,
    written: Arc<Notify>,
    pub(crate) models: Option<Arc<Models>>,
    pub(crate) snapshots: Option<Arc<Snapshots>>,
    pub(crate) physics: Option<Arc<Physics>>,
    /// Sequence of the events the hub itself publishes.
    seq: Arc<AtomicU64>,
    /// Held through a whole document update, so the model, the document and the change event
    /// of one PUT never interleave with another's.
    pub(crate) updating: Arc<Mutex<()>>,
}

pub(crate) fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

impl Hub {
    pub fn new(document: Document) -> Self {
        Self {
            signals: Default::default(),
            document: watch::channel(document).0,
            layers: Default::default(),
            events: broadcast::channel(4 * EVENT_QUEUE).0,
            written: Arc::new(Notify::new()),
            models: None,
            snapshots: None,
            physics: None,
            seq: Arc::new(AtomicU64::new(0)),
            updating: Arc::new(Mutex::new(())),
        }
    }

    /// A hub that also serves `model` and its containment graph (record D33). Fails when the
    /// document's groups do not fit the model.
    pub fn with_model(document: Document, model: Model) -> Result<Self, String> {
        let models = Models::new(model, &document)?;
        let mut hub = Self::new(document);
        hub.models = Some(Arc::new(models));
        Ok(hub)
    }

    /// Serves `POST /v1/snapshots` with the renderer at the other end of `snapshots` (record D34).
    pub fn with_snapshots(mut self, snapshots: Snapshots) -> Self {
        self.snapshots = Some(Arc::new(snapshots));
        self
    }

    /// Serves the physics routes with the simulation thread at the other end of `physics`
    /// (record D35).
    pub fn with_physics(mut self, physics: Physics) -> Self {
        self.physics = Some(Arc::new(physics));
        self
    }

    /// The part model, when the hub has one.
    pub fn model(&self) -> Option<Arc<Model>> {
        self.models.as_ref().map(|m| m.model())
    }

    /// Latest value of the signal at `path`.
    pub fn value(&self, path: &str) -> Option<f64> {
        let s = self.signals.lock().expect("signal lock");
        s.catalog.get(path).and_then(|id| s.store.get(id))
    }

    /// Events the hub publishes from now on, for a reader in the same process.
    pub fn subscribe_events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// The document now and its later replacements.
    pub fn subscribe_document(&self) -> watch::Receiver<Document> {
        self.document.subscribe()
    }

    /// Catalog entries from index `catalog_from` on and the samples written after `epoch`: what a
    /// stream connection sends, for a reader in the same process (the runtime's renderer). Pass
    /// the returned `catalog_len` and `epoch` to the next call.
    pub fn changes(&self, catalog_from: usize, epoch: u64) -> Changes {
        let s = self.signals.lock().expect("signal lock");
        Changes {
            added: s
                .catalog
                .entries_from(catalog_from)
                .map(|(i, p)| (i, p.to_owned()))
                .collect(),
            samples: s.store.changed_since(epoch, |_| true),
            catalog_len: s.catalog.len(),
            epoch: s.store.epoch_now(),
        }
    }

    /// Changes a live layer and returns how many shapes it has then (record D41). An error leaves it
    /// as it was. A layer lasts until it is emptied or the process ends.
    pub fn change_layer(&self, change: LayerChange) -> Result<usize, String> {
        self.layers.lock().expect("layer lock").apply(change)
    }

    /// What changed in the live layers since `seen`: what a viewer's connection sends, for a reader
    /// in the same process.
    pub fn layer_changes(&self, seen: &mut LayersSeen) -> Vec<LayerChange> {
        self.layers.lock().expect("layer lock").changes(seen)
    }

    /// Writes samples by path, adding new paths to the catalog.
    pub fn write(&self, samples: &[WriteSample]) {
        let now = now_ns();
        let mut s = self.signals.lock().expect("signal lock");
        let batch: Vec<Sample> = samples
            .iter()
            .map(|w| Sample {
                id: s.catalog.intern(&w.path),
                time_ns: w.time_ns.unwrap_or(now),
                quality: w.quality.map_or(Quality::Good, Quality::from_u8),
                value: w.value,
            })
            .collect();
        s.write(&batch);
        drop(s);
        self.written.notify_waiters();
    }

    fn write_ids(&self, samples: &[Sample]) -> Result<(), String> {
        let mut s = self.signals.lock().expect("signal lock");
        let n = s.catalog.len() as u32;
        if let Some(bad) = samples.iter().find(|x| x.id >= n) {
            return Err(format!("unknown signal id {}", bad.id));
        }
        s.write(samples);
        Ok(())
    }

    pub fn publish(&self, e: Event) {
        // No receivers is fine: nobody is listening.
        let _ = self.events.send(e);
    }

    /// Replaces the document for every viewer. With a model, the document's groups must fit
    /// it, or the document stays as it was; a change to the graph publishes
    /// `dt.model.changed` with the previous and new generations. With a large model this
    /// builds a graph; call it off the async workers.
    pub fn set_document(&self, d: Document) -> Result<(), String> {
        let _updating = self.updating.lock().expect("document update lock");
        if let Some(m) = &self.models
            && let Some((previous, generation)) = m.set_document(&d, true)?
        {
            let data = serde_json::json!({
                "previous": format!("{previous:016x}"),
                "generation": format!("{generation:016x}"),
            });
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            self.publish(Event::now("runtime", seq, "dt.model.changed", data));
        }
        self.document.send_replace(d);
        Ok(())
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/v1/signals", get(list_signals))
            .route("/v1/signals:write", axum::routing::post(write_signals))
            .route("/v1/document", get(get_document).put(put_document))
            .route("/v1/layers", get(layers::list))
            .route("/v1/layers:schema", get(layers::schema))
            .route(
                "/v1/layers/{id}",
                get(layers::read)
                    .put(layers::put)
                    .patch(layers::patch)
                    .delete(layers::delete)
                    .layer(DefaultBodyLimit::max(layers::MAX_BODY)),
            )
            .route("/v1/stream", get(stream))
            .route("/v1/model", get(model_api::summary))
            .route("/v1/model/nodes", get(model_api::nodes))
            .route("/v1/model:find", axum::routing::post(agent::find_nodes))
            .route("/v1/model:read", axum::routing::post(agent::read_nodes))
            .route_service("/mcp", mcp::service(self.clone()))
            .route("/v1/model/meshes", get(model_api::meshes))
            .route("/v1/model/meshes/{name}", get(model_api::mesh))
            .route("/v1/snapshots", get(snapshot::status).post(snapshot::shoot))
            .route("/v1/physics", get(physics::status))
            .route("/v1/physics/contacts", get(physics::contacts))
            .route("/v1/physics:impulse", axum::routing::post(physics::impulse))
            .route("/v1/physics:reset", axum::routing::post(physics::reset))
            .with_state(self)
    }
}

/// What `Hub::changes` returns.
pub struct Changes {
    pub added: Vec<(SignalId, String)>,
    pub samples: Vec<Sample>,
    pub catalog_len: usize,
    pub epoch: u64,
}

/// Serves the API on `addr` until the process ends.
pub async fn serve(addr: std::net::SocketAddr, hub: Hub) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    log::info!("api on http://{}", listener.local_addr()?);
    axum::serve(listener, hub.router()).await
}

async fn list_signals(State(hub): State<Hub>) -> impl IntoResponse {
    let s = hub.signals.lock().expect("signal lock");
    let list: Vec<_> = s
        .catalog
        .entries_from(0)
        .map(|(id, path)| {
            let v = s.store.get(id);
            let smp = v.map(|_| s.store.sample(id));
            serde_json::json!({
                "id": id,
                "path": path,
                "value": v,
                "time_ns": smp.map(|x| x.time_ns),
                "quality": smp.map(|x| x.quality as u8),
            })
        })
        .collect();
    Json(list)
}

#[derive(serde::Deserialize)]
struct WriteBody {
    samples: Vec<WriteSample>,
}

async fn write_signals(State(hub): State<Hub>, Json(body): Json<WriteBody>) -> StatusCode {
    hub.write(&body.samples);
    StatusCode::NO_CONTENT
}

async fn get_document(State(hub): State<Hub>) -> impl IntoResponse {
    Json(hub.document.borrow().clone())
}

async fn put_document(State(hub): State<Hub>, Json(d): Json<Document>) -> Response {
    match tokio::task::spawn_blocking(move || hub.set_document(d)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "BAD_GROUPS", e).into_response(),
        Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", e.to_string()).into_response(),
    }
}

async fn stream(State(hub): State<Hub>, ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(move |socket| async move {
        if let Err(e) = connection(hub, socket).await {
            log::debug!("connection closed: {e}");
        }
    })
}

fn path_matches(filter: &str, path: &str) -> bool {
    match filter.strip_suffix('*') {
        Some(prefix) => path.starts_with(prefix),
        None => filter == path,
    }
}

async fn send_msg(socket: &mut WebSocket, m: &ServerMsg) -> Result<(), String> {
    let text = serde_json::to_string(m).map_err(|e| e.to_string())?;
    socket.send(Message::text(text)).await.map_err(|e| e.to_string())
}

/// One client. Waits for `hello`, sends the starting state, then serves until either side closes.
/// Bytes from which a frame is read on a thread of its own.
const LARGE_FRAME: usize = 64 << 10;

/// Runs work that can take a while when it is `large`, away from the async workers then.
async fn off_worker<T: Send + 'static>(large: bool, work: impl FnOnce() -> T + Send + 'static) -> T {
    if large {
        tokio::task::spawn_blocking(work)
            .await
            .expect("the work does not panic")
    } else {
        work()
    }
}

async fn read_frame(text: axum::extract::ws::Utf8Bytes) -> serde_json::Result<ClientMsg> {
    off_worker(text.len() > LARGE_FRAME, move || serde_json::from_str(&text)).await
}

async fn connection(hub: Hub, mut socket: WebSocket) -> Result<(), String> {
    let hello = loop {
        match socket.recv().await {
            Some(Ok(Message::Text(t))) => break serde_json::from_str::<ClientMsg>(&t).map_err(|e| e.to_string())?,
            Some(Ok(_)) => continue,
            _ => return Err("closed before hello".into()),
        }
    };
    let ClientMsg::Hello {
        role,
        signals: filter,
        events: patterns,
        max_rate_hz,
    } = hello
    else {
        send_msg(
            &mut socket,
            &ServerMsg::Error {
                message: "first frame must be hello".into(),
            },
        )
        .await?;
        return Err("no hello".into());
    };
    let mut document = hub.document.subscribe();
    let mut events = hub.events.subscribe();
    let mut sink = Sink::new(EVENT_QUEUE);
    let mut catalog_sent = 0usize;
    let mut epoch_sent = 0u64;
    let mut layers_sent = LayersSeen::default();
    if role == Role::Viewer {
        let d = document.borrow_and_update().clone();
        send_msg(&mut socket, &ServerMsg::Document { document: Box::new(d) }).await?;
        // Also without any layer, so that a viewer knows when it has them all.
        let changes = hub.layer_changes(&mut layers_sent);
        send_msg(&mut socket, &ServerMsg::Layers { changes }).await?;
    }
    let period = Duration::from_secs_f32(1.0 / max_rate_hz.clamp(0.1, 1000.0));
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => match read_frame(t).await {
                    Ok(ClientMsg::Write { samples }) => hub.write(&samples),
                    Ok(ClientMsg::Event { event }) => hub.publish(event),
                    Ok(ClientMsg::Layer { change }) => {
                        let hub = hub.clone();
                        let large = change.set.iter().map(Shape::elements).sum::<usize>() > LARGE_FRAME / 16;
                        if let Err(message) = off_worker(large, move || hub.change_layer(change)).await {
                            send_msg(&mut socket, &ServerMsg::Error { message }).await?;
                        }
                    }
                    Ok(ClientMsg::Hello { .. }) => {}
                    Err(e) => send_msg(&mut socket, &ServerMsg::Error { message: format!("bad frame: {e}") }).await?,
                },
                Some(Ok(Message::Binary(b))) => {
                    let r = decode_batch(&b).and_then(|s| hub.write_ids(&s));
                    if let Err(e) = r {
                        send_msg(&mut socket, &ServerMsg::Error { message: e }).await?;
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.to_string()),
            },
            r = events.recv() => match r {
                Ok(e) => if patterns.iter().any(|p| e.matches(p)) { sink.push(e) },
                Err(broadcast::error::RecvError::Lagged(n)) => sink.dropped += n,
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
            r = document.changed(), if role == Role::Viewer => {
                if r.is_err() { return Ok(()) }
                let d = document.borrow_and_update().clone();
                send_msg(&mut socket, &ServerMsg::Document { document: Box::new(d) }).await?;
            }
            _ = tick.tick() => {
                while let Some(e) = sink.pop() {
                    send_msg(&mut socket, &ServerMsg::Event { event: e }).await?;
                }
                if role == Role::Viewer {
                    let changes = hub.layer_changes(&mut layers_sent);
                    if !changes.is_empty() {
                        send_msg(&mut socket, &ServerMsg::Layers { changes }).await?;
                    }
                }
                let Some(filter) = &filter else { continue };
                // Catalog additions first, so every id in the batch is known to the client.
                let (added, batch) = {
                    let s = hub.signals.lock().expect("signal lock");
                    let added: Vec<(u32, String)> = s
                        .catalog
                        .entries_from(catalog_sent)
                        .filter(|(_, p)| path_matches(filter, p))
                        .map(|(i, p)| (i, p.to_owned()))
                        .collect();
                    catalog_sent = s.catalog.len();
                    let batch = s.store.changed_since(epoch_sent, |id| s.catalog.path(id).is_some_and(|p| path_matches(filter, p)));
                    epoch_sent = s.store.epoch_now();
                    (added, batch)
                };
                if !added.is_empty() {
                    send_msg(&mut socket, &ServerMsg::Catalog { signals: added }).await?;
                }
                if !batch.is_empty() {
                    socket.send(Message::binary(encode_batch(&batch))).await.map_err(|e| e.to_string())?;
                }
            }
        }
    }
}

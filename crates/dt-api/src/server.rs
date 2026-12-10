//! REST and WebSocket server holding the signal catalog and store, the document and the
//! event bus.
//!
//! - `GET /v1/signals`: catalog with latest values.
//! - `POST /v1/signals:write`: `{"samples": [{"path", "value", "time_ns"?, "quality"?}]}`.
//! - `GET /v1/document`, `PUT /v1/document`: the document (bindings, panels, rules); a PUT reaches
//!   every viewer.
//! - `GET /v1/stream`: the WebSocket data plane (`ClientMsg`, `ServerMsg`, signal batches).
//!
//! Each connection sends signals conflated to its `max_rate_hz`: on every tick it sends the
//! latest value of each signal written since its previous tick. Events fan out through a
//! broadcast channel into one bounded `Sink` per connection, flushed on the same tick.

use crate::wire::{ClientMsg, Role, ServerMsg, WriteSample, decode_batch, encode_batch};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use dt_data::{Catalog, Document, Event, Quality, Sample, Sink, Store};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, broadcast, watch};

const EVENT_QUEUE: usize = 1024;

#[derive(Default)]
struct Signals {
    catalog: Catalog,
    store: Store,
}

#[derive(Clone)]
pub struct Hub {
    signals: Arc<Mutex<Signals>>,
    document: watch::Sender<Document>,
    events: broadcast::Sender<Event>,
    written: Arc<Notify>,
}

fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

impl Hub {
    pub fn new(document: Document) -> Self {
        Self {
            signals: Default::default(),
            document: watch::channel(document).0,
            events: broadcast::channel(4 * EVENT_QUEUE).0,
            written: Arc::new(Notify::new()),
        }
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
        s.store.write(&batch);
        drop(s);
        self.written.notify_waiters();
    }

    fn write_ids(&self, samples: &[Sample]) -> Result<(), String> {
        let mut s = self.signals.lock().expect("signal lock");
        let n = s.catalog.len() as u32;
        if let Some(bad) = samples.iter().find(|x| x.id >= n) {
            return Err(format!("unknown signal id {}", bad.id));
        }
        s.store.write(samples);
        Ok(())
    }

    pub fn publish(&self, e: Event) {
        // No receivers is fine: nobody is listening.
        let _ = self.events.send(e);
    }

    pub fn set_document(&self, d: Document) {
        self.document.send_replace(d);
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/v1/signals", get(list_signals))
            .route("/v1/signals:write", axum::routing::post(write_signals))
            .route("/v1/document", get(get_document).put(put_document))
            .route("/v1/stream", get(stream))
            .with_state(self)
    }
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

async fn put_document(State(hub): State<Hub>, Json(d): Json<Document>) -> StatusCode {
    hub.set_document(d);
    StatusCode::NO_CONTENT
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
    if role == Role::Viewer {
        let d = document.borrow_and_update().clone();
        send_msg(&mut socket, &ServerMsg::Document { document: Box::new(d) }).await?;
    }
    let period = Duration::from_secs_f32(1.0 / max_rate_hz.clamp(0.1, 1000.0));
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<ClientMsg>(&t) {
                    Ok(ClientMsg::Write { samples }) => hub.write(&samples),
                    Ok(ClientMsg::Event { event }) => hub.publish(event),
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

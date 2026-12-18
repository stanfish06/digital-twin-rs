//! End to end over a real socket: a producer writes, a viewer receives the document, catalog and
//! batches and sends an event, a monitor receives the event.
#![cfg(feature = "server")]

use dt_api::server::Hub;
use dt_api::{ClientMsg, Connection, Incoming, Role, ServerMsg, WriteSample};
use dt_data::{Document, Event};
use std::time::{Duration, Instant};

/// A connection plus the frames received but not yet consumed by a `wait_for`.
struct Client {
    conn: Connection,
    unread: Vec<Incoming>,
}

impl Client {
    fn connect(url: &str) -> Self {
        Self {
            conn: Connection::connect(url),
            unread: Vec::new(),
        }
    }

    /// Returns the first frame `pick` accepts; frames before it are discarded, later ones kept.
    fn wait_for<T>(&mut self, mut pick: impl FnMut(&Incoming) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while Instant::now() < end {
            self.unread.extend(self.conn.poll());
            if let Some(k) = self.unread.iter().position(|i| pick(i).is_some()) {
                let hit = pick(&self.unread[k]).expect("matched above");
                seen.clear();
                self.unread.drain(..=k);
                return hit;
            }
            seen.extend(self.unread.drain(..).map(|i| format!("{i:?}")));
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out; saw {seen:?}");
    }
}

#[test]
fn producer_to_viewer_to_monitor() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let document: Document = serde_json::from_str(
        r##"{"bindings": [{"select": {"family": "motor"}, "source": "motors/{n}/temp",
              "map": {"thresholds": [[60, "#00FF00"]], "else": "#FF0000"}, "target": "color"}],
             "panels": [{"id": "motor", "title": "Motor {n}",
              "rows": [{"label": "Temp", "signal": "motors/{n}/temp"}]}],
             "rules": [{"on": "dt.part.click", "select": {"family": "motor"}, "do": [{"open": "motor"}]}]}"##,
    )
    .unwrap();
    let hub = Hub::new(document.clone());
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let addr = listener.local_addr().unwrap();
    let router = hub.clone().router();
    rt.spawn(async move { axum::serve(listener, router).await });
    let url = format!("ws://{addr}/v1/stream");

    let mut viewer = Client::connect(&url);
    viewer.conn.send(&ClientMsg::Hello {
        role: Role::Viewer,
        signals: Some("motors/*".into()),
        events: vec![],
        max_rate_hz: 100.0,
    });
    let got = viewer.wait_for(|i| match i {
        Incoming::Control(ServerMsg::Document { document }) => Some(*document.clone()),
        _ => None,
    });
    assert_eq!(got, document, "viewer receives the document first");

    let mut monitor = Client::connect(&url);
    monitor.conn.send(&ClientMsg::Hello {
        role: Role::Monitor,
        signals: None,
        events: vec!["dt.part.*".into()],
        max_rate_hz: 100.0,
    });
    let producer = Client::connect(&url);
    producer.conn.send(&ClientMsg::Hello {
        role: Role::Producer,
        signals: None,
        events: vec![],
        max_rate_hz: 100.0,
    });
    producer.conn.send(&ClientMsg::Write {
        samples: vec![
            WriteSample {
                path: "motors/0/temp".into(),
                value: 72.5,
                time_ns: Some(10),
                quality: None,
            },
            WriteSample {
                path: "other/x".into(),
                value: 1.0,
                time_ns: None,
                quality: None,
            },
        ],
    });
    let catalog = viewer.wait_for(|i| match i {
        Incoming::Control(ServerMsg::Catalog { signals }) => Some(signals.clone()),
        _ => None,
    });
    assert_eq!(
        catalog,
        vec![(0, "motors/0/temp".to_string())],
        "the filter hides other/x"
    );
    let batch = viewer.wait_for(|i| match i {
        Incoming::Batch(b) => Some(b.clone()),
        _ => None,
    });
    assert_eq!((batch[0].id, batch[0].time_ns, batch[0].value), (0, 10, 72.5));

    // Monitors may connect after the event is sent; give the subscription a moment first.
    std::thread::sleep(Duration::from_millis(100));
    let ev = Event::now("viewer", 1, "dt.part.click", serde_json::json!({"part_id": 42}));
    viewer.conn.send(&ClientMsg::Event { event: ev.clone() });
    viewer.conn.send(&ClientMsg::Event {
        event: Event::now("viewer", 2, "dt.camera.move", serde_json::json!({})),
    });
    let got = monitor.wait_for(|i| match i {
        Incoming::Control(ServerMsg::Event { event }) => Some(event.clone()),
        _ => None,
    });
    assert_eq!(
        got, ev,
        "monitor gets the click, not the camera move it did not subscribe to"
    );
    rt.block_on(async { hub.set_document(Document::default()).unwrap() });
    let got = viewer.wait_for(|i| match i {
        Incoming::Control(ServerMsg::Document { document }) => Some(*document.clone()),
        _ => None,
    });
    assert!(got.panels.is_empty(), "a document update reaches the viewer");
}

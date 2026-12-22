//! The live layers over a real socket: REST changes, a viewer that joins late, changes from a
//! producer's stream, and refused shapes.
#![cfg(feature = "server")]

use dt_api::server::Hub;
use dt_api::{ClientMsg, Connection, Incoming, Role, ServerMsg};
use dt_data::{Document, LayerChange, Layers, Shape};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

fn http(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let head = "Host: test\r\nConnection: close\r\nContent-Type: application/json";
    write!(
        s,
        "{method} {path} HTTP/1.1\r\n{head}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// Applies what a viewer receives until `done` holds.
fn follow(viewer: &Connection, layers: &mut Layers, done: impl Fn(&Layers) -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done(layers) {
        assert!(Instant::now() < end, "timed out with {layers:?}");
        for i in viewer.poll() {
            if let Incoming::Control(ServerMsg::Layers { changes }) = i {
                changes.into_iter().for_each(|c| assert!(layers.follow(c).is_ok()));
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn join(addr: SocketAddr, role: Role) -> Connection {
    let c = Connection::connect(&format!("ws://{addr}/v1/stream"));
    c.send(&ClientMsg::Hello {
        role,
        signals: None,
        events: vec![],
        max_rate_hz: 200.0,
    });
    c
}

fn ids(l: &Layers, layer: &str) -> Vec<String> {
    l.shapes(layer)
        .map_or(Vec::new(), |s| s.map(|s| s.id.clone()).collect())
}

#[test]
fn changes_reach_viewers_and_bad_shapes_do_not() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let hub = Hub::new(Document::default());
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let addr = listener.local_addr().unwrap();
    let router = hub.clone().router();
    rt.spawn(async move { axum::serve(listener, router).await });
    let ball = |id: &str, r: f64| json!({ "id": id, "form": { "sphere": { "radius": r } }, "color": "#0072BD" });

    let (s, schema) = http(addr, "GET", "/v1/layers:schema", "");
    assert_eq!((s, &schema["title"]), (200, &json!("Shape")));
    assert_eq!(http(addr, "GET", "/v1/layers/plan", "").0, 404);
    let all = json!({ "shapes": [ball("a", 1.0), ball("b", 1.0)] }).to_string();
    let (s, r) = http(addr, "PUT", "/v1/layers/plan", &all);
    assert_eq!((s, r), (200, json!({ "id": "plan", "shapes": 2 })));

    // A viewer that joins now gets what is there, then each change.
    let viewer = join(addr, Role::Viewer);
    let mut seen = Layers::default();
    follow(&viewer, &mut seen, |l| ids(l, "plan") == ["a", "b"]);
    let patch = json!({ "set": [ball("b", 2.0), ball("c", 0.4)], "remove": ["a"] }).to_string();
    assert_eq!(http(addr, "PATCH", "/v1/layers/plan", &patch).0, 200);
    follow(&viewer, &mut seen, |l| ids(l, "plan") == ["b", "c"]);
    let (_, read) = http(addr, "GET", "/v1/layers/plan", "");
    let sent: Vec<Shape> = seen.shapes("plan").unwrap().cloned().collect();
    assert_eq!(
        serde_json::from_value::<Vec<Shape>>(read["shapes"].clone()).unwrap(),
        sent
    );
    // Numbers come back as they were sent.
    assert_eq!(read["shapes"][1]["form"], json!({ "sphere": { "radius": 0.4 } }));
    // What GET returns can be PUT back.
    assert_eq!(http(addr, "PUT", "/v1/layers/copy", &read.to_string()).0, 200);

    // A refused change names the shape and leaves the layer alone.
    let bad = json!({ "set": [ball("d", 1.0), { "id": "e", "form": { "sphere": { "radius": 0.0 } } }] }).to_string();
    let (s, e) = http(addr, "PATCH", "/v1/layers/plan", &bad);
    let message = e["error"]["message"].as_str().unwrap();
    assert!(
        s == 422 && e["error"]["code"] == "BAD_LAYER" && message.contains("\"e\": radius"),
        "{s} {e}"
    );
    assert_eq!(http(addr, "PATCH", "/v1/layers/plan", "{").0, 400);
    assert_eq!(
        http(addr, "GET", "/v1/layers", "").1["layers"][1],
        json!({ "id": "plan", "shapes": 2 })
    );

    // The stream takes the same changes, and answers refused ones.
    let agent = join(addr, Role::Producer);
    let set = vec![serde_json::from_value(ball("moving", 1.0)).unwrap()];
    let change = LayerChange {
        layer: "live".into(),
        set,
        ..Default::default()
    };
    agent.send(&ClientMsg::Layer { change: change.clone() });
    follow(&viewer, &mut seen, |l| ids(l, "live") == ["moving"]);
    let layer = "no/slash".into();
    agent.send(&ClientMsg::Layer {
        change: LayerChange { layer, ..change },
    });
    let end = Instant::now() + Duration::from_secs(5);
    let refused =
        |i: &Incoming| matches!(i, Incoming::Control(ServerMsg::Error { message }) if message.contains("no/slash"));
    while !agent.poll().iter().any(refused) {
        assert!(Instant::now() < end, "no answer to a refused change");
        std::thread::sleep(Duration::from_millis(5));
    }

    // The error of the stream names the shape too.
    let text =
        json!({ "type": "layer", "change": { "layer": "l", "set": [{ "id": "odd", "form": { "sphere": {} } }] } });
    let e = serde_json::from_value::<ClientMsg>(text).unwrap_err().to_string();
    assert!(e.contains("shape \"odd\"") && e.contains("radius"), "{e}");

    // All shapes of a full twin reach a viewer in one frame, which is larger than sockets take by default.
    let corner = |i: usize| [0.123_456 + (i % 9_000) as f32, 1_234.567_8, -4_321.098];
    let vertices: Vec<[f32; 3]> = (0..40_000).map(corner).collect();
    let triangles: Vec<[u32; 3]> = (0..39_998).map(|i| [i, i + 1, i + 2]).collect();
    let mesh: Shape = serde_json::from_value(
        json!({ "id": "m", "form": { "mesh": { "vertices": vertices, "triangles": triangles } } }),
    )
    .unwrap();
    for i in 0..10 {
        let change = LayerChange {
            layer: format!("mesh-{i}"),
            set: vec![mesh.clone()],
            ..Default::default()
        };
        assert_eq!(hub.change_layer(change), Ok(1));
    }
    let late = join(addr, Role::Viewer);
    follow(&late, &mut Layers::default(), |l| l.shapes("mesh-9").is_some());

    assert_eq!(http(addr, "DELETE", "/v1/layers/plan", "").0, 204);
    follow(&viewer, &mut seen, |l| {
        l.shapes("plan").is_none() && l.shapes("copy").is_some()
    });
}

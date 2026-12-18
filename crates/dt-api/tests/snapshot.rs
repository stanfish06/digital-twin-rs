//! The snapshot endpoints over a real socket with a stub renderer in place of the GPU thread:
//! status, request checks, subjects resolved to part ids, response headers, errors and the
//! bounded queue.
#![cfg(feature = "server")]

use dt_api::server::Hub;
use dt_api::snapshot::{Aim, CameraSpec, Image, Others, Shot, ShotError, Status, ViewInfo, queue};
use dt_data::{Document, ModelGroup, ModelInput, ModelMesh, ModelPart, Properties};
use glam::Affine3A;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

/// cell/0 holds a base carrying a link; cell/1 holds a lone part; hall holds both cells.
fn model() -> ModelInput {
    let cube = ModelMesh {
        name: "box_1".into(),
        family: "box".into(),
        positions: (0..8u32)
            .map(|k| [(k & 1) as f32, (k >> 1 & 1) as f32, (k >> 2 & 1) as f32])
            .collect(),
        normals: vec![[0.0, 0.0, 1.0]; 8],
        indices: vec![0, 1, 3, 0, 3, 2],
    };
    let part = |part_id: u64, mount: Option<u32>| ModelPart {
        part_id,
        name: format!("part {part_id}"),
        mesh: 0,
        mount,
        transform: Affine3A::IDENTITY,
        properties: 0,
    };
    let g = |key: &str, groups: Vec<u32>, parts: Vec<u32>| ModelGroup {
        key: key.into(),
        name: key.into(),
        properties: Properties::new(),
        groups,
        parts,
    };
    ModelInput {
        meshes: vec![cube],
        parts: vec![part(10, None), part(11, Some(0)), part(20, None)],
        groups: vec![
            g("hall", vec![1, 2], vec![]),
            g("cell/0", vec![], vec![0]),
            g("cell/1", vec![], vec![2]),
        ],
        property_sets: vec![Properties::new()],
    }
}

/// One HTTP/1.1 request; returns the status, the lower-cased headers and the body.
fn http(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").expect("header end");
    let head = String::from_utf8_lossy(&out[..split]).to_string();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    (status, headers, out[split + 4..].to_vec())
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn post(addr: SocketAddr, body: &str) -> (u16, Vec<(String, String)>, Value) {
    let (s, h, b) = http(addr, "POST", "/v1/snapshots", body);
    let v = serde_json::from_slice(&b).unwrap_or(Value::Null);
    (s, h, v)
}

fn serve(hub: Hub) -> (tokio::runtime::Runtime, SocketAddr) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let addr = listener.local_addr().unwrap();
    let router = hub.router();
    rt.spawn(async move { axum::serve(listener, router).await });
    (rt, addr)
}

fn views() -> Vec<ViewInfo> {
    vec![ViewInfo {
        name: "front".into(),
        camera: CameraSpec {
            eye: [0.0, -5.0, 2.0],
            target: [0.0, 0.0, 0.0],
            fov_y_deg: 50.0,
        },
    }]
}

#[test]
fn snapshots_resolve_subjects_check_requests_and_report_headers() {
    let (snapshots, shots) = queue(views());
    let hub = Hub::with_model(Document::default(), dt_data::Model::new(model()).unwrap())
        .unwrap()
        .with_snapshots(snapshots);
    let (_rt, addr) = serve(hub);

    let (s, _, b) = http(addr, "GET", "/v1/snapshots", "");
    let status: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!((s, &status["status"]), (200, &json!("starting")));
    assert_eq!(status["views"][0]["name"], "front");

    // The stub renderer passes each shot to the test and answers like the GPU thread would.
    let (seen_tx, seen) = mpsc::channel::<Shot>();
    let (gate_tx, gate) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        shots.set_status(Status::Ready);
        while let Ok(job) = shots.jobs.recv() {
            let _ = gate.recv();
            let shot = job.shot;
            let reply = match (&shot.aim, shot.subject.as_deref()) {
                (Aim::View(v), _) if v != "front" => Err(ShotError::NoView(v.clone())),
                (Aim::Fit { .. }, Some([])) => Err(ShotError::EmptySubject),
                _ => Ok(Image {
                    png: b"\x89PNG stub".to_vec(),
                    camera: CameraSpec {
                        eye: [1.0, 2.0, 3.0],
                        target: [0.0, 0.0, 0.0],
                        fov_y_deg: 40.0,
                    },
                    subject_rect: shot.subject.as_ref().map(|_| [10, 20, 30, 40]),
                    epoch: 7,
                    render_ms: 1.5,
                }),
            };
            let _ = seen_tx.send(shot);
            let _ = job.reply.send(reply);
        }
    });
    // Each shot that reaches the renderer takes one token from the gate.
    let open = |n: usize| {
        for _ in 0..n {
            gate_tx.send(()).unwrap();
        }
    };
    let shoot = |body: &str| {
        open(1);
        post(addr, body)
    };

    // A subsystem: the parts a walk of cell/0 lists, fitted with the defaults.
    let (s, h, _) = shoot(r#"{"root": "cell/0"}"#);
    assert_eq!(s, 200);
    assert_eq!(header(&h, "content-type"), Some("image/png"));
    assert_eq!(header(&h, "x-dt-parts"), Some("2"));
    assert_eq!(header(&h, "x-dt-subject"), Some("10,20,30,40"));
    assert_eq!(header(&h, "x-dt-epoch"), Some("7"));
    assert_eq!(header(&h, "x-dt-generation").map(str::len), Some(16));
    let camera: Value = serde_json::from_str(header(&h, "x-dt-camera").unwrap()).unwrap();
    assert_eq!(
        camera,
        json!({"eye": [1.0, 2.0, 3.0], "target": [0.0, 0.0, 0.0], "fov_y_deg": 40.0})
    );
    let shot = seen.recv().unwrap();
    let mut subject = shot.subject.clone().unwrap();
    subject.sort_unstable();
    assert_eq!(subject, [10, 11]);
    assert_eq!(
        (shot.width, shot.height, shot.others, shot.highlight, shot.overlays),
        (1280, 720, Others::Show, false, false)
    );
    assert_eq!(
        shot.aim,
        Aim::Fit {
            yaw_deg: -120.0,
            pitch_deg: 30.0,
            fov_y_deg: 40.0,
            margin: 1.1
        }
    );

    // A depth cut follows the walk: cell/0 at depth 1 holds the base but not the link on it.
    let (s, h, _) = shoot(r#"{"root": "cell/0", "depth": 1, "others": "hide", "highlight": true, "fit": {"yaw": 10}}"#);
    assert_eq!((s, header(&h, "x-dt-parts")), (200, Some("1")));
    let shot = seen.recv().unwrap();
    assert_eq!(
        (shot.subject.as_deref(), shot.others, shot.highlight),
        (Some(&[10u64][..]), Others::Hide, true)
    );
    assert!(matches!(
        shot.aim,
        Aim::Fit {
            yaw_deg: 10.0,
            pitch_deg: 30.0,
            ..
        }
    ));

    // No root: the first named view, no subject, no subject headers.
    let (s, h, _) = shoot(r#"{"width": 64, "height": 32, "overlays": true}"#);
    assert_eq!(
        (s, header(&h, "x-dt-parts"), header(&h, "x-dt-subject")),
        (200, None, None)
    );
    let shot = seen.recv().unwrap();
    assert_eq!(
        (shot.aim, shot.subject, shot.width, shot.height, shot.overlays),
        (Aim::View("front".into()), None, 64, 32, true)
    );

    // A camera is passed through.
    let (s, _, _) = shoot(r#"{"root": "hall", "others": "fade", "camera": {"eye": [5, 5, 5], "target": [0, 0, 0]}}"#);
    assert_eq!(s, 200);
    let shot = seen.recv().unwrap();
    assert_eq!(shot.subject.map(|s| s.len()), Some(3));
    assert_eq!(
        shot.aim,
        Aim::Camera(CameraSpec {
            eye: [5.0, 5.0, 5.0],
            target: [0.0, 0.0, 0.0],
            fov_y_deg: 40.0
        })
    );

    // Errors: checked here, or by the renderer (those reach it and take a token).
    for (body, status, code) in [
        ("{", 422, "BAD_SNAPSHOT"),
        (r#"{"colour": "red"}"#, 422, "BAD_SNAPSHOT"),
        (r#"{"root": "nope"}"#, 404, "NO_NODE"),
        (r#"{"width": 8}"#, 422, "BAD_SNAPSHOT"),
        (r#"{"fit": {}}"#, 422, "BAD_SNAPSHOT"),
        (r#"{"others": "hide"}"#, 422, "BAD_SNAPSHOT"),
        (r#"{"root": "hall", "fit": {"pitch": 95}}"#, 422, "BAD_SNAPSHOT"),
        (
            r#"{"view": "front", "camera": {"eye": [1, 1, 1], "target": [0, 0, 0]}}"#,
            422,
            "BAD_SNAPSHOT",
        ),
        (
            r#"{"camera": {"eye": [1, 1, 1], "target": [1, 1, 1]}}"#,
            422,
            "BAD_SNAPSHOT",
        ),
        (r#"{"view": "back"}"#, 422, "BAD_VIEW"),
        (r#"{"root": "hall", "depth": 0}"#, 422, "EMPTY_SUBJECT"),
    ] {
        let (s, _, v) = if matches!(code, "BAD_VIEW" | "EMPTY_SUBJECT") {
            shoot(body)
        } else {
            post(addr, body)
        };
        assert_eq!((s, v["error"]["code"].as_str()), (status, Some(code)), "{body}: {v}");
    }
    while seen.try_recv().is_ok() {}

    // The queue holds a bounded number of shots: with the renderer stalled on the gate, the
    // overflow answers 503 RENDER_BUSY at once and the rest render once it opens.
    let requests: Vec<_> = (0..12)
        .map(|_| std::thread::spawn(move || post(addr, r#"{"view": "front"}"#).0))
        .collect();
    std::thread::sleep(Duration::from_millis(500));
    open(12);
    let codes: Vec<u16> = requests.into_iter().map(|t| t.join().unwrap()).collect();
    let busy = codes.iter().filter(|&&c| c == 503).count();
    assert!(busy >= 1 && codes.iter().all(|&c| c == 200 || c == 503), "{codes:?}");
}

#[test]
fn snapshots_need_a_renderer() {
    let (_rt, addr) = serve(Hub::new(Document::default()));
    let (s, _, v) = post(addr, r#"{"view": "front"}"#);
    assert_eq!((s, v["error"]["code"].as_str()), (503, Some("NO_RENDERER")));

    let (snapshots, shots) = queue(views());
    shots.set_status(Status::Failed("no GPU adapter".into()));
    let (_rt, addr) = serve(Hub::new(Document::default()).with_snapshots(snapshots));
    let (s, _, v) = post(addr, r#"{"view": "front"}"#);
    assert_eq!((s, v["error"]["code"].as_str()), (503, Some("NO_RENDERER")));
    assert!(
        v["error"]["message"].as_str().unwrap().contains("no GPU adapter"),
        "{v}"
    );
    let (s, _, b) = http(addr, "GET", "/v1/snapshots", "");
    let status: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(
        (s, &status["status"], &status["error"]),
        (200, &json!("failed"), &json!("no GPU adapter"))
    );
}

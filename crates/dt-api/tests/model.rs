//! The model endpoints over a real socket: summary, paged walks of the whole twin and of a
//! subsystem, live fields, meshes, errors, and a document change that keeps old cursors valid.
#![cfg(feature = "server")]

use dt_api::server::Hub;
use dt_api::{ClientMsg, Connection, Incoming, Role, ServerMsg, WriteSample};
use dt_data::{Document, ModelGroup, ModelInput, ModelMesh, ModelPart, Properties};
use glam::{Affine3A, Vec3};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

fn cube(name: &str, family: &str) -> ModelMesh {
    let mut positions = Vec::new();
    for k in 0..8u32 {
        positions.push([(k & 1) as f32, (k >> 1 & 1) as f32, (k >> 2 & 1) as f32]);
    }
    ModelMesh {
        name: name.into(),
        family: family.into(),
        normals: vec![[0.0, 0.0, 1.0]; 8],
        positions,
        indices: vec![0, 1, 3, 0, 3, 2, 4, 5, 7, 4, 7, 6],
    }
}

/// hall -> line/0 (cell/0, cell/1) and zone/0 (cell/1, cell/2); each cell holds a robot base
/// that carries a link; cell/1 is shared by the line and the zone.
fn model() -> ModelInput {
    let mut parts = Vec::new();
    for c in 0..3u32 {
        let x = c as f32 * 4.0;
        parts.push(ModelPart {
            part_id: 100 + c as u64 * 2,
            name: format!("Cell {c} robot base 1"),
            mesh: 0,
            mount: None,
            transform: Affine3A::from_translation(Vec3::new(x, 0.0, 0.0)),
            properties: 0,
        });
        parts.push(ModelPart {
            part_id: 101 + c as u64 * 2,
            name: format!("Cell {c} robot link 1"),
            mesh: 1,
            mount: Some(c * 2),
            transform: Affine3A::from_translation(Vec3::new(x, 0.0, 1.0)),
            properties: 1,
        });
    }
    let g = |key: &str, groups: Vec<u32>, parts: Vec<u32>| ModelGroup {
        key: key.into(),
        name: key.into(),
        properties: Properties::new(),
        groups,
        parts,
    };
    let props = |t: &str| {
        let mut p = Properties::new();
        p.insert("type".into(), t.into());
        p
    };
    ModelInput {
        meshes: vec![cube("robotbase_1", "robotbase"), cube("robot_link_1", "robot")],
        parts,
        groups: vec![
            g("hall", vec![1, 2], vec![]),
            g("line/0", vec![3, 4], vec![]),
            g("zone/0", vec![4, 5], vec![]),
            g("cell/0", vec![], vec![0]),
            g("cell/1", vec![], vec![2]),
            g("cell/2", vec![], vec![4]),
        ],
        property_sets: vec![props("robot base"), props("robot link")],
    }
}

const DOCUMENT: &str = r#"{"motions": [{"id": "j1", "select": {"family": "robot"},
    "motion": [{"rotate": "z", "angle": {"signal": "robot/{n}/j1"}}], "smooth": 0}]}"#;

/// One HTTP/1.1 request; returns the status and the body.
fn http(addr: SocketAddr, method: &str, path: &str, body: Option<&str>) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let body = body.unwrap_or("");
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
    let mut rest = out[split + 4..].to_vec();
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut plain = Vec::new();
        loop {
            let eol = rest.windows(2).position(|w| w == b"\r\n").unwrap();
            let n = usize::from_str_radix(std::str::from_utf8(&rest[..eol]).unwrap().trim(), 16).unwrap();
            if n == 0 {
                break;
            }
            plain.extend_from_slice(&rest[eol + 2..eol + 2 + n]);
            rest.drain(..eol + 2 + n + 2);
        }
        rest = plain;
    }
    (status, rest)
}

fn get(addr: SocketAddr, path: &str) -> (u16, Value) {
    let (s, b) = http(addr, "GET", path, None);
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// Every node of a walk, following each page's `next` cursor alone; returns the nodes and the
/// generation of each page.
fn walk(addr: SocketAddr, first: &str) -> (Vec<Value>, Vec<String>) {
    let (mut nodes, mut gens) = (Vec::new(), Vec::new());
    let (s, mut page) = get(addr, first);
    assert_eq!(s, 200, "{page}");
    loop {
        nodes.extend(page["nodes"].as_array().unwrap().iter().cloned());
        gens.push(page["generation"].as_str().unwrap().to_owned());
        let Some(next) = page["next"].as_str() else { break };
        let (s, p) = get(addr, &format!("/v1/model/nodes?cursor={next}"));
        assert_eq!(s, 200, "{p}");
        page = p;
    }
    (nodes, gens)
}

fn keys(nodes: &[Value]) -> Vec<String> {
    nodes.iter().map(|n| n["key"].as_str().unwrap().to_owned()).collect()
}

/// Each node once, and every container in the walk listed before the nodes it contains.
fn assert_walk_order(nodes: &[Value]) {
    let all: HashSet<&str> = nodes.iter().map(|n| n["key"].as_str().unwrap()).collect();
    let mut seen = HashSet::new();
    for n in nodes {
        for c in n["containers"].as_array().unwrap().iter().filter_map(Value::as_str) {
            assert!(!all.contains(c) || seen.contains(c), "{c} after {}", n["key"]);
        }
        assert!(seen.insert(n["key"].as_str().unwrap().to_owned()), "{} twice", n["key"]);
    }
}

#[test]
fn model_walks_live_fields_meshes_and_generations() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let document: Document = serde_json::from_str(DOCUMENT).unwrap();
    let model = dt_data::Model::new(model()).unwrap();
    let hub = Hub::with_model(document.clone(), model).unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let addr = listener.local_addr().unwrap();
    let router = hub.clone().router();
    rt.spawn(async move { axum::serve(listener, router).await });

    let (s, summary) = get(addr, "/v1/model");
    assert_eq!(s, 200);
    assert_eq!(
        summary["totals"],
        json!({"nodes": 12, "parts": 6, "groups": 6, "triangles": 24})
    );
    assert_eq!(summary["roots"], json!(["hall"]));
    assert_eq!(summary["loose_parts"], 0);
    let generation = summary["generation"].as_str().unwrap().to_owned();

    // The whole twin, two nodes a page: every node once, containers first.
    let (all, gens) = walk(addr, "/v1/model/nodes?limit=2");
    assert_eq!(all.len(), 12);
    assert_eq!(gens.len(), 6);
    assert!(gens.iter().all(|g| *g == generation));
    assert_walk_order(&all);
    let shared = all.iter().find(|n| n["key"] == "cell/1").unwrap();
    assert_eq!(shared["containers"], json!(["line/0", "zone/0"]));
    let link = all.iter().find(|n| n["key"] == "part/103").unwrap();
    assert_eq!(link["mount"], "part/102");
    assert_eq!(link["family"], "robot");
    assert_eq!(link["n"], 1);
    assert_eq!(link["properties"], json!({"type": "robot link"}));
    assert!(link.get("pose").is_none(), "optional fields stay off by default");

    // A subsystem with a depth cut, then in full.
    let (line, _) = walk(addr, "/v1/model/nodes?root=line/0&depth=2&limit=3");
    assert_eq!(keys(&line), ["line/0", "cell/0", "cell/1", "part/100", "part/102"]);
    assert_eq!(
        line.iter().map(|n| n["depth"].as_u64().unwrap()).collect::<Vec<_>>(),
        [0, 1, 1, 2, 2]
    );
    let (_, page) = get(addr, "/v1/model/nodes?root=line/0");
    assert_eq!(
        page["totals"],
        json!({"nodes": 7, "parts": 4, "groups": 3, "triangles": 16})
    );
    assert_walk_order(page["nodes"].as_array().unwrap());
    let ext = page["nodes"][0]["extent"].clone();
    assert_eq!(ext, json!([0.0, 0.0, 0.0, 5.0, 1.0, 2.0]));

    // The cursor keeps the fields: every part of a two-node-a-page walk has its rest transform,
    // and a limit given with the cursor replaces the cursor's.
    let (paged, _) = walk(addr, "/v1/model/nodes?root=line/0&fields=rest&limit=2");
    assert_eq!(paged.len(), 7);
    assert!(
        paged
            .iter()
            .filter(|n| n["kind"] == "part")
            .all(|n| n["rest"].is_array())
    );
    let (_, p) = get(addr, "/v1/model/nodes?limit=1");
    let (_, p) = get(
        addr,
        &format!("/v1/model/nodes?cursor={}&limit=5", p["next"].as_str().unwrap()),
    );
    assert_eq!(p["nodes"].as_array().unwrap().len(), 5);

    // Live fields: a joint signal turns the link of robot 1.
    hub.write(&[WriteSample {
        path: "robot/1/j1".into(),
        value: 90.0,
        time_ns: Some(5),
        quality: None,
    }]);
    let (s, page) = get(addr, "/v1/model/nodes?root=part/103&fields=rest,pose,signals,state");
    assert_eq!(s, 200, "{page}");
    let n = &page["nodes"][0];
    assert_eq!(n["signals"][0]["path"], "robot/1/j1");
    assert_eq!(n["signals"][0]["via"], "motion:j1");
    assert_eq!(n["signals"][0]["value"], 90.0);
    assert!(
        (n["pose"][4].as_f64().unwrap() - 1.0).abs() < 1e-5,
        "x axis turned onto y: {}",
        n["pose"]
    );
    assert_eq!(n["rest"][4], 0.0);
    assert_eq!(n["state"]["hidden"], false);

    // Meshes.
    let (_, meshes) = get(addr, "/v1/model/meshes");
    assert_eq!(meshes["meshes"][1]["name"], "robot_link_1");
    assert_eq!(meshes["meshes"][1]["parts"], 3);
    let (s, glb) = http(addr, "GET", "/v1/model/meshes/robot_link_1", None);
    assert_eq!(s, 200);
    assert_eq!(&glb[..4], b"glTF");

    // Errors share one shape.
    for (path, status, code) in [
        ("/v1/model/nodes?root=nowhere", 404, "NO_NODE"),
        ("/v1/model/nodes?fields=colour", 422, "BAD_FIELDS"),
        ("/v1/model/nodes?limit=0", 422, "BAD_LIMIT"),
        ("/v1/model/nodes?cursor=abc", 422, "BAD_CURSOR"),
        ("/v1/model/nodes?depth=x", 422, "BAD_QUERY"),
        ("/v1/model/meshes/nowhere", 404, "NO_MESH"),
    ] {
        let (s, e) = get(addr, path);
        assert_eq!((s, e["error"]["code"].as_str().unwrap()), (status, code), "{path}: {e}");
    }

    // A document that adds a group: the walk in progress keeps its generation, a monitor hears
    // about the change, and new walks see the group.
    let monitor = Connection::connect(&format!("ws://{addr}/v1/stream"));
    monitor.send(&ClientMsg::Hello {
        role: Role::Monitor,
        signals: None,
        events: vec!["dt.model.*".into()],
        max_rate_hz: 100.0,
    });
    std::thread::sleep(Duration::from_millis(100));
    let (_, first) = get(addr, "/v1/model/nodes?limit=4");
    let cursor = first["next"].as_str().unwrap().to_owned();
    let mut grouped: Value = serde_json::from_str(DOCUMENT).unwrap();
    grouped["groups"] =
        json!([{"id": "maintenance", "name": "Maintenance", "contains": [{"node": "cell/2"}, {"parts": [100]}]}]);
    let (s, body) = http(addr, "PUT", "/v1/document", Some(&grouped.to_string()));
    assert_eq!(s, 204, "{}", String::from_utf8_lossy(&body));
    let end = Instant::now() + Duration::from_secs(5);
    let changed = loop {
        let hit = monitor.poll().into_iter().find_map(|i| match i {
            Incoming::Control(ServerMsg::Event { event }) if event.kind == "dt.model.changed" => Some(event),
            _ => None,
        });
        if let Some(e) = hit {
            break e;
        }
        assert!(Instant::now() < end, "no dt.model.changed");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(changed.data["previous"], generation.as_str());
    let new_gen = changed.data["generation"].as_str().unwrap().to_owned();
    assert_ne!(new_gen, generation);
    let (rest, gens) = walk(addr, &format!("/v1/model/nodes?cursor={cursor}"));
    assert!(
        gens.iter().all(|g| *g == generation),
        "the old walk stays on its generation"
    );
    assert_eq!(rest.len(), 8);
    let (now, gens) = walk(addr, "/v1/model/nodes");
    assert_eq!(gens.len(), 1);
    assert_eq!(gens[0], new_gen);
    assert_eq!(now.len(), 13);
    assert_walk_order(&now);
    let m = now.iter().find(|n| n["key"] == "maintenance").unwrap();
    assert_eq!(m["name"], "Maintenance");
    assert_eq!(m["members"], 2);

    // The same groups again: no new generation, no event.
    let (s, _) = http(addr, "PUT", "/v1/document", Some(&grouped.to_string()));
    assert_eq!(s, 204);
    let (_, same) = get(addr, "/v1/model");
    assert_eq!(same["generation"], new_gen.as_str());

    // A cycle is refused and changes nothing.
    let mut cyclic = grouped.clone();
    cyclic["groups"] = json!([
        {"id": "a", "contains": [{"node": "b"}]},
        {"id": "b", "contains": [{"node": "a"}]}
    ]);
    let (s, body) = http(addr, "PUT", "/v1/document", Some(&cyclic.to_string()));
    let e: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((s, e["error"]["code"].as_str().unwrap()), (422, "BAD_GROUPS"));
    assert!(e["error"]["message"].as_str().unwrap().contains("cycle"), "{e}");
    let (_, summary) = get(addr, "/v1/model");
    assert_eq!(summary["generation"], new_gen.as_str());
    let (_, doc) = get(addr, "/v1/document");
    assert_eq!(doc["groups"][0]["id"], "maintenance");
}

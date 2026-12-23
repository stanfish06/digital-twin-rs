//! Model endpoints (record D33), served when the hub has a model:
//!
//! - `GET /v1/model`: generation, totals, root groups, scene bounds.
//! - `GET /v1/model/nodes`: one page of a walk in topological order (containers first, each
//!   node once). `root` picks a subsystem and `depth` cuts it (without `root`, `depth` counts
//!   from the root groups); `fields` adds `rest`, `pose`, `state` and `signals`; `limit` (1 to
//!   20000, default 1000) sizes the page. A page's `next` cursor alone continues the walk: it
//!   carries the generation, root, depth, offset, limit and fields. `limit` or `fields` given
//!   with a cursor replace the cursor's; `root` and `depth` are ignored.
//! - `GET /v1/model/meshes`: every mesh with its counts and box; `GET /v1/model/meshes/{name}`:
//!   one mesh as binary glTF.
//!
//! A document whose groups change the graph makes a new generation current; the previous ones
//! stay for walks that still hold cursors to them until idle for 10 minutes. Errors are
//! `{"error": {"code", "message"}}` with a 4xx status.

use crate::server::{Hub, Signals};
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use dt_data::{Document, Fields, Graph, Key, Live, Model, ModelMesh, NodeRecord, SignalId, Subgraph, Totals};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long an earlier generation stays for walks in progress after its last page.
const RETIRE_AFTER: Duration = Duration::from_secs(600);
const MAX_RETIRED: usize = 8;
/// Subsystem walks kept, so later pages of a walk skip the graph search.
const MAX_WALKS: usize = 8;
const DEFAULT_LIMIT: usize = 1000;
const MAX_LIMIT: usize = 20_000;

/// A refused request; as a response, `{"error": {"code", "message"}}`.
#[derive(Clone, Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({"error": {"code": self.code, "message": self.message}});
        (self.status, Json(body)).into_response()
    }
}

/// Where a walk stands and how it pages: generation, root (none for the whole twin), depth,
/// next offset, page size and fields. Clients pass it back as an opaque string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    generation: u64,
    root: Option<u32>,
    depth: Option<u32>,
    offset: usize,
    limit: usize,
    fields: Fields,
}

impl Cursor {
    fn encode(&self) -> String {
        let o = |v: Option<u32>| v.map_or_else(|| "-".to_owned(), |x| x.to_string());
        format!(
            "{:016x}.{}.{}.{}.{}.{}",
            self.generation,
            o(self.root),
            o(self.depth),
            self.offset,
            self.limit,
            self.fields.bits()
        )
    }

    fn decode(s: &str) -> Option<Self> {
        let mut it = s.split('.');
        let generation = u64::from_str_radix(it.next()?, 16).ok()?;
        let opt = |w: &str| -> Option<Option<u32>> { if w == "-" { Some(None) } else { w.parse().ok().map(Some) } };
        let root = opt(it.next()?)?;
        let depth = opt(it.next()?)?;
        let offset = it.next()?.parse().ok()?;
        let limit = it.next()?.parse().ok()?;
        let fields = Fields::from_bits(it.next()?.parse().ok()?)?;
        it.next().is_none().then_some(Self {
            generation,
            root,
            depth,
            offset,
            limit,
            fields,
        })
    }
}

type WalkKey = (u64, Option<u32>, Option<u32>);

struct Inner {
    current: Arc<Graph>,
    /// Earlier generations with their last use.
    retired: Vec<(Arc<Graph>, Instant)>,
    /// Subsystem walks, least recently used first.
    walks: Vec<(WalkKey, Arc<Subgraph>)>,
    live: Live,
    /// Stream signal id of each live signal; looked up by path until the stream has it.
    stream_ids: Vec<Option<SignalId>>,
    /// Stream store epoch of the last copy into `live`.
    copied_epoch: u64,
}

/// The hub's model, its graph generations and the live values the walk reports.
pub(crate) struct Models {
    model: Arc<Model>,
    inner: Mutex<Inner>,
    clock: Instant,
}

#[derive(Deserialize)]
pub(crate) struct NodesQuery {
    root: Option<String>,
    depth: Option<u32>,
    fields: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

#[derive(Serialize)]
struct Page<'a> {
    generation: String,
    /// Stream store epoch when the page was read.
    epoch: u64,
    root: Option<Key<'a>>,
    depth: Option<u32>,
    /// Counts over the whole walk, not this page.
    totals: Totals,
    nodes: Vec<NodeRecord<'a>>,
    /// Cursor of the next page; null on the last one.
    next: Option<String>,
}

/// `GET /v1/model`. Typed rather than `json!` so f32 boxes print in their shortest form.
#[derive(Serialize)]
struct Summary {
    generation: String,
    totals: Totals,
    edges: usize,
    meshes: usize,
    bounds: dt_data::Aabb,
    roots: Vec<String>,
    loose_parts: usize,
}

#[derive(Serialize)]
struct MeshInfo<'a> {
    name: &'a str,
    family: &'a str,
    vertices: usize,
    triangles: usize,
    bounds: dt_data::Aabb,
    /// Parts that use the mesh.
    parts: u32,
}

#[derive(Serialize)]
struct MeshList<'a> {
    meshes: Vec<MeshInfo<'a>>,
}

fn live_with_warnings(model: &Model, doc: &Document) -> Live {
    let (live, problems) = Live::new(model, doc);
    for p in problems {
        log::warn!("model: {p}");
    }
    live
}

impl Inner {
    fn prune(&mut self, now: Instant) {
        self.retired
            .retain(|(_, used)| now.duration_since(*used) < RETIRE_AFTER);
        if self.retired.len() > MAX_RETIRED {
            let extra = self.retired.len() - MAX_RETIRED;
            self.retired.drain(..extra);
        }
        let kept: Vec<u64> = std::iter::once(&self.current)
            .chain(self.retired.iter().map(|(g, _)| g))
            .map(|g| g.generation())
            .collect();
        self.walks.retain(|((g, ..), _)| kept.contains(g));
    }

    fn graph(&mut self, generation: u64, now: Instant) -> Option<Arc<Graph>> {
        if self.current.generation() == generation {
            return Some(self.current.clone());
        }
        let (g, used) = self.retired.iter_mut().find(|(g, _)| g.generation() == generation)?;
        *used = now;
        Some(g.clone())
    }

    fn walk(&mut self, graph: &Graph, root: Option<u32>, depth: Option<u32>) -> Arc<Subgraph> {
        let key = (graph.generation(), root, depth);
        if let Some(k) = self.walks.iter().position(|(w, _)| *w == key) {
            let hit = self.walks.remove(k);
            let s = hit.1.clone();
            self.walks.push(hit);
            return s;
        }
        let roots: Vec<u32> = match root {
            Some(r) => vec![r],
            None => graph
                .order()
                .iter()
                .copied()
                .take_while(|&i| graph.containers(i).is_empty())
                .collect(),
        };
        let s = Arc::new(graph.subgraph(&roots, depth));
        self.walks.push((key, s.clone()));
        if self.walks.len() > MAX_WALKS {
            self.walks.remove(0);
        }
        s
    }

    /// Copies the signals the bindings and motions read from the stream's store (those written
    /// since the last copy, and those the stream has just started to carry), then steps.
    fn refresh(&mut self, model: &Model, signals: &Mutex<Signals>, t: f64) {
        let mut batch = Vec::new();
        {
            let s = signals.lock().expect("signal lock");
            for (id, path) in self.live.paths() {
                let slot = &mut self.stream_ids[id as usize];
                let fresh = slot.is_none();
                if fresh {
                    *slot = s.catalog.get(path);
                }
                let Some(sid) = *slot else { continue };
                if s.store.get(sid).is_some() && (fresh || s.store.epoch[sid as usize] > self.copied_epoch) {
                    let mut smp = s.store.sample(sid);
                    smp.id = id;
                    batch.push(smp);
                }
            }
            self.copied_epoch = s.store.epoch_now();
        }
        self.live.write(&batch);
        self.live.step(model, t);
    }
}

impl Models {
    pub(crate) fn model(&self) -> Arc<Model> {
        self.model.clone()
    }

    pub(crate) fn new(model: Model, doc: &Document) -> Result<Self, String> {
        let model = Arc::new(model);
        let graph = Graph::build(model.clone(), &doc.groups)?;
        let live = live_with_warnings(&model, doc);
        log::info!(
            "model: {} parts, {} groups, {} edges, generation {:016x}; bindings and motions read {} signals",
            model.parts(),
            graph.len() - model.parts(),
            graph.edges(),
            graph.generation(),
            live.signal_count()
        );
        Ok(Self {
            inner: Mutex::new(Inner {
                current: Arc::new(graph),
                retired: Vec::new(),
                walks: Vec::new(),
                stream_ids: vec![None; live.signal_count()],
                copied_epoch: 0,
                live,
            }),
            model,
            clock: Instant::now(),
        })
    }

    /// Checks the document's groups; when they change the graph, the new graph becomes current
    /// and the old one stays for walks in progress. `rebind` re-resolves bindings and motions.
    /// Returns the (previous, new) generations when they differ.
    /// The caller serializes calls (`Hub::set_document`), so the current graph read here is
    /// still current when the new one replaces it.
    pub(crate) fn set_document(&self, doc: &Document, rebind: bool) -> Result<Option<(u64, u64)>, String> {
        let current = self.inner.lock().expect("model lock").current.clone();
        // Same groups, same graph: skip the build.
        let graph = (current.groups() != doc.groups.as_slice())
            .then(|| Graph::build(self.model.clone(), &doc.groups))
            .transpose()?;
        let live = rebind.then(|| live_with_warnings(&self.model, doc));
        let mut inner = self.inner.lock().expect("model lock");
        if let Some(l) = live {
            inner.stream_ids = vec![None; l.signal_count()];
            inner.copied_epoch = 0;
            inner.live = l;
        }
        let Some(graph) = graph else { return Ok(None) };
        let (old, new) = (inner.current.generation(), graph.generation());
        if old == new {
            return Ok(None);
        }
        let prev = std::mem::replace(&mut inner.current, Arc::new(graph));
        let now = Instant::now();
        inner.retired.push((prev, now));
        inner.prune(now);
        Ok(Some((old, new)))
    }

    /// The current generation and the part ids of the subsystem under `root` cut at `depth`: the
    /// parts a walk with the same root and depth lists. Snapshots draw them as their subject.
    pub(crate) fn parts_under(&self, root: &str, depth: Option<u32>) -> Result<(u64, Vec<u64>), ApiError> {
        let mut inner = self.inner.lock().expect("model lock");
        let graph = inner.current.clone();
        let r = graph
            .find(root)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "NO_NODE", format!("no node {root:?}")))?;
        let walk = inner.walk(&graph, Some(r), depth);
        drop(inner);
        let parts = walk
            .nodes
            .iter()
            .filter(|&&i| graph.is_part(i))
            .map(|&i| self.model.part_id(i as usize))
            .collect();
        Ok((graph.generation(), parts))
    }

    pub(crate) fn generation(&self) -> u64 {
        self.inner.lock().expect("model lock").current.generation()
    }

    /// Calls `f` with the current graph, the bindings and motions evaluated now, and the epoch of
    /// the signals they were evaluated with. Holds the model lock meanwhile.
    pub(crate) fn with_live<R>(&self, signals: &Mutex<Signals>, f: impl FnOnce(&Graph, &Live, u64) -> R) -> R {
        let mut inner = self.inner.lock().expect("model lock");
        inner.refresh(&self.model, signals, self.clock.elapsed().as_secs_f64());
        f(&inner.current, &inner.live, inner.copied_epoch)
    }

    fn summary(&self) -> Summary {
        let g = self.inner.lock().expect("model lock").current.clone();
        Summary {
            generation: format!("{:016x}", g.generation()),
            totals: g.totals(),
            edges: g.edges(),
            meshes: self.model.meshes().len(),
            bounds: self.model.bounds(),
            roots: g.root_groups().map(|i| g.key(i).to_string()).collect(),
            loose_parts: g.loose_parts(),
        }
    }

    fn mesh_list(&self) -> MeshList<'_> {
        let m = &self.model;
        let meshes = m
            .meshes()
            .iter()
            .enumerate()
            .map(|(i, x)| MeshInfo {
                name: &x.name,
                family: &x.family,
                vertices: x.positions.len(),
                triangles: x.indices.len() / 3,
                bounds: m.mesh_bounds(i),
                parts: m.mesh_uses(i),
            })
            .collect();
        MeshList { meshes }
    }

    /// One page of a walk as JSON.
    pub(crate) fn page(&self, q: &NodesQuery, signals: &Mutex<Signals>) -> Result<Vec<u8>, ApiError> {
        let bad_cursor = || ApiError::invalid("BAD_CURSOR", "not a cursor from a page of this API");
        let cursor = q
            .cursor
            .as_deref()
            .map(|c| Cursor::decode(c).ok_or_else(bad_cursor))
            .transpose()?;
        // Parameters given with a cursor replace the cursor's.
        let fields = match (&q.fields, &cursor) {
            (Some(f), _) => Fields::parse(f).map_err(|e| ApiError::invalid("BAD_FIELDS", e))?,
            (None, Some(c)) => c.fields,
            (None, None) => Fields::default(),
        };
        let limit = q.limit.or(cursor.map(|c| c.limit)).unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(ApiError::invalid(
                "BAD_LIMIT",
                format!("limit must be 1 to {MAX_LIMIT}"),
            ));
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("model lock");
        inner.prune(now);
        let (graph, root, depth, offset) = match cursor {
            Some(c) => {
                let g = inner.graph(c.generation, now).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::GONE,
                        "GENERATION_GONE",
                        format!(
                            "generation {:016x} is no longer kept; start the walk again",
                            c.generation
                        ),
                    )
                })?;
                if c.root.is_some_and(|r| r as usize >= g.len()) {
                    return Err(bad_cursor());
                }
                (g, c.root, c.depth, c.offset)
            }
            None => {
                let g = inner.current.clone();
                let root = match q.root.as_deref() {
                    Some(k) => Some(
                        g.find(k)
                            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "NO_NODE", format!("no node {k:?}")))?,
                    ),
                    None => None,
                };
                (g, root, q.depth, 0)
            }
        };
        let walk = (root.is_some() || depth.is_some()).then(|| inner.walk(&graph, root, depth));
        let (ids, depths, totals) = match &walk {
            Some(w) => (&w.nodes[..], Some(&w.depths[..]), w.totals),
            None => (graph.order(), None, graph.totals()),
        };
        if offset > ids.len() {
            return Err(bad_cursor());
        }
        let end = offset.saturating_add(limit).min(ids.len());
        // Live values carry the epoch they were copied at, not a later one.
        let epoch = if fields.live() {
            inner.refresh(&self.model, signals, self.clock.elapsed().as_secs_f64());
            inner.copied_epoch
        } else {
            signals.lock().expect("signal lock").store.epoch_now()
        };
        let live = fields.live().then_some(&inner.live);
        let nodes = (offset..end)
            .map(|k| graph.record(ids[k], depths.map(|d| d[k]), fields, live))
            .collect();
        let next = (end < ids.len()).then(|| {
            Cursor {
                generation: graph.generation(),
                root,
                depth,
                offset: end,
                limit,
                fields,
            }
            .encode()
        });
        let page = Page {
            generation: format!("{:016x}", graph.generation()),
            epoch,
            root: root.map(|r| graph.key(r)),
            depth,
            totals,
            nodes,
            next,
        };
        serde_json::to_vec(&page)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", e.to_string()))
    }
}

/// One mesh as binary glTF 2.0: positions, normals when there is one per vertex, and u32
/// indices. The buffers stay Z-up in meters; the node's rotation turns them to glTF's Y-up.
pub(crate) fn glb(m: &ModelMesh) -> Vec<u8> {
    let n = m.positions.len();
    let with_normals = n > 0 && m.normals.len() == n;
    let mut bin: Vec<u8> = Vec::with_capacity(n * 24 + m.indices.len() * 4);
    let (mut lo, mut hi) = ([0.0f32; 3], [0.0f32; 3]);
    for (i, p) in m.positions.iter().enumerate() {
        for k in 0..3 {
            lo[k] = if i == 0 { p[k] } else { lo[k].min(p[k]) };
            hi[k] = if i == 0 { p[k] } else { hi[k].max(p[k]) };
            bin.extend_from_slice(&p[k].to_le_bytes());
        }
    }
    let pos_len = bin.len();
    if with_normals {
        for v in m.normals.iter().flatten() {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let nrm_len = bin.len() - pos_len;
    for i in &m.indices {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let idx_len = bin.len() - pos_len - nrm_len;
    // 34962 ARRAY_BUFFER, 34963 ELEMENT_ARRAY_BUFFER; 5126 FLOAT, 5125 UNSIGNED_INT.
    let mut views = vec![json!({"buffer": 0, "byteOffset": 0, "byteLength": pos_len, "target": 34962})];
    let mut accessors =
        vec![json!({"bufferView": 0, "componentType": 5126, "count": n, "type": "VEC3", "min": lo, "max": hi})];
    let mut attributes = json!({"POSITION": 0});
    if with_normals {
        views.push(json!({"buffer": 0, "byteOffset": pos_len, "byteLength": nrm_len, "target": 34962}));
        accessors.push(json!({"bufferView": 1, "componentType": 5126, "count": n, "type": "VEC3"}));
        attributes["NORMAL"] = json!(1);
    }
    views.push(json!({"buffer": 0, "byteOffset": pos_len + nrm_len, "byteLength": idx_len, "target": 34963}));
    accessors.push(
        json!({"bufferView": views.len() - 1, "componentType": 5125, "count": m.indices.len(), "type": "SCALAR"}),
    );
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let doc = json!({
        "asset": {"version": "2.0", "generator": "dt-api"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        // -90 degrees about X: Z-up to Y-up.
        "nodes": [{"mesh": 0, "name": m.name, "rotation": [-s, 0.0, 0.0, s]}],
        "meshes": [{"name": m.name, "primitives": [
            {"attributes": attributes, "indices": accessors.len() - 1, "mode": 4}
        ]}],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": views,
        "accessors": accessors,
        "extras": {"family": m.family, "units": "m", "up": "z"},
    });
    let mut text = serde_json::to_vec(&doc).expect("glTF JSON serializes");
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + text.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

fn no_model() -> Response {
    no_model_error().into_response()
}

fn no_model_error() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "NO_MODEL", "this runtime serves no model")
}

impl Hub {
    pub(crate) fn models(&self) -> Result<&Models, ApiError> {
        self.models.as_deref().ok_or_else(no_model_error)
    }
}

pub(crate) async fn summary(State(hub): State<Hub>) -> Response {
    match &hub.models {
        Some(m) => Json(m.summary()).into_response(),
        None => no_model(),
    }
}

pub(crate) async fn nodes(State(hub): State<Hub>, q: Result<Query<NodesQuery>, QueryRejection>) -> Response {
    let Some(models) = hub.models.clone() else {
        return no_model();
    };
    let q = match q {
        Ok(Query(q)) => q,
        Err(e) => return ApiError::invalid("BAD_QUERY", e.body_text()).into_response(),
    };
    let signals = hub.signals.clone();
    // Large subsystems take a graph search and a big serialization; keep them off the
    // async workers that serve the streams.
    match tokio::task::spawn_blocking(move || models.page(&q, &signals)).await {
        Ok(Ok(body)) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
        Ok(Err(e)) => e.into_response(),
        Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", e.to_string()).into_response(),
    }
}

pub(crate) async fn meshes(State(hub): State<Hub>) -> Response {
    match &hub.models {
        Some(m) => Json(m.mesh_list()).into_response(),
        None => no_model(),
    }
}

pub(crate) async fn mesh(State(hub): State<Hub>, Path(name): Path<String>) -> Response {
    let Some(models) = &hub.models else {
        return no_model();
    };
    match models.model.find_mesh(&name) {
        Some(i) => (
            [(header::CONTENT_TYPE, "model/gltf-binary")],
            glb(&models.model.meshes()[i]),
        )
            .into_response(),
        None => ApiError::new(StatusCode::NOT_FOUND, "NO_MESH", format!("no mesh {name:?}")).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip_and_reject_garbage() {
        let c = Cursor {
            generation: 0x9f2c_41e0_7a3b_8d10,
            root: Some(12),
            depth: None,
            offset: 5000,
            limit: 1000,
            fields: Fields::parse("pose,signals").unwrap(),
        };
        assert_eq!(c.encode(), "9f2c41e07a3b8d10.12.-.5000.1000.10");
        assert_eq!(Cursor::decode(&c.encode()), Some(c));
        for bad in [
            "",
            "x.-.-.0.1.0",
            "1.-.-.0.1",
            "1.-.-.0.1.0.0",
            "1.a.-.0.1.0",
            "1.-.-.-1.1.0",
            "1.-.-.0.1.16",
        ] {
            assert_eq!(Cursor::decode(bad), None, "{bad}");
        }
    }

    #[test]
    fn glb_has_aligned_chunks_and_matching_counts() {
        let m = ModelMesh {
            name: "tri".into(),
            family: "tri".into(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 3.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            indices: vec![0, 1, 2],
        };
        let b = glb(&m);
        assert_eq!(&b[..4], b"glTF");
        let u = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((u(4), u(8)), (2, b.len()));
        let json_len = u(12);
        assert_eq!(&b[16..20], b"JSON");
        assert_eq!(json_len % 4, 0);
        let doc: serde_json::Value = serde_json::from_slice(&b[20..20 + json_len]).unwrap();
        let bin_at = 20 + json_len;
        assert_eq!(&b[bin_at + 4..bin_at + 8], b"BIN\0");
        assert_eq!(u(bin_at), 3 * 12 * 2 + 3 * 4);
        assert_eq!(doc["accessors"][0]["count"], 3);
        assert_eq!(doc["accessors"][0]["max"], json!([1.0, 2.0, 3.0]));
        assert_eq!(doc["accessors"][2]["count"], 3);
        assert_eq!(doc["meshes"][0]["primitives"][0]["attributes"]["NORMAL"], 1);
    }
}

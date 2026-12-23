//! The twin's part model (record D33): parts and groups joined by `contains` edges into a
//! directed acyclic graph that external systems page through.
//!
//! A source (the factory generator now, the converter later) gives a [`ModelInput`]: meshes,
//! parts with the part each is mounted on, groups with their members, and property sets.
//! [`Model`] keeps it as struct-of-arrays. The document's `groups` ([`GroupSpec`]) add groups on
//! top, and [`Graph::build`] joins both into one generation of the graph. A mount (a robot link on
//! the link before it) is a `contains` edge too, so a part's subsystem holds what is mounted on it.
//!
//! Each graph has one topological order, containers before members. A walk of the whole twin is
//! a slice of that order, and a walk of a subsystem is the nodes reachable from its root sorted
//! into that order, so every node comes once however many paths reach it, and a client that
//! ingests nodes in walk order has seen every container before its members.
//!
//! [`Live`] evaluates the document's bindings and motions on a copy of the signals, for the
//! walk's optional `pose`, `state` and `signals` fields.

use crate::binding::{Bindings, PartInfo};
use crate::groups::GroupKeys;
use crate::motion::{MotionPart, Motions};
use crate::shape::Shapes;
use crate::signal::{Catalog, Sample, SignalId, Store};
use crate::state::{InstanceState, InstanceStates};
use crate::ui::{Document, glob};
use glam::{Affine3A, Vec3A};
use serde::{Deserialize, Serialize, Serializer};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Named properties of a part or group (a JSON object).
pub type Properties = serde_json::Map<String, serde_json::Value>;

/// Axis-aligned box: min x, y, z, then max x, y, z. An empty box has min above max.
pub type Aabb = [f32; 6];

const EMPTY: Aabb = [
    f32::INFINITY,
    f32::INFINITY,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::NEG_INFINITY,
    f32::NEG_INFINITY,
];

fn union(a: &mut Aabb, b: &Aabb) {
    for k in 0..3 {
        a[k] = a[k].min(b[k]);
        a[k + 3] = a[k + 3].max(b[k + 3]);
    }
}

fn is_empty(b: &Aabb) -> bool {
    b[0] > b[3]
}

/// The box around box `b` moved by `xf`: center moved, half extents through |rotation|.
fn transform_box(b: &Aabb, xf: &Affine3A) -> Aabb {
    if is_empty(b) {
        return EMPTY;
    }
    let c = Vec3A::new(b[0] + b[3], b[1] + b[4], b[2] + b[5]) * 0.5;
    let e = Vec3A::new(b[3] - b[0], b[4] - b[1], b[5] - b[2]) * 0.5;
    let m = xf.matrix3;
    let c = xf.transform_point3a(c);
    let e = m.x_axis.abs() * e.x + m.y_axis.abs() * e.y + m.z_axis.abs() * e.z;
    [c.x - e.x, c.y - e.y, c.z - e.z, c.x + e.x, c.y + e.y, c.z + e.z]
}

/// A transform as the rows of its 3x4 matrix: [r00, r01, r02, tx, r10, ..., tz].
pub fn rows(x: &Affine3A) -> [f32; 12] {
    let (m, t) = (x.matrix3, x.translation);
    [
        m.x_axis.x, m.y_axis.x, m.z_axis.x, t.x, m.x_axis.y, m.y_axis.y, m.z_axis.y, t.y, m.x_axis.z, m.y_axis.z,
        m.z_axis.z, t.z,
    ]
}

/// FNV-1a, 64 bit: stable across runs and builds, unlike the std hasher.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= x as u64;
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.bytes(s.as_bytes());
    }
}

/// Many strings in one buffer, for part names.
#[derive(Default)]
struct Strings {
    text: String,
    ends: Vec<usize>,
}

impl Strings {
    fn push(&mut self, s: &str) {
        self.text.push_str(s);
        self.ends.push(self.text.len());
    }

    fn get(&self, i: usize) -> &str {
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.text[start..self.ends[i]]
    }
}

/// A mesh as a source gives it; parts share meshes.
pub struct ModelMesh {
    pub name: String,
    /// Family for binding and motion selectors ("motor").
    pub family: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Triangle list.
    pub indices: Vec<u32>,
}

/// A placed part as a source gives it.
pub struct ModelPart {
    pub part_id: u64,
    pub name: String,
    pub mesh: u32,
    /// The part this one is mounted on, earlier in the list; motion carries it along.
    pub mount: Option<u32>,
    pub transform: Affine3A,
    /// Index into `ModelInput::property_sets`.
    pub properties: u32,
}

/// A group as a source gives it.
pub struct ModelGroup {
    /// Unique key, e.g. "line/3"; keys starting with "part/" name parts.
    pub key: String,
    pub name: String,
    pub properties: Properties,
    /// Member groups and parts, as indices into `ModelInput::groups` and `ModelInput::parts`.
    pub groups: Vec<u32>,
    pub parts: Vec<u32>,
}

#[derive(Default)]
pub struct ModelInput {
    pub meshes: Vec<ModelMesh>,
    pub parts: Vec<ModelPart>,
    pub groups: Vec<ModelGroup>,
    pub property_sets: Vec<Properties>,
}

/// The source's parts, meshes and groups. Node indices: parts first, then the source's groups;
/// a [`Graph`] appends the document's groups.
pub struct Model {
    meshes: Vec<ModelMesh>,
    mesh_bounds: Vec<Aabb>,
    /// Parts using each mesh.
    mesh_uses: Vec<u32>,
    part_ids: Vec<u64>,
    by_part_id: HashMap<u64, u32>,
    part_mesh: Vec<u32>,
    mounts: Vec<Option<u32>>,
    rest: Vec<Affine3A>,
    part_sets: Vec<u32>,
    /// Position of each part among the parts of its mesh family (`{n}`).
    ordinals: Vec<u32>,
    /// World box of each part at rest.
    bounds: Vec<Aabb>,
    names: Strings,
    group_keys: Vec<String>,
    group_names: Vec<String>,
    group_props: Vec<Properties>,
    group_index: HashMap<String, u32>,
    keys_of: GroupKeys,
    property_sets: Vec<Properties>,
    /// (container, member) node indices: group members, then mounts.
    edges: Vec<(u32, u32)>,
    /// Triangles if every part is drawn once at full detail.
    triangles: u64,
    hash: u64,
}

impl Model {
    /// Checks the input's indices and keys and indexes it.
    pub fn new(input: ModelInput) -> Result<Self, String> {
        let ModelInput {
            meshes,
            parts,
            groups,
            property_sets,
        } = input;
        let p = parts.len();
        let mut mesh_bounds = Vec::with_capacity(meshes.len());
        for m in &meshes {
            if m.indices.len() % 3 != 0 || m.indices.iter().any(|&i| i as usize >= m.positions.len()) {
                return Err(format!(
                    "mesh {:?}: indices are not a triangle list over its vertices",
                    m.name
                ));
            }
            let mut b = EMPTY;
            for q in &m.positions {
                union(&mut b, &[q[0], q[1], q[2], q[0], q[1], q[2]]);
            }
            mesh_bounds.push(b);
        }
        let mut h = Fnv::new();
        let mut by_part_id = HashMap::with_capacity(p);
        let mut mesh_uses = vec![0u32; meshes.len()];
        let mut family_counts: HashMap<&str, u32> = HashMap::new();
        let mut names = Strings::default();
        let mut model_edges = Vec::with_capacity(p + groups.len());
        let (mut part_ids, mut part_mesh, mut mounts, mut rest, mut part_sets, mut ordinals, mut bounds) = (
            Vec::with_capacity(p),
            Vec::with_capacity(p),
            Vec::with_capacity(p),
            Vec::with_capacity(p),
            Vec::with_capacity(p),
            Vec::with_capacity(p),
            Vec::with_capacity(p),
        );
        let mut triangles = 0u64;
        for (i, part) in parts.iter().enumerate() {
            let mesh = meshes
                .get(part.mesh as usize)
                .ok_or_else(|| format!("part {}: no mesh {}", part.part_id, part.mesh))?;
            if part.mount.is_some_and(|m| m as usize >= i) {
                return Err(format!("part {}: its mount must come before it", part.part_id));
            }
            if part.properties as usize >= property_sets.len() {
                return Err(format!("part {}: no property set {}", part.part_id, part.properties));
            }
            if by_part_id.insert(part.part_id, i as u32).is_some() {
                return Err(format!("part id {} is used twice", part.part_id));
            }
            mesh_uses[part.mesh as usize] += 1;
            triangles += mesh.indices.len() as u64 / 3;
            let c = family_counts.entry(mesh.family.as_str()).or_default();
            ordinals.push(*c);
            *c += 1;
            bounds.push(transform_box(&mesh_bounds[part.mesh as usize], &part.transform));
            part_ids.push(part.part_id);
            part_mesh.push(part.mesh);
            mounts.push(part.mount);
            rest.push(part.transform);
            part_sets.push(part.properties);
            names.push(&part.name);
            if let Some(m) = part.mount {
                model_edges.push((m, i as u32));
            }
            h.u64(part.part_id);
            h.str(&part.name);
            h.u64(part.mesh as u64);
            h.u64(part.mount.map_or(u64::MAX, |m| m as u64));
            h.u64(part.properties as u64);
            for v in rows(&part.transform) {
                h.u64(v.to_bits() as u64);
            }
        }
        let mut group_index = HashMap::with_capacity(groups.len());
        let mut edges = Vec::with_capacity(model_edges.len() + p);
        for (gi, g) in groups.iter().enumerate() {
            if g.key.is_empty() || g.key.starts_with("part/") {
                return Err(format!("group key {:?} is empty or names a part", g.key));
            }
            if group_index.insert(g.key.clone(), gi as u32).is_some() {
                return Err(format!("group {:?} is defined twice", g.key));
            }
            let node = (p + gi) as u32;
            for &c in &g.groups {
                if c as usize >= groups.len() {
                    return Err(format!("group {:?}: no member group {c}", g.key));
                }
                edges.push((node, (p + c as usize) as u32));
            }
            for &m in &g.parts {
                if m as usize >= p {
                    return Err(format!("group {:?}: no member part {m}", g.key));
                }
                edges.push((node, m));
            }
            h.str(&g.key);
            h.str(&g.name);
            h.str(&serde_json::to_string(&g.properties).unwrap_or_default());
        }
        edges.extend(model_edges);
        for &(a, b) in &edges {
            h.u64((a as u64) << 32 | b as u64);
        }
        // Geometry is part of the identity: GLB exports and part boxes come from it.
        for m in &meshes {
            h.str(&m.name);
            h.str(&m.family);
            h.u64(m.positions.len() as u64);
            h.u64(m.normals.len() as u64);
            h.u64(m.indices.len() as u64);
            for v in m.positions.iter().chain(&m.normals).flatten() {
                h.bytes(&v.to_bits().to_le_bytes());
            }
            for i in &m.indices {
                h.bytes(&i.to_le_bytes());
            }
        }
        for s in &property_sets {
            h.str(&serde_json::to_string(s).unwrap_or_default());
        }
        let keys_of = GroupKeys::new(
            &mounts,
            (groups.iter()).map(|g| (g.key.as_str(), g.groups.as_slice(), g.parts.as_slice())),
        );
        let (group_keys, group_names, group_props) =
            groups
                .into_iter()
                .fold((Vec::new(), Vec::new(), Vec::new()), |(mut k, mut n, mut pr), g| {
                    k.push(g.key);
                    n.push(g.name);
                    pr.push(g.properties);
                    (k, n, pr)
                });
        Ok(Self {
            meshes,
            mesh_bounds,
            mesh_uses,
            part_ids,
            by_part_id,
            part_mesh,
            mounts,
            rest,
            part_sets,
            ordinals,
            bounds,
            names,
            group_keys,
            group_names,
            group_props,
            group_index,
            keys_of,
            property_sets,
            edges,
            triangles,
            hash: h.0,
        })
    }

    /// Number of parts.
    pub fn parts(&self) -> usize {
        self.part_ids.len()
    }

    /// Number of the source's groups.
    pub fn groups(&self) -> usize {
        self.group_keys.len()
    }

    /// Keys of the source's groups part `i` is in, for selectors.
    pub fn groups_of(&self, i: usize) -> &[String] {
        self.keys_of.of(i)
    }

    pub fn meshes(&self) -> &[ModelMesh] {
        &self.meshes
    }

    /// Mesh-space box of mesh `m`.
    pub fn mesh_bounds(&self, m: usize) -> Aabb {
        self.mesh_bounds[m]
    }

    /// Parts that use mesh `m`.
    pub fn mesh_uses(&self, m: usize) -> u32 {
        self.mesh_uses[m]
    }

    pub fn find_mesh(&self, name: &str) -> Option<usize> {
        self.meshes.iter().position(|m| m.name == name)
    }

    pub fn part_id(&self, part: usize) -> u64 {
        self.part_ids[part]
    }

    /// Index of the part with `part_id`.
    pub fn part_index(&self, part_id: u64) -> Option<usize> {
        self.by_part_id.get(&part_id).map(|&i| i as usize)
    }

    pub fn family(&self, part: usize) -> &str {
        &self.meshes[self.part_mesh[part] as usize].family
    }

    pub fn mesh_name(&self, part: usize) -> &str {
        &self.meshes[self.part_mesh[part] as usize].name
    }

    /// Index of the part's mesh in `meshes`.
    pub fn part_mesh(&self, part: usize) -> usize {
        self.part_mesh[part] as usize
    }

    pub fn part_name(&self, part: usize) -> &str {
        self.names.get(part)
    }

    /// The part this one is mounted on; it comes earlier.
    pub fn mount(&self, part: usize) -> Option<usize> {
        self.mounts[part].map(|m| m as usize)
    }

    /// Position among the parts of its family (`{n}`).
    pub fn ordinal(&self, part: usize) -> usize {
        self.ordinals[part] as usize
    }

    /// Transform of every part at rest.
    pub fn rest(&self) -> &[Affine3A] {
        &self.rest
    }

    /// World box of every part at rest.
    pub fn bounds(&self) -> Aabb {
        let mut b = EMPTY;
        for x in &self.bounds {
            union(&mut b, x);
        }
        b
    }

    /// Hash of everything the model holds; a graph's generation starts from it.
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// Triangles if every part is drawn once at full detail.
    pub fn triangles(&self) -> u64 {
        self.triangles
    }
}

/// A group the document adds over the model's parts and groups: a work cell, a maintenance
/// area, a product family (record D33).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupSpec {
    /// Unique key among all groups; "part/..." names parts.
    pub id: String,
    /// Display name; the id when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Properties::is_empty")]
    pub properties: Properties,
    pub contains: Vec<Member>,
}

/// One `contains` entry of a document group: a node by key, or the parts a selector picks.
/// Each variant is told apart by its one key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Member {
    /// A group or a part by key: "line/3", "part/1200", or another document group.
    Node { node: String },
    /// Every part of a mesh family.
    Family { family: String },
    /// Every part whose mesh name matches a `*` glob.
    Mesh { mesh: String },
    /// Parts by PartId.
    Parts { parts: Vec<u64> },
}

/// A node's key: "part/<PartId>" for a part, the group's key for a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    Part(u64),
    Group(&'a str),
}

impl fmt::Display for Key<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Part(id) => write!(f, "part/{id}"),
            Key::Group(k) => f.write_str(k),
        }
    }
}

impl Serialize for Key<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Node counts and the triangles of the parts among them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    pub nodes: usize,
    pub parts: usize,
    pub groups: usize,
    pub triangles: u64,
}

/// The nodes of one subsystem walk in walk order, with each node's distance from the root.
#[derive(Clone, Debug, Default)]
pub struct Subgraph {
    pub nodes: Vec<u32>,
    pub depths: Vec<u32>,
    pub totals: Totals,
}

/// One generation of the containment graph: the model's groups and mounts plus the document's
/// groups.
pub struct Graph {
    model: Arc<Model>,
    extra: Vec<GroupSpec>,
    extra_index: HashMap<String, u32>,
    /// Members and containers of each node, compressed sparse rows.
    member_start: Vec<u32>,
    members: Vec<u32>,
    container_start: Vec<u32>,
    containers: Vec<u32>,
    /// Topological order (containers first) and each node's position in it.
    order: Vec<u32>,
    rank: Vec<u32>,
    /// Box around each node's parts and everything below it, at rest.
    extent: Vec<Aabb>,
    generation: u64,
}

/// Compressed sparse rows of `edges` by their first (`by_member` false) or second node, each
/// row sorted with duplicates dropped.
fn csr(n: usize, edges: &[(u32, u32)], by_member: bool) -> (Vec<u32>, Vec<u32>) {
    let pick = |&(a, b): &(u32, u32)| if by_member { (b, a) } else { (a, b) };
    let mut start = vec![0u32; n + 1];
    for e in edges {
        start[pick(e).0 as usize + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut out = vec![0u32; edges.len()];
    for e in edges {
        let (s, t) = pick(e);
        out[fill[s as usize] as usize] = t;
        fill[s as usize] += 1;
    }
    let mut compact = vec![0u32; n + 1];
    let mut w = 0usize;
    for i in 0..n {
        let (lo, hi) = (start[i] as usize, start[i + 1] as usize);
        out[lo..hi].sort_unstable();
        for k in lo..hi {
            if k == lo || out[k] != out[k - 1] {
                out[w] = out[k];
                w += 1;
            }
        }
        compact[i + 1] = w as u32;
    }
    out.truncate(w);
    (compact, out)
}

impl Graph {
    /// Joins the model with the document's groups. Fails on an unknown member, a duplicate or
    /// reserved id, or a cycle; the message names the group.
    pub fn build(model: Arc<Model>, groups: &[GroupSpec]) -> Result<Self, String> {
        let p = model.parts();
        let base = (p + model.groups()) as u32;
        let mut extra_index = HashMap::with_capacity(groups.len());
        for (j, g) in groups.iter().enumerate() {
            if g.id.is_empty() || g.id.starts_with("part/") {
                return Err(format!("group id {:?} is empty or names a part", g.id));
            }
            if model.group_index.contains_key(&g.id) || extra_index.insert(g.id.clone(), base + j as u32).is_some() {
                return Err(format!("group {:?} is defined twice", g.id));
            }
        }
        let find = |key: &str| lookup(&model, &extra_index, key);
        let mut edges = model.edges.clone();
        for (j, g) in groups.iter().enumerate() {
            let from = base + j as u32;
            for m in &g.contains {
                match m {
                    Member::Node { node } => {
                        let to = find(node).ok_or_else(|| format!("group {:?}: no node {node:?}", g.id))?;
                        edges.push((from, to));
                    }
                    Member::Family { family } => {
                        edges.extend((0..p).filter(|&i| model.family(i) == family).map(|i| (from, i as u32)));
                    }
                    Member::Mesh { mesh } => {
                        edges.extend(
                            (0..p)
                                .filter(|&i| glob(mesh, model.mesh_name(i)))
                                .map(|i| (from, i as u32)),
                        );
                    }
                    Member::Parts { parts } => {
                        for id in parts {
                            let i = model
                                .part_index(*id)
                                .ok_or_else(|| format!("group {:?}: no part {id}", g.id))?;
                            edges.push((from, i as u32));
                        }
                    }
                }
            }
        }
        let n = base as usize + groups.len();
        let (member_start, members) = csr(n, &edges, false);
        let (container_start, containers) = csr(n, &edges, true);
        drop(edges);
        let mut g = Self {
            model,
            extra: groups.to_vec(),
            extra_index,
            member_start,
            members,
            container_start,
            containers,
            order: Vec::new(),
            rank: Vec::new(),
            extent: Vec::new(),
            generation: 0,
        };
        g.order = g.topological()?;
        g.rank = vec![0; n];
        for (r, &i) in g.order.iter().enumerate() {
            g.rank[i as usize] = r as u32;
        }
        // Members come after their containers, so walking the order backwards finishes every
        // member's extent before its containers read it.
        let mut extent = vec![EMPTY; n];
        for &u in g.order.iter().rev() {
            let u = u as usize;
            let mut b = if u < p { g.model.bounds[u] } else { EMPTY };
            for &v in g.members(u as u32) {
                union(&mut b, &extent[v as usize]);
            }
            extent[u] = b;
        }
        g.extent = extent;
        let mut h = Fnv::new();
        h.u64(g.model.hash);
        h.str(&serde_json::to_string(groups).unwrap_or_default());
        g.generation = h.0;
        Ok(g)
    }

    /// Kahn's algorithm, groups first so a walk starts at the top of the hierarchy. On a cycle,
    /// names one: every node left has a container left, so walking containers finds a loop.
    fn topological(&self) -> Result<Vec<u32>, String> {
        let n = self.len();
        let p = self.model.parts();
        let mut waiting: Vec<u32> = (0..n)
            .map(|i| self.container_start[i + 1] - self.container_start[i])
            .collect();
        let mut order: Vec<u32> = Vec::with_capacity(n);
        order.extend((p..n).chain(0..p).filter(|&i| waiting[i] == 0).map(|i| i as u32));
        let mut head = 0;
        while head < order.len() {
            let u = order[head];
            head += 1;
            for &v in self.members(u) {
                waiting[v as usize] -= 1;
                if waiting[v as usize] == 0 {
                    order.push(v);
                }
            }
        }
        if order.len() == n {
            return Ok(order);
        }
        let mut at = (0..n).find(|&i| waiting[i] > 0).expect("a node is left") as u32;
        let mut seen: HashMap<u32, usize> = HashMap::new();
        let mut path = Vec::new();
        while !seen.contains_key(&at) {
            seen.insert(at, path.len());
            path.push(at);
            at = *self
                .containers(at)
                .iter()
                .find(|&&c| waiting[c as usize] > 0)
                .expect("a node left has a container left");
        }
        let mut cycle: Vec<String> = path[seen[&at]..]
            .iter()
            .rev()
            .map(|&i| self.key(i).to_string())
            .collect();
        cycle.push(cycle[0].clone());
        Err(format!("groups form a cycle: {}", cycle.join(" -> ")))
    }

    pub fn model(&self) -> &Arc<Model> {
        &self.model
    }

    /// The document groups this graph was built with.
    pub fn groups(&self) -> &[GroupSpec] {
        &self.extra
    }

    /// Hash of the model and the document's groups; equal inputs give equal generations.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Number of nodes: parts, the model's groups and the document's groups.
    pub fn len(&self) -> usize {
        self.member_start.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_part(&self, i: u32) -> bool {
        (i as usize) < self.model.parts()
    }

    /// Every node in walk order.
    pub fn order(&self) -> &[u32] {
        &self.order
    }

    pub fn members(&self, i: u32) -> &[u32] {
        &self.members[self.member_start[i as usize] as usize..self.member_start[i as usize + 1] as usize]
    }

    pub fn containers(&self, i: u32) -> &[u32] {
        &self.containers[self.container_start[i as usize] as usize..self.container_start[i as usize + 1] as usize]
    }

    /// Number of `contains` edges.
    pub fn edges(&self) -> usize {
        self.members.len()
    }

    /// The node with `key`.
    pub fn find(&self, key: &str) -> Option<u32> {
        lookup(&self.model, &self.extra_index, key)
    }

    pub fn key(&self, i: u32) -> Key<'_> {
        let (p, g) = (self.model.parts(), self.model.groups());
        let i = i as usize;
        if i < p {
            Key::Part(self.model.part_ids[i])
        } else if i < p + g {
            Key::Group(&self.model.group_keys[i - p])
        } else {
            Key::Group(&self.extra[i - p - g].id)
        }
    }

    pub fn name(&self, i: u32) -> &str {
        let (p, g) = (self.model.parts(), self.model.groups());
        let i = i as usize;
        if i < p {
            self.model.names.get(i)
        } else if i < p + g {
            &self.model.group_names[i - p]
        } else {
            let e = &self.extra[i - p - g];
            e.name.as_deref().unwrap_or(&e.id)
        }
    }

    pub fn properties(&self, i: u32) -> &Properties {
        let (p, g) = (self.model.parts(), self.model.groups());
        let i = i as usize;
        if i < p {
            &self.model.property_sets[self.model.part_sets[i] as usize]
        } else if i < p + g {
            &self.model.group_props[i - p]
        } else {
            &self.extra[i - p - g].properties
        }
    }

    /// Box around the node's parts and everything below it, at rest; none when it holds no part.
    pub fn extent(&self, i: u32) -> Option<Aabb> {
        let b = self.extent[i as usize];
        (!is_empty(&b)).then_some(b)
    }

    /// Groups that no group contains, in walk order.
    pub fn root_groups(&self) -> impl Iterator<Item = u32> + '_ {
        self.order
            .iter()
            .copied()
            .take_while(|&i| self.containers(i).is_empty())
            .filter(|&i| !self.is_part(i))
    }

    /// Parts that no group contains and that hang on no part.
    pub fn loose_parts(&self) -> usize {
        (0..self.model.parts() as u32)
            .filter(|&i| self.containers(i).is_empty())
            .count()
    }

    pub fn totals(&self) -> Totals {
        Totals {
            nodes: self.len(),
            parts: self.model.parts(),
            groups: self.len() - self.model.parts(),
            triangles: self.model.triangles,
        }
    }

    /// The nodes reachable from `roots` (each a distance of 0) within `depth` edges, in walk
    /// order. Breadth-first, so each node's depth is its shortest distance; a bitset keeps the
    /// cost to the nodes and edges reached plus one bit per node.
    pub fn subgraph(&self, roots: &[u32], depth: Option<u32>) -> Subgraph {
        let mut seen = vec![0u64; self.len().div_ceil(64)];
        let mut mark = |i: u32| {
            let (w, b) = (i as usize / 64, i % 64);
            let fresh = seen[w] >> b & 1 == 0;
            seen[w] |= 1 << b;
            fresh
        };
        let mut found: Vec<(u32, u32)> = Vec::new();
        for &r in roots {
            if mark(r) {
                found.push((r, 0));
            }
        }
        let mut head = 0;
        while head < found.len() {
            let (u, d) = found[head];
            head += 1;
            if depth.is_some_and(|m| d >= m) {
                continue;
            }
            for &v in self.members(u) {
                if mark(v) {
                    found.push((v, d + 1));
                }
            }
        }
        found.sort_unstable_by_key(|&(u, _)| self.rank[u as usize]);
        let mut totals = Totals {
            nodes: found.len(),
            ..Default::default()
        };
        for &(u, _) in &found {
            if self.is_part(u) {
                totals.parts += 1;
                totals.triangles += self.model.meshes[self.model.part_mesh[u as usize] as usize]
                    .indices
                    .len() as u64
                    / 3;
            } else {
                totals.groups += 1;
            }
        }
        let (nodes, depths) = found.into_iter().unzip();
        Subgraph { nodes, depths, totals }
    }

    /// Node `i` as the walk reports it. `live` must come from this graph's model when `fields`
    /// asks for pose, state or signals.
    pub fn record<'a>(&'a self, i: u32, depth: Option<u32>, fields: Fields, live: Option<&'a Live>) -> NodeRecord<'a> {
        let part = self.is_part(i).then(|| {
            let m = &self.model;
            let k = i as usize;
            PartRecord {
                part_id: m.part_ids[k],
                family: m.family(k),
                n: m.ordinals[k],
                mesh: m.mesh_name(k),
                mount: m.mounts[k].map(|q| Key::Part(m.part_ids[q as usize])),
                bounds: m.bounds[k],
                rest: fields.rest.then(|| rows(&m.rest[k])),
                pose: live.filter(|_| fields.pose).map(|l| rows(&l.poses[k])),
                shape: (live.filter(|_| fields.pose))
                    .and_then(|l| l.meshes.get(&k))
                    .map(|&mesh| m.meshes[mesh].name.as_str()),
                state: live.filter(|_| fields.state).map(|l| StateRecord::new(l.states.get(k))),
                signals: live.filter(|_| fields.signals).map(|l| l.signals_of(k)),
            }
        });
        NodeRecord {
            key: self.key(i),
            kind: if part.is_some() { "part" } else { "group" },
            name: self.name(i),
            depth,
            containers: KeyList {
                graph: self,
                nodes: self.containers(i),
            },
            members: self.members(i).len() as u32,
            properties: self.properties(i),
            extent: self.extent(i),
            part,
        }
    }
}

fn lookup(model: &Model, extra: &HashMap<String, u32>, key: &str) -> Option<u32> {
    if let Some(id) = key.strip_prefix("part/") {
        return model.part_index(id.parse().ok()?).map(|i| i as u32);
    }
    if let Some(&g) = model.group_index.get(key) {
        return Some(model.parts() as u32 + g);
    }
    extra.get(key).copied()
}

/// Optional record fields; the rest always come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    /// Transform at rest.
    pub rest: bool,
    /// Transform now, after motions, and the mesh now of a part that changed its shape.
    pub pose: bool,
    /// Color override, highlight, hidden and outline from bindings.
    pub state: bool,
    /// Signals that drive the part, with their latest values.
    pub signals: bool,
}

impl Fields {
    /// Parses a comma-separated list of `rest`, `pose`, `state` and `signals`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut f = Self::default();
        for w in s.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            match w {
                "rest" => f.rest = true,
                "pose" => f.pose = true,
                "state" => f.state = true,
                "signals" => f.signals = true,
                _ => {
                    return Err(format!(
                        "unknown field {w:?}; optional fields are rest, pose, state, signals"
                    ));
                }
            }
        }
        Ok(f)
    }

    /// Whether the fields need the bindings and motions evaluated.
    pub fn live(&self) -> bool {
        self.pose || self.state || self.signals
    }

    /// The fields as bits (rest 1, pose 2, state 4, signals 8), for cursors.
    pub fn bits(&self) -> u8 {
        self.rest as u8 | (self.pose as u8) << 1 | (self.state as u8) << 2 | (self.signals as u8) << 3
    }

    /// Fields from `bits`; none for bits above 15.
    pub fn from_bits(b: u8) -> Option<Self> {
        (b < 16).then_some(Self {
            rest: b & 1 != 0,
            pose: b & 2 != 0,
            state: b & 4 != 0,
            signals: b & 8 != 0,
        })
    }
}

/// Keys of a node list, serialized as a JSON array of strings.
pub struct KeyList<'a> {
    graph: &'a Graph,
    nodes: &'a [u32],
}

impl Serialize for KeyList<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.nodes.iter().map(|&i| self.graph.key(i)))
    }
}

fn no_properties(p: &&Properties) -> bool {
    p.is_empty()
}

/// One node of a walk page.
#[derive(Serialize)]
pub struct NodeRecord<'a> {
    pub key: Key<'a>,
    /// "part" or "group".
    pub kind: &'static str,
    pub name: &'a str,
    /// Distance from the walk's root; absent in a walk of the whole twin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Keys of the groups and the part (a mount) that contain this node.
    pub containers: KeyList<'a>,
    /// Number of direct members; members past a depth cut are not in the walk.
    pub members: u32,
    #[serde(skip_serializing_if = "no_properties")]
    pub properties: &'a Properties,
    /// Box around the node and everything below it, at rest; null when it holds no part.
    pub extent: Option<Aabb>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub part: Option<PartRecord<'a>>,
}

#[derive(Serialize)]
pub struct PartRecord<'a> {
    pub part_id: u64,
    pub family: &'a str,
    /// Position among the parts of its family (`{n}` in signal templates).
    pub n: u32,
    pub mesh: &'a str,
    /// Key of the part this one is mounted on.
    pub mount: Option<Key<'a>>,
    /// World box of the part alone, at rest.
    pub bounds: Aabb,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest: Option<[f32; 12]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pose: Option<[f32; 12]>,
    /// With `pose`: name of the mesh the part has now, when force gave it another than `mesh`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<StateRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signals: Option<Vec<SignalRecord<'a>>>,
}

#[derive(Debug, Serialize)]
pub struct StateRecord {
    /// `#RRGGBBAA` sRGB; alpha is the blend over the material.
    pub color: Option<String>,
    pub outline: Option<String>,
    pub highlight: bool,
    pub hidden: bool,
}

impl StateRecord {
    pub fn new(s: InstanceState) -> Self {
        let hex = |c: u32| {
            let [r, g, b, a] = c.to_le_bytes();
            (a != 0).then(|| format!("#{r:02X}{g:02X}{b:02X}{a:02X}"))
        };
        Self {
            color: hex(s.color),
            outline: hex(s.outline),
            highlight: s.flags & InstanceState::HIGHLIGHT != 0,
            hidden: s.flags & InstanceState::HIDDEN != 0,
        }
    }
}

#[derive(Serialize)]
pub struct SignalRecord<'a> {
    pub path: &'a str,
    /// What reads it: "binding:<id>", "motion:<id>" or "yield:<id>".
    pub via: &'a str,
    pub value: Option<f64>,
    pub time_ns: Option<i64>,
    pub quality: Option<u8>,
}

/// The document's bindings and motions evaluated on a copy of the signals, for the walk's
/// `pose`, `state` and `signals` fields. The owner copies stream values in with `write` and
/// calls `step` before reading; nothing here renders.
pub struct Live {
    catalog: Catalog,
    store: Store,
    bindings: Option<Bindings>,
    states: InstanceStates,
    motions: Motions,
    poses: Vec<Affine3A>,
    shapes: Shapes,
    /// Mesh now of the parts that do not have their own.
    meshes: HashMap<usize, usize>,
    time: Option<f64>,
    /// (what reads it, signal) per part.
    by_part: HashMap<u32, Vec<(String, SignalId)>>,
}

impl Live {
    /// Resolves the document's bindings and motions against the model the way a viewer does.
    /// A rejected binding or motion list comes back as a message and is left out.
    pub fn new(model: &Model, doc: &Document) -> (Self, Vec<String>) {
        let p = model.parts();
        let mut catalog = Catalog::default();
        let mut problems = Vec::new();
        let infos: Vec<PartInfo> = (0..p)
            .map(|i| PartInfo {
                part_id: model.part_ids[i],
                family: model.family(i),
            })
            .collect();
        let bindings = match Bindings::resolve(&doc.bindings, &infos, &mut catalog) {
            Ok(b) => Some(b),
            Err(e) => {
                problems.push(format!("bindings rejected: {e}"));
                None
            }
        };
        let parts: Vec<MotionPart> = (0..p)
            .map(|i| MotionPart {
                part_id: model.part_ids[i],
                family: model.family(i),
                mesh: model.mesh_name(i),
                n: model.ordinals[i] as usize,
                parent: model.mounts[i].map(|m| m as usize),
                groups: model.groups_of(i),
            })
            .collect();
        let motions = match Motions::resolve(&doc.all_motions(), &parts, &mut catalog) {
            Ok(m) => m,
            Err(e) => {
                problems.push(format!("motions rejected: {e}"));
                Motions::default()
            }
        };
        let yields = doc.physics.as_ref().map_or(&[][..], |p| &p.yields);
        let shapes = match Shapes::resolve(yields, &parts, |name| model.find_mesh(name), &mut catalog) {
            Ok(s) => {
                problems.extend_from_slice(s.problems());
                s
            }
            Err(e) => {
                problems.push(format!("yields rejected: {e}"));
                Shapes::default()
            }
        };
        let mut by_part: HashMap<u32, Vec<(String, SignalId)>> = HashMap::new();
        if let Some(b) = &bindings {
            for i in 0..p {
                for (id, s) in b.signals_for(i) {
                    by_part.entry(i as u32).or_default().push((format!("binding:{id}"), s));
                }
            }
        }
        for (i, id, s) in motions.signals_by_part() {
            by_part.entry(i as u32).or_default().push((format!("motion:{id}"), s));
        }
        for (i, id, s) in shapes.signals_by_part() {
            by_part.entry(i as u32).or_default().push((format!("yield:{id}"), s));
        }
        let live = Self {
            catalog,
            store: Store::default(),
            bindings,
            states: InstanceStates::new(p),
            motions,
            poses: model.rest.clone(),
            shapes,
            meshes: HashMap::new(),
            time: None,
            by_part,
        };
        (live, problems)
    }

    /// Paths of the signals the bindings and motions read, by the ids `write` takes.
    pub fn paths(&self) -> impl Iterator<Item = (SignalId, &str)> {
        self.catalog.entries_from(0)
    }

    /// Number of signals the bindings and motions read.
    pub fn signal_count(&self) -> usize {
        self.catalog.len()
    }

    /// Writes samples, with ids from `paths`.
    pub fn write(&mut self, samples: &[Sample]) {
        self.store.write(samples);
    }

    /// Applies the signals written since the last step and moves parts to time `t` seconds.
    /// Smoothing and integration use the time since the last step, so a reader that steps
    /// rarely sees smoothed values settled and integrals advanced by the latest value.
    pub fn step(&mut self, model: &Model, t: f64) {
        let dirty = self.store.take_dirty();
        if let Some(b) = &self.bindings {
            b.apply(&self.store, &dirty, &mut self.states);
        }
        for (part, mesh) in self.shapes.update(&self.store) {
            match mesh {
                Some(m) => self.meshes.insert(part, m),
                None => self.meshes.remove(&part),
            };
        }
        if !self.motions.is_empty() {
            let dt = self.time.map_or(0.0, |t0| (t - t0).max(0.0));
            self.time = Some(t);
            self.motions.evaluate(t, dt, &self.store, &model.rest, &mut self.poses);
        }
    }

    /// What the bindings make of `part` now.
    pub fn state(&self, part: usize) -> InstanceState {
        self.states.get(part)
    }

    /// World box of `part` where its motions put it now.
    pub fn bounds(&self, model: &Model, part: usize) -> Aabb {
        transform_box(&model.mesh_bounds(model.part_mesh(part)), &self.poses[part])
    }

    /// For each of the document's `count` bindings, the latest value for every part that it drives
    /// and `holds` accepts; `None` where the signal has none.
    pub fn binding_values(&self, count: usize, holds: impl Fn(u32) -> bool) -> Vec<Vec<Option<f64>>> {
        let value = |id| {
            let known = self.store.get(id).is_some();
            known.then(|| self.store.sample(id).value).filter(|v| !v.is_nan())
        };
        let lists = self
            .bindings
            .as_ref()
            .map_or_else(|| vec![Vec::new(); count], |b| b.signals_by_binding(count, holds));
        lists.into_iter().map(|l| l.into_iter().map(value).collect()).collect()
    }

    /// The signals that drive `part`, with their latest values.
    pub fn signals_of(&self, part: usize) -> Vec<SignalRecord<'_>> {
        let Some(list) = self.by_part.get(&(part as u32)) else {
            return Vec::new();
        };
        list.iter()
            .map(|(via, id)| {
                let known = self.store.get(*id).is_some();
                let s = known.then(|| self.store.sample(*id));
                SignalRecord {
                    path: self.catalog.path(*id).unwrap_or_default(),
                    via,
                    value: s.map(|s| s.value),
                    time_ns: s.map(|s| s.time_ns),
                    quality: s.map(|s| s.quality as u8),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::{Quality, Sample};
    use glam::Vec3;

    fn cube(name: &str, family: &str) -> ModelMesh {
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ];
        ModelMesh {
            name: name.into(),
            family: family.into(),
            normals: vec![[0.0, 0.0, 1.0]; 8],
            positions,
            indices: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
        }
    }

    fn part(id: u64, mesh: u32, mount: Option<u32>, x: f32) -> ModelPart {
        ModelPart {
            part_id: id,
            name: format!("part {id}"),
            mesh,
            mount,
            transform: Affine3A::from_translation(Vec3::new(x, 0.0, 0.0)),
            properties: 0,
        }
    }

    fn group(key: &str, groups: Vec<u32>, parts: Vec<u32>) -> ModelGroup {
        ModelGroup {
            key: key.into(),
            name: key.to_uppercase(),
            properties: Properties::new(),
            groups,
            parts,
        }
    }

    /// site -> cell-a, cell-b, zone; zone -> cell-a, cell-b (shared); cell-a -> base 10, which
    /// carries arm 11, which carries arm 12; cell-b -> box 13; box 14 is in no group.
    fn model() -> Arc<Model> {
        let mut set = Properties::new();
        set.insert("type".into(), "thing".into());
        Arc::new(
            Model::new(ModelInput {
                meshes: vec![cube("box_1", "box"), cube("arm_1", "arm")],
                parts: vec![
                    part(10, 0, None, 0.0),
                    part(11, 1, Some(0), 1.0),
                    part(12, 1, Some(1), 2.0),
                    part(13, 0, None, 5.0),
                    part(14, 0, None, 9.0),
                ],
                groups: vec![
                    group("site", vec![1, 2, 3], vec![]),
                    group("cell-a", vec![], vec![0]),
                    group("cell-b", vec![], vec![3]),
                    group("zone", vec![1, 2], vec![]),
                ],
                property_sets: vec![set],
            })
            .unwrap(),
        )
    }

    fn keys(g: &Graph, nodes: &[u32]) -> Vec<String> {
        nodes.iter().map(|&i| g.key(i).to_string()).collect()
    }

    fn groups(json: &str) -> Vec<GroupSpec> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn whole_walk_has_every_node_once_with_containers_first() {
        let g = Graph::build(model(), &[]).unwrap();
        assert_eq!(g.len(), 9);
        let order = keys(&g, g.order());
        let mut sorted = order.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 9, "{order:?}");
        let pos = |k: &str| order.iter().position(|x| x == k).unwrap();
        for i in 0..g.len() as u32 {
            for &c in g.containers(i) {
                assert!(pos(&g.key(c).to_string()) < pos(&g.key(i).to_string()));
            }
        }
        assert_eq!(order[0], "site");
        assert_eq!(keys(&g, &g.root_groups().collect::<Vec<_>>()), ["site"]);
        assert_eq!(g.loose_parts(), 1);
        assert_eq!(
            g.totals(),
            Totals {
                nodes: 9,
                parts: 5,
                groups: 4,
                triangles: 20
            }
        );
    }

    #[test]
    fn subsystem_walk_reaches_shared_nodes_once_and_cuts_at_depth() {
        let g = Graph::build(model(), &[]).unwrap();
        let zone = g.find("zone").unwrap();
        let s = g.subgraph(&[zone], None);
        assert_eq!(
            keys(&g, &s.nodes),
            ["zone", "cell-a", "cell-b", "part/10", "part/13", "part/11", "part/12"]
        );
        assert_eq!(s.depths, [0, 1, 1, 2, 2, 3, 4]);
        assert_eq!(
            s.totals,
            Totals {
                nodes: 7,
                parts: 4,
                groups: 3,
                triangles: 16
            }
        );
        let site = g.find("site").unwrap();
        let s = g.subgraph(&[site], None);
        assert_eq!(s.nodes.len(), 8, "site reaches cell-a by two paths and lists it once");
        let s = g.subgraph(&[site], Some(1));
        // zone contains both cells, so it comes before them.
        assert_eq!(keys(&g, &s.nodes), ["site", "zone", "cell-a", "cell-b"]);
        let s = g.subgraph(&[site], Some(0));
        assert_eq!(keys(&g, &s.nodes), ["site"]);
        // A part's subsystem is what is mounted on it.
        let base = g.find("part/10").unwrap();
        assert_eq!(
            keys(&g, &g.subgraph(&[base], None).nodes),
            ["part/10", "part/11", "part/12"]
        );
    }

    #[test]
    fn geometry_changes_change_the_generation() {
        let input = |z: f32| {
            let mut m = cube("box_1", "box");
            m.positions[6][2] = z;
            ModelInput {
                meshes: vec![m],
                parts: vec![part(1, 0, None, 0.0)],
                groups: vec![],
                property_sets: vec![Properties::new()],
            }
        };
        let a = Graph::build(Arc::new(Model::new(input(1.0)).unwrap()), &[]).unwrap();
        let b = Graph::build(Arc::new(Model::new(input(1.5)).unwrap()), &[]).unwrap();
        assert_ne!(
            a.generation(),
            b.generation(),
            "same buffer lengths, different vertices"
        );
    }

    #[test]
    fn extents_cover_members_and_mounted_parts() {
        let g = Graph::build(model(), &[]).unwrap();
        let ext = |k: &str| g.extent(g.find(k).unwrap()).unwrap();
        assert_eq!(ext("part/12"), [2.0, 0.0, 0.0, 3.0, 1.0, 1.0]);
        assert_eq!(ext("part/10"), [0.0, 0.0, 0.0, 3.0, 1.0, 1.0]);
        assert_eq!(ext("site"), [0.0, 0.0, 0.0, 6.0, 1.0, 1.0]);
        let empty = Graph::build(model(), &groups(r#"[{"id": "none", "contains": []}]"#)).unwrap();
        assert_eq!(empty.extent(empty.find("none").unwrap()), None);
    }

    #[test]
    fn document_groups_add_edges_and_change_the_generation() {
        let m = model();
        let plain = Graph::build(m.clone(), &[]).unwrap();
        let spec = groups(
            r#"[{"id": "cell-x", "name": "Cell X", "contains": [{"node": "cell-b"}, {"family": "arm"}, {"parts": [14]}]},
                {"id": "all-boxes", "contains": [{"mesh": "box_*"}, {"node": "cell-x"}]}]"#,
        );
        let g = Graph::build(m.clone(), &spec).unwrap();
        assert_ne!(g.generation(), plain.generation());
        assert_eq!(g.generation(), Graph::build(m, &spec).unwrap().generation());
        let x = g.find("cell-x").unwrap();
        assert_eq!(g.name(x), "Cell X");
        assert_eq!(keys(&g, g.members(x)), ["part/11", "part/12", "part/14", "cell-b"]);
        let arm = g.find("part/12").unwrap();
        assert_eq!(keys(&g, g.containers(arm)), ["part/11", "cell-x"]);
        assert_eq!(g.loose_parts(), 0);
        let order = keys(&g, g.order());
        assert!(order.iter().position(|k| k == "all-boxes") < order.iter().position(|k| k == "cell-x"));
        assert_eq!(order.len(), 11);
    }

    #[test]
    fn bad_document_groups_are_rejected_with_their_name() {
        let m = model();
        let err = |json: &str| Graph::build(m.clone(), &groups(json)).err().unwrap();
        let cycle = err(
            r#"[{"id": "a", "contains": [{"node": "b"}]}, {"id": "b", "contains": [{"node": "c"}]},
                {"id": "c", "contains": [{"node": "a"}, {"node": "site"}]}]"#,
        );
        assert!(cycle.starts_with("groups form a cycle: "), "{cycle}");
        for k in ["a", "b", "c"] {
            assert!(cycle.contains(k), "{cycle}");
        }
        assert!(err(r#"[{"id": "a", "contains": [{"node": "nowhere"}]}]"#).contains("no node \"nowhere\""));
        assert!(err(r#"[{"id": "a", "contains": [{"parts": [99]}]}]"#).contains("no part 99"));
        assert!(err(r#"[{"id": "zone", "contains": []}]"#).contains("defined twice"));
        assert!(err(r#"[{"id": "part/1", "contains": []}]"#).contains("names a part"));
        assert!(
            serde_json::from_str::<Vec<GroupSpec>>(r#"[{"id": "a", "contains": [{"node": "x", "family": "y"}]}]"#)
                .is_err()
        );
    }

    #[test]
    fn records_carry_keys_mounts_and_live_values() {
        let m = model();
        let g = Graph::build(m.clone(), &[]).unwrap();
        let doc: Document = serde_json::from_str(
            r##"{"bindings": [{"id": "hot", "select": {"family": "box"}, "source": "box/{n}/t",
                  "map": {"thresholds": [[50, "#00FF00"]], "else": "#FF0000"}, "target": "color"}],
                 "motions": [{"id": "swing", "select": {"family": "arm"},
                  "motion": [{"rotate": "z", "angle": {"signal": "arm/{n}/a"}}], "smooth": 0}]}"##,
        )
        .unwrap();
        let (mut live, problems) = Live::new(&m, &doc);
        assert!(problems.is_empty(), "{problems:?}");
        let ids: HashMap<String, SignalId> = live.paths().map(|(i, p)| (p.to_owned(), i)).collect();
        let at = |path: &str, value: f64| Sample {
            id: ids[path],
            time_ns: 7,
            quality: Quality::Good,
            value,
        };
        live.write(&[at("box/0/t", 80.0), at("arm/0/a", 90.0)]);
        live.step(&m, 1.0);
        let all = Fields::parse("rest,pose,state,signals").unwrap();
        let rec = |key: &str| serde_json::to_value(g.record(g.find(key).unwrap(), Some(2), all, Some(&live))).unwrap();
        let b = rec("part/10");
        assert_eq!(b["key"], "part/10");
        assert_eq!(b["kind"], "part");
        assert_eq!(b["depth"], 2);
        assert_eq!(b["containers"], serde_json::json!(["cell-a"]));
        assert_eq!(b["members"], 1);
        assert_eq!(b["state"]["color"], "#FF0000FF");
        assert_eq!(b["signals"][0]["path"], "box/0/t");
        assert_eq!(b["signals"][0]["via"], "binding:hot");
        assert_eq!(b["signals"][0]["value"], 80.0);
        assert_eq!(b["properties"]["type"], "thing");
        let a = rec("part/11");
        assert_eq!(a["mount"], "part/10");
        assert_eq!(a["signals"][0]["via"], "motion:swing");
        // Rotated 90 degrees about z: the x axis now points along y.
        let pose = a["pose"].as_array().unwrap();
        assert!((pose[4].as_f64().unwrap() - 1.0).abs() < 1e-5, "{pose:?}");
        assert_eq!(a["rest"][3], 1.0);
        let s = serde_json::to_value(g.record(g.find("site").unwrap(), None, Fields::default(), None)).unwrap();
        assert_eq!(s["kind"], "group");
        assert!(s.get("depth").is_none() && s.get("part_id").is_none() && s.get("properties").is_none());
        assert_eq!(s["extent"], serde_json::json!([0.0, 0.0, 0.0, 6.0, 1.0, 1.0]));
        // A part that force gave another shape reports the mesh it has now (record D39).
        let doc: Document = serde_json::from_str(
            r#"{"physics": {"bodies": [], "yields": [{"id": "crush", "select": {"family": "box"},
                "stages": [{"over": 100, "mesh": "arm_1"}]}]}}"#,
        )
        .unwrap();
        let (mut live, problems) = Live::new(&m, &doc);
        assert!(problems.is_empty(), "{problems:?}");
        let stage = live.paths().find(|(_, p)| *p == "physics/10/shape").unwrap().0;
        for (value, want) in [(1.0, serde_json::json!("arm_1")), (0.0, serde_json::Value::Null)] {
            live.write(&[Sample {
                id: stage,
                time_ns: 7,
                quality: Quality::Good,
                value,
            }]);
            live.step(&m, 1.0);
            let r = serde_json::to_value(g.record(g.find("part/10").unwrap(), None, all, Some(&live))).unwrap();
            assert_eq!((&r["shape"], &r["mesh"]), (&want, &b["mesh"]));
            assert_eq!(r["signals"][0]["via"], "yield:crush");
        }
        assert!(Fields::parse("pose,colour").is_err());
        assert_eq!(Fields::from_bits(all.bits()), Some(all));
        assert_eq!(Fields::from_bits(16), None);
    }
}

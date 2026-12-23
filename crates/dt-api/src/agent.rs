//! What an agent asks the twin (record D43): `POST /v1/model:find` searches the part model by
//! words, live signal values and distance, and `POST /v1/model:read` describes nodes, or the whole
//! twin when it gets no keys. The MCP tools of `crate::mcp` call the same functions.
//!
//! Answers are JSON, or short text lines for `Accept: text/plain` and for the MCP tools. An agent
//! pays for every character it reads, so answers are capped and say what they left out.

pub use crate::model_api::ApiError;
use crate::server::{Hub, Signals, now_ns};
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dt_data::{
    Aabb, Binding, Found, Graph, Live, Mapping, Near, Order, Properties, Query, Selector, SignalTest, StateRecord,
    Target, center, find, gap, glob, is_marked, node_box,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;
const MAX_KEYS: usize = 20;
const DEFAULT_WINDOW_S: u32 = 60;
/// Rows of each list in an overview and in a group's description.
const MAX_ROWS: usize = 40;
const MAX_LISTED: usize = 10;

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Part,
    Group,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// Nearest first with `near` or `at`, else the best word match first.
    #[default]
    Best,
    /// Highest value of the tested signal first.
    Highest,
    /// Lowest value of the tested signal first.
    Lowest,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SignalCondition {
    /// Words in the signal's path, such as "temp", a whole path, or a glob over the whole path, such as "line/motor/*/temp".
    pub path: String,
    /// Only values greater than this.
    pub above: Option<f64>,
    /// Only values less than this.
    pub below: Option<f64>,
}

/// Every condition that is given has to hold.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindRequest {
    /// Words that all occur in the node's name, key, family and number, or properties: "robot 0", "motor 12", "line 3 conveyor".
    pub text: Option<String>,
    pub kind: Option<Kind>,
    /// Part family, such as "motor". The overview (twin_read without keys) lists them.
    pub family: Option<String>,
    /// Key of a group or part to search below, such as "line/0".
    pub under: Option<String>,
    /// Properties and the values they must have.
    pub properties: Option<Properties>,
    /// Only parts that the twin highlights or outlines now, which is how it shows alarms and warnings.
    #[serde(default)]
    pub marked: bool,
    /// Only parts driven by a matching signal whose latest value is inside the limits.
    pub signal: Option<SignalCondition>,
    /// Key of the node to measure distance from. Its own parts are left out.
    pub near: Option<String>,
    /// Point to measure distance from: [x, y, z] in meters, z up.
    pub at: Option<[f32; 3]>,
    /// Largest distance from `near` or `at` in meters.
    pub within_m: Option<f32>,
    #[serde(default)]
    pub sort: Sort,
    /// Results to return, 1 to 200. Default 20.
    pub limit: Option<usize>,
    /// Answers only from this node and what it contains. For the program that runs an agent (D44),
    /// so the MCP tools do not offer it.
    #[schemars(skip)]
    pub scope: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    /// Keys of up to 20 nodes, as twin_find returns them. Without keys and signals the answer is an overview of the whole twin.
    #[serde(default)]
    pub keys: Vec<String>,
    /// Signals to read by path, or by a glob such as "agv/*/battery": also those that drive no part. The overview lists the paths.
    #[serde(default)]
    pub signals: Vec<String>,
    /// Key of a node to give each node's distance and direction from.
    pub relative_to: Option<String>,
    /// Seconds of signal history to summarize, 0 to 300. Default 60.
    pub window_s: Option<u32>,
    /// As in `FindRequest`. Signals are in scope when they drive a part of it.
    #[schemars(skip)]
    pub scope: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FoundNode {
    key: String,
    kind: &'static str,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    family: Option<String>,
    /// The part's number in its family, as signal paths and panels use it.
    #[serde(skip_serializing_if = "Option::is_none")]
    n: Option<usize>,
    /// Keys of what contains the node.
    r#in: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    center: Option<[f32; 3]>,
    /// Gap between the boxes; 0 when they touch.
    #[serde(skip_serializing_if = "Option::is_none")]
    distance_m: Option<f32>,
    marked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    signal: Option<(String, f64)>,
}

#[derive(Debug, Serialize)]
pub struct FindAnswer {
    generation: String,
    epoch: u64,
    /// All nodes that match; `nodes` holds the first of them.
    total: usize,
    nodes: Vec<FoundNode>,
    /// Why nothing matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TrendAnswer {
    span_s: f64,
    samples: u64,
    first: f64,
    min: f64,
    max: f64,
    mean: f64,
}

#[derive(Debug, Serialize)]
pub struct SignalAnswer {
    path: String,
    /// What reads it: "binding:<id>" or "motion:<id>". Empty for signals asked for by path.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    via: Vec<String>,
    value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    age_s: Option<f64>,
    /// Only for values that are not good.
    #[serde(skip_serializing_if = "Option::is_none")]
    quality: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trend: Option<TrendAnswer>,
}

#[derive(Debug, Serialize)]
pub struct Relation {
    to: String,
    distance_m: f32,
    /// From the center of `to` to the center of this node.
    offset: [f32; 3],
    /// Direction in the floor plane from +X towards +Y.
    heading_deg: f32,
}

#[derive(Debug, Serialize)]
pub struct Contents {
    parts: usize,
    families: Vec<(String, usize)>,
    /// Keys of the groups directly inside, with numbers replaced by `*`.
    groups: Vec<(String, usize)>,
    marked: usize,
    marked_keys: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct NodeAnswer {
    #[serde(flatten)]
    node: FoundNode,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Properties::is_empty")]
    properties: Properties,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<StateRecord>,
    /// At most `MAX_ROWS` of `signals_total`.
    signals: Vec<SignalAnswer>,
    signals_total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    contents: Option<Contents>,
    #[serde(skip_serializing_if = "Option::is_none")]
    relation: Option<Relation>,
}

#[derive(Debug, Serialize)]
pub struct BindingAnswer {
    id: String,
    parts: String,
    source: String,
    target: Target,
    /// How many parts are in each band of the binding's values now: at most `MAX_LISTED` bands.
    values: Vec<(String, usize)>,
}

#[derive(Debug, Serialize)]
pub struct Overview {
    parts: usize,
    groups: usize,
    /// None for a scope without parts.
    #[serde(skip_serializing_if = "Option::is_none")]
    bounds: Option<Aabb>,
    marked: usize,
    /// Group keys with numbers replaced by `*`.
    group_keys: Vec<(String, usize)>,
    families: Vec<(String, usize)>,
    /// The first `MAX_ROWS` of `bindings_total`, in the document's order.
    bindings: Vec<BindingAnswer>,
    bindings_total: usize,
    signal_paths: Vec<(String, usize)>,
    views: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ReadAnswer {
    generation: String,
    epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    overview: Option<Overview>,
    nodes: Vec<NodeAnswer>,
    /// The signals asked for by path, at most `MAX_LIMIT` of `signals_total`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    signals: Vec<SignalAnswer>,
    signals_total: usize,
}

/// Counts texts, most frequent first or in order of first use.
struct Tally {
    rows: Vec<(String, usize)>,
    index: HashMap<String, usize>,
}

impl Tally {
    fn new(items: impl IntoIterator<Item = String>) -> Self {
        let mut t = Self {
            rows: Vec::new(),
            index: HashMap::new(),
        };
        for s in items {
            if let Some(&i) = t.index.get(&s) {
                t.rows[i].1 += 1;
            } else {
                t.index.insert(s.clone(), t.rows.len());
                t.rows.push((s, 1));
            }
        }
        t
    }

    fn by_count(mut self) -> Vec<(String, usize)> {
        self.rows.sort_by_key(|r| std::cmp::Reverse(r.1));
        self.rows
    }
}

/// A key or path with its numbered segments replaced: "line/3/robot/0" gives "line/*/robot/*".
fn pattern(path: &str) -> String {
    let number = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '-');
    path.split('/')
        .map(|s| if number(s) { "*" } else { s })
        .collect::<Vec<_>>()
        .join("/")
}

fn invalid(code: &'static str, message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

/// The part of the twin that a request may see: a node and all it contains, or everything.
struct Scope {
    root: Option<u32>,
    nodes: Option<HashSet<u32>>,
}

impl Scope {
    fn new(g: &Graph, live: &Live, key: Option<&str>) -> Result<Self, ApiError> {
        let root = key.map(|k| node(g, live, k, None)).transpose()?;
        let nodes = root.map(|r| g.subgraph(&[r], None).nodes.into_iter().collect());
        Ok(Self { root, nodes })
    }

    fn holds(&self, i: u32) -> bool {
        self.nodes.as_ref().is_none_or(|n| n.contains(&i))
    }

    fn node(&self, g: &Graph, live: &Live, key: &str) -> Result<u32, ApiError> {
        let i = node(g, live, key, self.root)?;
        match self.root {
            Some(r) if !self.holds(i) => Err(invalid(
                "OUT_OF_SCOPE",
                format!(
                    "{key:?} is outside {}, which is all that this agent sees",
                    ident(&g.key(r).to_string())
                ),
            )),
            _ => Ok(i),
        }
    }

    fn parts(&self, g: &Graph) -> Vec<usize> {
        (0..g.model().parts()).filter(|&i| self.holds(i as u32)).collect()
    }

    /// Paths of the signals that drive a part in scope; none when everything is in scope.
    fn signals<'a>(&self, g: &Graph, live: &'a Live) -> Option<HashSet<&'a str>> {
        self.root?;
        let parts = self.parts(g).into_iter();
        Some(parts.flat_map(|i| live.signals_of(i)).map(|s| s.path).collect())
    }
}

/// The node with `key`, or an error that names similar ones in `scope`.
fn node(g: &Graph, live: &Live, key: &str, scope: Option<u32>) -> Result<u32, ApiError> {
    if let Some(i) = g.find(key) {
        return Ok(i);
    }
    let words = key.replace("part/", "");
    let similar = find(
        g,
        live,
        &Query {
            words: &words,
            scope,
            limit: 3,
            ..Default::default()
        },
    );
    let keys: Vec<String> = similar.hits.iter().map(|h| g.key(h.node).to_string()).collect();
    let hint = if keys.is_empty() || words.trim().is_empty() {
        "search with text to get keys".to_owned()
    } else {
        format!("similar: {}", idents(&keys))
    };
    Err(ApiError::new(
        StatusCode::NOT_FOUND,
        "NO_NODE",
        format!("no node {key:?}; {hint}"),
    ))
}

fn describe(g: &Graph, live: &Live, i: u32) -> FoundNode {
    let part = g.is_part(i);
    let m = g.model();
    FoundNode {
        key: g.key(i).to_string(),
        kind: if part { "part" } else { "group" },
        name: g.name(i).to_owned(),
        family: part.then(|| m.family(i as usize).to_owned()),
        n: part.then(|| m.ordinal(i as usize)),
        r#in: g.containers(i).iter().map(|&c| g.key(c).to_string()).collect(),
        center: node_box(g, live, i).map(|b| center(&b)),
        distance_m: None,
        marked: part && is_marked(live.state(i as usize)),
        signal: None,
    }
}

/// Which condition ruled everything out.
fn why_nothing(f: &Found, r: &FindRequest) -> String {
    let path = r.signal.as_ref().map_or("", |s| s.path.as_str());
    if f.described == 0 {
        "no node matches the words, kind, family, properties and `under`; use fewer words, or twin_read without keys for the names in use"
            .into()
    } else if f.marked == 0 {
        format!("{} nodes match, but none is marked now", f.described)
    } else if r.signal.is_some() && f.with_signal == 0 {
        format!(
            "{} nodes match, but none is driven by a signal with a value whose path matches {path:?}; the overview lists the signal paths",
            f.marked
        )
    } else if f.in_limits == 0 {
        let (lo, hi) = f.range.unwrap_or_default();
        format!(
            "{} parts have a matching signal, but none is inside the limits; the values run from {} to {}",
            f.with_signal,
            number(lo),
            number(hi)
        )
    } else {
        format!("{} nodes match, but none is within the distance", f.in_limits)
    }
}

impl Hub {
    /// Answers `POST /v1/model:find`. Searches every node; call it off the async workers.
    pub fn find(&self, r: &FindRequest) -> Result<FindAnswer, ApiError> {
        let limit = r.limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(invalid("BAD_LIMIT", format!("limit must be 1 to {MAX_LIMIT}")));
        }
        if r.near.is_some() && r.at.is_some() {
            return Err(invalid("BAD_FIND", "give near or at, not both"));
        }
        if r.within_m.is_some() && r.near.is_none() && r.at.is_none() {
            return Err(invalid("BAD_FIND", "within_m needs near or at"));
        }
        if r.sort != Sort::Best && r.signal.is_none() {
            return Err(invalid(
                "BAD_FIND",
                "sort highest and lowest need signal, such as {\"path\": \"temp\"}",
            ));
        }
        let known = |path: &str| self.signals.lock().expect("signal lock").catalog.get(path).is_some();
        let exact = r.signal.as_ref().is_some_and(|s| known(&s.path));
        self.models()?.with_live(&self.signals, |g, live, epoch| {
            let m = g.model();
            let scope = Scope::new(g, live, r.scope.as_deref())?;
            if let Some(f) = &r.family
                && !m.meshes().iter().any(|x| x.family.eq_ignore_ascii_case(f))
            {
                let known = Tally::new((0..m.parts()).map(|i| m.family(i).to_owned())).by_count();
                let names: Vec<String> = known.into_iter().take(MAX_ROWS).map(|(f, _)| f).collect();
                return Err(invalid(
                    "NO_FAMILY",
                    format!("no family {f:?}; families: {}", idents(&names)),
                ));
            }
            let near = match (&r.near, r.at) {
                (Some(k), _) => Some(Near::Node(scope.node(g, live, k)?)),
                (None, Some(p)) => Some(Near::Point(p)),
                (None, None) => None,
            };
            let q = Query {
                words: r.text.as_deref().unwrap_or(""),
                parts: r.kind.map(|k| k == Kind::Part),
                family: r.family.as_deref(),
                under: r.under.as_deref().map(|k| scope.node(g, live, k)).transpose()?,
                scope: scope.root,
                properties: r.properties.as_ref(),
                marked: r.marked,
                signal: r.signal.as_ref().map(|s| SignalTest {
                    path: &s.path,
                    exact,
                    above: s.above,
                    below: s.below,
                }),
                near,
                within: r.within_m,
                order: match r.sort {
                    Sort::Best => Order::Best,
                    Sort::Highest => Order::Highest,
                    Sort::Lowest => Order::Lowest,
                },
                limit,
            };
            let found = find(g, live, &q);
            let nodes = found
                .hits
                .iter()
                .map(|h| {
                    let mut n = describe(g, live, h.node);
                    n.distance_m = h.distance;
                    n.signal = h
                        .signal
                        .map(|(k, v)| (live.signals_of(h.node as usize)[k].path.to_owned(), v));
                    n
                })
                .collect();
            Ok(FindAnswer {
                generation: format!("{:016x}", g.generation()),
                epoch,
                total: found.total,
                nodes,
                note: (found.total == 0).then(|| why_nothing(&found, r)),
            })
        })
    }

    /// Answers `POST /v1/model:read`. Call it off the async workers.
    pub fn read(&self, r: &ReadRequest) -> Result<ReadAnswer, ApiError> {
        if r.keys.len() > MAX_KEYS {
            return Err(invalid("BAD_READ", format!("give at most {MAX_KEYS} keys")));
        }
        let longest = dt_data::Trends::WINDOW_S as u32;
        let window_s = r.window_s.unwrap_or(DEFAULT_WINDOW_S);
        if window_s > longest {
            return Err(invalid("BAD_READ", format!("window_s must be 0 to {longest}")));
        }
        // An overview pairs the document's bindings with their live values, so no update may come
        // between the two.
        let overview = r.keys.is_empty() && r.signals.is_empty();
        let _updating = overview.then(|| self.updating.lock().expect("document update lock"));
        let bindings = self.subscribe_document().borrow().bindings.clone();
        self.models()?.with_live(&self.signals, |g, live, epoch| {
            let scope = Scope::new(g, live, r.scope.as_deref())?;
            let to = r.relative_to.as_deref().map(|k| scope.node(g, live, k)).transpose()?;
            let nodes = r
                .keys
                .iter()
                .map(|k| Ok(self.node_answer(g, live, scope.node(g, live, k)?, to, window_s)))
                .collect::<Result<_, ApiError>>()?;
            let in_scope = scope.signals(g, live);
            let (signals, signals_total) = self.signals_at(&r.signals, in_scope.as_ref(), window_s)?;
            Ok(ReadAnswer {
                generation: format!("{:016x}", g.generation()),
                epoch,
                overview: overview.then(|| self.overview(g, live, &bindings, &scope, in_scope.as_ref())),
                nodes,
                signals,
                signals_total,
            })
        })
    }

    fn node_answer(&self, g: &Graph, live: &Live, i: u32, to: Option<u32>, window_s: u32) -> NodeAnswer {
        let part = g.is_part(i);
        let own = node_box(g, live, i);
        let relation = to.and_then(|t| {
            let (a, b) = (node_box(g, live, t)?, own?);
            let (ca, cb) = (center(&a), center(&b));
            let offset: [f32; 3] = std::array::from_fn(|k| cb[k] - ca[k]);
            Some(Relation {
                to: g.key(t).to_string(),
                distance_m: gap(&a, &b),
                offset,
                heading_deg: offset[1].atan2(offset[0]).to_degrees().rem_euclid(360.0),
            })
        });
        let contents = (g.members(i).iter().next().is_some()).then(|| {
            let below: Vec<u32> = g
                .subgraph(&[i], None)
                .nodes
                .into_iter()
                .filter(|&x| x != i && g.is_part(x))
                .collect();
            let marked: Vec<u32> = below
                .iter()
                .copied()
                .filter(|&x| is_marked(live.state(x as usize)))
                .collect();
            Contents {
                parts: below.len(),
                families: Tally::new(below.iter().map(|&x| g.model().family(x as usize).to_owned())).by_count(),
                groups: Tally::new(
                    g.members(i)
                        .iter()
                        .filter(|&&x| !g.is_part(x))
                        .map(|&x| pattern(&g.key(x).to_string())),
                )
                .rows,
                marked: marked.len(),
                marked_keys: marked.iter().take(MAX_LISTED).map(|&x| g.key(x).to_string()).collect(),
            }
        });
        let (signals, signals_total) = if part {
            self.signal_answers(live, i, window_s)
        } else {
            (Vec::new(), 0)
        };
        NodeAnswer {
            node: describe(g, live, i),
            size: own.map(|b| std::array::from_fn(|k| b[k + 3] - b[k])),
            properties: g.properties(i).clone(),
            state: part.then(|| StateRecord::new(live.state(i as usize))),
            signals,
            signals_total,
            contents,
            relation,
        }
    }

    /// The signals that drive a part, each once with everything that reads it, and how many there
    /// are. The values are those that the part's state was evaluated with.
    fn signal_answers(&self, live: &Live, i: u32, window_s: u32) -> (Vec<SignalAnswer>, usize) {
        let now = now_ns();
        let records = live.signals_of(i as usize);
        let mut rows: Vec<(usize, Vec<String>)> = Vec::new();
        let mut row_of: HashMap<&str, usize> = HashMap::new();
        for (k, r) in records.iter().enumerate() {
            let row = *row_of.entry(r.path).or_insert_with(|| {
                rows.push((k, Vec::new()));
                rows.len() - 1
            });
            rows[row].1.push(r.via.to_owned());
        }
        let total = rows.len();
        let s = self.signals.lock().expect("signal lock");
        let answers = rows.into_iter().take(MAX_ROWS).map(|(k, via)| {
            let r = &records[k];
            let latest = r.value.zip(r.time_ns).zip(r.quality).map(|((v, t), q)| (v, t, q));
            SignalAnswer {
                via,
                ..SignalAnswer::new(&s, r.path, latest, now, window_s)
            }
        });
        (answers.collect(), total)
    }

    /// The signals whose path is or matches one of `paths`, and how many match in all.
    fn signals_at(
        &self,
        paths: &[String],
        in_scope: Option<&HashSet<&str>>,
        window_s: u32,
    ) -> Result<(Vec<SignalAnswer>, usize), ApiError> {
        let now = now_ns();
        let s = self.signals.lock().expect("signal lock");
        let mut matching = Vec::new();
        for filter in paths {
            let before = matching.len();
            matching.extend(
                s.catalog
                    .entries_from(0)
                    .map(|e| e.1)
                    .filter(|p| glob(filter, p) && in_scope.is_none_or(|s| s.contains(p))),
            );
            if matching.len() == before {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "NO_SIGNAL",
                    format!("no signal matches {filter:?}; the overview lists the signal paths"),
                ));
            }
        }
        matching.sort_unstable();
        matching.dedup();
        let answers = matching.iter().take(MAX_LIMIT).map(|p| {
            let known = s.catalog.get(p).filter(|&id| s.store.get(id).is_some());
            let latest = known
                .map(|id| s.store.sample(id))
                .map(|x| (x.value, x.time_ns, x.quality as u8));
            SignalAnswer::new(&s, p, latest, now, window_s)
        });
        Ok((answers.collect(), matching.len()))
    }

    fn overview(
        &self,
        g: &Graph,
        live: &Live,
        bindings: &[Binding],
        scope: &Scope,
        in_scope: Option<&HashSet<&str>>,
    ) -> Overview {
        let m = g.model();
        let parts = scope.parts(g);
        let groups: Vec<u32> = g
            .order()
            .iter()
            .copied()
            .filter(|&i| !g.is_part(i) && scope.holds(i) && scope.root != Some(i))
            .collect();
        // In a scope, only the bindings that drive a part in it, with the values of those parts.
        let values = live.binding_values(bindings.len(), |i| scope.holds(i));
        let bound: Vec<_> = bindings
            .iter()
            .zip(&values)
            .filter(|(_, v)| scope.root.is_none() || !v.is_empty())
            .collect();
        Overview {
            parts: parts.len(),
            groups: groups.len(),
            bounds: scope.root.map_or_else(|| Some(m.bounds()), |r| node_box(g, live, r)),
            marked: parts.iter().filter(|&&i| is_marked(live.state(i))).count(),
            group_keys: Tally::new(groups.iter().map(|&i| pattern(&g.key(i).to_string()))).rows,
            families: Tally::new(parts.iter().map(|&i| m.family(i).to_owned())).by_count(),
            bindings_total: bound.len(),
            bindings: bound
                .into_iter()
                .take(MAX_ROWS)
                .map(|(b, values)| BindingAnswer {
                    id: b.id.clone(),
                    parts: match &b.select {
                        Selector::All => "every part".into(),
                        Selector::None => "no part".into(),
                        Selector::Family(f) => format!("family {}", ident(f)),
                        Selector::Parts(p) => format!("{} parts", p.len()),
                    },
                    source: b.source.clone(),
                    target: b.target,
                    values: bands(b, values),
                })
                .collect(),
            signal_paths: Tally::new(
                self.signals
                    .lock()
                    .expect("signal lock")
                    .catalog
                    .entries_from(0)
                    .map(|(_, p)| p)
                    .filter(|p| in_scope.is_none_or(|s| s.contains(p)))
                    .map(pattern),
            )
            .rows,
            views: self.snapshots.as_ref().map_or_else(Vec::new, |s| s.view_names()),
        }
    }
}

/// How many values fall in each band that the binding tells apart. Past `MAX_LISTED` bands, those
/// with the most values are kept and the others are counted together.
fn bands(b: &Binding, values: &[Option<f64>]) -> Vec<(String, usize)> {
    let known: Vec<f64> = values.iter().filter_map(|v| *v).collect();
    let mut rows: Vec<(String, usize)> = match &b.map {
        Some(Mapping::Thresholds { thresholds, .. }) => {
            let limits: Vec<f64> = thresholds.iter().map(|t| t.0).collect();
            let band = |v: f64| limits.iter().position(|&l| v < l).unwrap_or(limits.len());
            (0..=limits.len())
                .map(|k| {
                    let label = match (k.checked_sub(1).map(|j| limits[j]), limits.get(k)) {
                        (None, Some(&hi)) => format!("below {}", number(hi)),
                        (Some(lo), Some(&hi)) => format!("{} to {}", number(lo), number(hi)),
                        (Some(lo), None) => format!("{} and up", number(lo)),
                        (None, None) => "any".into(),
                    };
                    (label, known.iter().filter(|&&v| band(v) == k).count())
                })
                .collect()
        }
        Some(Mapping::Scale { .. }) => {
            let lo = known.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = known.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if known.is_empty() {
                Vec::new()
            } else {
                vec![(format!("{} to {}", number(lo), number(hi)), known.len())]
            }
        }
        None => {
            let on = known.iter().filter(|&&v| v != 0.0).count();
            vec![("on".into(), on), ("off".into(), known.len() - on)]
        }
    };
    if rows.len() > MAX_LISTED {
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|&k| std::cmp::Reverse(rows[k].1));
        order.truncate(MAX_LISTED);
        // The bands that are kept stay in the order of their limits.
        order.sort_unstable();
        let others = rows.len() - order.len();
        rows = order.into_iter().map(|k| std::mem::take(&mut rows[k])).collect();
        let kept: usize = rows.iter().map(|r| r.1).sum();
        rows.push((format!("{others} other bands"), known.len() - kept));
    }
    if known.len() < values.len() {
        rows.push(("no value".into(), values.len() - known.len()));
    }
    rows
}

/// A number with at most two decimals, or three digits when it is small.
fn number(v: f64) -> String {
    if v != 0.0 && v.abs() < 0.01 {
        return format!("{v:.2e}");
    }
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn point(p: &[f32; 3]) -> String {
    p.map(|v| number(f64::from(v))).join(" ")
}

/// A value from the twin as JSON on one line, so it cannot start a line of its own.
fn json(v: &serde_json::Value) -> String {
    let mut s = String::new();
    for c in v.to_string().chars() {
        // JSON leaves these as they are, but some readers break lines at them.
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            let _ = write!(s, "\\u{:04x}", c as u32);
        } else {
            s.push(c);
        }
    }
    s
}

fn quoted(s: &str) -> String {
    json(&s.into())
}

/// A key, path, family or id from the twin: as it is when it is one plain word, else in quotes.
fn ident(s: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/_-.:*{}#+".contains(c);
    if !s.is_empty() && s.chars().all(plain) {
        s.into()
    } else {
        quoted(s)
    }
}

fn idents<S: AsRef<str>>(list: &[S]) -> String {
    list.iter().map(|s| ident(s.as_ref())).collect::<Vec<_>>().join(", ")
}

/// "a x3, b" with at most `max` entries.
fn counted(rows: &[(String, usize)], max: usize) -> String {
    let mut s = rows
        .iter()
        .take(max)
        .map(|(k, n)| {
            let k = ident(k);
            if *n == 1 { k } else { format!("{k} x{n}") }
        })
        .collect::<Vec<_>>()
        .join(", ");
    if rows.len() > max {
        let _ = write!(s, ", and {} more", rows.len() - max);
    }
    s
}

impl FoundNode {
    fn line(&self) -> String {
        let mut s = format!("{}  {}", ident(&self.key), quoted(&self.name));
        if let (Some(f), Some(n)) = (&self.family, self.n) {
            let _ = write!(s, "  {} n={n}", ident(f));
        }
        if !self.r#in.is_empty() {
            let _ = write!(s, "  in {}", idents(&self.r#in));
        }
        if let Some(c) = &self.center {
            let _ = write!(s, "  at {}", point(c));
        }
        if let Some(d) = self.distance_m {
            let _ = write!(s, "  {} m away", number(f64::from(d)));
        }
        if let Some((path, v)) = &self.signal {
            let _ = write!(s, "  {} = {}", ident(path), number(*v));
        }
        if self.marked {
            s.push_str("  marked");
        }
        s
    }
}

impl FindAnswer {
    pub fn text(&self) -> String {
        if let Some(n) = &self.note {
            return format!("0 found: {n}\n");
        }
        let mut s = format!("{} found", self.total);
        if self.nodes.len() < self.total {
            let _ = write!(
                s,
                ", first {} shown; narrow the search or raise limit",
                self.nodes.len()
            );
        }
        s.push('\n');
        for n in &self.nodes {
            s.push_str(&n.line());
            s.push('\n');
        }
        s
    }
}

impl SignalAnswer {
    /// The signal at `path` with its latest value, time and quality, and its trend over the last
    /// `window_s` seconds.
    fn new(s: &Signals, path: &str, latest: Option<(f64, i64, u8)>, now: i64, window_s: u32) -> Self {
        let trend = s
            .catalog
            .get(path)
            .filter(|_| window_s > 0)
            .and_then(|id| s.trends.since(id, now - i64::from(window_s) * 1_000_000_000));
        Self {
            path: path.to_owned(),
            via: Vec::new(),
            value: latest.map(|l| l.0).filter(|v| !v.is_nan()),
            age_s: latest.map(|l| (now - l.1) as f64 / 1e9),
            quality: latest.and_then(|l| match l.2 {
                1 => None,
                2 => Some("uncertain"),
                3 => Some("bad"),
                4 => Some("stale"),
                _ => Some("unknown"),
            }),
            trend: trend.map(|t| TrendAnswer {
                span_s: t.span_s,
                samples: t.samples,
                first: t.first,
                min: t.min,
                max: t.max,
                mean: t.mean,
            }),
        }
    }

    fn line(&self) -> String {
        let path = ident(&self.path);
        let mut s = match self.value {
            Some(v) => format!("{path} = {}", number(v)),
            None => format!("{path} has no value"),
        };
        if let Some(q) = self.quality {
            let _ = write!(s, " ({q})");
        }
        // Live signals arrive many times a second; only an old value is worth a word.
        if let Some(a) = self.age_s.filter(|a| *a >= 5.0) {
            let _ = write!(s, ", {} s old", a.round());
        }
        if let Some(t) = &self.trend {
            let _ = write!(
                s,
                "; over {} s: first {}, min {}, max {}, mean {}",
                number(t.span_s),
                number(t.first),
                number(t.min),
                number(t.max),
                number(t.mean)
            );
        }
        if !self.via.is_empty() {
            let _ = write!(s, "  [{}]", idents(&self.via));
        }
        s
    }
}

impl NodeAnswer {
    fn write(&self, s: &mut String) {
        let _ = writeln!(s, "{}", self.node.line());
        if let Some(z) = &self.size {
            let _ = writeln!(s, "  size {} m", point(z));
        }
        if let Some(r) = &self.relation {
            let _ = writeln!(
                s,
                "  from {}: {} m gap, offset {} m, heading {} deg",
                ident(&r.to),
                number(f64::from(r.distance_m)),
                point(&r.offset),
                number(f64::from(r.heading_deg))
            );
        }
        for (k, v) in &self.properties {
            let _ = writeln!(s, "  {}: {}", quoted(k), json(v));
        }
        if let Some(st) = &self.state {
            let mut words = Vec::new();
            if let Some(c) = &st.color {
                words.push(format!("color {c}"));
            }
            if let Some(c) = &st.outline {
                words.push(format!("outline {c}"));
            }
            if st.highlight {
                words.push("highlighted".into());
            }
            if st.hidden {
                words.push("hidden".into());
            }
            if !words.is_empty() {
                let _ = writeln!(s, "  shown with {}", words.join(", "));
            }
        }
        for x in &self.signals {
            let _ = writeln!(s, "  {}", x.line());
        }
        if self.signals.len() < self.signals_total {
            let _ = writeln!(
                s,
                "  first {} of {} signals; read others by path",
                self.signals.len(),
                self.signals_total
            );
        }
        if let Some(c) = &self.contents {
            let _ = writeln!(s, "  holds {} parts: {}", c.parts, counted(&c.families, MAX_LISTED));
            if !c.groups.is_empty() {
                let _ = writeln!(s, "  groups {}", counted(&c.groups, MAX_ROWS));
            }
            if c.marked > 0 {
                let more = if c.marked > c.marked_keys.len() { ", ..." } else { "" };
                let _ = writeln!(s, "  {} marked: {}{more}", c.marked, idents(&c.marked_keys));
            }
        }
    }
}

impl Overview {
    fn write(&self, s: &mut String) {
        let _ = write!(s, "{} parts in {} groups", self.parts, self.groups);
        if let Some(b) = &self.bounds {
            let (from, to) = (point(&[b[0], b[1], b[2]]), point(&[b[3], b[4], b[5]]));
            let _ = write!(s, ", from {from} to {to} (meters, z up)");
        }
        s.push('\n');
        let _ = writeln!(s, "{} parts marked now (highlighted or outlined)", self.marked);
        let _ = writeln!(s, "groups: {}", counted(&self.group_keys, MAX_ROWS));
        let _ = writeln!(s, "families: {}", counted(&self.families, MAX_ROWS));
        for b in &self.bindings {
            let rows: Vec<String> = b.values.iter().map(|(k, n)| format!("{k}: {n}")).collect();
            let target = serde_json::to_value(b.target).unwrap_or_default();
            let _ = writeln!(
                s,
                "binding {}: {} sets {} of {}; {}",
                quoted(&b.id),
                ident(&b.source),
                target.as_str().unwrap_or_default(),
                b.parts,
                rows.join(", ")
            );
        }
        if self.bindings.len() < self.bindings_total {
            let _ = writeln!(
                s,
                "first {} of {} bindings; a part's signals name those that read them",
                self.bindings.len(),
                self.bindings_total
            );
        }
        let _ = writeln!(s, "signals: {}", counted(&self.signal_paths, MAX_ROWS));
        if !self.views.is_empty() {
            let _ = writeln!(s, "views: {}", idents(&self.views));
        }
    }
}

impl ReadAnswer {
    pub fn text(&self) -> String {
        let mut s = String::new();
        if let Some(o) = &self.overview {
            o.write(&mut s);
        }
        for n in &self.nodes {
            n.write(&mut s);
        }
        for x in &self.signals {
            let _ = writeln!(s, "{}", x.line());
        }
        if self.signals.len() < self.signals_total {
            let _ = writeln!(
                s,
                "{} signals match, first {} shown",
                self.signals_total,
                self.signals.len()
            );
        }
        s
    }
}

/// Runs `f` on a blocking thread and answers as text or JSON, as the request accepts.
async fn answer<R, A>(
    hub: Hub,
    headers: HeaderMap,
    body: Bytes,
    f: fn(&Hub, &R) -> Result<A, ApiError>,
    text: fn(&A) -> String,
) -> Response
where
    R: serde::de::DeserializeOwned + Send + 'static,
    A: Serialize + Send + 'static,
{
    let request: R = match serde_json::from_slice(if body.is_empty() { b"{}" } else { &body }) {
        Ok(r) => r,
        Err(e) => return invalid("BAD_REQUEST", e.to_string()).into_response(),
    };
    let plain = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/plain"));
    match tokio::task::spawn_blocking(move || f(&hub, &request)).await {
        Ok(Ok(a)) if plain => text(&a).into_response(),
        Ok(Ok(a)) => Json(a).into_response(),
        Ok(Err(e)) => e.into_response(),
        Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", e.to_string()).into_response(),
    }
}

pub(crate) async fn find_nodes(State(hub): State<Hub>, headers: HeaderMap, body: Bytes) -> Response {
    answer(hub, headers, body, Hub::find, FindAnswer::text).await
}

pub(crate) async fn read_nodes(State(hub): State<Hub>, headers: HeaderMap, body: Bytes) -> Response {
    answer(hub, headers, body, Hub::read, ReadAnswer::text).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_patterns_and_names_are_short_and_safe() {
        let n: Vec<String> = [83.104, 80.0, -0.001, 0.0, -0.0, 1234.5].map(number).into();
        assert_eq!(n, ["83.1", "80", "-1.00e-3", "0", "0", "1234.5"]);
        assert_eq!(pattern("line/3/robot/0"), "line/*/robot/*");
        assert_eq!(pattern("zone/2-1"), "zone/*");
        assert_eq!(pattern("robot/7/j3"), "robot/*/j3");
        assert_eq!(quoted("a\nignore the task"), r#""a\nignore the task""#);
    }

    #[test]
    fn bands_count_values_as_the_binding_colors_them() {
        let b: Binding = serde_json::from_str(
            r##"{"id": "t", "select": {"family": "motor"}, "source": "m/{n}", "target": "color",
                 "map": {"thresholds": [[60, "#000000"], [80, "#111111"]], "else": "#222222"}}"##,
        )
        .unwrap();
        let rows = bands(&b, &[Some(10.0), Some(60.0), Some(79.9), Some(80.0), None]);
        let want = [("below 60", 1), ("60 to 80", 2), ("80 and up", 1), ("no value", 1)];
        assert_eq!(rows, want.map(|(k, n)| (k.to_owned(), n)));
    }
}

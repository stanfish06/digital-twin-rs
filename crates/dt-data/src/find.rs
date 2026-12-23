//! Search over the part model (record D43): words, family, properties, signal values and distance,
//! in one pass over a walk. The filters run cheapest first and count what each lets through, so a
//! search that finds nothing can say which condition ruled everything out.

use crate::model::{Aabb, Graph, Live, Properties};
use crate::state::InstanceState;
use crate::ui::glob;

/// What to look for. Every condition that is set has to hold.
#[derive(Clone, Debug, Default)]
pub struct Query<'a> {
    /// Words that all have to occur in the node's name, key, family and number, or properties.
    pub words: &'a str,
    /// Only parts (true) or only groups (false).
    pub parts: Option<bool>,
    pub family: Option<&'a str>,
    /// Only nodes below this one.
    pub under: Option<u32>,
    /// Only this node and those below it. `under` wins when both are set, so it has to be in here.
    pub scope: Option<u32>,
    /// Properties and the values they must have, compared as text without case.
    pub properties: Option<&'a Properties>,
    /// Only parts that a binding highlights or outlines now.
    pub marked: bool,
    pub signal: Option<SignalTest<'a>>,
    pub near: Option<Near>,
    /// Largest distance from `near`, in meters.
    pub within: Option<f32>,
    pub order: Order,
    pub limit: usize,
}

/// Parts driven by a signal whose path matches, with the latest value inside the limits.
#[derive(Clone, Copy, Debug)]
pub struct SignalTest<'a> {
    /// A `*` glob over the whole path, or words that all occur in it ("temp").
    pub path: &'a str,
    /// `path` is one whole path. As words, "motor/1/temp" would also find "motor/1/temp_limit".
    pub exact: bool,
    pub above: Option<f64>,
    pub below: Option<f64>,
}

impl SignalTest<'_> {
    fn path_matches(&self, path: &str) -> bool {
        if self.exact {
            return self.path == path;
        }
        if self.path.contains('*') {
            return glob(self.path, path);
        }
        words(self.path).all(|w| rank(w, path) > 0)
    }

    fn value_matches(&self, v: f64) -> bool {
        self.above.is_none_or(|a| v > a) && self.below.is_none_or(|b| v < b)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Near {
    Node(u32),
    Point([f32; 3]),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    /// Nearest first when `near` is set, else the best word match first.
    #[default]
    Best,
    /// By the value of the tested signal.
    Highest,
    Lowest,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub node: u32,
    /// Gap between the node's box and `near` in meters; 0 when they touch.
    pub distance: Option<f32>,
    /// The signal that passed the test, as an index into `Live::signals_of`, and its value.
    pub signal: Option<(usize, f64)>,
}

/// The best hits and how many nodes passed each filter in turn.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub total: usize,
    /// Nodes that match the words, kind, family, properties and place in the model.
    pub described: usize,
    /// Of those, the marked ones (all when `marked` is not asked for).
    pub marked: usize,
    /// Of those, the parts with a value on a signal whose path matches.
    pub with_signal: usize,
    /// Smallest and largest value on those signals.
    pub range: Option<(f64, f64)>,
    /// Of those, the parts whose value is inside the limits.
    pub in_limits: usize,
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

fn same(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

fn starts(text: &str, start: &str) -> bool {
    let mut t = text.chars().flat_map(char::to_lowercase);
    start.chars().flat_map(char::to_lowercase).all(|c| t.next() == Some(c))
}

/// How well `word` matches a word of `text`: 2 for the same word, 1 for its start or, for text
/// written without spaces such as Chinese, for any part of it. A plural finds the singular.
/// Numbers match whole, so "robot 1" does not find robot 12.
fn rank(word: &str, text: &str) -> u32 {
    let singular = word
        .strip_suffix(['s', 'S'])
        .filter(|w| w.len() > 2 && !w.ends_with(['s', 'S']));
    let number = word.chars().all(|c| c.is_ascii_digit());
    let mut best = 0;
    for t in words(text) {
        if same(t, word) || singular.is_some_and(|w| same(t, w)) {
            return 2;
        }
        if number {
            continue;
        }
        let part = starts(t, word) || singular.is_some_and(|w| starts(t, w)) || (!word.is_ascii() && t.contains(word));
        best = best.max(u32::from(part));
    }
    best
}

/// Whether the words of `phrase` follow each other in `text`.
fn has_phrase(phrase: &[&str], text: &str) -> bool {
    let t: Vec<&str> = words(text).collect();
    t.windows(phrase.len())
        .any(|w| w.iter().zip(phrase).all(|(a, b)| same(a, b)))
}

/// The score of a node for the query's words; none when a word is missing.
fn score(g: &Graph, i: u32, query: &[&str]) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let name = g.name(i);
    let key = g.key(i).to_string();
    // "motor 12" as panel titles and signal templates number it.
    let numbered = if g.is_part(i) {
        format!("{} {}", g.model().family(i as usize), g.model().ordinal(i as usize))
    } else {
        String::new()
    };
    let mut total = 0;
    for w in query {
        let mut best = rank(w, name).max(rank(w, &key)).max(rank(w, &numbered));
        if best < 2 {
            for v in g.properties(i).values() {
                best = best.max(match v {
                    serde_json::Value::String(s) => rank(w, s),
                    serde_json::Value::Number(n) => rank(w, &n.to_string()),
                    _ => 0,
                });
            }
        }
        if best == 0 {
            return None;
        }
        total += best;
    }
    for text in [name, &key, &numbered] {
        if has_phrase(query, text) {
            // The closer the text is to the phrase alone, the better.
            let extra = words(text).count() - query.len();
            total = total.max(2 * query.len() as u32) + 8u32.saturating_sub(extra as u32).max(1);
            break;
        }
    }
    Some(total)
}

fn has_properties(have: &Properties, want: &Properties) -> bool {
    let text = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    want.iter()
        .all(|(k, v)| have.get(k).is_some_and(|h| same(&text(h), &text(v))))
}

/// Whether a binding highlights or outlines the part.
pub fn is_marked(s: InstanceState) -> bool {
    s.flags & InstanceState::HIGHLIGHT != 0 || s.outline >> 24 != 0
}

/// Gap between two boxes in meters; 0 when they touch or overlap.
pub fn gap(a: &Aabb, b: &Aabb) -> f32 {
    (0..3)
        .map(|k| (b[k] - a[k + 3]).max(a[k] - b[k + 3]).max(0.0).powi(2))
        .sum::<f32>()
        .sqrt()
}

pub fn center(b: &Aabb) -> [f32; 3] {
    std::array::from_fn(|k| (b[k] + b[k + 3]) / 2.0)
}

/// Box of a node: a part where it is now, a group at rest; none for a group without parts.
pub fn node_box(g: &Graph, live: &Live, i: u32) -> Option<Aabb> {
    if g.is_part(i) {
        Some(live.bounds(g.model(), i as usize))
    } else {
        g.extent(i)
    }
}

fn center_distance(a: &Aabb, b: &Aabb) -> f32 {
    let (a, b) = (center(a), center(b));
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt()
}

/// Runs `q` over the graph. `live` must come from the graph's model and be stepped.
pub fn find(g: &Graph, live: &Live, q: &Query) -> Found {
    let query: Vec<&str> = words(q.words).collect();
    let below = q.under.or(q.scope).map(|r| g.subgraph(&[r], None));
    let nodes: &[u32] = below.as_ref().map_or(g.order(), |s| &s.nodes);
    let anchor = match q.near {
        Some(Near::Node(i)) => node_box(g, live, i),
        Some(Near::Point(p)) => Some([p[0], p[1], p[2], p[0], p[1], p[2]]),
        None => None,
    };
    // What is near a robot is neither its own arm nor the hall it stands in.
    let own: std::collections::HashSet<u32> = match q.near {
        Some(Near::Node(i)) => {
            let mut own: std::collections::HashSet<u32> = g.subgraph(&[i], None).nodes.into_iter().collect();
            let mut up = vec![i];
            while let Some(u) = up.pop() {
                for &c in g.containers(u) {
                    if own.insert(c) {
                        up.push(c);
                    }
                }
            }
            own
        }
        _ => Default::default(),
    };

    struct Candidate {
        hit: Hit,
        score: u32,
        center: f32,
        place: usize,
    }
    let mut found = Found::default();
    let mut all: Vec<Candidate> = Vec::new();
    for (place, &i) in nodes.iter().enumerate() {
        let part = g.is_part(i);
        if q.under == Some(i) || q.parts.is_some_and(|p| p != part) || own.contains(&i) {
            continue;
        }
        if let Some(f) = q.family
            && !(part && same(g.model().family(i as usize), f))
        {
            continue;
        }
        if q.properties.is_some_and(|p| !has_properties(g.properties(i), p)) {
            continue;
        }
        let Some(score) = score(g, i, &query) else { continue };
        found.described += 1;
        if q.marked && !(part && is_marked(live.state(i as usize))) {
            continue;
        }
        found.marked += 1;
        let mut signal = None;
        if let Some(t) = &q.signal {
            if !part {
                continue;
            }
            let values: Vec<(usize, f64)> = live
                .signals_of(i as usize)
                .iter()
                .enumerate()
                .filter(|(_, s)| t.path_matches(s.path))
                .filter_map(|(k, s)| Some((k, s.value.filter(|v| !v.is_nan())?)))
                .collect();
            if values.is_empty() {
                continue;
            }
            found.with_signal += 1;
            for &(_, v) in &values {
                found.range = Some(found.range.map_or((v, v), |(a, b)| (a.min(v), b.max(v))));
            }
            // A part can have several matching signals; the one that is reported leads the order.
            let pass = values.into_iter().filter(|&(_, v)| t.value_matches(v));
            signal = if q.order == Order::Lowest {
                pass.min_by(|a, b| a.1.total_cmp(&b.1))
            } else {
                pass.max_by(|a, b| a.1.total_cmp(&b.1))
            };
            if signal.is_none() {
                continue;
            }
        }
        found.in_limits += 1;
        let (mut distance, mut middle) = (None, 0.0);
        if q.near.is_some() {
            let (Some(a), Some(b)) = (&anchor, node_box(g, live, i)) else {
                continue;
            };
            let d = gap(a, &b);
            if q.within.is_some_and(|w| d > w) {
                continue;
            }
            distance = Some(d);
            middle = center_distance(a, &b);
        }
        all.push(Candidate {
            hit: Hit {
                node: i,
                distance,
                signal,
            },
            score,
            center: middle,
            place,
        });
    }
    found.total = all.len();
    let value = |c: &Candidate| c.hit.signal.map_or(f64::NAN, |(_, v)| v);
    all.sort_by(|a, b| {
        let first = match q.order {
            Order::Highest => value(b).total_cmp(&value(a)),
            Order::Lowest => value(a).total_cmp(&value(b)),
            Order::Best => a
                .hit
                .distance
                .unwrap_or(0.0)
                .total_cmp(&b.hit.distance.unwrap_or(0.0))
                .then(a.center.total_cmp(&b.center)),
        };
        // Walk order puts groups before the parts in them.
        first.then(b.score.cmp(&a.score)).then(a.place.cmp(&b.place))
    });
    all.truncate(q.limit);
    found.hits = all.into_iter().map(|c| c.hit).collect();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Model, ModelGroup, ModelInput, ModelMesh, ModelPart};
    use crate::signal::{Quality, Sample};
    use glam::{Affine3A, Vec3};
    use std::sync::Arc;

    fn mesh(family: &str) -> ModelMesh {
        ModelMesh {
            name: format!("{family}_1"),
            family: family.into(),
            normals: vec![[0.0, 0.0, 1.0]; 3],
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 1.0]],
            indices: vec![0, 1, 2],
        }
    }

    /// line/1 holds robot/1 (a base that carries an arm) and motors 0 to 11, one every 2 m along
    /// x; line/2 holds a pump named in Chinese.
    fn graph() -> Graph {
        let part = |id: u64, name: String, mesh: u32, mount: Option<u32>, x: f32, set: u32| ModelPart {
            part_id: id,
            name,
            mesh,
            mount,
            transform: Affine3A::from_translation(Vec3::new(x, 0.0, 0.0)),
            properties: set,
        };
        let group = |key: &str, name: &str, groups: Vec<u32>, parts: Vec<u32>| ModelGroup {
            key: key.into(),
            name: name.into(),
            properties: Properties::new(),
            groups,
            parts,
        };
        let mut parts = vec![
            part(100, "Base".into(), 1, None, 0.0, 0),
            part(101, "Arm".into(), 1, Some(0), 0.5, 0),
        ];
        parts.extend((0..12).map(|i| part(200 + i, "Drive".into(), 0, None, 2.0 + 2.0 * i as f32, 0)));
        parts.push(part(300, "冷却水泵".into(), 2, None, 100.0, 1));
        let mut set = Properties::new();
        set.insert("Vendor".into(), "Acme".into());
        set.insert("kw".into(), 5.into());
        let model = Model::new(ModelInput {
            meshes: vec![mesh("motor"), mesh("robot"), mesh("pump")],
            parts,
            groups: vec![
                group("line/1", "Line 1", vec![1], (2..14).collect()),
                group("line/1/robot/1", "Line 1 robot 1", vec![], vec![0]),
                group("line/2", "Line 2", vec![], vec![14]),
            ],
            property_sets: vec![Properties::new(), set],
        })
        .unwrap();
        Graph::build(Arc::new(model), &[]).unwrap()
    }

    /// Motor n reads 10 n degrees, except motor 11, which has no value; motor 7 is in alarm.
    fn live(g: &Graph) -> Live {
        let doc = serde_json::from_str(
            r##"{"bindings": [
                {"id": "t", "select": {"family": "motor"}, "source": "motor/{n}/temp", "target": "color",
                 "map": {"thresholds": [[60, "#000000"]], "else": "#FF0000"}},
                {"id": "a", "select": {"family": "motor"}, "source": "motor/{n}/alarm", "target": "highlight"}]}"##,
        )
        .unwrap();
        let (mut live, problems) = Live::new(g.model(), &doc);
        assert!(problems.is_empty(), "{problems:?}");
        let samples: Vec<Sample> = live
            .paths()
            .filter_map(|(id, path)| {
                let n: f64 = path.split('/').nth(1)?.parse().ok()?;
                let value = if path.ends_with("temp") {
                    10.0 * n
                } else {
                    f64::from(n == 7.0)
                };
                (n < 11.0).then_some(Sample {
                    id,
                    time_ns: 1,
                    quality: Quality::Good,
                    value,
                })
            })
            .collect();
        live.write(&samples);
        live.step(g.model(), 0.0);
        live
    }

    fn keys(g: &Graph, f: &Found) -> Vec<String> {
        f.hits.iter().map(|h| g.key(h.node).to_string()).collect()
    }

    #[test]
    fn words_match_whole_numbers_plurals_and_properties() {
        let g = graph();
        let live = live(&g);
        let search = |words: &str| {
            keys(
                &g,
                &find(
                    &g,
                    &live,
                    &Query {
                        words,
                        limit: 50,
                        ..Default::default()
                    },
                ),
            )
        };
        assert_eq!(search("motor 1"), ["part/201"], "not motors 10 and 11");
        assert_eq!(search("Motors").len(), 12);
        assert_eq!(search("acme 5"), ["part/300"]);
        assert_eq!(search("水泵"), ["part/300"]);
        assert_eq!(
            search("robot 1")[0],
            "part/101",
            "robot 1 of its family, as robot/1/j0 names it"
        );
        assert_eq!(
            search("line 1 robot 1")[0],
            "line/1/robot/1",
            "the whole phrase comes first"
        );
        assert!(search("robot 1 motor").is_empty());
        assert_eq!(search("").len(), g.len());
    }

    #[test]
    fn signal_limits_order_and_the_count_of_each_filter() {
        let g = graph();
        let live = live(&g);
        let test = |above, below| {
            Some(SignalTest {
                path: "temp",
                exact: false,
                above,
                below,
            })
        };
        let hot = Query {
            signal: test(Some(70.0), None),
            order: Order::Highest,
            limit: 2,
            ..Default::default()
        };
        let f = find(&g, &live, &hot);
        assert_eq!(keys(&g, &f), ["part/210", "part/209"]);
        assert_eq!((f.total, f.with_signal, f.in_limits), (3, 11, 3), "70 is not above 70");
        assert_eq!(f.range, Some((0.0, 100.0)));

        let cold = Query {
            order: Order::Lowest,
            signal: test(None, Some(20.0)),
            ..hot.clone()
        };
        assert_eq!(keys(&g, &find(&g, &live, &cold)), ["part/200", "part/201"]);

        let none = Query {
            signal: test(Some(500.0), None),
            ..hot.clone()
        };
        let f = find(&g, &live, &none);
        assert_eq!((f.total, f.with_signal, f.in_limits), (0, 11, 0));

        let marked = Query {
            marked: true,
            limit: 9,
            ..Default::default()
        };
        assert_eq!(keys(&g, &find(&g, &live, &marked)), ["part/207"]);

        let path = Query {
            signal: Some(SignalTest {
                path: "motor/*/alarm",
                exact: false,
                above: Some(0.0),
                below: None,
            }),
            limit: 9,
            ..Default::default()
        };
        assert_eq!(keys(&g, &find(&g, &live, &path)), ["part/207"]);
    }

    #[test]
    fn near_leaves_out_the_node_itself_and_what_holds_it() {
        let g = graph();
        let live = live(&g);
        let robot = g.find("line/1/robot/1").unwrap();
        let q = Query {
            near: Some(Near::Node(robot)),
            within: Some(5.0),
            limit: 9,
            ..Default::default()
        };
        let f = find(&g, &live, &q);
        assert_eq!(
            keys(&g, &f),
            ["part/200", "part/201", "part/202"],
            "neither the arm nor line/1"
        );
        // The robot's box ends at the arm's far side, x = 1.5.
        assert_eq!(f.hits[0].distance, Some(0.5));

        let below = Query {
            under: g.find("line/2"),
            near: Some(Near::Point([0.0; 3])),
            limit: 9,
            ..Default::default()
        };
        assert_eq!(keys(&g, &find(&g, &live, &below)), ["part/300"]);
    }

    #[test]
    fn a_whole_path_is_not_read_as_words() {
        let test = |exact| SignalTest {
            path: "motor/1/temp",
            exact,
            above: None,
            below: None,
        };
        assert!(test(false).path_matches("motor/1/temp_limit"));
        assert!(!test(true).path_matches("motor/1/temp_limit"));
        assert!(test(true).path_matches("motor/1/temp"));
    }

    #[test]
    fn a_scope_holds_its_own_node() {
        let g = graph();
        let live = live(&g);
        let within = |under: Option<&str>, scope: &str| {
            let q = Query {
                under: under.and_then(|k| g.find(k)),
                scope: g.find(scope),
                limit: 9,
                ..Default::default()
            };
            keys(&g, &find(&g, &live, &q))
        };
        assert_eq!(within(None, "part/300"), ["part/300"]);
        assert_eq!(within(None, "line/2"), ["line/2", "part/300"]);
        assert_eq!(within(Some("line/2"), "line/2"), ["part/300"]);
    }
}

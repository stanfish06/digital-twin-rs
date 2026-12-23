//! How parts enter and leave a line (record D40). A `sources` entry of the document's `physics` takes
//! parts from a pool of dynamic bodies and puts them in at a gate, one per interval; an `exits`
//! entry takes them out again in a zone. A pool part that is out waits at its rest pose and touches
//! nothing. This module keeps the timing; the runtime moves the bodies.

use crate::chance::{Span, TimeSpec};
use crate::handling::{read, sorted};
use crate::motion::{Drive, MotionPart, MotionSelect, Value, expand, value};
use crate::physics::{BodyKind, Resolved};
use crate::{Catalog, SignalId, Store};
use serde::{Deserialize, Serialize};

/// Path template of the parts a gate or an exit has let through, about the part it stands at.
pub const COUNT_SIGNAL: &str = "physics/{part}/count";

/// Puts parts in at each part `by` picks. All its gates share one pool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSpec {
    pub id: String,
    /// The pool: dynamic bodies, all out at first. The one that has been out longest goes in next.
    pub take: MotionSelect,
    /// Parts the gates stand at.
    pub by: MotionSelect,
    /// Where a part's origin goes in, m in the gate part's frame. The part has the gate's
    /// orientation.
    #[serde(default)]
    pub at: [f32; 3],
    /// Seconds from one part to the next at a gate. A gate that has to wait for room or for a part
    /// starts the next interval when its part goes in.
    pub every: TimeSpec,
    /// Room the gate needs around a part before it goes in, m.
    #[serde(default = "default_gap")]
    pub gap: f32,
    /// Closed below 0.5 and while its signal has no value; open when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Drive>,
}

fn default_gap() -> f32 {
    0.05
}

/// Takes pool parts out at each part `by` picks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitSpec {
    pub id: String,
    pub by: MotionSelect,
    /// A part leaves once its center of mass is in this box and nothing holds it.
    pub zone: ZoneSpec,
    /// Seconds it stays there first.
    #[serde(default)]
    pub after: f64,
}

/// A box in a part's frame, m.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZoneSpec {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl ZoneSpec {
    pub(crate) fn check(&self) -> Result<(), String> {
        let ok = |k: usize| self.min[k].is_finite() && self.max[k].is_finite() && self.min[k] < self.max[k];
        if (0..3).all(ok) {
            Ok(())
        } else {
            Err("the zone's min must be below its max".into())
        }
    }

    pub fn holds(&self, p: [f32; 3]) -> bool {
        (0..3).all(|k| p[k] >= self.min[k] && p[k] <= self.max[k])
    }
}

#[derive(Clone, Debug)]
struct Gate {
    entry: usize,
    part: usize,
    every: Span,
    when: Option<Value>,
    /// Simulation time the interval runs from, and its length once drawn.
    from: f64,
    wait: Option<f64>,
    count: String,
}

#[derive(Clone, Debug)]
struct Exit {
    entry: usize,
    part: usize,
    count: String,
}

/// The `sources` and `exits` entries resolved against the bodies.
#[derive(Clone, Debug, Default)]
pub struct Flow {
    sources: Vec<SourceSpec>,
    exits: Vec<ExitSpec>,
    /// Bodies of each source's pool.
    pools: Vec<Vec<usize>>,
    gates: Vec<Gate>,
    ends: Vec<Exit>,
    /// Entries that select no part, by id.
    pub empty: Vec<String>,
}

impl Flow {
    /// `seed` starts the random intervals.
    pub fn resolve(
        sources: &[SourceSpec],
        exits: &[ExitSpec],
        parts: &[MotionPart],
        bodies: &Resolved,
        catalog: &mut Catalog,
        seed: u64,
    ) -> Result<Self, String> {
        let mut out = Self {
            sources: sources.to_vec(),
            exits: exits.to_vec(),
            ..Self::default()
        };
        let body_of = |part: usize| bodies.bodies.iter().position(|b| b.part == part);
        let dynamic = |body: usize| bodies.bodies[body].kind == BodyKind::Dynamic;
        // Parts gates and exits stand at. The pose of a dynamic one is the solver's.
        let stands = |select: &MotionSelect| -> Result<Vec<usize>, String> {
            let found: Vec<usize> = (0..parts.len()).filter(|&i| select.matches(&parts[i])).collect();
            match found.iter().find(|&&i| body_of(i).is_some_and(dynamic)) {
                Some(&i) => Err(format!("part {} of `by` is a dynamic body", parts[i].part_id)),
                None => Ok(found),
            }
        };
        for (entry, s) in sources.iter().enumerate() {
            let fail = |m: String| format!("physics source {:?}: {m}", s.id);
            if !(s.at.iter().all(|x| x.is_finite()) && s.gap.is_finite() && s.gap >= 0.0) {
                return Err(fail("at must be finite and gap finite and not negative".into()));
            }
            let mut pool = Vec::new();
            for (i, p) in parts.iter().enumerate().filter(|(_, p)| s.take.matches(p)) {
                match body_of(i).filter(|&b| dynamic(b)) {
                    Some(b) => pool.push(b),
                    None => return Err(fail(format!("part {} is not a dynamic body", p.part_id))),
                }
            }
            let by = stands(&s.by).map_err(fail)?;
            if by.is_empty() || pool.is_empty() {
                out.empty.push(s.id.clone());
            }
            for part in by {
                let name = format!("{}/{}", s.id, parts[part].part_id);
                out.gates.push(Gate {
                    entry,
                    part,
                    every: Span::resolve(&s.every, parts, part, catalog, seed, &name)
                        .map_err(|e| fail(format!("every: {e}")))?,
                    when: (s.when.as_ref())
                        .map(|d| value(d, parts, part, catalog).map_err(fail))
                        .transpose()?,
                    from: 0.0,
                    wait: Some(0.0),
                    count: expand(COUNT_SIGNAL, parts, part),
                });
            }
            out.pools.push(pool);
        }
        for (entry, e) in exits.iter().enumerate() {
            let fail = |m: String| format!("physics exit {:?}: {m}", e.id);
            e.zone.check().map_err(fail)?;
            if !(e.after.is_finite() && e.after >= 0.0) {
                return Err(fail("after must be finite and not negative".into()));
            }
            let by = stands(&e.by).map_err(fail)?;
            if by.is_empty() {
                out.empty.push(e.id.clone());
            }
            out.ends.extend(by.into_iter().map(|part| Exit {
                entry,
                part,
                count: expand(COUNT_SIGNAL, parts, part),
            }));
        }
        let mut at: Vec<usize> = (out.gates.iter().map(|g| g.part))
            .chain(out.ends.iter().map(|e| e.part))
            .collect();
        at.sort_unstable();
        if let Some(w) = at.windows(2).find(|w| w[0] == w[1]) {
            return Err(format!(
                "physics: two sources or exits stand at part {}, which has one count",
                parts[w[0]].part_id
            ));
        }
        Ok(out)
    }

    /// Gates, which `due` and the functions about a gate number from 0.
    pub fn gates(&self) -> usize {
        self.gates.len()
    }

    /// Part the gate stands at.
    pub fn gate_part(&self, g: usize) -> usize {
        self.gates[g].part
    }

    /// Entry of `sources` the gate belongs to.
    pub fn gate_spec(&self, g: usize) -> &SourceSpec {
        &self.sources[self.gates[g].entry]
    }

    /// Bodies the gate may put in.
    pub fn pool(&self, g: usize) -> &[usize] {
        &self.pools[self.gates[g].entry]
    }

    /// Every body of a pool, ascending.
    pub fn pooled(&self) -> Vec<usize> {
        let mut all: Vec<usize> = self.pools.iter().flatten().copied().collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Exits, numbered from 0.
    pub fn exits(&self) -> usize {
        self.ends.len()
    }

    pub fn exit_part(&self, e: usize) -> usize {
        self.ends[e].part
    }

    pub fn exit_spec(&self, e: usize) -> &ExitSpec {
        &self.exits[self.ends[e].entry]
    }

    /// Paths of the count signals: the gates', then the exits'.
    pub fn counts(&self) -> impl Iterator<Item = &str> + '_ {
        (self.gates.iter().map(|g| g.count.as_str())).chain(self.ends.iter().map(|e| e.count.as_str()))
    }

    /// Signals the intervals and `when` read, each once.
    pub fn signals(&self) -> Vec<SignalId> {
        let of = |g: &Gate| [g.every.signal(), g.when.as_ref().and_then(Value::signal)];
        sorted(self.gates.iter().flat_map(of).flatten())
    }

    /// Gates that are open and whose interval is over at simulation time `t`, `dt` after the last
    /// call. The first part is due at once; an interval without a value yet does not end.
    pub fn due(&mut self, t: f64, dt: f64, store: &Store) -> Vec<usize> {
        let mut out = Vec::new();
        for (k, g) in self.gates.iter_mut().enumerate() {
            let open = g
                .when
                .as_mut()
                .is_none_or(|w| read(w, t, dt, store).is_some_and(|v| v >= 0.5));
            g.wait = g.wait.or_else(|| g.every.draw(t, store));
            if open && g.wait.is_some_and(|w| t >= g.from + w) {
                out.push(k);
            }
        }
        out
    }

    /// Gate `g` put a part in at `t`: starts its next interval. A gate that did not have to wait
    /// counts from when it was due, so steps do not add up to a slower rate.
    pub fn passed(&mut self, g: usize, t: f64, dt: f64) {
        let g = &mut self.gates[g];
        let due = g.from + g.wait.take().unwrap_or(0.0);
        g.from = if t - due < dt { due } else { t };
    }

    /// Starts every interval over at `t`, with the draws of the first run.
    pub fn restart(&mut self, t: f64) {
        for g in &mut self.gates {
            g.every.restart();
            (g.from, g.wait) = (t, Some(0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::PhysicsSpec;
    use crate::{Quality, Sample};

    fn parts() -> Vec<MotionPart<'static>> {
        let p = |part_id, family, n| MotionPart {
            part_id,
            family,
            mesh: family,
            n,
            parent: None,
            groups: &[],
        };
        vec![
            p(10, "infeed", 0),
            p(11, "outfeed", 0),
            p(20, "crate", 0),
            p(21, "crate", 1),
            p(30, "floor", 0),
        ]
    }

    fn resolve(source: &str, exit: &str, catalog: &mut Catalog) -> Result<Flow, String> {
        let s: PhysicsSpec = serde_json::from_str(&format!(
            r#"{{"bodies": [{{"id": "crates", "select": {{"family": "crate"}}, "kind": "dynamic"}},
                            {{"id": "floor", "select": {{"family": "floor"}}}}],
                 "sources": [{{"id": "in", "by": {{"family": "infeed"}}, {source}}}],
                 "exits": [{{"id": "out", {exit}}}]}}"#
        ))
        .unwrap();
        let r = s.resolve(&parts(), &[]).unwrap();
        Flow::resolve(&s.sources, &s.exits, &parts(), &r, catalog, s.seed)
    }

    const EXIT: &str = r#""by": {"family": "outfeed"}, "zone": {"min": [-1, -1, 0], "max": [1, 1, 2]}"#;

    #[test]
    fn a_gate_keeps_its_rate_and_starts_over_after_it_waited() {
        let mut cat = Catalog::default();
        let mut f = resolve(
            r#""take": {"family": "crate"}, "every": 1.01, "when": {"signal": "feed"}"#,
            EXIT,
            &mut cat,
        )
        .unwrap();
        assert_eq!(
            (f.gates(), f.exits(), f.pool(0), f.pooled()),
            (1, 1, &[0, 1][..], vec![0, 1])
        );
        assert_eq!(f.counts().collect::<Vec<_>>(), ["physics/10/count", "physics/11/count"]);
        let mut store = Store::default();
        let feed = cat.intern("feed");
        assert_eq!(f.signals(), [feed]);
        assert!(
            f.due(0.0, 0.1, &store).is_empty(),
            "closed while its signal has no value"
        );
        store.write(&[Sample {
            id: feed,
            time_ns: 0,
            quality: Quality::Good,
            value: 1.0,
        }]);
        // 1000 s of 0.1 s steps: 1.01 s apart on average, though each waits for a step.
        let mut n = 0;
        for k in 0..10_000 {
            let t = k as f64 * 0.1;
            for g in f.due(t, 0.1, &store) {
                f.passed(g, t, 0.1);
                n += 1;
            }
        }
        assert_eq!(n, 991);
        // Blocked for 5 s: one part goes in, not five.
        let t = 1010.0;
        assert_eq!(f.due(t, 0.1, &store), [0]);
        f.passed(0, t, 0.1);
        assert!(f.due(t + 0.9, 0.1, &store).is_empty());
    }

    #[test]
    fn a_restart_repeats_the_random_intervals() {
        let source = r#""take": {"family": "crate"}, "every": {"law": "exponential", "mean": 5}"#;
        let mut f = resolve(source, EXIT, &mut Catalog::default()).unwrap();
        let mut run = |from: usize| -> Vec<usize> {
            f.restart(from as f64);
            let mut at = Vec::new();
            for k in 0..200 {
                let t = (from + k) as f64;
                for g in f.due(t, 1.0, &Store::default()) {
                    f.passed(g, t, 1.0);
                    at.push(k);
                }
            }
            at
        };
        let first = run(0);
        assert!(first.len() > 20, "{first:?}");
        assert_eq!(run(1000), first);
    }

    #[test]
    fn wrong_entries_are_refused_and_empty_ones_named() {
        let bad = |source: &str, exit: &str| resolve(source, exit, &mut Catalog::default());
        let ok = r#""take": {"family": "crate"}, "every": 1"#;
        assert!(
            bad(r#""take": {"family": "floor"}, "every": 1"#, EXIT)
                .unwrap_err()
                .contains("part 30")
        );
        assert!(
            bad(r#""take": {"family": "crate"}, "every": -1"#, EXIT)
                .unwrap_err()
                .contains("every")
        );
        let flat = r#""by": {"family": "outfeed"}, "zone": {"min": [0, 0, 0], "max": [1, 1, 0]}"#;
        assert!(bad(ok, flat).unwrap_err().contains("zone"));
        let same = EXIT.replace("outfeed", "infeed");
        assert!(bad(ok, &same).unwrap_err().contains("part 10"));
        let on_crate = EXIT.replace("outfeed", "crate");
        assert!(bad(ok, &on_crate).unwrap_err().contains("dynamic"));
        let f = bad(
            r#""take": {"family": "none"}, "every": 1"#,
            &EXIT.replace("outfeed", "none"),
        )
        .unwrap();
        assert_eq!(f.empty, ["in", "out"]);
    }
}

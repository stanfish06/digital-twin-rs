//! Sensors that count parts in a zone, and stations that run a line by steps (record D48). A station
//! waits on signals, sets signals and moves joints, as a line controller would, and keeps how long it
//! was busy, blocked, waiting and down. This module keeps the steps and the clock; the runtime counts
//! what is in the zones and hands the writes to the signals.

use crate::chance::{Span, TimeSpec};
use crate::flow::ZoneSpec;
use crate::handling::sorted;
use crate::motion::{Drive, MotionPart, MotionSelect, Value, expand, value};
use crate::physics::{BodyKind, Resolved};
use crate::{Catalog, SignalId, Store};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Joint angles or other signals a station moves to together, by name.
pub type Poses = BTreeMap<String, BTreeMap<String, f64>>;

/// Counts the bodies whose center of mass is in a box at each part `by` picks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SensorSpec {
    pub id: String,
    pub by: MotionSelect,
    /// Dynamic bodies it sees.
    pub take: MotionSelect,
    /// In the frame of the `by` part.
    pub zone: ZoneSpec,
    /// Path template of the count, written when it changes.
    pub signal: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StationSpec {
    pub id: String,
    /// One station per entry, with `{name}` replaced by its value in every string of the spec, for
    /// stations that differ in their signals only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub each: Vec<BTreeMap<String, String>>,
    /// Off below 0.5 and while its signal has no value; on when absent. A station that is switched off
    /// finishes its steps first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Drive>,
    /// Run in order, over and over.
    pub steps: Vec<StationStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fails: Option<FailSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum StationStep {
    /// Writes signals. Conditions see them from the next step of the simulation on. One set to a
    /// signal follows it until a station sets or moves it again.
    Set { set: BTreeMap<String, Drive> },
    /// Waits until the condition holds.
    Until {
        until: Condition,
        /// `waiting` when absent.
        #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
        state: Option<StationState>,
        /// The time counts as `blocked` while this holds, whatever `as` says: a part on its way out
        /// is work until the belt that takes it stops.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocked_while: Option<Condition>,
    },
    /// Moves the signals of a pose from where they are, starting and ending without a jump in speed.
    Move {
        #[serde(rename = "move")]
        pose: String,
        over: TimeSpec,
        /// `busy` when absent.
        #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
        state: Option<StationState>,
    },
    /// Lets time pass.
    For {
        #[serde(rename = "for")]
        time: TimeSpec,
        /// `busy` when absent.
        #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
        state: Option<StationState>,
    },
}

/// A signal without a value counts as 0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Condition {
    Any {
        any: Vec<Condition>,
    },
    All {
        all: Vec<Condition>,
    },
    Signal {
        signal: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_least: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<f64>,
    },
}

/// Breakdowns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailSpec {
    /// Busy seconds until the station breaks down; 0 is never.
    pub after: TimeSpec,
    /// Seconds until it runs again, from the step and time it stopped at.
    #[serde(rename = "for")]
    pub repair: TimeSpec,
    /// What signals of its steps are meanwhile, such as 0 for the speed of its belt. After the repair
    /// each is what it was, or follows what it followed. Any other signal stays as the steps left it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set: BTreeMap<String, f64>,
}

/// What a station's time goes to. The numbers are the values of its `state` signal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StationState {
    /// Nothing to work on.
    #[default]
    Waiting = 0,
    Busy = 1,
    /// Done, but its part cannot leave.
    Blocked = 2,
    Down = 3,
    Off = 4,
}

impl StationState {
    pub const ALL: [Self; 5] = [Self::Waiting, Self::Busy, Self::Blocked, Self::Down, Self::Off];
}

#[derive(Clone, Debug)]
enum Test {
    Any(Vec<Test>),
    All(Vec<Test>),
    Signal(SignalId, Option<f64>, Option<f64>),
}

impl Test {
    fn resolve(c: &Condition, catalog: &mut Catalog) -> Result<Self, String> {
        let mut list = |v: &[Condition]| -> Result<Vec<Self>, String> {
            if v.is_empty() {
                return Err("an empty any or all".into());
            }
            v.iter().map(|c| Self::resolve(c, catalog)).collect()
        };
        Ok(match c {
            Condition::Any { any } => Self::Any(list(any)?),
            Condition::All { all } => Self::All(list(all)?),
            Condition::Signal {
                signal,
                at_least,
                below,
            } => {
                if at_least.is_none() && below.is_none() {
                    return Err(format!("the condition on {signal:?} needs at_least or below"));
                }
                Self::Signal(catalog.intern(signal), *at_least, *below)
            }
        })
    }

    fn holds(&self, store: &Store) -> bool {
        match self {
            Self::Any(v) => v.iter().any(|t| t.holds(store)),
            Self::All(v) => v.iter().all(|t| t.holds(store)),
            Self::Signal(id, at_least, below) => {
                let v = store.get(*id).unwrap_or(0.0);
                at_least.is_none_or(|a| v >= a) && below.is_none_or(|b| v < b)
            }
        }
    }

    fn signals(&self, out: &mut Vec<SignalId>) {
        match self {
            Self::Any(v) | Self::All(v) => v.iter().for_each(|t| t.signals(out)),
            Self::Signal(id, ..) => out.push(*id),
        }
    }
}

#[derive(Clone, Debug)]
enum Step {
    Set(Vec<(String, Value)>),
    /// What it waits for, what blocks it meanwhile, and what it does otherwise.
    Until(Test, Option<Test>, StationState),
    /// Signals to move, each with its goal; none for a step that only takes time.
    Timed(Vec<(String, SignalId, f64)>, Span, StationState),
}

/// A timed step that has begun.
#[derive(Clone, Debug)]
struct Begun {
    total: f64,
    left: f64,
    /// Values the signals of a move started from.
    from: Vec<f64>,
}

#[derive(Clone, Debug)]
struct Fails {
    after: Span,
    repair: Span,
    /// Signals to set while it is down.
    set: Vec<(String, SignalId, f64)>,
    /// Busy time left until the next breakdown as a multiple of the mean, once drawn, so a mean that
    /// changes counts at once.
    left: Option<f64>,
}

impl Fails {
    /// Counts up to `busy` seconds of work. When a breakdown comes first, returns the seconds until
    /// then and those of the repair.
    fn wear(&mut self, busy: f64, t: f64, store: &Store) -> Option<(f64, f64)> {
        let mean = self.after.mean(t, store).filter(|m| *m > 0.0)?;
        let left = mean * self.left.take().unwrap_or_else(|| self.after.share());
        if left > busy {
            self.left = Some((left - busy) / mean);
            return None;
        }
        Some((left, self.repair.draw(t, store).unwrap_or(0.0)))
    }
}

#[derive(Clone, Debug)]
struct Station {
    id: String,
    when: Option<Value>,
    steps: Vec<Step>,
    fails: Option<Fails>,
    at: usize,
    begun: Option<Begun>,
    /// Seconds until the repair is done.
    down: Option<f64>,
    /// Signals the breakdown set, with what each followed and its value from before.
    held: Vec<(String, Option<Value>, f64)>,
    totals: StationTotals,
    /// `state`, `cycles` and `failures` last written.
    told: [Option<f64>; 3],
    /// Signals its steps write and what they start from.
    starts: BTreeMap<String, f64>,
}

/// What a station did since the start or the last restart.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StationTotals {
    pub state: StationState,
    /// Seconds in each state, by its number.
    pub seconds: [f64; 5],
    /// Times it went through its steps.
    pub cycles: u64,
    /// Breakdowns.
    pub failures: u64,
}

impl StationTotals {
    /// What it did after `was`, an earlier reading of the same station.
    pub fn since(&self, was: &Self) -> Self {
        let mut seconds = self.seconds;
        seconds.iter_mut().zip(was.seconds).for_each(|(s, w)| *s -= w);
        Self {
            state: self.state,
            seconds,
            cycles: self.cycles - was.cycles,
            failures: self.failures - was.failures,
        }
    }

    fn spend(&mut self, state: StationState, seconds: f64) {
        self.state = state;
        self.seconds[state as usize] += seconds;
    }
}

/// A breakdown (`down`) or the end of its repair.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub station: usize,
    pub down: bool,
    /// Seconds the repair takes.
    pub seconds: f64,
}

/// Signals that follow another, with the value last written.
type Follows = BTreeMap<String, (Value, Option<f64>)>;

/// The `stations` entries resolved.
#[derive(Clone, Debug, Default)]
pub struct Stations {
    items: Vec<Station>,
    follows: Follows,
}

/// Fills the `each` values of an entry into its strings: one spec per value set.
fn instances(spec: &StationSpec) -> Result<Vec<StationSpec>, String> {
    fn fill(v: &mut serde_json::Value, with: &BTreeMap<String, String>) {
        let put = |s: &str| {
            with.iter()
                .fold(s.to_owned(), |s, (k, v)| s.replace(&format!("{{{k}}}"), v))
        };
        match v {
            serde_json::Value::String(s) => *s = put(s),
            serde_json::Value::Array(a) => a.iter_mut().for_each(|v| fill(v, with)),
            serde_json::Value::Object(o) => {
                *o = std::mem::take(o)
                    .into_iter()
                    .map(|(k, mut v)| {
                        fill(&mut v, with);
                        (put(&k), v)
                    })
                    .collect();
            }
            _ => {}
        }
    }
    if spec.each.is_empty() {
        return Ok(vec![spec.clone()]);
    }
    let mut plain = spec.clone();
    let each = std::mem::take(&mut plain.each);
    let plain = serde_json::to_value(plain).map_err(|e| e.to_string())?;
    each.iter()
        .map(|with| {
            let mut v = plain.clone();
            fill(&mut v, with);
            serde_json::from_value(v).map_err(|e| e.to_string())
        })
        .collect()
}

/// The first string of the spec with a `{name}` nothing fills.
fn unfilled(v: &serde_json::Value) -> Option<String> {
    let open = |s: &str| s.contains('{').then(|| s.to_owned());
    match v {
        serde_json::Value::String(s) => open(s),
        serde_json::Value::Array(a) => a.iter().find_map(unfilled),
        serde_json::Value::Object(o) => o.iter().find_map(|(k, v)| open(k).or_else(|| unfilled(v))),
        _ => None,
    }
}

impl Stations {
    /// `defaults` are the document's: what the signals the stations write start from, else 0. `seed`
    /// starts the random times.
    pub fn resolve(
        specs: &[StationSpec],
        poses: &Poses,
        defaults: &BTreeMap<String, f64>,
        catalog: &mut Catalog,
        seed: u64,
    ) -> Result<Self, String> {
        // Amounts resolve about a part; a station's have no template left to fill from it.
        let none = [MotionPart {
            part_id: 0,
            family: "",
            mesh: "",
            n: 0,
            parent: None,
            groups: &[],
        }];
        let mut out = Self::default();
        let mut ids = HashSet::new();
        for spec in specs {
            for s in instances(spec).map_err(|e| format!("physics station {:?}: {e}", spec.id))? {
                let fail = |m: String| format!("physics station {:?}: {m}", s.id);
                if let Some(left) = serde_json::to_value(&s).ok().as_ref().and_then(unfilled) {
                    return Err(fail(format!("nothing fills {left:?}")));
                }
                if !ids.insert(s.id.clone()) {
                    return Err(fail("two stations have this id".into()));
                }
                if !(s.steps.iter()).any(|x| !matches!(x, StationStep::Set { .. })) {
                    return Err(fail("it needs a step that takes time or waits".into()));
                }
                let span = |t: &TimeSpec, catalog: &mut Catalog, name: &str| {
                    Span::resolve(t, &none, 0, catalog, seed, &format!("{}/{name}", s.id)).map_err(fail)
                };
                let mut starts = BTreeMap::new();
                let mut steps = Vec::new();
                for (k, step) in s.steps.iter().enumerate() {
                    let name = format!("step {k}");
                    steps.push(match step {
                        StationStep::Set { set } => {
                            let mut to = Vec::new();
                            for (path, d) in set {
                                starts.insert(path.clone(), 0.0);
                                to.push((path.clone(), value(d, &none, 0, catalog).map_err(fail)?));
                            }
                            Step::Set(to)
                        }
                        StationStep::Until {
                            until,
                            state,
                            blocked_while,
                        } => {
                            let blocked = blocked_while.as_ref().map(|c| Test::resolve(c, catalog));
                            Step::Until(
                                Test::resolve(until, catalog).map_err(fail)?,
                                blocked.transpose().map_err(fail)?,
                                state.unwrap_or_default(),
                            )
                        }
                        StationStep::Move { pose, over, state } => {
                            let goal = (poses.get(pose)).ok_or_else(|| fail(format!("no pose {pose:?}")))?;
                            starts.extend(goal.keys().map(|path| (path.clone(), 0.0)));
                            let to = (goal.iter())
                                .map(|(path, v)| (path.clone(), catalog.intern(path), *v))
                                .collect();
                            Step::Timed(to, span(over, catalog, &name)?, state.unwrap_or(StationState::Busy))
                        }
                        StationStep::For { time, state } => Step::Timed(
                            Vec::new(),
                            span(time, catalog, &name)?,
                            state.unwrap_or(StationState::Busy),
                        ),
                    });
                }
                for (path, v) in &mut starts {
                    *v = defaults.get(path).copied().unwrap_or(0.0);
                }
                let fails = match &s.fails {
                    Some(f) => Some(Fails {
                        after: span(&f.after, catalog, "after")?,
                        repair: span(&f.repair, catalog, "repair")?,
                        set: (f.set.iter())
                            .map(|(path, v)| match starts.contains_key(path) {
                                true => Ok((path.clone(), catalog.intern(path), *v)),
                                false => Err(fail(format!("a breakdown sets {path:?}, which no step does"))),
                            })
                            .collect::<Result<_, _>>()?,
                        left: None,
                    }),
                    None => None,
                };
                let when = s.when.as_ref().map(|d| value(d, &none, 0, catalog).map_err(fail));
                out.items.push(Station {
                    when: when.transpose()?,
                    steps,
                    fails,
                    at: 0,
                    begun: None,
                    down: None,
                    held: Vec::new(),
                    totals: StationTotals::default(),
                    told: [None; 3],
                    starts,
                    id: s.id,
                });
            }
        }
        Ok(out)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Id of station `k`, in document order.
    pub fn id(&self, k: usize) -> &str {
        &self.items[k].id
    }

    pub fn totals(&self, k: usize) -> StationTotals {
        self.items[k].totals
    }

    /// Signals the stations read, each once.
    pub fn signals(&self) -> Vec<SignalId> {
        let mut ids = Vec::new();
        for s in &self.items {
            ids.extend(s.when.as_ref().and_then(Value::signal));
            ids.extend(
                s.fails
                    .iter()
                    .flat_map(|f| [f.after.signal(), f.repair.signal()])
                    .flatten(),
            );
            for step in &s.steps {
                match step {
                    Step::Set(to) => ids.extend(to.iter().filter_map(|(_, v)| v.signal())),
                    Step::Until(test, blocked, _) => {
                        test.signals(&mut ids);
                        blocked.iter().for_each(|b| b.signals(&mut ids));
                    }
                    Step::Timed(to, span, _) => ids.extend(to.iter().map(|(_, id, _)| *id).chain(span.signal())),
                }
            }
        }
        sorted(ids.into_iter())
    }

    /// Runs every station from the last call to `t`, `dt` later. Appends the signals to write in order
    /// and returns the breakdowns and repairs.
    pub fn run(&mut self, t: f64, dt: f64, store: &Store, writes: &mut Vec<(String, f64)>) -> Vec<Failure> {
        for (path, (v, last)) in &mut self.follows {
            let now = v.eval(t, dt, 0.0, store);
            if now.is_some() && now != *last {
                *last = now;
                writes.extend(now.map(|v| (path.clone(), v)));
            }
        }
        let mut out = Vec::new();
        for (k, s) in self.items.iter_mut().enumerate() {
            s.run(t, dt, store, &mut self.follows, writes, |down, seconds| {
                out.push(Failure {
                    station: k,
                    down,
                    seconds,
                });
            });
            s.tell(writes);
        }
        out
    }

    /// Starts every station over with its first step and its first draws, and puts the signals they
    /// write back to what they start from.
    pub fn restart(&mut self, writes: &mut Vec<(String, f64)>) {
        self.follows.clear();
        for s in &mut self.items {
            for step in &mut s.steps {
                if let Step::Timed(_, span, _) = step {
                    span.restart();
                }
            }
            if let Some(f) = &mut s.fails {
                f.after.restart();
                f.repair.restart();
                f.left = None;
            }
            (s.at, s.begun, s.down, s.totals) = (0, None, None, StationTotals::default());
            s.held.clear();
            writes.extend(s.starts.iter().map(|(path, v)| (path.clone(), *v)));
            s.tell(writes);
        }
    }
}

impl Station {
    /// Writes the `station/<id>/` signals that changed.
    fn tell(&mut self, writes: &mut Vec<(String, f64)>) {
        let t = &self.totals;
        let now = [t.state as u8 as f64, t.cycles as f64, t.failures as f64];
        for ((name, now), told) in ["state", "cycles", "failures"].iter().zip(now).zip(&mut self.told) {
            if *told != Some(now) {
                *told = Some(now);
                writes.push((format!("station/{}/{name}", self.id), now));
            }
        }
    }

    fn run(
        &mut self,
        t: f64,
        dt: f64,
        store: &Store,
        follows: &mut Follows,
        writes: &mut Vec<(String, f64)>,
        mut failure: impl FnMut(bool, f64),
    ) {
        // Seconds of this call not yet spent.
        let mut rest = dt;
        if let Some(left) = self.down {
            let spent = left.min(rest);
            self.totals.spend(StationState::Down, spent);
            if left > rest {
                self.down = Some(left - rest);
                return;
            }
            rest -= spent;
            self.down = None;
            for (path, follow, was) in self.held.drain(..) {
                let mut now = Some(was);
                if let Some(mut v) = follow {
                    now = v.eval(t, dt, 0.0, store);
                    follows.insert(path.clone(), (v, now));
                }
                writes.extend(now.map(|v| (path, v)));
            }
            failure(false, 0.0);
        }
        // Steps in a row that took no time: once through them all, they would go on forever.
        let mut idle = 0;
        while idle <= self.steps.len() {
            if self.at == 0 && self.begun.is_none() {
                let on = (self.when.as_mut()).is_none_or(|w| w.eval(t, dt, 0.0, store).is_some_and(|v| v >= 0.5));
                if !on {
                    self.totals.spend(StationState::Off, rest);
                    return;
                }
            }
            let before = rest;
            // Whether the step is done, and the repair of a breakdown that stops it where it is.
            let (done, broken) = match &mut self.steps[self.at] {
                Step::Set(to) => {
                    for (path, v) in to {
                        let now = v.eval(t, dt, 0.0, store);
                        writes.extend(now.map(|v| (path.clone(), v)));
                        if v.signal().is_some() {
                            follows.insert(path.clone(), (v.clone(), now));
                        } else {
                            follows.remove(path);
                        }
                    }
                    (true, None)
                }
                Step::Until(test, blocked, state) => {
                    let blocked = blocked.as_ref().is_some_and(|b| b.holds(store));
                    let state = if blocked { StationState::Blocked } else { *state };
                    let fails = self.fails.as_mut().filter(|_| state == StationState::Busy);
                    if let Some((spent, repair)) = fails.and_then(|f| f.wear(rest, t, store)) {
                        self.totals.spend(state, spent);
                        rest -= spent;
                        (false, Some(repair))
                    } else {
                        // It came true at some time since the last call: that time counts as waited.
                        self.totals.spend(state, rest);
                        rest = 0.0;
                        (test.holds(store), None)
                    }
                }
                Step::Timed(to, span, state) => {
                    if self.begun.is_none() {
                        // Without a value for its time yet it waits for one.
                        let Some(total) = span.draw(t, store) else {
                            self.totals.spend(StationState::Waiting, rest);
                            return;
                        };
                        for (path, ..) in to.iter() {
                            follows.remove(path);
                        }
                        // What was written since the store was read is newer.
                        let now = |path: &String, id| {
                            let written = writes.iter().rev().find(|w| w.0 == *path).map(|w| w.1);
                            written.or_else(|| store.get(id)).unwrap_or(self.starts[path])
                        };
                        self.begun = Some(Begun {
                            total,
                            left: total,
                            from: to.iter().map(|(path, id, _)| now(path, *id)).collect(),
                        });
                    }
                    let b = self.begun.as_mut().expect("begun above");
                    let mut spent = b.left.min(rest);
                    let fails = self.fails.as_mut().filter(|_| *state == StationState::Busy);
                    let broken = fails.and_then(|f| f.wear(spent, t, store)).map(|(until, repair)| {
                        spent = until;
                        repair
                    });
                    b.left -= spent;
                    rest -= spent;
                    // Seconds of rounding left over would cost a step each time.
                    let done = b.left <= 1e-9;
                    let s = if done { 1.0 } else { 1.0 - b.left / b.total };
                    let s = s * s * s * (10.0 - 15.0 * s + 6.0 * s * s);
                    for ((path, _, goal), from) in to.iter().zip(&b.from) {
                        writes.push((path.clone(), from + (goal - from) * s));
                    }
                    self.totals.spend(*state, spent);
                    (done && broken.is_none(), broken)
                }
            };
            if let Some(repair) = broken {
                self.totals.failures += 1;
                failure(true, repair);
                let spent = repair.min(rest);
                self.totals.spend(StationState::Down, spent);
                rest -= spent;
                if repair > spent {
                    self.down = Some(repair - spent);
                    for (path, id, v) in self.fails.iter().flat_map(|f| &f.set) {
                        // What was written since the store was read is newer.
                        let written = writes.iter().rev().find(|w| w.0 == *path).map(|w| w.1);
                        let was = written.or_else(|| store.get(*id)).unwrap_or(self.starts[path]);
                        let follow = follows.remove(path).map(|(v, _)| v);
                        self.held.push((path.clone(), follow, was));
                        writes.push((path.clone(), *v));
                    }
                    return;
                }
                failure(false, 0.0);
            } else if !done {
                return;
            } else {
                self.begun = None;
                self.at += 1;
                if self.at == self.steps.len() {
                    self.at = 0;
                    self.totals.cycles += 1;
                }
            }
            idle = if before - rest > 1e-6 { 0 } else { idle + 1 };
        }
        self.totals.seconds[self.totals.state as usize] += rest;
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Sensor {
    entry: usize,
    part: usize,
    signal: String,
}

/// The `sensors` entries resolved against the bodies: one sensor per entry and part of `by`.
#[derive(Clone, Debug, Default)]
pub struct Sensors {
    zones: Vec<ZoneSpec>,
    /// Bodies each entry sees.
    takes: Vec<Vec<usize>>,
    items: Vec<Sensor>,
    /// Entries that select no part, by id.
    pub empty: Vec<String>,
}

impl Sensors {
    pub fn resolve(specs: &[SensorSpec], parts: &[MotionPart], bodies: &Resolved) -> Result<Self, String> {
        let mut out = Self::default();
        let mut paths = HashSet::new();
        for (entry, s) in specs.iter().enumerate() {
            let fail = |m: String| format!("physics sensor {:?}: {m}", s.id);
            s.zone.check().map_err(fail)?;
            let body_of = |i: usize| bodies.bodies.iter().position(|b| b.part == i);
            let dynamic = |b: &usize| bodies.bodies[*b].kind == BodyKind::Dynamic;
            let mut take = Vec::new();
            let mut found = false;
            for (i, p) in parts.iter().enumerate() {
                if s.take.matches(p) {
                    let b = body_of(i).filter(dynamic);
                    take.push(b.ok_or_else(|| fail(format!("part {} is not a dynamic body", p.part_id)))?);
                }
                if s.by.matches(p) {
                    if body_of(i).as_ref().is_some_and(dynamic) {
                        return Err(fail(format!("part {} of `by` is a dynamic body", p.part_id)));
                    }
                    let signal = expand(&s.signal, parts, i);
                    if !paths.insert(signal.clone()) {
                        return Err(fail(format!("two sensors write {signal:?}")));
                    }
                    found = true;
                    out.items.push(Sensor { entry, part: i, signal });
                }
            }
            if !found || take.is_empty() {
                out.empty.push(s.id.clone());
            }
            out.zones.push(s.zone);
            out.takes.push(take);
        }
        Ok(out)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Part sensor `k` stands at.
    pub fn part(&self, k: usize) -> usize {
        self.items[k].part
    }

    pub fn zone(&self, k: usize) -> &ZoneSpec {
        &self.zones[self.items[k].entry]
    }

    /// Bodies it sees.
    pub fn takes(&self, k: usize) -> &[usize] {
        &self.takes[self.items[k].entry]
    }

    /// Path of its count.
    pub fn signal(&self, k: usize) -> &str {
        &self.items[k].signal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Quality, Sample};

    /// Stations with the store their writes go to, as the runtime runs them.
    struct Line {
        stations: Stations,
        catalog: Catalog,
        store: Store,
        t: f64,
        failures: Vec<(f64, Failure)>,
    }

    impl Line {
        fn new(specs: &str, seed: u64) -> Result<Self, String> {
            let specs: Vec<StationSpec> = serde_json::from_str(specs).unwrap();
            let poses = serde_json::from_str(r#"{"up": {"j0": 90, "j1": -10}, "home": {"j0": 0, "j1": 20}}"#).unwrap();
            let defaults = BTreeMap::from([("j1".to_owned(), 20.0)]);
            let mut catalog = Catalog::default();
            Ok(Self {
                stations: Stations::resolve(&specs, &poses, &defaults, &mut catalog, seed)?,
                catalog,
                store: Store::default(),
                t: 0.0,
                failures: Vec::new(),
            })
        }

        fn write(&mut self, list: &[(String, f64)]) {
            let samples: Vec<Sample> = (list.iter())
                .map(|(path, value)| Sample {
                    id: self.catalog.intern(path),
                    time_ns: 0,
                    quality: Quality::Good,
                    value: *value,
                })
                .collect();
            self.store.write(&samples);
        }

        fn set(&mut self, path: &str, v: f64) {
            self.write(&[(path.to_owned(), v)]);
        }

        fn get(&self, path: &str) -> Option<f64> {
            self.store.get(self.catalog.get(path)?)
        }

        fn run(&mut self, seconds: f64) {
            let dt = 1.0 / 60.0;
            for _ in 0..(seconds / dt).round() as usize {
                let mut writes = Vec::new();
                self.t += dt;
                let now = self.stations.run(self.t, dt, &self.store, &mut writes);
                self.failures.extend(now.into_iter().map(|f| (self.t, f)));
                self.write(&writes);
            }
        }
    }

    const PRESS: &str = r#"[{"id": "press", "when": {"signal": "on"}, "steps": [
        {"set": {"belt": {"signal": "speed"}}},
        {"until": {"signal": "seen", "at_least": 1}},
        {"set": {"belt": 0}},
        {"for": 2.005},
        {"until": {"any": [{"signal": "free", "at_least": 1}, {"all": [{"signal": "a", "below": 0}, {"signal": "b", "below": 1}]}]},
         "as": "blocked"}]}]"#;

    #[test]
    fn a_wait_is_blocked_only_while_its_condition_says_so() {
        let spec = r#"[{"id": "out", "steps": [
            {"until": {"signal": "gone", "at_least": 1}, "as": "busy", "blocked_while": {"signal": "belt", "below": 0.01}}],
            "fails": {"after": 4, "for": 1}}]"#;
        let mut l = Line::new(spec, 0).unwrap();
        l.set("belt", 0.5);
        l.run(2.0);
        l.set("belt", 0.0);
        l.run(3.0);
        l.set("belt", 0.5);
        l.run(1.0);
        let s = l.stations.totals(0).seconds;
        // Blocked time wears nothing.
        assert!(
            (s[1] - 3.0).abs() < 1e-6 && (s[2] - 3.0).abs() < 1e-6 && l.failures.is_empty(),
            "{s:?}"
        );
        l.run(1.5);
        assert_eq!(l.stations.totals(0).state, StationState::Down);
    }

    #[test]
    fn a_station_waits_works_and_is_blocked_and_its_time_adds_up() {
        let mut l = Line::new(PRESS, 0).unwrap();
        let state = |l: &Line| l.stations.totals(0).state;
        l.run(1.0);
        assert_eq!((state(&l), l.get("belt")), (StationState::Off, None));
        l.set("on", 1.0);
        l.set("speed", 0.5);
        l.run(3.0);
        assert_eq!((state(&l), l.get("belt")), (StationState::Waiting, Some(0.5)));
        // The belt follows its speed until the station stops it.
        l.set("speed", 0.25);
        l.run(0.1);
        assert_eq!(l.get("belt"), Some(0.25));
        l.set("seen", 1.0);
        l.run(1.0);
        l.set("speed", 0.5);
        l.run(0.1);
        assert_eq!((state(&l), l.get("belt")), (StationState::Busy, Some(0.0)));
        assert_eq!(l.get("station/press/state"), Some(1.0));
        l.run(4.9);
        assert_eq!(state(&l), StationState::Blocked);
        // The other way out of `any` needs both.
        l.set("a", -1.0);
        l.set("b", 1.0);
        l.run(1.0);
        assert_eq!(state(&l), StationState::Blocked);
        let s = l.stations.totals(0).seconds;
        assert!((s[1] - 2.005).abs() < 1e-9, "{s:?}");
        assert!((s.iter().sum::<f64>() - l.t).abs() < 1e-9, "{s:?} over {}", l.t);
        l.set("free", 1.0);
        l.set("seen", 0.0);
        l.run(0.1);
        assert_eq!(
            (state(&l), l.get("station/press/cycles")),
            (StationState::Waiting, Some(1.0))
        );
        // Switched off, it stops only before its first step.
        l.set("on", 0.0);
        l.run(1.0);
        assert_eq!(state(&l), StationState::Waiting);
        l.set("seen", 1.0);
        l.run(4.0);
        assert_eq!((state(&l), l.stations.totals(0).cycles), (StationState::Off, 2));
    }

    #[test]
    fn work_that_never_waits_keeps_its_rate_between_the_steps_of_the_simulation() {
        let mut l = Line::new(
            r#"[{"id": "s", "steps": [{"for": 0.51}, {"set": {"x": 1}}, {"for": 0.5}]}]"#,
            0,
        )
        .unwrap();
        l.run(1010.0);
        let n = l.stations.totals(0).cycles;
        assert!((999..=1000).contains(&n), "{n}");
        assert!((l.stations.totals(0).seconds[1] - 1010.0).abs() < 1e-6);
        // Many times within one step, too.
        let mut l = Line::new(r#"[{"id": "s", "steps": [{"for": 0.001}]}]"#, 0).unwrap();
        l.run(10.0);
        let n = l.stations.totals(0).cycles;
        assert!((9_990..=10_010).contains(&n), "{n}");
        // Steps without a length end.
        let mut l = Line::new(r#"[{"id": "s", "steps": [{"for": 0}]}]"#, 0).unwrap();
        l.run(1.0);
        assert!((l.stations.totals(0).seconds[1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_move_eases_from_where_the_signals_are_and_a_restart_puts_them_back() {
        let spec = r#"[{"id": "robot", "steps": [
            {"move": "up", "over": 2}, {"until": {"signal": "go", "at_least": 1}}, {"move": "home", "over": 1}]}]"#;
        let mut l = Line::new(spec, 0).unwrap();
        l.run(1.0);
        // Half way at half the time, from 0 and from the default.
        let near = |a: Option<f64>, b: f64| assert!((a.unwrap() - b).abs() < 1e-6, "{a:?}, not {b}");
        near(l.get("j0"), 45.0);
        near(l.get("j1"), 5.0);
        l.run(2.0);
        near(l.get("j0"), 90.0);
        near(l.get("j1"), -10.0);
        l.set("go", 1.0);
        // The step in which the wait ends counts as waited.
        l.run(0.5 + 1.0 / 60.0);
        near(l.get("j0"), 45.0);
        let mut writes = Vec::new();
        l.stations.restart(&mut writes);
        l.write(&writes);
        near(l.get("j0"), 0.0);
        near(l.get("j1"), 20.0);
        assert_eq!(l.stations.totals(0), StationTotals::default());
        // One that begins where another ends goes on from its goal.
        let spec = r#"[{"id": "robot", "steps": [
            {"move": "up", "over": 0}, {"move": "home", "over": 2}, {"until": {"signal": "go", "at_least": 1}}]}]"#;
        let mut l = Line::new(spec, 0).unwrap();
        l.run(1.0);
        near(l.get("j0"), 45.0);
    }

    #[test]
    fn breakdowns_count_busy_time_only_and_repeat_after_a_restart() {
        let spec = r#"[{"id": "s", "steps": [{"until": {"signal": "go", "at_least": 1}}, {"for": 1}],
            "fails": {"after": {"law": "exponential", "mean": {"signal": "mtbf"}}, "for": {"law": "lognormal", "mean": 20, "cv": 0.5}}}]"#;
        let mut l = Line::new(spec, 3).unwrap();
        l.set("mtbf", 100.0);
        l.run(2000.0);
        assert_eq!(l.stations.totals(0).failures, 0, "waiting wears nothing");
        l.set("go", 1.0);
        let run = |l: &mut Line| {
            let mut writes = Vec::new();
            l.stations.restart(&mut writes);
            l.failures.clear();
            let from = l.t;
            l.run(60_000.0);
            (l.stations.totals(0), std::mem::take(&mut l.failures), from)
        };
        let (a, seen, from) = run(&mut l);
        let (busy, down, n) = (a.seconds[1], a.seconds[3], a.failures as f64);
        assert!((busy / n / 100.0 - 1.0).abs() < 0.1, "{} s between failures", busy / n);
        assert!((down / n / 20.0 - 1.0).abs() < 0.05, "{} s per repair", down / n);
        assert!((a.seconds.iter().sum::<f64>() - 60_000.0).abs() < 1e-3);
        // Each breakdown is followed by its repair, that much later.
        for w in seen.as_chunks::<2>().0 {
            assert!(w[0].1.down && !w[1].1.down);
            assert!((w[1].0 - w[0].0 - w[0].1.seconds).abs() < 0.035, "{w:?}");
        }
        let (b, again, to) = run(&mut l);
        assert_eq!((a.cycles, a.failures), (b.cycles, b.failures));
        assert_eq!(again.len(), seen.len());
        assert!((again[0].0 - to - (seen[0].0 - from)).abs() < 0.02);
        // 0 switches them off, also once the time to the next has begun to count.
        l.set("mtbf", 0.0);
        l.run(5000.0);
        assert_eq!(l.stations.totals(0).failures, b.failures);
        assert_eq!(run(&mut l).0.failures, 0);
    }

    #[test]
    fn busy_waits_wear_a_station_too_and_a_short_repair_costs_only_its_time() {
        let spec = r#"[{"id": "press", "steps": [{"until": {"signal": "low", "at_least": 1}, "as": "busy"}, {"for": 1}],
            "fails": {"after": 10, "for": 0.005}}]"#;
        let mut l = Line::new(spec, 0).unwrap();
        l.run(1000.0);
        let t = l.stations.totals(0);
        assert!((99..=100).contains(&t.failures) && t.cycles == 0, "{t:?}");
        assert!((t.seconds[1] + t.seconds[3] - 1000.0).abs() < 1e-6, "{t:?}");
        assert!((t.seconds[3] - 0.005 * t.failures as f64).abs() < 1e-6, "{t:?}");
        assert!(
            l.failures
                .chunks(2)
                .all(|w| w.len() == 2 && w[0].1.down && !w[1].1.down)
        );
    }

    #[test]
    fn a_breakdown_holds_the_signals_it_names_until_the_repair() {
        // Breaks down 2 s into the wait with the belt running, then 2 s into the one with it at 0.3.
        let spec = r#"[{"id": "press", "steps": [
            {"set": {"belt": {"signal": "speed"}, "lamp": 1}},
            {"until": {"signal": "seen", "at_least": 1}, "as": "busy"},
            {"set": {"belt": 0.3}},
            {"until": {"signal": "seen", "below": 1}, "as": "busy"}],
            "fails": {"after": 2, "for": 5, "set": {"belt": 0}}}]"#;
        let mut l = Line::new(spec, 0).unwrap();
        l.set("speed", 0.5);
        l.run(1.5);
        assert_eq!(l.get("belt"), Some(0.5));
        l.run(1.5);
        assert_eq!(
            (l.stations.totals(0).state, l.get("belt")),
            (StationState::Down, Some(0.0))
        );
        // Neither its speed nor a sensor moves it, and what it does not name stays.
        l.set("speed", 0.7);
        l.set("seen", 1.0);
        l.run(3.0);
        assert_eq!((l.get("belt"), l.get("lamp")), (Some(0.0), Some(1.0)));
        // Repaired, the step ends that it stopped in.
        l.run(1.5);
        assert_eq!(
            (l.stations.totals(0).state, l.get("belt")),
            (StationState::Busy, Some(0.3))
        );
        l.run(2.0);
        assert_eq!(
            (l.stations.totals(0).state, l.get("belt")),
            (StationState::Down, Some(0.0))
        );
        l.run(5.0);
        assert_eq!(l.get("belt"), Some(0.3));
        // One that followed another signal does so again.
        l.set("seen", 0.0);
        l.run(1.0);
        assert_eq!(l.get("belt"), Some(0.7));
        l.run(1.5);
        assert_eq!(l.get("belt"), Some(0.0));
        l.run(5.0);
        l.set("speed", 0.6);
        l.run(0.1);
        assert_eq!(l.get("belt"), Some(0.6));
        // A restart while it is down leaves nothing to put back.
        l.run(2.0);
        assert_eq!(l.stations.totals(0).state, StationState::Down);
        let mut writes = Vec::new();
        l.stations.restart(&mut writes);
        l.write(&writes);
        l.run(0.1);
        assert_eq!(
            (l.stations.totals(0).state, l.get("belt")),
            (StationState::Busy, Some(0.6))
        );
        let e = Line::new(
            r#"[{"id": "a", "steps": [{"for": 1}], "fails": {"after": 1, "for": 1, "set": {"x": 0}}}]"#,
            0,
        );
        assert!(e.err().unwrap().contains("no step does"));
    }

    #[test]
    fn each_makes_one_station_per_entry_and_wrong_ones_are_refused() {
        let each = r#"[{"id": "r{k}", "each": [{"k": "1"}, {"k": "2"}],
            "steps": [{"until": {"signal": "seen/{k}", "at_least": 1}}, {"set": {"grip/{k}": 1}}, {"for": 1}]}]"#;
        let mut l = Line::new(each, 0).unwrap();
        assert_eq!((l.stations.id(0), l.stations.id(1), l.stations.len()), ("r1", "r2", 2));
        l.set("seen/2", 1.0);
        l.run(0.5);
        assert_eq!((l.get("grip/1"), l.get("grip/2")), (None, Some(1.0)));
        let read: Vec<&str> = l
            .stations
            .signals()
            .iter()
            .map(|&s| l.catalog.path(s).unwrap())
            .collect();
        assert_eq!(read, ["seen/1", "seen/2"]);
        for (json, why) in [
            (r#"[{"id": "a", "steps": [{"set": {"x": 1}}]}]"#, "takes time"),
            (r#"[{"id": "a", "steps": [{"move": "gone", "over": 1}]}]"#, "no pose"),
            (r#"[{"id": "a", "steps": [{"until": {"signal": "x"}}]}]"#, "at_least"),
            (r#"[{"id": "a", "steps": [{"until": {"any": []}}]}]"#, "empty"),
            (
                r#"[{"id": "a", "steps": [{"until": {"signal": "x/{k}", "below": 1}}]}]"#,
                "x/{k}",
            ),
            (r#"[{"id": "a", "steps": [{"for": -1}]}]"#, "negative"),
            (
                r#"[{"id": "a", "each": [{"k": "1"}, {"k": "2"}], "steps": [{"for": 1}]}]"#,
                "two stations",
            ),
        ] {
            let e = Line::new(json, 0).err().unwrap_or_default();
            assert!(e.contains(why), "{json}: {e}");
        }
    }
}

//! How a document's `physics` entry carries and moves parts: `surface` speeds of belts and
//! rollers, `holds` that join a dynamic body to a gripper while a signal is on (record D47), and
//! `slides` that drive one along an axis with a limited force (record D39). All are
//! resolved against the bodies here and evaluated each step; the runtime hands the results to the
//! solver (`dt_sim::rigid`).

use crate::motion::{Axis, Drive, MotionPart, MotionSelect, Value, expand, value};
use crate::physics::{BodyKind, PhysicsSpec, Resolved};
use crate::{Catalog, SignalId, Store};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Path template of the force a hold carries in N, unless the entry names another.
pub const HOLD_SIGNAL: &str = "physics/{part}/hold";

/// Grippers: each part `by` picks holds one dynamic body `take` picks while `when` is on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldSpec {
    pub id: String,
    /// Static or kinematic bodies that hold.
    pub by: MotionSelect,
    /// Dynamic bodies they may hold.
    pub take: MotionSelect,
    /// On at 0.5 and above. While it is on and nothing is held, the nearest free body within
    /// `reach` is taken; off lets go. A body lost to `limit` is taken again only after an off.
    pub when: Drive,
    /// Meters between the surfaces of the two bodies.
    #[serde(default = "default_reach")]
    pub reach: f32,
    /// N: lets go when the hold carries more in a step. No limit when absent, or while its signal
    /// has no value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<Drive>,
    /// Path template of the force it carries, written by the runtime; `HOLD_SIGNAL` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<String>,
}

fn default_reach() -> f32 {
    0.02
}

/// The `surface` velocities of an entry's bodies.
#[derive(Clone, Debug, Default)]
pub struct Surfaces {
    items: Vec<(usize, Box<[Value; 3]>)>,
}

impl Surfaces {
    /// `bodies` is `spec` resolved against `parts`; signal paths are interned in `catalog`.
    pub fn resolve(
        spec: &PhysicsSpec,
        parts: &[MotionPart],
        bodies: &Resolved,
        catalog: &mut Catalog,
    ) -> Result<Self, String> {
        let mut items = Vec::new();
        for (index, b) in bodies.bodies.iter().enumerate() {
            let e = &spec.bodies[b.entry];
            let Some(v) = &e.surface else { continue };
            let fail = |m: String| format!("physics body {:?}: surface {m}", e.id);
            if b.kind == BodyKind::Dynamic {
                return Err(fail("needs a static or kinematic body".into()));
            }
            let mut axis = |k: usize| value(&v[k], parts, b.part, catalog).map_err(fail);
            items.push((index, Box::new([axis(0)?, axis(1)?, axis(2)?])));
        }
        Ok(Self { items })
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Signals the velocities read, each once.
    pub fn signals(&self) -> Vec<SignalId> {
        sorted(self.items.iter().flat_map(|(_, v)| v.iter().filter_map(Value::signal)))
    }

    /// (body, velocity in m/s in the part's frame) at simulation time `t`, `dt` after the last
    /// call. A signal without a value yet counts as 0.
    pub fn evaluate(&mut self, t: f64, dt: f64, store: &Store) -> Vec<(usize, [f32; 3])> {
        self.items
            .iter_mut()
            .map(|(body, v)| {
                let mut out = [0.0; 3];
                for (x, v) in out.iter_mut().zip(v.iter_mut()) {
                    *x = read(v, t, dt, store).unwrap_or(0.0);
                }
                (*body, out)
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
struct Holder {
    entry: usize,
    by: usize,
    when: Value,
    limit: Option<Value>,
    load: String,
}

/// The `holds` entries resolved against the bodies: one holder per entry and part of `by`.
#[derive(Clone, Debug, Default)]
pub struct Holds {
    specs: Vec<HoldSpec>,
    holders: Vec<Holder>,
    /// Bodies each entry may take.
    takes: Vec<Vec<usize>>,
    /// Entries whose `by` or `take` selects no part, by id.
    pub empty: Vec<String>,
}

/// A holder's state for a step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoldNow {
    pub on: bool,
    /// N.
    pub limit: Option<f32>,
}

impl Holds {
    pub fn resolve(
        specs: &[HoldSpec],
        parts: &[MotionPart],
        bodies: &Resolved,
        catalog: &mut Catalog,
    ) -> Result<Self, String> {
        let mut out = Self {
            specs: specs.to_vec(),
            ..Self::default()
        };
        let mut seen = HashSet::new();
        for (entry, spec) in specs.iter().enumerate() {
            let fail = |m: String| format!("physics hold {:?}: {m}", spec.id);
            if !(spec.reach.is_finite() && spec.reach >= 0.0) {
                return Err(fail("reach must be finite and not negative".into()));
            }
            if matches!(spec.limit, Some(Drive::Const(l)) if !(l.is_finite() && l > 0.0)) {
                return Err(fail("limit must be above 0".into()));
            }
            // Bodies of the parts `select` picks; `dynamic` says which kind they must be.
            let pick = |select: &MotionSelect, dynamic: bool| -> Result<Vec<usize>, String> {
                let mut found = Vec::new();
                for (i, p) in parts.iter().enumerate().filter(|(_, p)| select.matches(p)) {
                    let body = bodies.bodies.iter().position(|b| b.part == i);
                    match body.filter(|&b| (bodies.bodies[b].kind == BodyKind::Dynamic) == dynamic) {
                        Some(b) => found.push(b),
                        None if dynamic => return Err(fail(format!("part {} is not a dynamic body", p.part_id))),
                        None => {
                            return Err(fail(format!(
                                "part {} cannot hold: it is not a static or kinematic body",
                                p.part_id
                            )));
                        }
                    }
                }
                Ok(found)
            };
            let (by, take) = (pick(&spec.by, false)?, pick(&spec.take, true)?);
            if by.is_empty() || take.is_empty() {
                out.empty.push(spec.id.clone());
            }
            for b in by {
                let part = bodies.bodies[b].part;
                if !seen.insert(b) {
                    return Err(fail(format!(
                        "part {} already holds in another entry",
                        parts[part].part_id
                    )));
                }
                let mut amount = |d: &Drive| value(d, parts, part, catalog).map_err(fail);
                out.holders.push(Holder {
                    entry,
                    by: b,
                    when: amount(&spec.when)?,
                    limit: spec.limit.as_ref().map(&mut amount).transpose()?,
                    load: expand(spec.load.as_deref().unwrap_or(HOLD_SIGNAL), parts, part),
                });
            }
            out.takes.push(take);
        }
        Ok(out)
    }

    /// Holders, which `by`, `takes`, `reach` and `load` number from 0.
    pub fn len(&self) -> usize {
        self.holders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.holders.is_empty()
    }

    /// The body that holds.
    pub fn by(&self, h: usize) -> usize {
        self.holders[h].by
    }

    /// Bodies it may take.
    pub fn takes(&self, h: usize) -> &[usize] {
        &self.takes[self.holders[h].entry]
    }

    pub fn reach(&self, h: usize) -> f32 {
        self.specs[self.holders[h].entry].reach
    }

    /// Path of the signal for the force it carries.
    pub fn load(&self, h: usize) -> &str {
        &self.holders[h].load
    }

    /// Signals `when` and `limit` read, each once.
    pub fn signals(&self) -> Vec<SignalId> {
        let of = |h: &Holder| [h.when.signal(), h.limit.as_ref().and_then(Value::signal)];
        sorted(self.holders.iter().flat_map(of).flatten())
    }

    /// Every holder's state at simulation time `t`, `dt` after the last call.
    pub fn evaluate(&mut self, t: f64, dt: f64, store: &Store) -> Vec<HoldNow> {
        self.holders
            .iter_mut()
            .map(|h| HoldNow {
                on: read(&mut h.when, t, dt, store).is_some_and(|v| v >= 0.5),
                limit: h.limit.as_mut().and_then(|l| read(l, t, dt, store)),
            })
            .collect()
    }
}

/// Rams, lifts and other guided axes: each part `select` picks moves only along `axis` and is driven
/// to `to` until it needs more than `force`. Amounts are 0 while their signal has no value, so an
/// axis nobody drives stays where it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlideSpec {
    pub id: String,
    /// Dynamic bodies. Their own weight is balanced; what lies on them is not.
    pub select: MotionSelect,
    /// In the part's frame at rest.
    pub axis: Axis,
    /// Meters from the rest position, which is 0 and in the range.
    pub range: [f32; 2],
    /// Position it is driven to, m; kept in the range.
    pub to: Drive,
    /// m/s.
    pub speed: Drive,
    /// Most it pushes with, N.
    pub force: Drive,
}

#[derive(Clone, Debug)]
struct Sliding {
    entry: usize,
    body: usize,
    to: Value,
    speed: Value,
    force: Value,
}

/// The `slides` entries resolved against the bodies.
#[derive(Clone, Debug, Default)]
pub struct Slides {
    axes: Vec<([f32; 3], [f32; 2])>,
    items: Vec<Sliding>,
    /// Entries that select no part, by id.
    pub empty: Vec<String>,
}

/// Where a sliding body is driven in a step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlideNow {
    pub body: usize,
    /// m, m/s and N.
    pub to: f32,
    pub speed: f32,
    pub force: f32,
}

impl Slides {
    pub fn resolve(
        specs: &[SlideSpec],
        parts: &[MotionPart],
        bodies: &Resolved,
        catalog: &mut Catalog,
    ) -> Result<Self, String> {
        let mut out = Self::default();
        let mut seen = HashSet::new();
        for (entry, spec) in specs.iter().enumerate() {
            let fail = |m: String| format!("physics slide {:?}: {m}", spec.id);
            let [lo, hi] = spec.range;
            if !(lo.is_finite() && hi.is_finite() && lo <= 0.0 && hi >= 0.0) {
                return Err(fail("range must be finite and hold 0, the rest position".into()));
            }
            out.axes
                .push((spec.axis.vector().map_err(fail)?.to_array(), spec.range));
            let before = out.items.len();
            for (i, p) in parts.iter().enumerate().filter(|(_, p)| spec.select.matches(p)) {
                let body = bodies.bodies.iter().position(|b| b.part == i);
                let Some(body) = body.filter(|&b| bodies.bodies[b].kind == BodyKind::Dynamic) else {
                    return Err(fail(format!("part {} is not a dynamic body", p.part_id)));
                };
                if !seen.insert(body) {
                    return Err(fail(format!("part {} already slides in another entry", p.part_id)));
                }
                let mut amount = |d: &Drive| value(d, parts, i, catalog).map_err(fail);
                out.items.push(Sliding {
                    entry,
                    body,
                    to: amount(&spec.to)?,
                    speed: amount(&spec.speed)?,
                    force: amount(&spec.force)?,
                });
            }
            if out.items.len() == before {
                out.empty.push(spec.id.clone());
            }
        }
        Ok(out)
    }

    /// (body, axis in its frame, range in m) of each sliding body.
    pub fn axes(&self) -> impl Iterator<Item = (usize, [f32; 3], [f32; 2])> + '_ {
        self.items.iter().map(|s| {
            let (axis, range) = self.axes[s.entry];
            (s.body, axis, range)
        })
    }

    /// Signals the amounts read, each once.
    pub fn signals(&self) -> Vec<SignalId> {
        sorted(
            self.items
                .iter()
                .flat_map(|s| [&s.to, &s.speed, &s.force])
                .filter_map(Value::signal),
        )
    }

    /// Where each body is driven at simulation time `t`, `dt` after the last call.
    pub fn evaluate(&mut self, t: f64, dt: f64, store: &Store) -> Vec<SlideNow> {
        let now = |v: &mut Value| read(v, t, dt, store).unwrap_or(0.0);
        self.items
            .iter_mut()
            .map(|s| SlideNow {
                body: s.body,
                to: now(&mut s.to),
                speed: now(&mut s.speed),
                force: now(&mut s.force),
            })
            .collect()
    }
}

pub(crate) fn read(v: &mut Value, t: f64, dt: f64, store: &Store) -> Option<f32> {
    v.eval(t, dt, 0.0, store).map(|a| a as f32).filter(|a| a.is_finite())
}

pub(crate) fn sorted(ids: impl Iterator<Item = SignalId>) -> Vec<SignalId> {
    let mut ids: Vec<SignalId> = ids.collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Quality, Sample};

    fn parts() -> Vec<MotionPart<'static>> {
        let p = |part_id, family, n, parent| MotionPart {
            part_id,
            family,
            mesh: family,
            n,
            parent,
            groups: &[],
        };
        vec![
            p(10, "robotbase", 3, None),
            p(11, "robot", 7, Some(0)),
            p(20, "roller", 0, None),
            p(21, "roller", 1, None),
            p(30, "crate", 0, None),
            p(31, "crate", 1, None),
            p(40, "bolt", 0, None),
        ]
    }

    fn resolve(surface: &str, holds: &str, cat: &mut Catalog) -> Result<(Surfaces, Holds), String> {
        let s: PhysicsSpec = serde_json::from_str(&format!(
            r#"{{"bodies": [{{"id": "links", "select": {{"family": "robot"}}}},
                            {{"id": "rollers", "select": {{"family": "roller"}}, "surface": {surface}}},
                            {{"id": "crates", "select": {{"family": "crate"}}, "kind": "dynamic"}}],
                 "holds": {holds}}}"#
        ))
        .map_err(|e| e.to_string())?;
        let mut moved = [false; 7];
        moved[1] = true;
        let b = s.resolve(&parts(), &moved)?;
        Ok((
            Surfaces::resolve(&s, &parts(), &b, cat)?,
            Holds::resolve(&s.holds, &parts(), &b, cat)?,
        ))
    }

    #[test]
    fn belts_and_grippers_follow_their_signals() {
        let mut cat = Catalog::default();
        let (mut s, mut h) = resolve(
            r#"[{"signal": "belt/{n}/speed"}, 0, 0]"#,
            r#"[{"id": "grip", "by": {"family": "robot"}, "take": {"family": "crate"}, "reach": 0.1,
                 "when": {"signal": "gripper/{root.n}/on"}, "limit": {"signal": "gripper/{root.n}/limit"},
                 "load": "gripper/{root.n}/load"},
                {"id": "none", "by": {"family": "crane"}, "take": {"family": "crate"}, "when": 1}]"#,
            &mut cat,
        )
        .unwrap();
        assert_eq!((s.len(), h.len(), h.empty.clone()), (2, 1, vec!["none".to_owned()]));
        // Body 0 is the link, 1 and 2 the rollers, 3 and 4 the crates.
        assert_eq!((h.by(0), h.takes(0), h.reach(0)), (0, &[3, 4][..], 0.1));
        assert_eq!(h.load(0), "gripper/3/load");
        let paths =
            |ids: Vec<SignalId>| -> Vec<String> { ids.iter().map(|&i| cat.path(i).unwrap().to_owned()).collect() };
        assert_eq!(paths(s.signals()), ["belt/0/speed", "belt/1/speed"]);
        assert_eq!(paths(h.signals()), ["gripper/3/on", "gripper/3/limit"]);
        let mut store = Store::default();
        let off = HoldNow { on: false, limit: None };
        assert_eq!(h.evaluate(0.0, 0.0, &store), [off]);
        assert_eq!(s.evaluate(0.0, 0.0, &store), [(1, [0.0; 3]), (2, [0.0; 3])]);
        let write = |path: &str, value| Sample {
            id: cat.get(path).unwrap(),
            value,
            time_ns: 0,
            quality: Quality::Good,
        };
        store.write(&[
            write("belt/1/speed", 0.5),
            write("gripper/3/on", 1.0),
            write("gripper/3/limit", 300.0),
        ]);
        let now = s.evaluate(0.0, 0.0, &store);
        assert_eq!(now, [(1, [0.0; 3]), (2, [0.5, 0.0, 0.0])]);
        let on = HoldNow {
            on: true,
            limit: Some(300.0),
        };
        assert_eq!(h.evaluate(0.0, 0.0, &store), [on]);
    }

    fn slides(json: &str, cat: &mut Catalog) -> Result<Slides, String> {
        let s: PhysicsSpec = serde_json::from_str(&format!(
            r#"{{"bodies": [{{"id": "links", "select": {{"family": "robot"}}}},
                            {{"id": "crates", "select": {{"family": "crate"}}, "kind": "dynamic"}}],
                 "slides": {json}}}"#
        ))
        .map_err(|e| e.to_string())?;
        let mut moved = [false; 7];
        moved[1] = true;
        let b = s.resolve(&parts(), &moved)?;
        Slides::resolve(&s.slides, &parts(), &b, cat)
    }

    #[test]
    fn slides_are_driven_by_their_signals_and_rest_without_them() {
        let mut cat = Catalog::default();
        let mut s = slides(
            r#"[{"id": "lifts", "select": {"family": "crate"}, "axis": [0, 0, 2], "range": [-0.5, 0.25],
                 "to": {"signal": "lift/{n}/to", "scale": 0.001}, "speed": 0.2, "force": {"signal": "lift/{n}/force"}},
                {"id": "none", "select": {"family": "crane"}, "axis": "x", "range": [0, 1], "to": 1, "speed": 1, "force": 1}]"#,
            &mut cat,
        )
        .unwrap();
        assert_eq!(s.empty, ["none"]);
        // Body 0 is the link, 1 and 2 the crates.
        let axes: Vec<_> = s.axes().collect();
        assert_eq!(axes, [1, 2].map(|b| (b, [0.0, 0.0, 1.0], [-0.5, 0.25])));
        let paths: Vec<&str> = s.signals().iter().map(|&i| cat.path(i).unwrap()).collect();
        assert_eq!(paths, ["lift/0/to", "lift/0/force", "lift/1/to", "lift/1/force"]);
        let mut store = Store::default();
        let still = |body| SlideNow {
            body,
            to: 0.0,
            speed: 0.2,
            force: 0.0,
        };
        assert_eq!(s.evaluate(0.0, 0.0, &store), [still(1), still(2)]);
        let write = |path: &str, value| Sample {
            id: cat.get(path).unwrap(),
            value,
            time_ns: 0,
            quality: Quality::Good,
        };
        store.write(&[write("lift/1/to", -400.0), write("lift/1/force", 900.0)]);
        let driven = SlideNow {
            to: -0.4,
            force: 900.0,
            ..still(2)
        };
        assert_eq!(s.evaluate(0.0, 0.0, &store), [still(1), driven]);

        let entry = |rest: &str| format!(r#"{{"id": "s", "to": 0, "speed": 1, "force": 1, {rest}}}"#);
        let bad = [
            (
                entry(r#""select": {"family": "robot"}, "axis": "z", "range": [0, 1]"#),
                "not a dynamic body",
            ),
            (
                entry(r#""select": {"family": "crate"}, "axis": "z", "range": [0.1, 1]"#),
                "range",
            ),
            (
                entry(r#""select": {"family": "crate"}, "axis": "w", "range": [0, 1]"#),
                "axis",
            ),
            (
                [
                    entry(r#""select": {"family": "crate"}, "axis": "z", "range": [0, 1]"#),
                    entry(r#""select": {"parts": [31]}, "axis": "z", "range": [0, 1]"#),
                ]
                .join(","),
                "part 31 already slides",
            ),
        ];
        for (json, want) in bad {
            let e = slides(&format!("[{json}]"), &mut Catalog::default()).unwrap_err();
            assert!(e.contains(want), "{json}: {e}");
        }
    }

    #[test]
    fn entries_that_cannot_work_are_refused() {
        let hold = |rest: &str| format!(r#"[{{"id": "g", "when": 1, {rest}}}]"#);
        let bad = [
            (
                hold(r#""by": {"family": "crate"}, "take": {"family": "crate"}"#),
                "cannot hold",
            ),
            (
                hold(r#""by": {"family": "bolt"}, "take": {"family": "crate"}"#),
                "cannot hold",
            ),
            (
                hold(r#""by": {"family": "robot"}, "take": {"family": "roller"}"#),
                "not a dynamic body",
            ),
            (
                hold(r#""by": {"family": "robot"}, "take": {"family": "crate"}, "reach": -1"#),
                "reach",
            ),
            (
                hold(r#""by": {"family": "robot"}, "take": {"family": "crate"}, "limit": 0"#),
                "limit",
            ),
            (
                hold(r#""by": {"family": "robot"}, "take": {"family": "crate"}, "grip": 1"#),
                "unknown field",
            ),
            (
                r#"[{"id": "a", "when": 1, "by": {"family": "robot"}, "take": {"family": "crate"}},
                    {"id": "b", "when": 1, "by": {"family": "robot"}, "take": {"family": "crate"}}]"#
                    .to_owned(),
                "already holds",
            ),
        ];
        for (json, want) in bad {
            let e = resolve("[0, 0, 0]", &json, &mut Catalog::default()).unwrap_err();
            assert!(e.contains(want), "{json}: {e}");
        }
        // A dynamic body moves itself; it has no surface of its own.
        let s: PhysicsSpec = serde_json::from_str(
            r#"{"bodies": [{"id": "c", "select": {"family": "crate"}, "kind": "dynamic", "surface": [1, 0, 0]}]}"#,
        )
        .unwrap();
        let b = s.resolve(&parts(), &[false; 7]).unwrap();
        let e = Surfaces::resolve(&s, &parts(), &b, &mut Catalog::default()).unwrap_err();
        assert!(e.contains("static or kinematic"), "{e}");
    }
}

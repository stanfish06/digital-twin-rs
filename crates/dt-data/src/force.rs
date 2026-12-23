//! The `forces` of a document's `physics` entry (record D37): pushes, springs and drag on dynamic
//! bodies, with amounts from constants, time or signals like motion steps. `Forces` resolves the
//! entries against the bodies and evaluates their amounts for a step; the runtime hands the
//! results to the solver (`dt_sim::rigid`).

use crate::motion::{Drive, MotionPart, MotionSelect, Value, value};
use crate::physics::{BodyKind, Resolved};
use crate::{Catalog, SignalId, Store};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Forces on the dynamic bodies `select` picks: exactly one of `push`, `spring` and `drag`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForceSpec {
    pub id: String,
    pub select: MotionSelect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spring: Option<SpringSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drag: Option<DragSpec>,
}

/// A force in newtons.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushSpec {
    /// x, y, z in N. A signal without a value yet counts as 0.
    pub force: [Drive; 3],
    #[serde(default)]
    pub frame: Frame,
    /// Where it acts, in the part's frame (meters); its center of mass when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f32; 3]>,
}

/// Axes of a push.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Frame {
    #[default]
    World,
    /// The part's own axes, which turn with it.
    Part,
}

/// A spring and damper between each selected part and `to`, which feels the opposite force.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpringSpec {
    pub to: SpringEnd,
    /// Where it is attached, in the part's frame (meters); its center of mass when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f32; 3]>,
    /// Length without force, meters.
    #[serde(default)]
    pub length: f32,
    /// N/m.
    pub stiffness: f32,
    /// N s/m, against the change of length.
    #[serde(default)]
    pub damping: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum SpringEnd {
    /// A world point in meters, which signals can move. No force until every signal has a value.
    Point { point: Box<[Drive; 3]> },
    /// A part that is a body of any kind.
    Part {
        part: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<[f32; 3]>,
    },
}

/// Quadratic drag toward a flow: half of `density * cd * area * |v| * v` for the flow's velocity
/// `v` relative to the part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DragSpec {
    /// Velocity of the flow in m/s, world axes. A signal without a value yet counts as 0.
    pub flow: [Drive; 3],
    /// m^2; the mean area the part's hull shows from all directions when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<f32>,
    /// Drag coefficient; that of a cube by default.
    #[serde(default = "default_cd")]
    pub cd: f32,
    /// kg/m^3; air by default.
    #[serde(default = "default_density")]
    pub density: f32,
}

fn default_cd() -> f32 {
    1.05
}

fn default_density() -> f32 {
    1.2
}

/// The far end of a spring; `Body` is an index into `Resolved::bodies`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EndNow {
    Point([f32; 3]),
    Body(usize, Option<[f32; 3]>),
}

/// An entry's force on one body with its amounts evaluated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForceNow {
    Push {
        force: [f32; 3],
        frame: Frame,
        at: Option<[f32; 3]>,
    },
    Spring {
        to: EndNow,
        at: Option<[f32; 3]>,
        length: f32,
        stiffness: f32,
        damping: f32,
    },
    Drag {
        flow: [f32; 3],
        area: Option<f32>,
        cd: f32,
        density: f32,
    },
}

#[derive(Clone, Debug)]
enum End {
    Point(Box<[Value; 3]>),
    Body(usize, Option<[f32; 3]>),
}

#[derive(Clone, Debug)]
enum Law {
    Push(Box<[Value; 3]>),
    Spring(End),
    Drag(Box<[Value; 3]>),
}

/// The `forces` entries resolved against the bodies, one item per entry and body.
#[derive(Clone, Debug, Default)]
pub struct Forces {
    specs: Vec<ForceSpec>,
    /// (entry, body, law), in entry and body order.
    items: Vec<(usize, usize, Law)>,
    /// Entries that select no part, by id.
    pub empty: Vec<String>,
}

fn finite(v: Option<[f32; 3]>) -> bool {
    v.is_none_or(|v| v.iter().all(|x| x.is_finite()))
}

impl ForceSpec {
    fn check(&self) -> Result<(), String> {
        let laws = [self.push.is_some(), self.spring.is_some(), self.drag.is_some()];
        if laws.iter().filter(|l| **l).count() != 1 {
            return Err("takes one of push, spring and drag".into());
        }
        let not_negative = |name: &str, v: f32| {
            if v.is_finite() && v >= 0.0 {
                Ok(())
            } else {
                Err(format!("{name} must be finite and not negative"))
            }
        };
        if let Some(p) = &self.push
            && !finite(p.at)
        {
            return Err("at must be finite".into());
        }
        if let Some(s) = &self.spring {
            for (name, v) in [("length", s.length), ("stiffness", s.stiffness), ("damping", s.damping)] {
                not_negative(name, v)?;
            }
            let far = match &s.to {
                SpringEnd::Part { at, .. } => *at,
                SpringEnd::Point { .. } => None,
            };
            if !finite(s.at) || !finite(far) {
                return Err("at must be finite".into());
            }
        }
        if let Some(d) = &self.drag {
            for (name, v) in [("area", d.area.unwrap_or(0.0)), ("cd", d.cd), ("density", d.density)] {
                not_negative(name, v)?;
            }
        }
        Ok(())
    }
}

impl Forces {
    /// Resolves `specs` against `parts` and the bodies they became; signal paths are interned in
    /// `catalog`. A part an entry selects must be a dynamic body: nothing else moves by force.
    pub fn resolve(
        specs: &[ForceSpec],
        parts: &[MotionPart],
        bodies: &Resolved,
        catalog: &mut Catalog,
    ) -> Result<Self, String> {
        let of_part: HashMap<usize, usize> = bodies.bodies.iter().enumerate().map(|(b, x)| (x.part, b)).collect();
        let mut out = Self {
            specs: specs.to_vec(),
            ..Self::default()
        };
        for (e, spec) in specs.iter().enumerate() {
            let fail = |m: String| format!("physics force {:?}: {m}", spec.id);
            spec.check().map_err(fail)?;
            let before = out.items.len();
            for (i, p) in parts.iter().enumerate() {
                if !spec.select.matches(p) {
                    continue;
                }
                let Some(&body) = of_part.get(&i).filter(|b| bodies.bodies[**b].kind == BodyKind::Dynamic) else {
                    return Err(fail(format!("part {} is not a dynamic body", p.part_id)));
                };
                let mut three = |d: &[Drive; 3]| -> Result<Box<[Value; 3]>, String> {
                    let mut v = |k: usize| value(&d[k], parts, i, catalog).map_err(fail);
                    Ok(Box::new([v(0)?, v(1)?, v(2)?]))
                };
                let law = if let Some(s) = &spec.push {
                    Law::Push(three(&s.force)?)
                } else if let Some(s) = &spec.drag {
                    Law::Drag(three(&s.flow)?)
                } else {
                    let s = spec.spring.as_ref().expect("one law is given");
                    Law::Spring(match &s.to {
                        SpringEnd::Point { point } => End::Point(three(point)?),
                        SpringEnd::Part { part, at } => {
                            let other = parts
                                .iter()
                                .position(|q| q.part_id == *part)
                                .and_then(|q| of_part.get(&q).copied())
                                .ok_or_else(|| fail(format!("part {part} is not a physics body")))?;
                            if other == body {
                                return Err(fail(format!("part {part} is tied to itself")));
                            }
                            End::Body(other, *at)
                        }
                    })
                };
                out.items.push((e, body, law));
            }
            if out.items.len() == before {
                out.empty.push(spec.id.clone());
            }
        }
        Ok(out)
    }

    /// Forces the entries make: one per entry and body.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Id of entry `e` as `evaluate` numbers them.
    pub fn id(&self, e: usize) -> &str {
        &self.specs[e].id
    }

    /// Springs, as (entry, body and attachment for each end that is a body, stiffness, damping).
    #[allow(clippy::type_complexity)]
    pub fn springs(&self) -> impl Iterator<Item = (usize, Vec<(usize, Option<[f32; 3]>)>, f32, f32)> + '_ {
        self.items.iter().filter_map(|(e, body, law)| {
            let Law::Spring(end) = law else { return None };
            let s = self.specs[*e].spring.as_ref()?;
            let mut ends = vec![(*body, s.at)];
            if let End::Body(other, at) = end {
                ends.push((*other, *at));
            }
            Some((*e, ends, s.stiffness, s.damping))
        })
    }

    /// Signals the amounts read, each once: the inputs that drive the simulation.
    pub fn signals(&self) -> Vec<SignalId> {
        let mut ids: Vec<SignalId> = self
            .items
            .iter()
            .filter_map(|(_, _, law)| match law {
                Law::Push(v) | Law::Drag(v) | Law::Spring(End::Point(v)) => Some(v),
                Law::Spring(End::Body(..)) => None,
            })
            .flat_map(|v| v.iter().filter_map(Value::signal))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Every force at simulation time `t`, `dt` after the last call: (entry, body, force).
    pub fn evaluate(&mut self, t: f64, dt: f64, store: &Store) -> Vec<(usize, usize, ForceNow)> {
        let specs = &self.specs;
        self.items
            .iter_mut()
            .filter_map(|(e, body, law)| {
                let read = |v: &mut [Value; 3]| {
                    let mut x = [None; 3];
                    for (x, v) in x.iter_mut().zip(v) {
                        *x = v.eval(t, dt, 0.0, store).map(|a| a as f32).filter(|a| a.is_finite());
                    }
                    x
                };
                let or_zero = |v: [Option<f32>; 3]| v.map(|x| x.unwrap_or(0.0));
                let spec = &specs[*e];
                let now = match law {
                    Law::Push(v) => {
                        let s = spec.push.as_ref()?;
                        ForceNow::Push {
                            force: or_zero(read(v)),
                            frame: s.frame,
                            at: s.at,
                        }
                    }
                    Law::Drag(v) => {
                        let s = spec.drag.as_ref()?;
                        ForceNow::Drag {
                            flow: or_zero(read(v)),
                            area: s.area,
                            cd: s.cd,
                            density: s.density,
                        }
                    }
                    Law::Spring(end) => {
                        let s = spec.spring.as_ref()?;
                        let to = match end {
                            End::Point(v) => {
                                let [x, y, z] = read(v);
                                EndNow::Point([x?, y?, z?])
                            }
                            End::Body(b, at) => EndNow::Body(*b, *at),
                        };
                        ForceNow::Spring {
                            to,
                            at: s.at,
                            length: s.length,
                            stiffness: s.stiffness,
                            damping: s.damping,
                        }
                    }
                };
                Some((*e, *body, now))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PhysicsSpec, Quality, Sample};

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
            p(10, "crate", 0),
            p(11, "crate", 1),
            p(20, "plate", 0),
            p(30, "bolt", 0),
        ]
    }

    fn resolve(forces: &str, catalog: &mut Catalog) -> Result<Forces, String> {
        let s: PhysicsSpec = serde_json::from_str(&format!(
            r#"{{"bodies": [{{"id": "c", "select": {{"family": "crate"}}, "kind": "dynamic"}},
                            {{"id": "p", "select": {{"family": "plate"}}}}],
                 "forces": {forces}}}"#
        ))
        .map_err(|e| e.to_string())?;
        let bodies = s.resolve(&parts(), &[false; 4]).unwrap();
        Forces::resolve(&s.forces, &parts(), &bodies, catalog)
    }

    #[test]
    fn amounts_come_from_signals_per_part_and_missing_ones_push_nothing() {
        let mut cat = Catalog::default();
        let mut f = resolve(
            r#"[{"id": "push", "select": {"family": "crate"},
                 "push": {"force": [0, {"signal": "force/{part}/push", "scale": -1}, 5], "at": [0, 0, 0.2]}},
                {"id": "hoist", "select": {"parts": [11]},
                 "spring": {"to": {"point": [1, 2, {"signal": "hook/z"}]}, "length": 0.5, "stiffness": 900}},
                {"id": "tie", "select": {"parts": [10]},
                 "spring": {"to": {"part": 20, "at": [0, 0, 1]}, "stiffness": 100, "damping": 3}},
                {"id": "wind", "select": {"parts": [10]}, "drag": {"flow": [{"signal": "wind/x"}, 0, 0]}},
                {"id": "none", "select": {"family": "tank"}, "push": {"force": [0, 0, 0]}}]"#,
            &mut cat,
        )
        .unwrap();
        assert_eq!((f.len(), f.empty.clone()), (5, vec!["none".to_owned()]));
        let mut inputs: Vec<&str> = f.signals().into_iter().filter_map(|i| cat.path(i)).collect();
        inputs.sort_unstable();
        assert_eq!(inputs, ["force/10/push", "force/11/push", "hook/z", "wind/x"]);
        let push = |y| ForceNow::Push {
            force: [0.0, y, 5.0],
            frame: Frame::World,
            at: Some([0.0, 0.0, 0.2]),
        };
        let mut store = Store::default();
        // The hoist waits for its hook's height; the rest runs with 0 for what is missing.
        let now = f.evaluate(0.0, 0.0, &store);
        assert_eq!(
            now.iter().map(|x| (f.id(x.0), x.1)).collect::<Vec<_>>(),
            [("push", 0), ("push", 1), ("tie", 0), ("wind", 0)]
        );
        assert_eq!((now[0].2, now[1].2), (push(0.0), push(0.0)));
        let mut write = |path: &str, value: f64| {
            let id = cat.get(path).unwrap();
            store.write(&[Sample {
                id,
                time_ns: 1,
                quality: Quality::Good,
                value,
            }]);
        };
        write("force/11/push", 40.0);
        write("hook/z", 3.0);
        write("wind/x", 12.0);
        let now: Vec<ForceNow> = f.evaluate(0.1, 0.1, &store).into_iter().map(|x| x.2).collect();
        assert_eq!((now[0], now[1]), (push(0.0), push(-40.0)));
        assert_eq!(
            now[2],
            ForceNow::Spring {
                to: EndNow::Point([1.0, 2.0, 3.0]),
                at: None,
                length: 0.5,
                stiffness: 900.0,
                damping: 0.0,
            }
        );
        assert!(
            matches!(
                now[3],
                ForceNow::Spring {
                    to: EndNow::Body(2, Some([0.0, 0.0, 1.0])),
                    ..
                }
            ),
            "{:?}",
            now[3]
        );
        assert_eq!(
            now[4],
            ForceNow::Drag {
                flow: [12.0, 0.0, 0.0],
                area: None,
                cd: 1.05,
                density: 1.2,
            }
        );
        let springs: Vec<_> = f.springs().map(|s| (f.id(s.0).to_owned(), s.1.len(), s.2)).collect();
        assert_eq!(springs, [("hoist".to_owned(), 1, 900.0), ("tie".to_owned(), 2, 100.0)]);
    }

    #[test]
    fn entries_that_make_no_sense_are_refused() {
        let bad = [
            (r#"[{"id": "a", "select": {"family": "crate"}}]"#, "takes one of"),
            (
                r#"[{"id": "a", "select": {"family": "crate"}, "push": {"force": [1,0,0]}, "drag": {"flow": [1,0,0]}}]"#,
                "takes one of",
            ),
            (
                r#"[{"id": "a", "select": {"family": "plate"}, "push": {"force": [1,0,0]}}]"#,
                "part 20 is not a dynamic body",
            ),
            (
                r#"[{"id": "a", "select": {"family": "bolt"}, "push": {"force": [1,0,0]}}]"#,
                "part 30 is not a dynamic body",
            ),
            (
                r#"[{"id": "a", "select": {"parts": [10]}, "spring": {"to": {"part": 30}, "stiffness": 1}}]"#,
                "part 30 is not a physics body",
            ),
            (
                r#"[{"id": "a", "select": {"parts": [10]}, "spring": {"to": {"part": 10}, "stiffness": 1}}]"#,
                "tied to itself",
            ),
            (
                r#"[{"id": "a", "select": {"parts": [10]}, "spring": {"to": {"part": 20}, "stiffness": -1}}]"#,
                "stiffness must be",
            ),
            (
                r#"[{"id": "a", "select": {"parts": [10]}, "push": {"force": [{"signal": "x", "rate": 1}, 0, 0]}}]"#,
                "one of signal, rate and wave",
            ),
            (
                r#"[{"id": "a", "select": {"parts": [10]}, "push": {"forc": [1,0,0]}}]"#,
                "forc",
            ),
        ];
        for (json, want) in bad {
            let e = resolve(json, &mut Catalog::default()).unwrap_err();
            assert!(e.contains(want), "{json}: {e}");
        }
    }
}

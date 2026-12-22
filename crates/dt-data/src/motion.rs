//! Part motion (record D31): document entries that move parts by steps (rotate, translate, place)
//! whose amounts come from constants, time (rate, wave) or signals. A part with a parent in the
//! scene moves with it: its world transform is the parent's motion applied to its rest pose,
//! then its own steps.

use crate::{Catalog, SignalId, Store, glob};
use glam::{Affine3A, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A motion entry of the document: `motion` steps for the parts `select` picks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionSpec {
    pub id: String,
    #[serde(default)]
    pub select: MotionSelect,
    /// Steps in order, in the part's own frame after its parent's motion.
    pub motion: Vec<StepSpec>,
    /// Time constant in seconds smoothing signal values (not integrated ones); 0 follows
    /// samples as they arrive.
    #[serde(default = "default_smooth")]
    pub smooth: f32,
}

fn default_smooth() -> f32 {
    0.15
}

/// Which parts move. Every given field must match; an empty selector picks every part.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionSelect {
    /// Mesh family (the mesh name up to the first `_`), e.g. "roller".
    #[serde(default)]
    pub family: Option<String>,
    /// Glob on the mesh name, e.g. "robot_link_800_*".
    #[serde(default)]
    pub mesh: Option<String>,
    #[serde(default)]
    pub parts: Option<Vec<u64>>,
    /// Glob on the key of a group of the scene the part is in, directly or through other groups or
    /// the part it is mounted on, e.g. "line/0" or "line/*/press". Groups the document adds do not
    /// count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// One step. Exactly one of `rotate` (with `angle` in degrees about `pivot`), `translate`
/// (with `distance` in meters), `position` and/or `heading` (world position in meters and
/// a turn about world Z in degrees from the rest orientation), or `pose`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<Axis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<Drive>,
    /// Point the rotation turns about, in the part's frame (meters); default its origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translate: Option<Axis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<Drive>,
    /// World x, y, z; `null` keeps that coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[Option<Drive>; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<Drive>,
    /// Signal path template of a world pose: `<pose>/x`, `/y`, `/z` (meters) and `/qx`, `/qy`,
    /// `/qz`, `/qw` (a quaternion). It replaces the transform so far, parent included; until all
    /// seven signals have values the step does nothing. The runtime writes dynamic bodies' poses
    /// this way (record D35).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose: Option<String>,
}

/// Signal names under a `pose` step's path, in the order a pose reads them.
pub const POSE_FIELDS: [&str; 7] = ["x", "y", "z", "qx", "qy", "qz", "qw"];

/// "x", "y", "z" or a vector, in the part's frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Axis {
    Named(String),
    Vector([f32; 3]),
}

impl Axis {
    /// Unit vector.
    pub(crate) fn vector(&self) -> Result<Vec3, String> {
        let v = match self {
            Axis::Named(s) => match s.as_str() {
                "x" => Vec3::X,
                "y" => Vec3::Y,
                "z" => Vec3::Z,
                _ => return Err(format!("axis {s:?} is not x, y, z or a vector")),
            },
            Axis::Vector(v) => Vec3::from(*v),
        };
        v.try_normalize().ok_or_else(|| "axis has zero length".to_owned())
    }
}

/// An amount: a number, or `offset + scale * source` where the source is one of `signal`
/// (its value, or with `integrate` its running integral, for speeds), `rate` (per second) or
/// `wave` (a sine).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Drive {
    Const(f64),
    Spec(DriveSpec),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveSpec {
    /// Signal path template: `{n}`, `{part}`, `{family}`, `{parent.n}`, `{root.n}`, `{depth}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default)]
    pub integrate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<Wave>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
}

/// `amplitude * sin(2 pi (t / period + phase + n * phase_step))`; phases in cycles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wave {
    pub amplitude: f64,
    pub period: f64,
    #[serde(default)]
    pub phase: f64,
    /// Phase added per part of the family (`{n}`), so parts do not move in lockstep.
    #[serde(default)]
    pub phase_step: f64,
}

/// A part as motion sees it.
#[derive(Clone, Copy, Debug)]
pub struct MotionPart<'a> {
    pub part_id: u64,
    pub family: &'a str,
    pub mesh: &'a str,
    /// Position among the parts of its family (`{n}`).
    pub n: usize,
    /// Index of the parent part; parents come before their children.
    pub parent: Option<usize>,
    /// Keys of the scene's groups it is in (`GroupKeys::of`).
    pub groups: &'a [String],
}

#[derive(Clone, Debug)]
enum Source {
    Const,
    Rate(f64),
    Wave { amplitude: f64, period: f64, phase: f64 },
    Signal { id: SignalId, integrate: bool },
}

/// A resolved `Drive`.
#[derive(Clone, Debug)]
pub(crate) struct Value {
    source: Source,
    scale: f64,
    offset: f64,
    /// Smoothed signal value, or the integral so far.
    state: Option<f64>,
}

impl Value {
    /// The signal it reads.
    pub(crate) fn signal(&self) -> Option<SignalId> {
        match self.source {
            Source::Signal { id, .. } => Some(id),
            _ => None,
        }
    }

    pub(crate) fn eval(&mut self, t: f64, dt: f64, smooth: f64, store: &Store) -> Option<f64> {
        match self.source {
            Source::Const => Some(self.offset),
            Source::Rate(r) => Some(self.offset + self.scale * r * t),
            Source::Wave {
                amplitude,
                period,
                phase,
            } => {
                let a = std::f64::consts::TAU * (t / period.max(1e-6) + phase);
                Some(self.offset + self.scale * amplitude * a.sin())
            }
            Source::Signal { id, integrate } => {
                let v = store.get(id);
                if integrate {
                    let s = self.state.get_or_insert(0.0);
                    *s += v.unwrap_or(0.0) * self.scale * dt;
                    return Some(self.offset + *s);
                }
                let v = v?;
                let s = match self.state {
                    Some(prev) if smooth > 0.0 => prev + (v - prev) * (1.0 - (-dt / smooth).exp()),
                    _ => v,
                };
                self.state = Some(s);
                Some(self.offset + self.scale * s)
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Step {
    Rotate {
        axis: Vec3,
        pivot: Vec3,
        angle: Value,
    },
    Translate {
        axis: Vec3,
        distance: Value,
    },
    Place {
        position: [Option<Value>; 3],
        heading: Option<Value>,
    },
    /// x, y, z, qx, qy, qz, qw signal ids.
    Pose([SignalId; 7]),
}

#[derive(Clone, Debug)]
struct Mover {
    instance: usize,
    steps: Vec<Step>,
    smooth: f64,
    /// (motion entry, signal) pairs its steps read.
    signals: Vec<(usize, SignalId)>,
}

/// Motion entries resolved against the scene's parts.
#[derive(Clone, Debug, Default)]
pub struct Motions {
    /// Id of each motion entry.
    ids: Vec<String>,
    movers: Vec<Mover>,
    /// Moving parts and their descendants, ascending (parents first).
    affected: Vec<usize>,
    parents: Vec<Option<usize>>,
    moved: Vec<bool>,
}

/// Fills the motion template variables for part `i`.
pub(crate) fn expand(template: &str, parts: &[MotionPart], i: usize) -> String {
    if !template.contains('{') {
        return template.to_owned();
    }
    let p = &parts[i];
    let (mut root, mut depth) = (i, 0usize);
    while let Some(up) = parts[root].parent {
        root = up;
        depth += 1;
    }
    let parent_n = p.parent.map_or(p.n, |q| parts[q].n);
    template
        .replace("{part}", &p.part_id.to_string())
        .replace("{family}", p.family)
        .replace("{parent.n}", &parent_n.to_string())
        .replace("{root.n}", &parts[root].n.to_string())
        .replace("{depth}", &depth.to_string())
        .replace("{n}", &p.n.to_string())
}

/// Resolves an amount for part `i`, filling its signal template.
pub(crate) fn value(d: &Drive, parts: &[MotionPart], i: usize, catalog: &mut Catalog) -> Result<Value, String> {
    let spec = match d {
        Drive::Const(c) => {
            return Ok(Value {
                source: Source::Const,
                scale: 1.0,
                offset: *c,
                state: None,
            });
        }
        Drive::Spec(s) => s,
    };
    let given = [spec.signal.is_some(), spec.rate.is_some(), spec.wave.is_some()]
        .iter()
        .filter(|b| **b)
        .count();
    if given > 1 {
        return Err("an amount takes one of signal, rate and wave".into());
    }
    if spec.integrate && spec.signal.is_none() {
        return Err("integrate needs a signal".into());
    }
    let source = if let Some(sig) = &spec.signal {
        Source::Signal {
            id: catalog.intern(&expand(sig, parts, i)),
            integrate: spec.integrate,
        }
    } else if let Some(r) = spec.rate {
        Source::Rate(r)
    } else if let Some(w) = &spec.wave {
        Source::Wave {
            amplitude: w.amplitude,
            period: w.period,
            phase: w.phase + w.phase_step * parts[i].n as f64,
        }
    } else {
        Source::Const
    };
    Ok(Value {
        source,
        scale: spec.scale.unwrap_or(1.0),
        offset: spec.offset.unwrap_or(0.0),
        state: None,
    })
}

fn step(s: &StepSpec, parts: &[MotionPart], i: usize, catalog: &mut Catalog) -> Result<Step, String> {
    let kinds = [
        s.rotate.is_some(),
        s.translate.is_some(),
        s.position.is_some() || s.heading.is_some(),
        s.pose.is_some(),
    ];
    if kinds.iter().filter(|k| **k).count() != 1 {
        return Err("a step takes one of rotate, translate, position and heading, or pose".into());
    }
    if let Some(prefix) = &s.pose {
        let prefix = expand(prefix, parts, i);
        return Ok(Step::Pose(
            POSE_FIELDS.map(|f| catalog.intern(&format!("{prefix}/{f}"))),
        ));
    }
    let mut v = |d: &Drive| value(d, parts, i, catalog);
    if let Some(axis) = &s.rotate {
        let angle = s.angle.as_ref().ok_or("rotate needs an angle")?;
        return Ok(Step::Rotate {
            axis: axis.vector()?,
            pivot: Vec3::from(s.pivot.unwrap_or_default()),
            angle: v(angle)?,
        });
    }
    if let Some(axis) = &s.translate {
        let distance = s.distance.as_ref().ok_or("translate needs a distance")?;
        return Ok(Step::Translate {
            axis: axis.vector()?,
            distance: v(distance)?,
        });
    }
    let mut position = [None, None, None];
    if let Some(p) = &s.position {
        for (k, d) in p.iter().enumerate() {
            position[k] = d.as_ref().map(&mut v).transpose()?;
        }
    }
    let heading = s.heading.as_ref().map(&mut v).transpose()?;
    Ok(Step::Place { position, heading })
}

impl MotionSelect {
    pub fn matches(&self, p: &MotionPart) -> bool {
        self.family.as_deref().is_none_or(|f| f == p.family)
            && self.mesh.as_deref().is_none_or(|g| glob(g, p.mesh))
            && self.parts.as_ref().is_none_or(|ids| ids.contains(&p.part_id))
            && (self.group.as_deref()).is_none_or(|g| p.groups.iter().any(|key| glob(g, key)))
    }
}

impl Motions {
    /// Resolves `specs` against `parts`; signal paths are interned in `catalog`. A part
    /// several entries select runs their steps in document order.
    pub fn resolve(specs: &[MotionSpec], parts: &[MotionPart], catalog: &mut Catalog) -> Result<Self, String> {
        let mut by_part: HashMap<usize, Mover> = HashMap::new();
        for (si, spec) in specs.iter().enumerate() {
            if spec.motion.is_empty() {
                return Err(format!("motion {:?} has no steps", spec.id));
            }
            for (i, p) in parts.iter().enumerate() {
                if !spec.select.matches(p) {
                    continue;
                }
                let mover = by_part.entry(i).or_insert_with(|| Mover {
                    instance: i,
                    steps: Vec::new(),
                    smooth: spec.smooth as f64,
                    signals: Vec::new(),
                });
                for s in &spec.motion {
                    let st = step(s, parts, i, catalog).map_err(|e| format!("motion {:?}: {e}", spec.id))?;
                    for id in step_signals(&st) {
                        if !mover.signals.contains(&(si, id)) {
                            mover.signals.push((si, id));
                        }
                    }
                    mover.steps.push(st);
                }
            }
        }
        let parents: Vec<Option<usize>> = parts.iter().map(|p| p.parent).collect();
        if let Some(i) = parents.iter().enumerate().position(|(i, p)| p.is_some_and(|p| p >= i)) {
            return Err(format!("part {i} has a parent that does not come before it"));
        }
        let mut moved = vec![false; parts.len()];
        for &i in by_part.keys() {
            moved[i] = true;
        }
        // Descendants move with their ancestors; parents come first, so one pass finds them.
        for i in 0..parts.len() {
            if let Some(p) = parents[i]
                && moved[p]
            {
                moved[i] = true;
            }
        }
        let affected = (0..parts.len()).filter(|&i| moved[i]).collect();
        let mut movers: Vec<Mover> = by_part.into_values().collect();
        movers.sort_by_key(|m| m.instance);
        Ok(Self {
            ids: specs.iter().map(|s| s.id.clone()).collect(),
            movers,
            affected,
            parents,
            moved,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.movers.is_empty()
    }

    /// Whether part `i` has steps of its own (not only a moving ancestor).
    pub fn has_steps(&self, i: usize) -> bool {
        self.movers.binary_search_by_key(&i, |m| m.instance).is_ok()
    }

    /// Signals the motions read, each once.
    pub fn signals(&self) -> Vec<SignalId> {
        let mut ids: Vec<SignalId> = self
            .movers
            .iter()
            .flat_map(|m| &m.steps)
            .flat_map(step_signals)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// (part, motion id, signal) for every signal a part's own steps read.
    pub fn signals_by_part(&self) -> impl Iterator<Item = (usize, &str, SignalId)> {
        self.movers.iter().flat_map(|m| {
            m.signals
                .iter()
                .map(|&(si, id)| (m.instance, self.ids[si].as_str(), id))
        })
    }

    /// Parts whose transform `evaluate` writes: the moving parts and their descendants.
    pub fn affected(&self) -> &[usize] {
        &self.affected
    }

    /// Writes the world transform of every affected part at time `t` seconds, `dt` after the
    /// last call. `rest` holds every part's scene transform.
    pub fn evaluate(&mut self, t: f64, dt: f64, store: &Store, rest: &[Affine3A], world: &mut [Affine3A]) {
        let mut m = 0;
        for &i in &self.affected {
            let base = match self.parents[i] {
                Some(p) if self.moved[p] => world[p] * rest[p].inverse() * rest[i],
                _ => rest[i],
            };
            while m < self.movers.len() && self.movers[m].instance < i {
                m += 1;
            }
            world[i] = match self.movers.get_mut(m).filter(|x| x.instance == i) {
                Some(mover) => {
                    let smooth = mover.smooth;
                    mover
                        .steps
                        .iter_mut()
                        .fold(base, |x, s| apply(x, s, t, dt, smooth, store))
                }
                None => base,
            };
        }
    }
}

/// Signals a step's amounts read.
fn step_signals(s: &Step) -> Vec<SignalId> {
    let values: Vec<&Value> = match s {
        Step::Rotate { angle, .. } => vec![angle],
        Step::Translate { distance, .. } => vec![distance],
        Step::Place { position, heading } => position.iter().chain([heading]).flatten().collect(),
        Step::Pose(ids) => return ids.to_vec(),
    };
    values.into_iter().filter_map(Value::signal).collect()
}

fn apply(x: Affine3A, s: &mut Step, t: f64, dt: f64, smooth: f64, store: &Store) -> Affine3A {
    match s {
        Step::Rotate { axis, pivot, angle } => match angle.eval(t, dt, smooth, store) {
            Some(a) => {
                let r = Affine3A::from_quat(Quat::from_axis_angle(*axis, (a as f32).to_radians()));
                x * Affine3A::from_translation(*pivot) * r * Affine3A::from_translation(-*pivot)
            }
            None => x,
        },
        Step::Translate { axis, distance } => match distance.eval(t, dt, smooth, store) {
            Some(d) => x * Affine3A::from_translation(*axis * d as f32),
            None => x,
        },
        Step::Place { position, heading } => {
            let mut y = x;
            for (k, v) in position.iter_mut().enumerate() {
                if let Some(v) = v
                    && let Some(p) = v.eval(t, dt, smooth, store)
                {
                    y.translation[k] = p as f32;
                }
            }
            if let Some(h) = heading
                && let Some(h) = h.eval(t, dt, smooth, store)
            {
                y.matrix3 = glam::Mat3A::from_rotation_z((h as f32).to_radians()) * y.matrix3;
            }
            y
        }
        Step::Pose(ids) => {
            let mut v = [0f32; 7];
            for (k, id) in ids.iter().enumerate() {
                match store.get(*id) {
                    Some(x) => v[k] = x as f32,
                    None => return x,
                }
            }
            let q = Quat::from_xyzw(v[3], v[4], v[5], v[6]);
            if !q.is_finite() || q.length_squared() < 1e-12 {
                return x;
            }
            Affine3A::from_rotation_translation(q.normalize(), Vec3::new(v[0], v[1], v[2]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Quality, Sample};

    fn parts() -> Vec<MotionPart<'static>> {
        vec![
            MotionPart {
                part_id: 0,
                family: "robot",
                mesh: "robot_base_300",
                n: 0,
                parent: None,
                groups: &[],
            },
            MotionPart {
                part_id: 1,
                family: "robot",
                mesh: "robot_link_800_140",
                n: 1,
                parent: Some(0),
                groups: &[],
            },
            MotionPart {
                part_id: 2,
                family: "bolt",
                mesh: "bolt_m8x20",
                n: 0,
                parent: Some(1),
                groups: &[],
            },
            MotionPart {
                part_id: 3,
                family: "roller",
                mesh: "roller_d60x780",
                n: 0,
                parent: None,
                groups: &[],
            },
        ]
    }

    fn specs(json: &str) -> Vec<MotionSpec> {
        serde_json::from_str(json).unwrap()
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn children_follow_a_rotating_parent() {
        let p = parts();
        let rest: Vec<Affine3A> = (0..4)
            .map(|i| Affine3A::from_translation(Vec3::new(0.0, 0.0, i as f32)))
            .collect();
        let mut cat = Catalog::default();
        let mut m = Motions::resolve(
            &specs(r#"[{"id":"j1","select":{"mesh":"robot_link_*"},"motion":[{"rotate":"y","angle":90}]}]"#),
            &p,
            &mut cat,
        )
        .unwrap();
        assert_eq!(m.affected(), &[1, 2]);
        let mut world = rest.clone();
        m.evaluate(0.0, 0.0, &Store::default(), &rest, &mut world);
        // The link turns 90 degrees about Y at its origin (z = 1); the bolt 1 m above it swings to x = 1.
        assert!(close(world[1].translation.into(), Vec3::new(0.0, 0.0, 1.0)));
        assert!(close(world[2].translation.into(), Vec3::new(1.0, 0.0, 1.0)));
        assert_eq!(world[0], rest[0]);
        assert_eq!(world[3], rest[3]);
    }

    #[test]
    fn a_pose_step_places_the_part_in_world_space_once_all_seven_signals_arrive() {
        let p = parts();
        let rest: Vec<Affine3A> = (0..4)
            .map(|i| Affine3A::from_translation(Vec3::new(0.0, 0.0, i as f32)))
            .collect();
        let mut cat = Catalog::default();
        let mut m = Motions::resolve(
            &specs(r#"[{"id":"body","select":{"parts":[1]},"motion":[{"pose":"physics/{part}"}],"smooth":0}]"#),
            &p,
            &mut cat,
        )
        .unwrap();
        let mut store = Store::default();
        let mut world = rest.clone();
        let write = |store: &mut Store, cat: &mut Catalog, vals: &[(&str, f64)]| {
            let s: Vec<Sample> = vals
                .iter()
                .map(|(f, v)| Sample {
                    id: cat.intern(&format!("physics/1/{f}")),
                    time_ns: 0,
                    quality: Quality::Good,
                    value: *v,
                })
                .collect();
            store.write(&s);
        };
        // Six of seven: the part stays where its base puts it.
        write(
            &mut store,
            &mut cat,
            &[
                ("x", 5.0),
                ("y", 0.0),
                ("z", 2.0),
                ("qx", 0.0),
                ("qy", 0.0),
                ("qz", 0.0),
            ],
        );
        m.evaluate(0.0, 0.0, &store, &rest, &mut world);
        assert_eq!(world[1], rest[1]);
        // A quarter turn about z at (5, 0, 2); the bolt 1 m above the link's origin follows.
        let h = std::f64::consts::FRAC_1_SQRT_2;
        write(&mut store, &mut cat, &[("qz", h), ("qw", h)]);
        m.evaluate(0.1, 0.1, &store, &rest, &mut world);
        assert!(close(world[1].translation.into(), Vec3::new(5.0, 0.0, 2.0)));
        assert!(close(world[1].transform_vector3(Vec3::X), Vec3::Y));
        assert!(close(world[2].translation.into(), Vec3::new(5.0, 0.0, 3.0)));
        assert_eq!(m.signals().len(), 7);
        // A pose with another kind in one step is refused.
        let bad = specs(r#"[{"id":"b","motion":[{"pose":"p","translate":"x","distance":1}]}]"#);
        assert!(Motions::resolve(&bad, &p, &mut cat).is_err());
    }

    #[test]
    fn rates_waves_and_pivots() {
        let p = parts();
        let rest = vec![Affine3A::IDENTITY; 4];
        let mut cat = Catalog::default();
        let mut m = Motions::resolve(
            &specs(
                r#"[{"id":"spin","select":{"family":"roller"},"motion":[{"rotate":"z","angle":{"rate":90},"pivot":[1,0,0]}]},
                    {"id":"bob","select":{"parts":[0]},"motion":[{"translate":"z","distance":{"wave":{"amplitude":0.5,"period":4}}}]}]"#,
            ),
            &p,
            &mut cat,
        )
        .unwrap();
        let mut world = rest.clone();
        m.evaluate(1.0, 1.0, &Store::default(), &rest, &mut world);
        // 90 degrees about z through (1,0,0) takes the origin to (1,-1,0).
        assert!(close(world[3].translation.into(), Vec3::new(1.0, -1.0, 0.0)));
        // A quarter period: the wave is at its amplitude; the children follow.
        assert!(close(world[0].translation.into(), Vec3::new(0.0, 0.0, 0.5)));
        assert!(close(world[2].translation.into(), Vec3::new(0.0, 0.0, 0.5)));
    }

    #[test]
    fn signals_place_smooth_and_integrate() {
        let p = parts();
        let rest = vec![Affine3A::from_translation(Vec3::new(5.0, 5.0, 0.2)); 4];
        let mut cat = Catalog::default();
        let mut m = Motions::resolve(
            &specs(
                r#"[{"id":"agv","select":{"parts":[0]},"smooth":0,"motion":[{"position":[{"signal":"agv/{n}/x"},{"signal":"agv/{n}/y"},null],"heading":{"signal":"agv/{n}/heading"}}]},
                    {"id":"belt","select":{"family":"roller"},"motion":[{"rotate":"y","angle":{"signal":"belt/speed","integrate":true,"scale":360}}]}]"#,
            ),
            &p,
            &mut cat,
        )
        .unwrap();
        let mut store = Store::default();
        let s = |c: &mut Catalog, path: &str, value: f64| Sample {
            id: c.intern(path),
            time_ns: 0,
            quality: Quality::Good,
            value,
        };
        store.write(&[
            s(&mut cat, "agv/0/x", 10.0),
            s(&mut cat, "agv/0/y", 2.0),
            s(&mut cat, "agv/0/heading", 90.0),
            s(&mut cat, "belt/speed", 0.25),
        ]);
        let mut world = rest.clone();
        m.evaluate(0.0, 1.0, &store, &rest, &mut world);
        assert!(close(world[0].translation.into(), Vec3::new(10.0, 2.0, 0.2)));
        assert!(close(world[0].transform_vector3(Vec3::X), Vec3::Y));
        // The bolt two levels down moved with the AGV.
        assert!(close(world[2].translation.into(), Vec3::new(10.0, 2.0, 0.2)));
        // 0.25 rev/s for 1 s: a quarter turn about Y.
        assert!(close(world[3].transform_vector3(Vec3::X), Vec3::new(0.0, 0.0, -1.0)));
        m.evaluate(1.0, 1.0, &store, &rest, &mut world);
        assert!(close(world[3].transform_vector3(Vec3::X), Vec3::new(-1.0, 0.0, 0.0)));
    }

    #[test]
    fn templates_and_errors() {
        let p = parts();
        assert_eq!(expand("r/{root.n}/j{depth}/{parent.n}/{n}", &p, 2), "r/0/j2/1/0");
        let mut cat = Catalog::default();
        let bad = |j: &str| {
            serde_json::from_str::<Vec<MotionSpec>>(j)
                .map_err(|e| e.to_string())
                .and_then(|s| Motions::resolve(&s, &p, &mut Catalog::default()).map(|_| ()))
        };
        assert!(bad(r#"[{"id":"a","motion":[{"rotate":"w","angle":1}]}]"#).is_err());
        assert!(bad(r#"[{"id":"a","motion":[{"rotate":"x"}]}]"#).is_err());
        assert!(bad(r#"[{"id":"a","motion":[{"rotate":"x","angle":1,"translate":"y","distance":1}]}]"#).is_err());
        assert!(
            bad(r#"[{"id":"a","motion":[{"rotate":"x","angle":{"rate":1,"wave":{"amplitude":1,"period":1}}}]}]"#)
                .is_err()
        );
        assert!(bad(r#"[{"id":"a","motion":[{"spin":"x"}]}]"#).is_err());
        assert!(Motions::resolve(&[], &p, &mut cat).unwrap().is_empty());
    }
}

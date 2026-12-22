//! The document's `physics` entry (record D35): which parts are rigid bodies and of what kind,
//! pairs that never touch, and rules the runtime runs on contact events. The runtime steps the
//! bodies (`dt_sim::rigid`); this module only checks and resolves the entry against the parts, so
//! it builds without the simulation crate.

use crate::flow::{ExitSpec, SourceSpec};
use crate::force::ForceSpec;
use crate::handling::{HoldSpec, SlideSpec};
use crate::motion::{Drive, MotionPart, MotionSelect, MotionSpec, StepSpec};
use crate::shape::YieldSpec;
use crate::station::{Poses, SensorSpec, StationSpec};
use crate::ui::{Action, Rule};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Path template of a dynamic body's pose signals (`<path>/x` ... `<path>/qw`, the fields of a
/// motion `pose` step), written by the runtime and read by viewers.
pub const POSE_SIGNAL: &str = "physics/{part}";
/// Path template of the number of bodies a body touches now, written by the runtime when it
/// changes.
pub const CONTACTS_SIGNAL: &str = "physics/{part}/contacts";
/// Path template of the sum of the normal forces of a body's contacts in N, written by the
/// runtime when it changes (record D37).
pub const FORCE_SIGNAL: &str = "physics/{part}/force";
/// Ignore rules a document may have: one bit each in a body's ignore sets.
pub const MAX_IGNORE: usize = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicsSpec {
    /// Steps per second of simulation time.
    #[serde(default = "default_rate")]
    pub rate_hz: f32,
    /// m/s^2 in world axes; scenes are Z-up.
    #[serde(default = "default_gravity")]
    pub gravity: [f32; 3],
    pub bodies: Vec<BodySpec>,
    /// Pairs of selections that never touch (a robot base and the floor it stands on). A part
    /// and the part it is mounted on never touch either.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<IgnoreSpec>,
    /// Forces on dynamic bodies (record D37).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forces: Vec<ForceSpec>,
    /// Grippers that hold dynamic bodies while a signal is on (record D38).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<HoldSpec>,
    /// Guided axes that drive dynamic bodies with a limited force (record D39).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<SlideSpec>,
    /// Dynamic bodies that change their shape under force (record D39).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yields: Vec<YieldSpec>,
    /// Gates that put dynamic bodies from a pool into the line (record D40).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceSpec>,
    /// Zones where they leave it (record D40).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exits: Vec<ExitSpec>,
    /// Zones whose parts are counted in a signal (record D41).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensors: Vec<SensorSpec>,
    /// What runs the line: steps that wait on signals and set them (record D41).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stations: Vec<StationSpec>,
    /// Signal values the stations move to together, by name.
    #[serde(default, skip_serializing_if = "Poses::is_empty")]
    pub poses: Poses,
    /// Signals the runtime writes when it builds the world, unless they have a value: how the line
    /// runs before anybody sets it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, f64>,
    /// Starts the random times. The same document and signals give the same run.
    #[serde(default)]
    pub seed: u64,
    /// Rules the runtime runs on its events, once for each body of the event
    /// that the rule's `select` picks, with that body as the template subject. Only `set` and
    /// `toggle`, which write the runtime's signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

fn default_rate() -> f32 {
    60.0
}

fn default_gravity() -> [f32; 3] {
    [0.0, 0.0, -9.81]
}

/// Parts `select` picks become bodies of `kind`, each with the convex hull of its mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodySpec {
    pub id: String,
    pub select: MotionSelect,
    #[serde(default)]
    pub kind: KindSpec,
    /// kg/m^3 for dynamic bodies' mass; the simulation's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friction: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restitution: Option<f32>,
    /// N: `dt.force.over` when the sum of the normal forces of its contacts rises above it,
    /// `dt.force.clear` once that falls below 90% of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_limit: Option<f32>,
    /// Velocity of the surface in m/s, in the part's frame: friction carries what lies on it, as
    /// on a belt or a driven roller, while the part stays (record D38). Not for dynamic bodies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<[Drive; 3]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KindSpec {
    /// Kinematic when the document's motions move the part, static otherwise.
    #[default]
    Auto,
    Static,
    /// Posed by the document's motions each step.
    Kinematic,
    /// Moved by gravity, contacts and impulses; its pose reaches viewers as signals.
    Dynamic,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IgnoreSpec {
    pub a: MotionSelect,
    pub b: MotionSelect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Static,
    Kinematic,
    Dynamic,
}

impl BodyKind {
    pub fn name(self) -> &'static str {
        match self {
            BodyKind::Static => "static",
            BodyKind::Kinematic => "kinematic",
            BodyKind::Dynamic => "dynamic",
        }
    }
}

/// A part that is a body.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub part: usize,
    pub kind: BodyKind,
    /// Index of the `bodies` entry that selected it.
    pub entry: usize,
    /// Bit k of `.0` (`.1`): the part is on side a (b) of ignore rule k.
    pub ignore: (u64, u64),
}

/// The entry resolved against the parts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    /// In part order.
    pub bodies: Vec<Body>,
    /// (body, body) index pairs of a part and the part it is mounted on.
    pub mounted: Vec<(usize, usize)>,
    /// Entries that select no part, by id.
    pub empty: Vec<String>,
}

impl PhysicsSpec {
    /// Checks the entry and resolves it against `parts` (parents before children). `moved`
    /// says which parts the document's motions move, themselves or through a parent.
    pub fn resolve(&self, parts: &[MotionPart], moved: &[bool]) -> Result<Resolved, String> {
        if !(self.rate_hz > 0.0 && self.rate_hz <= 1000.0) {
            return Err(format!("physics rate_hz {} is not in (0, 1000]", self.rate_hz));
        }
        if !self.gravity.iter().all(|g| g.is_finite()) {
            return Err("physics gravity is not finite".into());
        }
        if self.ignore.len() > MAX_IGNORE {
            return Err(format!(
                "physics has {} ignore rules, at most {MAX_IGNORE}",
                self.ignore.len()
            ));
        }
        for r in &self.rules {
            if let Some(a) = r
                .actions
                .iter()
                .find(|a| !matches!(a, Action::Set { .. } | Action::Toggle(_)))
            {
                return Err(format!("physics rule on {:?}: {a:?} is not set or toggle", r.on));
            }
        }
        for b in &self.bodies {
            for (name, v) in [
                ("density", b.density),
                ("friction", b.friction),
                ("restitution", b.restitution),
            ] {
                if v.is_some_and(|v| !(v.is_finite() && v >= 0.0)) {
                    return Err(format!(
                        "physics body {:?}: {name} must be finite and not negative",
                        b.id
                    ));
                }
            }
            if b.force_limit.is_some_and(|v| !(v.is_finite() && v > 0.0)) {
                return Err(format!("physics body {:?}: force_limit must be above 0", b.id));
            }
            if b.density == Some(0.0) && b.kind == KindSpec::Dynamic {
                return Err(format!(
                    "physics body {:?}: a dynamic body needs a density above 0",
                    b.id
                ));
            }
        }
        let mut of_part: Vec<Option<usize>> = vec![None; parts.len()];
        let mut out = Resolved::default();
        let mut used = vec![false; self.bodies.len()];
        for (i, p) in parts.iter().enumerate() {
            let mut entry: Option<usize> = None;
            for (e, b) in self.bodies.iter().enumerate() {
                if !b.select.matches(p) {
                    continue;
                }
                if let Some(first) = entry {
                    return Err(format!(
                        "part {} is in physics bodies {:?} and {:?}",
                        p.part_id, self.bodies[first].id, b.id
                    ));
                }
                entry = Some(e);
            }
            let Some(e) = entry else { continue };
            used[e] = true;
            let moves = moved.get(i).copied().unwrap_or(false);
            let kind = match self.bodies[e].kind {
                KindSpec::Auto if moves => BodyKind::Kinematic,
                KindSpec::Auto | KindSpec::Static => BodyKind::Static,
                KindSpec::Kinematic => BodyKind::Kinematic,
                KindSpec::Dynamic if moves => {
                    return Err(format!(
                        "part {} of physics body {:?} is dynamic but motions move it",
                        p.part_id, self.bodies[e].id
                    ));
                }
                KindSpec::Dynamic => BodyKind::Dynamic,
            };
            if kind == BodyKind::Static && moves {
                return Err(format!(
                    "part {} of physics body {:?} is static but motions move it",
                    p.part_id, self.bodies[e].id
                ));
            }
            // A dynamic part carries its children only in viewers, so none of them can be a body.
            let mut up = p.parent;
            while let Some(q) = up {
                if let Some(b) = of_part[q]
                    && out.bodies[b].kind == BodyKind::Dynamic
                {
                    return Err(format!(
                        "part {} of physics body {:?} is mounted under dynamic part {}",
                        p.part_id, self.bodies[e].id, parts[q].part_id
                    ));
                }
                up = parts[q].parent;
            }
            let mut ignore = (0u64, 0u64);
            for (k, r) in self.ignore.iter().enumerate() {
                if r.a.matches(p) {
                    ignore.0 |= 1 << k;
                }
                if r.b.matches(p) {
                    ignore.1 |= 1 << k;
                }
            }
            let index = out.bodies.len();
            if let Some(m) = p.parent
                && let Some(b) = of_part[m]
            {
                out.mounted.push((b, index));
            }
            of_part[i] = Some(index);
            out.bodies.push(Body {
                part: i,
                kind,
                entry: e,
                ignore,
            });
        }
        out.empty = self
            .bodies
            .iter()
            .zip(&used)
            .filter(|(_, u)| !**u)
            .map(|(b, _)| b.id.clone())
            .collect();
        Ok(out)
    }

    /// Motions that place dynamic bodies at the poses the runtime writes. Viewers add them to
    /// the document's motions; the runtime's own stepping leaves them out.
    pub fn pose_motions(&self) -> Vec<MotionSpec> {
        self.bodies
            .iter()
            .filter(|b| b.kind == KindSpec::Dynamic)
            .map(|b| MotionSpec {
                id: format!("physics:{}", b.id),
                select: b.select.clone(),
                motion: vec![StepSpec {
                    pose: Some(POSE_SIGNAL.to_owned()),
                    ..StepSpec::default()
                }],
                smooth: 0.0,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;

    fn parts() -> Vec<MotionPart<'static>> {
        let p = |part_id, family, mesh, parent| MotionPart {
            part_id,
            family,
            mesh,
            n: 0,
            parent,
            groups: &[],
        };
        vec![
            p(10, "robotbase", "robotbase_300", None),
            p(11, "robot", "robot_link_800_140", Some(0)),
            p(12, "robot", "robot_link_900_110", Some(1)),
            p(20, "fence", "fence_panel", None),
            p(30, "crate", "crate_400", None),
            p(31, "crate", "crate_600", None),
            p(40, "plate", "plate_10000x10000x200", None),
            p(50, "bolt", "bolt_m8x20", Some(4)),
        ]
    }

    fn spec(json: &str) -> PhysicsSpec {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn bodies_resolve_with_kinds_from_motions_mounts_and_ignore_bits() {
        let s = spec(
            r#"{"bodies": [
                 {"id": "robots", "select": {"family": "robot"}},
                 {"id": "bases", "select": {"family": "robotbase"}},
                 {"id": "fence", "select": {"family": "fence"}},
                 {"id": "crates", "select": {"family": "crate"}, "kind": "dynamic", "density": 300},
                 {"id": "floor", "select": {"mesh": "plate_10000x10000*"}, "kind": "static"},
                 {"id": "tanks", "select": {"family": "tank"}}],
               "ignore": [{"a": {"family": "robotbase"}, "b": {"mesh": "plate_10000*"}}]}"#,
        );
        assert_eq!((s.rate_hz, s.gravity), (60.0, [0.0, 0.0, -9.81]));
        let moved = [true, true, true, false, false, false, false, false];
        let r = s.resolve(&parts(), &moved).unwrap();
        let kinds: Vec<(usize, BodyKind)> = r.bodies.iter().map(|b| (b.part, b.kind)).collect();
        use BodyKind::*;
        assert_eq!(
            kinds,
            [
                (0, Kinematic),
                (1, Kinematic),
                (2, Kinematic),
                (3, Static),
                (4, Dynamic),
                (5, Dynamic),
                (6, Static)
            ]
        );
        // Link 1 hangs on the base, link 2 on link 1; the bolt is no body.
        assert_eq!(r.mounted, [(0, 1), (1, 2)]);
        assert_eq!(
            (r.bodies[0].ignore, r.bodies[6].ignore, r.bodies[3].ignore),
            ((1, 0), (0, 1), (0, 0))
        );
        assert_eq!(r.empty, ["tanks"]);
        // Viewers place the crates from the runtime's pose signals.
        let m = s.pose_motions();
        assert_eq!(m.len(), 1);
        assert_eq!(
            (m[0].id.as_str(), m[0].motion[0].pose.as_deref()),
            ("physics:crates", Some("physics/{part}"))
        );
    }

    #[test]
    fn conflicting_entries_are_refused() {
        let moved = [true, true, true, false, false, false, false, false];
        let bad = [
            (
                r#"{"bodies": [{"id": "a", "select": {"family": "robot"}, "kind": "dynamic"}]}"#,
                "motions move it",
            ),
            (
                r#"{"bodies": [{"id": "a", "select": {"family": "robot"}, "kind": "static"}]}"#,
                "motions move it",
            ),
            (
                r#"{"bodies": [{"id": "a", "select": {"family": "crate"}}, {"id": "b", "select": {"mesh": "crate_4*"}}]}"#,
                "and",
            ),
            (
                r#"{"bodies": [{"id": "c", "select": {"family": "crate"}, "kind": "dynamic"}, {"id": "b", "select": {"family": "bolt"}}]}"#,
                "under dynamic part 30",
            ),
            (r#"{"rate_hz": 0, "bodies": []}"#, "rate_hz"),
            (r#"{"bodies": [{"id": "c", "select": {}, "friction": -1}]}"#, "friction"),
            (
                r#"{"bodies": [{"id": "c", "select": {}, "force_limit": 0}]}"#,
                "force_limit",
            ),
            (
                r#"{"bodies": [], "rules": [{"on": "dt.contact.begin", "do": [{"open": "p"}]}]}"#,
                "not set or toggle",
            ),
        ];
        for (json, want) in bad {
            let e = spec(json).resolve(&parts(), &moved).unwrap_err();
            assert!(e.contains(want), "{json}: {e}");
        }
        assert!(serde_json::from_str::<PhysicsSpec>(r#"{"bodies": [], "gravty": [0, 0, 0]}"#).is_err());
    }

    #[test]
    fn the_document_carries_physics_and_viewers_add_its_pose_motions() {
        let d: Document = serde_json::from_str(
            r#"{"motions": [{"id": "j", "select": {"family": "robot"}, "motion": [{"rotate": "y", "angle": 1}]}],
                "physics": {"bodies": [{"id": "crates", "select": {"family": "crate"}, "kind": "dynamic"}],
                            "rules": [{"on": "dt.contact.begin", "select": {"family": "crate"},
                                       "do": [{"set": {"signal": "alarm/{part}", "value": 1}}]}]}}"#,
        )
        .unwrap();
        let ids: Vec<String> = d.all_motions().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["j", "physics:crates"]);
        let back: Document = serde_json::from_value(serde_json::to_value(&d).unwrap()).unwrap();
        assert_eq!(back, d);
        // No physics: the field stays out of the JSON.
        let plain = serde_json::to_value(Document::default()).unwrap();
        assert!(plain.get("physics").is_none());
    }
}

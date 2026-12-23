//! Parts that change their shape under force (record D39). A `yields` entry of the document's
//! `physics` names the meshes a part takes as the squeeze on it passes each stage. The runtime
//! decides the stage and writes it to `SHAPE_SIGNAL`; viewers and the part model read the signal and
//! show the stage's mesh, so all of them agree and a viewer that joins late sees the same shape.

use crate::motion::{Axis, MotionPart, MotionSelect};
use crate::{Catalog, SignalId, Store};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Path template of the stage a yielding part is at: 0 its own mesh, 1 the first of `stages`.
pub const SHAPE_SIGNAL: &str = "physics/{part}/shape";

/// Parts `select` picks yield: they take the mesh of a stage once the squeeze along `axis` passes
/// its force, and keep it until a reset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct YieldSpec {
    pub id: String,
    /// Dynamic bodies. A `mesh` glob picks by the part's own mesh, not the one it has yielded to.
    pub select: MotionSelect,
    /// Direction it is pressed together in, in the part's frame.
    #[serde(default = "default_axis")]
    pub axis: Axis,
    /// By rising force.
    pub stages: Vec<StageSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageSpec {
    /// N: the stage starts when both ends are pressed with more than this.
    pub over: f32,
    /// Name of a mesh of the scene, with the same origin as the part's own. It is drawn, and its
    /// convex hull is the body's shape.
    pub mesh: String,
}

fn default_axis() -> Axis {
    Axis::Named("z".into())
}

/// The `yields` entries resolved against the parts and meshes.
#[derive(Clone, Debug, Default)]
pub struct Yields {
    entries: Vec<Entry>,
    /// (part, entry).
    items: Vec<(usize, usize)>,
    /// Entries left out because they pick no part or the scene lacks a mesh.
    pub problems: Vec<String>,
}

#[derive(Clone, Debug)]
struct Entry {
    id: String,
    axis: [f32; 3],
    /// Force in N and mesh index of each stage.
    stages: Vec<(f32, usize)>,
}

impl Yields {
    /// `mesh` finds a mesh index by name.
    pub fn resolve(
        specs: &[YieldSpec],
        parts: &[MotionPart],
        mesh: impl Fn(&str) -> Option<usize>,
    ) -> Result<Self, String> {
        let mut out = Self::default();
        let mut entry_of: HashMap<usize, usize> = HashMap::new();
        for spec in specs {
            let fail = |m: String| format!("physics yield {:?}: {m}", spec.id);
            let axis = spec.axis.vector().map_err(fail)?.to_array();
            if spec.stages.is_empty() {
                return Err(fail("needs a stage".into()));
            }
            let mut least = 0.0;
            for s in &spec.stages {
                if !(s.over.is_finite() && s.over > least) {
                    return Err(fail("the stages' forces must be above 0 and rise".into()));
                }
                least = s.over;
            }
            let entry = out.entries.len();
            let mut picked = Vec::new();
            for (i, p) in parts.iter().enumerate().filter(|(_, p)| spec.select.matches(p)) {
                if let Some(other) = entry_of.insert(i, entry) {
                    return Err(fail(format!(
                        "part {} is also in {:?}",
                        p.part_id, out.entries[other].id
                    )));
                }
                picked.push((i, entry));
            }
            let (mut stages, mut missing) = (Vec::new(), Vec::new());
            for s in &spec.stages {
                match mesh(&s.mesh) {
                    Some(m) => stages.push((s.over, m)),
                    None => missing.push(s.mesh.as_str()),
                }
            }
            if !missing.is_empty() {
                out.problems.push(format!(
                    "yield entry {:?} is left out: the scene has no mesh {}",
                    spec.id,
                    missing.join(", ")
                ));
            }
            if picked.is_empty() {
                out.problems.push(format!("yield entry {:?} selects no part", spec.id));
            }
            if missing.is_empty() {
                out.items.extend(picked);
            }
            out.entries.push(Entry {
                id: spec.id.clone(),
                axis,
                stages,
            });
        }
        Ok(out)
    }

    /// (part, entry) of every part that can yield.
    pub fn items(&self) -> &[(usize, usize)] {
        &self.items
    }

    /// Unit vector in the part's frame.
    pub fn axis(&self, entry: usize) -> [f32; 3] {
        self.entries[entry].axis
    }

    /// Mesh of a stage; none for stage 0, the part's own, and past the last.
    pub fn mesh(&self, entry: usize, stage: usize) -> Option<usize> {
        self.entries[entry].stages.get(stage.checked_sub(1)?).map(|s| s.1)
    }

    /// Stage of a part at `stage` that is squeezed with `force` N: the next one or the same.
    pub fn next(&self, entry: usize, stage: usize, force: f32) -> usize {
        match self.entries[entry].stages.get(stage) {
            Some(&(over, _)) if force > over => stage + 1,
            _ => stage,
        }
    }
}

/// The meshes parts have now, read from `SHAPE_SIGNAL`: what viewers and the part model keep.
#[derive(Clone, Debug, Default)]
pub struct Shapes {
    yields: Yields,
    /// Signal and mesh now of each of the yields' items.
    now: Vec<(SignalId, Option<usize>)>,
}

impl Shapes {
    /// As `Yields::resolve`; the signals are interned in `catalog`.
    pub fn resolve(
        specs: &[YieldSpec],
        parts: &[MotionPart],
        mesh: impl Fn(&str) -> Option<usize>,
        catalog: &mut Catalog,
    ) -> Result<Self, String> {
        let yields = Yields::resolve(specs, parts, mesh)?;
        let now = (yields.items.iter())
            .map(|&(i, _)| {
                let path = SHAPE_SIGNAL.replace("{part}", &parts[i].part_id.to_string());
                (catalog.intern(&path), None)
            })
            .collect();
        Ok(Self { yields, now })
    }

    /// Entries left out, as `Yields::problems`.
    pub fn problems(&self) -> &[String] {
        &self.yields.problems
    }

    /// Reads the signals and returns the parts whose mesh changed, with the new one; none is the
    /// part's own.
    pub fn update(&mut self, store: &Store) -> Vec<(usize, Option<usize>)> {
        let mut out = Vec::new();
        for (&(part, entry), (signal, now)) in self.yields.items.iter().zip(&mut self.now) {
            let stage = store.get(*signal).unwrap_or(0.0).max(0.0) as usize;
            let mesh = self.yields.mesh(entry, stage);
            if mesh != *now {
                *now = mesh;
                out.push((part, mesh));
            }
        }
        out
    }

    /// (part, mesh) of every part that does not have its own mesh now.
    pub fn yielded(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        (self.yields.items.iter().zip(&self.now)).filter_map(|(&(part, _), &(_, mesh))| Some((part, mesh?)))
    }

    /// (part, entry id, signal) of every part that can yield.
    pub fn signals_by_part(&self) -> impl Iterator<Item = (usize, &str, SignalId)> + '_ {
        (self.yields.items.iter().zip(&self.now))
            .map(|(&(part, entry), &(signal, _))| (part, self.yields.entries[entry].id.as_str(), signal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Quality, Sample};

    const MESHES: [&str; 4] = ["crate_400", "crate_600", "crate_400_p300", "crate_400_p200"];

    fn mesh(name: &str) -> Option<usize> {
        MESHES.iter().position(|m| *m == name)
    }

    fn parts() -> Vec<MotionPart<'static>> {
        [(30, "crate_400"), (31, "crate_600"), (32, "crate_400")]
            .iter()
            .enumerate()
            .map(|(n, &(part_id, mesh))| MotionPart {
                part_id,
                family: "crate",
                mesh,
                n,
                parent: None,
                groups: &[],
            })
            .collect()
    }

    fn specs(json: &str) -> Vec<YieldSpec> {
        serde_json::from_str(json).unwrap()
    }

    const SMALL: &str = r#"[{"id": "small", "select": {"mesh": "crate_400"}, "stages": [
        {"over": 2000, "mesh": "crate_400_p300"}, {"over": 4500, "mesh": "crate_400_p200"}]}]"#;

    #[test]
    fn a_part_goes_through_its_stages_one_at_a_time_and_never_back() {
        let y = Yields::resolve(&specs(SMALL), &parts(), mesh).unwrap();
        assert!(y.problems.is_empty(), "{:?}", y.problems);
        assert_eq!((y.items(), y.axis(0)), (&[(0, 0), (2, 0)][..], [0.0, 0.0, 1.0]));
        let steps = [
            (0, 1999.0, 0),
            (0, 2001.0, 1),
            (0, 9000.0, 1),
            (1, 0.0, 1),
            (1, 4501.0, 2),
            (2, 1e9, 2),
        ];
        for (stage, force, want) in steps {
            assert_eq!(y.next(0, stage, force), want, "stage {stage} under {force} N");
        }
        assert_eq!([0, 1, 2, 3].map(|s| y.mesh(0, s)), [None, Some(2), Some(3), None]);
    }

    #[test]
    fn viewers_follow_the_stage_signal_there_and_back() {
        let mut catalog = Catalog::default();
        let mut store = Store::default();
        let mut s = Shapes::resolve(&specs(SMALL), &parts(), mesh, &mut catalog).unwrap();
        assert!(s.update(&store).is_empty());
        let mut set = |value| {
            store.write(&[Sample {
                id: catalog.get("physics/32/shape").unwrap(),
                time_ns: 0,
                quality: Quality::Good,
                value,
            }]);
            let changed = s.update(&store);
            (changed, s.yielded().collect::<Vec<_>>())
        };
        assert_eq!(set(2.0), (vec![(2, Some(3))], vec![(2, 3)]));
        assert_eq!(set(2.0), (vec![], vec![(2, 3)]));
        assert_eq!(set(0.0), (vec![(2, None)], vec![]));
        assert_eq!(set(-1.0).0, []);
    }

    #[test]
    fn a_missing_mesh_is_a_problem_and_a_wrong_entry_is_refused() {
        let y = Yields::resolve(&specs(SMALL), &parts(), |n| mesh(n).filter(|&m| m != 3)).unwrap();
        assert!(
            y.items().is_empty() && y.problems[0].contains("crate_400_p200"),
            "{:?}",
            y.problems
        );
        let bad = [
            (r#"[{"id": "a", "select": {}, "stages": []}]"#, "needs a stage"),
            (
                r#"[{"id": "a", "select": {}, "stages": [{"over": 5, "mesh": "crate_400"}, {"over": 5, "mesh": "crate_400"}]}]"#,
                "rise",
            ),
            (
                r#"[{"id": "a", "select": {}, "stages": [{"over": 5, "mesh": "crate_400"}]},
                    {"id": "b", "select": {"parts": [31]}, "stages": [{"over": 5, "mesh": "crate_400"}]}]"#,
                "part 31 is also in",
            ),
            (r#"[{"id": "a", "select": {}, "axis": "up", "stages": []}]"#, "axis"),
        ];
        for (json, want) in bad {
            let e = Yields::resolve(&specs(json), &parts(), mesh).unwrap_err();
            assert!(e.contains(want), "{json}: {e}");
        }
    }
}

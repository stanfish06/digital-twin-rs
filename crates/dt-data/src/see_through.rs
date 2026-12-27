//! Parts that viewers draw see-through, in a `Document` (record D56): which parts, and how much.

use crate::{Catalog, MotionPart, MotionSelect, ParamValue, Store, glob};
use serde::{Deserialize, Serialize};

/// One entry of `Document::see_through`. It picks the parts that match all of the given fields and
/// needs at least one of them. Where entries overlap, the last one counts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeeThroughSpec {
    /// Glob on the name of a part's material in the scene file, e.g. "wall".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<MotionSelect>,
    /// 0 is solid, 1 invisible: a number, or a signal that the app writes.
    pub amount: ParamValue,
}

#[derive(Clone, Debug)]
struct Entry {
    parts: Vec<usize>,
    amount: ParamValue,
    /// Level at the last `update`.
    level: u8,
}

/// `SeeThroughSpec`s resolved to parts, with the level of each part now.
#[derive(Clone, Debug, Default)]
pub struct SeeThrough {
    entries: Vec<Entry>,
    /// Per part, 0 (solid) to 255 (invisible).
    levels: Vec<u8>,
    problems: Vec<String>,
}

impl SeeThrough {
    /// Resolves `specs` against `parts`; `material` gives the material name of a part, or `None`
    /// where the scene file has no names. All parts are solid until the first `update`.
    pub fn resolve<'a>(
        specs: &[SeeThroughSpec],
        parts: &[MotionPart],
        material: impl Fn(usize) -> Option<&'a str>,
    ) -> Result<Self, String> {
        let mut out = Self {
            levels: vec![0; parts.len()],
            ..Default::default()
        };
        for (k, s) in specs.iter().enumerate() {
            if s.material.is_none() && s.select.is_none() {
                return Err(format!("entry {k} needs `material` or `select`"));
            }
            let named = |i: usize| {
                s.material
                    .as_deref()
                    .is_none_or(|g| material(i).is_some_and(|m| glob(g, m)))
            };
            let picked = |i: usize| s.select.as_ref().is_none_or(|sel| sel.matches(&parts[i]));
            let found: Vec<usize> = (0..parts.len()).filter(|&i| named(i) && picked(i)).collect();
            if found.is_empty() {
                let unnamed = s.material.is_some() && (0..parts.len()).all(|i| material(i).is_none());
                let why = if unnamed {
                    ": the scene file names no materials"
                } else {
                    ""
                };
                out.problems.push(format!("see_through entry {k} picks no part{why}"));
            }
            out.entries.push(Entry {
                parts: found,
                amount: s.amount.clone(),
                level: 0,
            });
        }
        Ok(out)
    }

    /// Entries that pick no part, for the log.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Reads the amounts and returns the parts whose level changed.
    pub fn update(&mut self, catalog: &Catalog, store: &Store) -> Vec<usize> {
        let mut same = true;
        for e in &mut self.entries {
            // The cast takes NaN to 0.
            let level = (e.amount.eval(catalog, store).clamp(0.0, 1.0) * 255.0).round() as u8;
            same &= level == e.level;
            e.level = level;
        }
        if same {
            return Vec::new();
        }
        let mut levels = vec![0; self.levels.len()];
        for e in &self.entries {
            for &i in &e.parts {
                levels[i] = e.level;
            }
        }
        let changed = (0..levels.len()).filter(|&i| levels[i] != self.levels[i]).collect();
        self.levels = levels;
        changed
    }

    /// Level of part `i`, 0 (solid) to 255 (invisible).
    pub fn level(&self, i: usize) -> u8 {
        self.levels.get(i).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Quality, Sample};

    fn resolve(entries: serde_json::Value, named: bool) -> Result<SeeThrough, String> {
        let specs: Vec<SeeThroughSpec> = serde_json::from_value(entries).unwrap();
        let hall = ["hall".to_owned()];
        let part = |part_id, family, groups| MotionPart {
            part_id,
            family,
            mesh: family,
            n: 0,
            parent: None,
            groups,
        };
        let parts = [
            part(1, "panel", &hall[..]),
            part(2, "panel", &[]),
            part(3, "pump", &hall),
        ];
        let names = ["wall", "wall_low", "steel"];
        SeeThrough::resolve(&specs, &parts, |i| named.then_some(names[i]))
    }

    fn levels(s: &mut SeeThrough) -> [u8; 3] {
        s.update(&Catalog::default(), &Store::default());
        [0, 1, 2].map(|i| s.level(i))
    }

    #[test]
    fn material_and_select_pick_parts_together_and_the_last_entry_counts() {
        let mut by_name = resolve(serde_json::json!([{ "material": "wall*", "amount": 1 }]), true).unwrap();
        assert_eq!(levels(&mut by_name), [255, 255, 0]);
        let both = serde_json::json!([{ "material": "wall*", "select": { "group": "hall" }, "amount": 0.2 }]);
        assert_eq!(levels(&mut resolve(both, true).unwrap()), [51, 0, 0]);
        let twice = serde_json::json!([
            { "select": { "family": "panel" }, "amount": 0.6 },
            { "select": { "parts": [2] }, "amount": 0 },
        ]);
        assert_eq!(levels(&mut resolve(twice, false).unwrap()), [153, 0, 0]);
    }

    #[test]
    fn a_scene_without_material_names_says_that_the_entry_picks_nothing() {
        let mut s = resolve(serde_json::json!([{ "material": "wall", "amount": 1 }]), false).unwrap();
        assert_eq!(
            s.problems(),
            ["see_through entry 0 picks no part: the scene file names no materials"]
        );
        assert_eq!(levels(&mut s), [0; 3]);
        assert!(resolve(serde_json::json!([{ "amount": 1 }]), true).is_err());
    }

    #[test]
    fn a_signal_changes_the_level_and_only_changed_parts_are_named() {
        let entries = serde_json::json!([{ "material": "wall", "amount": { "signal": "view/walls", "default": 0.4 } }]);
        let mut s = resolve(entries, true).unwrap();
        let (mut catalog, mut store) = (Catalog::default(), Store::default());
        assert_eq!(s.update(&catalog, &store), [0]);
        assert_eq!(s.level(0), 102);
        assert!(s.update(&catalog, &store).is_empty());
        let mut write = |value| {
            let id = catalog.intern("view/walls");
            store.write(&[Sample {
                id,
                time_ns: 1,
                quality: Quality::Good,
                value,
            }]);
            s.update(&catalog, &store);
            s.level(0)
        };
        assert_eq!([write(0.0), write(7.0), write(f64::NAN)], [0, 255, 0]);
    }
}

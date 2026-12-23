//! Which groups each part is in, for selectors with a `group`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

/// Keys of the groups each part is in: directly, through the part it is mounted on, and through the
/// groups that hold those. Parts in the same groups share one list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GroupKeys {
    lists: Vec<Vec<String>>,
    of: Vec<u32>,
}

impl GroupKeys {
    /// `mounts` gives the part each part is mounted on, which comes before it. A group is (key, member
    /// groups, member parts), by index.
    pub fn new<'a>(mounts: &[Option<u32>], groups: impl Iterator<Item = (&'a str, &'a [u32], &'a [u32])>) -> Self {
        let mut keys = Vec::new();
        let mut holders: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut direct: Vec<Vec<u32>> = vec![Vec::new(); mounts.len()];
        for (g, (key, members, parts)) in groups.enumerate() {
            keys.push(key);
            for &m in members {
                holders.entry(m).or_default().push(g as u32);
            }
            for &p in parts {
                direct[p as usize].push(g as u32);
            }
        }
        let mut lists: Vec<Vec<String>> = Vec::new();
        let mut known: HashMap<Vec<u32>, u32> = HashMap::new();
        let mut of: Vec<u32> = Vec::with_capacity(mounts.len());
        for (mount, direct) in mounts.iter().zip(&mut direct) {
            let mounted = mount.map(|m| of[m as usize]);
            if direct.is_empty()
                && let Some(list) = mounted
            {
                of.push(list);
                continue;
            }
            // The groups of the mount are complete, so only the part's own need a walk up. The key of
            // a list is its direct groups and the mount's list.
            let mut key = std::mem::take(direct);
            key.extend(mounted.map(|l| u32::MAX - l));
            let list = *known.entry(key.clone()).or_insert_with(|| {
                let mut all = BTreeSet::new();
                let mut up: Vec<u32> = key.iter().copied().filter(|&g| (g as usize) < keys.len()).collect();
                while let Some(g) = up.pop() {
                    if all.insert(g) {
                        up.extend(holders.get(&g).into_iter().flatten());
                    }
                }
                let mut list: Vec<String> = all.into_iter().map(|g| keys[g as usize].to_owned()).collect();
                if let Some(l) = mounted {
                    let more: Vec<String> = (lists[l as usize].iter())
                        .filter(|k| !list.contains(k))
                        .cloned()
                        .collect();
                    list.extend(more);
                }
                lists.push(list);
                lists.len() as u32 - 1
            });
            of.push(list);
        }
        Self { lists, of }
    }

    /// Keys of the groups part `i` is in; none for a part it does not know.
    pub fn of(&self, i: usize) -> &[String] {
        let list = self.of.get(i).and_then(|&l| self.lists.get(l as usize));
        list.map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_in_its_groups_their_holders_and_those_of_its_mount() {
        // hall holds line and zone, which share the station; the tool rack is on its own.
        let groups: [(&str, &[u32], &[u32]); 5] = [
            ("hall", &[1, 2], &[]),
            ("line", &[3], &[]),
            ("zone", &[3], &[3]),
            ("station", &[], &[0]),
            ("rack", &[], &[2]),
        ];
        // Part 1 is mounted on part 0, part 2 on part 1.
        let k = GroupKeys::new(&[None, Some(0), Some(1), None, None], groups.into_iter());
        assert_eq!(k.of(0), ["hall", "line", "zone", "station"]);
        assert_eq!(k.of(1), k.of(0));
        assert_eq!(k.of(2), ["rack", "hall", "line", "zone", "station"]);
        assert_eq!(k.of(3), ["hall", "zone"]);
        assert!(k.of(4).is_empty() && k.of(99).is_empty());
        let again: GroupKeys = serde_json::from_value(serde_json::to_value(&k).unwrap()).unwrap();
        assert_eq!(again, k);
        // Groups that hold each other end the walk; the graph refuses them later.
        let ring = GroupKeys::new(&[None], [("a", &[1][..], &[0][..]), ("b", &[0], &[])].into_iter());
        assert_eq!(ring.of(0), ["a", "b"]);
    }
}

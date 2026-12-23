//! One group of a scene as a scene of its own: what a viewer opens when it goes from the hall into a
//! line or a machine.

use crate::factory::prune;
use crate::{Scene, View};
use glam::Vec3;
use std::collections::HashSet;

/// The hall floor around the group stays in the picture.
const FLOOR: &str = "hall/floor";
/// Floor tiles this close to the group are kept, in meters.
const FLOOR_MARGIN: f32 = 6.0;
const FOV_Y_DEG: f32 = 50.0;

impl Scene {
    /// The group with `key` and the floor around it. Parts keep their PartId, name and place in the
    /// hall; `{n}` counts only the parts that are left. None when no group has the key.
    pub fn detail(&self, key: &str) -> Option<Scene> {
        let mut keep = self.members(key)?;
        // Mounted parts come after the part they hang on.
        for i in 0..keep.len() {
            keep[i] |= self.instances[i].parent.is_some_and(|p| keep[p as usize]);
        }
        let bounds = self.bounds_of(&keep)?;
        if let Some(floor) = self.members(FLOOR) {
            for (i, _) in floor.iter().enumerate().filter(|(_, f)| **f) {
                let mut one = vec![false; keep.len()];
                one[i] = true;
                let (lo, hi) = self.bounds_of(&one)?;
                let near = |k: usize| lo[k] < bounds.1[k] + FLOOR_MARGIN && hi[k] > bounds.0[k] - FLOOR_MARGIN;
                keep[i] |= near(0) && near(1);
            }
        }

        let renumber = |keep: &[bool]| {
            let mut n = 0u32;
            keep.iter()
                .map(|&k| {
                    n += u32::from(k);
                    k.then(|| n - 1)
                })
                .collect::<Vec<Option<u32>>>()
        };
        let index = renumber(&keep);
        let mut used = vec![false; self.meshes.len()];
        for (i, _) in self.instances.iter().zip(&keep).filter(|(_, k)| **k) {
            used[i.mesh as usize] = true;
        }
        let mesh_index = renumber(&used);
        let kept = |i: &usize| keep[*i];
        let mut groups = self.groups.clone();
        for g in &mut groups {
            g.parts = g.parts.iter().filter_map(|&p| index[p as usize]).collect();
        }
        Some(Scene {
            meshes: self
                .meshes
                .iter()
                .zip(&used)
                .filter(|(_, u)| **u)
                .map(|(m, _)| m.clone())
                .collect(),
            instances: (0..keep.len())
                .filter(kept)
                .map(|i| {
                    let mut p = self.instances[i];
                    p.mesh = mesh_index[p.mesh as usize].expect("the mesh of a kept part is kept");
                    p.parent = p.parent.and_then(|p| index[p as usize]);
                    p
                })
                .collect(),
            names: (0..keep.len()).filter(kept).map(|i| self.names[i].clone()).collect(),
            part_properties: (0..keep.len()).filter(kept).map(|i| self.part_properties[i]).collect(),
            property_sets: self.property_sets.clone(),
            groups: prune(groups, usize::MAX),
            bounds,
            views: views(bounds),
        })
    }

    /// Which parts are listed in the group with `key` or in the groups below it.
    fn members(&self, key: &str) -> Option<Vec<bool>> {
        let mut keep = vec![false; self.instances.len()];
        let mut todo = vec![self.groups.iter().position(|g| g.key == key)?];
        let mut seen = HashSet::new();
        while let Some(g) = todo.pop() {
            if seen.insert(g) {
                self.groups[g].parts.iter().for_each(|&p| keep[p as usize] = true);
                todo.extend(self.groups[g].groups.iter().map(|&c| c as usize));
            }
        }
        Some(keep)
    }

    fn bounds_of(&self, keep: &[bool]) -> Option<(Vec3, Vec3)> {
        self.instances
            .iter()
            .zip(keep)
            .filter(|(_, k)| **k)
            .flat_map(|(i, _)| {
                self.meshes[i.mesh as usize]
                    .positions
                    .iter()
                    .map(|&p| i.transform.transform_point3(p.into()))
            })
            .fold(None, |b, p| {
                let (lo, hi) = b.unwrap_or((p, p));
                Some((lo.min(p), hi.max(p)))
            })
    }
}

/// `overview` from above one corner, `front` from the aisle side (-Y) and `side` along the line,
/// each as close as the whole box allows in a 16:9 picture.
fn views((lo, hi): (Vec3, Vec3)) -> Vec<View> {
    const ASPECT: f32 = 16.0 / 9.0;
    const ROOM: f32 = 1.05;
    let center = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    let tan = (FOV_Y_DEG.to_radians() * 0.5).tan();
    let v = |name: &str, from: Vec3| {
        let back = from.normalize();
        let right = back.cross(Vec3::NEG_Z).normalize();
        let up = back.cross(right);
        let corner = |k: u32| half * Vec3::from([0, 1, 2].map(|b| if k >> b & 1 == 0 { -1.0 } else { 1.0 }));
        let distance = (0..8)
            .map(corner)
            .map(|c| c.dot(back) + (c.dot(up).abs() / tan).max(c.dot(right).abs() / (tan * ASPECT)))
            .fold(1.0, f32::max);
        View {
            name: name.into(),
            keys: vec![((center + back * distance * ROOM).to_array(), center.to_array())],
            fov_y_deg: FOV_Y_DEG,
        }
    };
    vec![
        v("overview", Vec3::new(-0.55, -0.7, 0.45)),
        v("front", Vec3::new(0.0, -1.0, 0.12)),
        v("side", Vec3::new(-1.0, -0.15, 0.15)),
    ]
}

#[cfg(test)]
mod tests {
    use crate::{FactoryParams, factory};

    #[test]
    fn a_detail_keeps_the_parts_of_its_group_as_they_were() {
        let hall = factory(&FactoryParams {
            parts: 6000,
            ..Default::default()
        });
        let s = hall.detail("line/1/machine/2").unwrap();
        assert!(
            s.instances.len() > 20 && s.instances.len() < 400,
            "{}",
            s.instances.len()
        );
        for (i, p) in s.instances.iter().enumerate() {
            let old = hall.instances[p.part_id as usize];
            assert_eq!(s.names[i], hall.names[p.part_id as usize]);
            assert_eq!(p.transform, old.transform);
            assert_eq!(s.meshes[p.mesh as usize].name, hall.meshes[old.mesh as usize].name);
            // A mount stays the same part, and comes first.
            let mount = |s: &crate::Scene, p: Option<u32>| p.map(|p| s.instances[p as usize].part_id);
            assert_eq!(mount(&s, p.parent), mount(&hall, old.parent));
            assert!(p.parent.is_none_or(|p| (p as usize) < i));
        }
        let keys: Vec<&str> = s.groups.iter().map(|g| g.key.as_str()).collect();
        assert!(keys.contains(&"line/1/machine/2") && keys.contains(&"hall/floor"));
        assert!(!keys.contains(&"line/1/machine/3"));
        assert!(hall.detail("line/99").is_none());
    }

    #[test]
    fn its_views_show_all_of_it() {
        let hall = factory(&FactoryParams {
            parts: 6000,
            ..Default::default()
        });
        for key in ["line/0", "line/0/machine/2", "line/0/robot/1"] {
            let s = hall.detail(key).unwrap();
            let (lo, hi) = s.bounds;
            for v in &s.views {
                let (eye, target) = v.pose(0.0);
                let forward = (target - eye).normalize();
                let right = forward.cross(glam::Vec3::Z).normalize();
                let up = right.cross(forward);
                let tan = (v.fov_y_deg.to_radians() * 0.5).tan();
                for k in 0..8 {
                    let pick = |b: usize, i: usize| if k >> b & 1 == 0 { lo[i] } else { hi[i] };
                    let d = glam::Vec3::new(pick(0, 0), pick(1, 1), pick(2, 2)) - eye;
                    let (x, y, z) = (d.dot(right), d.dot(up), d.dot(forward));
                    let fits = z > 0.0 && y.abs() < tan * z && x.abs() < tan * z * 16.0 / 9.0;
                    assert!(fits, "{key} {}: corner {k} at {x} {y} {z}", v.name);
                }
            }
        }
    }
}

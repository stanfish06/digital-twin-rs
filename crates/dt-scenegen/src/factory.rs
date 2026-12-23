//! Factory layout: a hall (floor, columns, roof trusses) holding production lines in a grid.
//! Each line has a conveyor, machines, robots, an overhead pipe rack, a cable tray, a safety
//! fence and storage racks. Fasteners make up most of the part count, as in real CAD assemblies.

use crate::geom::{MeshData, bend, block, cuboid, prism, stack, tube};
use crate::{Group, Instance, Properties, Scene, Surface, View, color, palette_hex, role};
use glam::{Affine3A, Quat, Vec3};
use serde_json::json;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Line length along X, and grid pitch of lines in X and Y (meters).
const LINE_LEN: f32 = 60.0;
const PITCH_X: f32 = 72.0;
const PITCH_Y: f32 = 16.0;
/// Column grid pitch of the hall (meters); each bay between columns is a zone.
const BAY: f32 = 24.0;

#[derive(Clone, Debug)]
pub struct FactoryParams {
    /// Exact number of instances in the scene.
    pub parts: usize,
    pub seed: u64,
    /// Multiplies the segment count of round parts. 1.0 matches coarse CAD tessellation.
    pub detail: f32,
    /// Dimension variants per part family. Each line draws one, so unique meshes grow with it.
    pub variety: u32,
    /// Adds the handling cell to line 0: a small and a large crate on the conveyor ahead of its
    /// first robot, an empty pallet beside that robot and a press over the conveyor after it. It
    /// takes the place of parts at the end. The library gets the crates' crushed meshes.
    pub cell: bool,
    /// Adds a stock of this many small crates to line 0, a hood where they come onto its conveyor and
    /// one where they leave it, the cell's press between them and a pallet beside its second and its
    /// third robot. Parts as for `cell`.
    pub stock: u32,
}

impl Default for FactoryParams {
    fn default() -> Self {
        Self {
            parts: 100_000,
            seed: 1,
            detail: 1.0,
            variety: 8,
            cell: false,
            stock: 0,
        }
    }
}

struct Builder {
    meshes: Vec<MeshData>,
    by_name: HashMap<String, u32>,
    /// Part type of each mesh ("robot link"), as an index into `role_names`.
    mesh_role: Vec<u32>,
    role_names: Vec<String>,
    role_ids: HashMap<String, u32>,
    instances: Vec<Instance>,
    rng: fastrand::Rng,
    detail: f32,
    variety: u32,
    cell: bool,
    stock: u32,
    /// Parent of the instances `put` adds, set by `under`.
    parent: Option<u32>,
    /// Group of the instances and groups added, set by `group`.
    group: Option<u32>,
    groups: Vec<Group>,
    /// Parts named so far per role, in each group and outside any group, for "... bolt 12".
    counts: Vec<HashMap<u32, u32>>,
    loose: HashMap<u32, u32>,
    names: Vec<String>,
    part_properties: Vec<u32>,
    property_sets: Vec<Properties>,
    /// Property set of each (mesh, color) pair.
    property_index: HashMap<(u32, u8), u32>,
    /// The hall group; stations also join the zone of the bay they stand in.
    hall: Option<u32>,
    zones: HashMap<(i32, i32), u32>,
}

/// A JSON object literal as `Properties`.
fn props(v: serde_json::Value) -> Properties {
    match v {
        serde_json::Value::Object(m) => m,
        _ => Properties::new(),
    }
}

fn at(p: Vec3) -> Affine3A {
    Affine3A::from_translation(p)
}

fn at_rot(p: Vec3, r: Quat) -> Affine3A {
    Affine3A::from_rotation_translation(r, p)
}

/// Rotation taking +Z to +X.
fn z_to_x() -> Quat {
    Quat::from_rotation_y(FRAC_PI_2)
}

/// Rotation taking +Z to +Y.
fn z_to_y() -> Quat {
    Quat::from_rotation_x(-FRAC_PI_2)
}

impl Builder {
    fn new(params: &FactoryParams) -> Self {
        Self {
            meshes: Vec::new(),
            by_name: HashMap::new(),
            mesh_role: Vec::new(),
            role_names: Vec::new(),
            role_ids: HashMap::new(),
            instances: Vec::new(),
            rng: fastrand::Rng::with_seed(params.seed),
            detail: params.detail,
            variety: params.variety,
            cell: params.cell,
            stock: params.stock,
            parent: None,
            group: None,
            groups: Vec::new(),
            counts: Vec::new(),
            loose: HashMap::new(),
            names: Vec::new(),
            part_properties: Vec::new(),
            property_sets: Vec::new(),
            property_index: HashMap::new(),
            hall: None,
            zones: HashMap::new(),
        }
    }

    fn seg(&self, base: u32) -> u32 {
        ((base as f32 * self.detail).round() as u32).max(3)
    }

    /// Returns the library mesh called `name`, building it on first use.
    fn mesh(&mut self, name: String, build: impl FnOnce(&Self) -> MeshData) -> u32 {
        if let Some(&id) = self.by_name.get(&name) {
            return id;
        }
        let mut m = build(self);
        m.name.clone_from(&name);
        let id = self.meshes.len() as u32;
        let r = role(&name);
        let r = match self.role_ids.get(&r) {
            Some(&k) => k,
            None => {
                let k = self.role_names.len() as u32;
                self.role_names.push(r.clone());
                self.role_ids.insert(r, k);
                k
            }
        };
        self.mesh_role.push(r);
        self.meshes.push(m);
        self.by_name.insert(name, id);
        id
    }

    /// Adds an instance and returns its index. The part is named after its group and role
    /// ("Line 3 robot 1 bolt 12") and joins its group unless it hangs on a parent.
    fn put(&mut self, mesh: u32, transform: Affine3A, color: u8) -> u32 {
        let part_id = self.instances.len() as u64;
        let surface = Surface::of(&self.meshes[mesh as usize].name, color);
        self.instances.push(Instance {
            transform,
            mesh,
            color,
            surface,
            part_id,
            parent: self.parent,
        });
        let r = self.mesh_role[mesh as usize];
        let counts = match self.group {
            Some(g) => &mut self.counts[g as usize],
            None => &mut self.loose,
        };
        let k = counts.entry(r).or_default();
        *k += 1;
        let k = *k;
        let role_name = &self.role_names[r as usize];
        self.names.push(match self.group {
            Some(g) => format!("{} {role_name} {k}", self.groups[g as usize].name),
            None => format!("{role_name} {k}"),
        });
        let set = match self.property_index.get(&(mesh, color)) {
            Some(&p) => p,
            None => {
                let p = self.property_sets.len() as u32;
                self.property_sets.push(props(json!({
                    "type": role_name,
                    "surface": surface.label(),
                    "color": palette_hex(color),
                })));
                self.property_index.insert((mesh, color), p);
                p
            }
        };
        self.part_properties.push(set);
        if self.parent.is_none()
            && let Some(g) = self.group
        {
            self.groups[g as usize].parts.push(part_id as u32);
        }
        part_id as u32
    }

    /// Runs `f` with `parent` as the parent of the instances it adds.
    fn under<R>(&mut self, parent: u32, f: impl FnOnce(&mut Self) -> R) -> R {
        let outer = self.parent.replace(parent);
        let r = f(self);
        self.parent = outer;
        r
    }

    /// Adds an empty group, a member of no group yet, and returns its index.
    fn add_group(&mut self, key: String, name: String, properties: Properties) -> u32 {
        self.groups.push(Group {
            key,
            name,
            properties,
            groups: Vec::new(),
            parts: Vec::new(),
        });
        self.counts.push(HashMap::new());
        self.groups.len() as u32 - 1
    }

    /// Runs `f` inside a new group that is a member of the current one.
    fn group<R>(&mut self, key: String, name: String, properties: Properties, f: impl FnOnce(&mut Self) -> R) -> R {
        let g = self.add_group(key, name, properties);
        if let Some(outer) = self.group {
            self.groups[outer as usize].groups.push(g);
        }
        let outer = self.group.replace(g);
        let r = f(self);
        self.group = outer;
        r
    }

    /// `group` for a station of a line standing at `o`: the station also joins the zone of the
    /// bay that holds `o`, so the line and the zone share it.
    fn station<R>(
        &mut self,
        key: String,
        name: String,
        properties: Properties,
        o: Affine3A,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let g = self.groups.len() as u32;
        let r = self.group(key, name, properties, f);
        if let Some(z) = self.zone(o.translation.into()) {
            self.groups[z as usize].groups.push(g);
        }
        r
    }

    /// The zone of the column bay holding `p`, added to the hall on first use; none without a
    /// hall (the probe that measures one line).
    fn zone(&mut self, p: Vec3) -> Option<u32> {
        let hall = self.hall?;
        let bay = ((p.x / BAY).floor() as i32, (p.y / BAY).floor() as i32);
        if let Some(&z) = self.zones.get(&bay) {
            return Some(z);
        }
        let (x, y) = bay;
        let z = self.add_group(
            format!("zone/{x}-{y}"),
            format!("Bay {x}-{y}"),
            props(json!({"type": "zone", "bay": [x, y], "size_m": [BAY, BAY]})),
        );
        self.groups[hall as usize].groups.push(z);
        self.zones.insert(bay, z);
        Some(z)
    }

    // ---- library parts -------------------------------------------------------------------

    /// Hex bolt along -Z from the bearing face at z = 0; head above.
    fn bolt(&mut self, d_mm: u32, len_mm: u32) -> u32 {
        self.mesh(format!("bolt_m{d_mm}x{len_mm}"), |b| {
            let d = d_mm as f32 / 1000.0;
            let l = len_mm as f32 / 1000.0;
            MeshData::default()
                .with(&prism(0.9 * d, 0.65 * d, 6, false, true), Affine3A::IDENTITY)
                .with(&prism(0.5 * d, l, b.seg(12), true, true), at(Vec3::Z * -l))
        })
    }

    fn nut(&mut self, d_mm: u32) -> u32 {
        self.mesh(format!("nut_m{d_mm}"), |_| {
            let d = d_mm as f32 / 1000.0;
            tube(0.9 * d, 0.5 * d, 0.8 * d, 6)
        })
    }

    fn roller(&mut self, d_mm: u32, len_mm: u32) -> u32 {
        self.mesh(format!("roller_d{d_mm}x{len_mm}"), |b| {
            let r = d_mm as f32 / 2000.0;
            let l = len_mm as f32 / 1000.0;
            // Axis along Y, centered.
            let rot = at_rot(Vec3::new(0.0, -l * 0.5, 0.0), z_to_y());
            let axle = at_rot(Vec3::new(0.0, -l * 0.5 - 0.02, 0.0), z_to_y());
            MeshData::default()
                .with(&tube(r, r * 0.8, l, b.seg(24)), rot)
                .with(&prism(r * 0.3, l + 0.04, b.seg(8), true, true), axle)
        })
    }

    /// C-channel along +X starting at the origin, web in the XZ plane.
    fn channel(&mut self, len_mm: u32, h_mm: u32) -> u32 {
        self.mesh(format!("channel_{len_mm}x{h_mm}"), |_| {
            let (l, h, t, f) = (len_mm as f32 / 1000.0, h_mm as f32 / 1000.0, 0.006, 0.05);
            MeshData::default()
                .with(&cuboid(Vec3::new(l, t, h)), at(Vec3::new(l * 0.5, 0.0, 0.0)))
                .with(
                    &cuboid(Vec3::new(l, f, t)),
                    at(Vec3::new(l * 0.5, f * 0.5, h * 0.5 - t * 0.5)),
                )
                .with(
                    &cuboid(Vec3::new(l, f, t)),
                    at(Vec3::new(l * 0.5, f * 0.5, -h * 0.5 + t * 0.5)),
                )
        })
    }

    /// Square tube post standing on a base plate.
    fn post(&mut self, w_mm: u32, h_mm: u32) -> u32 {
        self.mesh(format!("post_{w_mm}x{h_mm}"), |_| {
            let (w, h) = (w_mm as f32 / 1000.0, h_mm as f32 / 1000.0);
            MeshData::default()
                .with(&block(Vec3::new(w * 3.0, w * 3.0, 0.01)), Affine3A::IDENTITY)
                .with(
                    &prism(w * std::f32::consts::FRAC_1_SQRT_2, h, 4, false, true),
                    at_rot(Vec3::ZERO, Quat::from_rotation_z(PI / 4.0)),
                )
        })
    }

    fn plate(&mut self, x_mm: u32, y_mm: u32, z_mm: u32) -> u32 {
        self.mesh(format!("plate_{x_mm}x{y_mm}x{z_mm}"), |_| {
            block(Vec3::new(x_mm as f32, y_mm as f32, z_mm as f32) / 1000.0)
        })
    }

    /// Straight pipe along +X with a flange at each end.
    fn pipe(&mut self, dn: u32, len_mm: u32) -> u32 {
        self.mesh(format!("pipe_dn{dn}x{len_mm}"), |b| {
            let (r, l) = (dn as f32 / 2000.0, len_mm as f32 / 1000.0);
            MeshData::default().with(&tube(r, r * 0.9, l, b.seg(24)), at_rot(Vec3::ZERO, z_to_x()))
        })
    }

    fn flange(&mut self, dn: u32) -> u32 {
        self.mesh(format!("flange_dn{dn}"), |b| {
            let r = dn as f32 / 2000.0;
            tube(r * 1.9, r * 0.9, 0.02 + r * 0.1, b.seg(24))
        })
    }

    fn elbow(&mut self, dn: u32) -> u32 {
        self.mesh(format!("elbow_dn{dn}"), |b| {
            let r = dn as f32 / 2000.0;
            bend(r * 3.0, r, FRAC_PI_2, b.seg(8), b.seg(24))
        })
    }

    fn motor(&mut self, frame: u32) -> u32 {
        self.mesh(format!("motor_{frame}"), |b| {
            let r = frame as f32 / 1000.0;
            let l = r * 3.0;
            let mut m = MeshData::default()
                .with(&prism(r, l, b.seg(40), true, true), at_rot(Vec3::ZERO, z_to_x()))
                .with(
                    &prism(r * 0.95, l * 0.25, b.seg(40), true, true),
                    at_rot(Vec3::new(-l * 0.25, 0.0, 0.0), z_to_x()),
                )
                .with(
                    &prism(r * 0.2, l * 0.3, b.seg(16), true, true),
                    at_rot(Vec3::new(l, 0.0, 0.0), z_to_x()),
                )
                .with(
                    &cuboid(Vec3::new(r * 0.8, r * 0.8, r * 0.5)),
                    at(Vec3::new(l * 0.5, 0.0, r * 1.1)),
                )
                .with(
                    &cuboid(Vec3::new(l * 0.8, r * 2.2, r * 0.15)),
                    at(Vec3::new(l * 0.5, 0.0, -r * 1.0)),
                );
            // Cooling fins along the housing.
            let fins = (b.seg(12)).min(24);
            for i in 0..fins {
                let a = i as f32 / fins as f32 * TAU;
                let fin = cuboid(Vec3::new(l * 0.9, r * 0.03, r * 0.15));
                m.append(
                    &fin,
                    at_rot(
                        Vec3::new(l * 0.5, a.cos() * r * 1.05, a.sin() * r * 1.05),
                        Quat::from_rotation_x(a),
                    ),
                );
            }
            m
        })
    }

    fn cabinet(&mut self, w_mm: u32, d_mm: u32, h_mm: u32) -> u32 {
        self.mesh(format!("cabinet_{w_mm}x{d_mm}x{h_mm}"), |_| {
            let s = Vec3::new(w_mm as f32, d_mm as f32, h_mm as f32) / 1000.0;
            MeshData::default()
                .with(&block(Vec3::new(s.x - 0.04, s.y - 0.04, 0.1)), Affine3A::IDENTITY)
                .with(&block(s - Vec3::new(0.0, 0.0, 0.1)), at(Vec3::Z * 0.1))
                .with(
                    &cuboid(Vec3::new(s.x * 0.9, 0.02, s.z * 0.1)),
                    at(Vec3::new(0.0, -s.y * 0.5, s.z * 0.9)),
                )
        })
    }

    /// Door leaf with its hinge edge on the local Z axis, extending along +X.
    fn door(&mut self, w_mm: u32, t_mm: u32, h_mm: u32) -> u32 {
        self.mesh(format!("door_{w_mm}x{t_mm}x{h_mm}"), |_| {
            let s = Vec3::new(w_mm as f32, t_mm as f32, h_mm as f32) / 1000.0;
            MeshData::default().with(&block(s), at(Vec3::X * s.x * 0.5))
        })
    }

    fn handle(&mut self) -> u32 {
        self.mesh("handle".into(), |b| {
            MeshData::default()
                .with(
                    &prism(0.012, 0.18, b.seg(10), true, true),
                    at(Vec3::new(0.0, -0.05, -0.09)),
                )
                .with(
                    &prism(0.008, 0.05, b.seg(8), true, true),
                    at_rot(Vec3::new(0.0, -0.05, 0.08), z_to_y()),
                )
                .with(
                    &prism(0.008, 0.05, b.seg(8), true, true),
                    at_rot(Vec3::new(0.0, -0.05, -0.08), z_to_y()),
                )
        })
    }

    fn robot_link(&mut self, len_mm: u32, r_mm: u32) -> u32 {
        self.mesh(format!("robot_link_{len_mm}_{r_mm}"), |b| {
            let (l, r) = (len_mm as f32 / 1000.0, r_mm as f32 / 1000.0);
            MeshData::default()
                .with(
                    &prism(r, r * 2.2, b.seg(32), true, true),
                    at_rot(Vec3::new(0.0, -r * 1.1, 0.0), z_to_y()),
                )
                .with(&cuboid(Vec3::new(r * 1.4, r * 1.6, l)), at(Vec3::Z * l * 0.5))
                .with(
                    &prism(r * 0.85, r * 2.0, b.seg(32), true, true),
                    at_rot(Vec3::new(0.0, -r, l), z_to_y()),
                )
        })
    }

    fn robot_base(&mut self, r_mm: u32) -> u32 {
        // Its own family, so `{n}` of a base counts robots.
        self.mesh(format!("robotbase_{r_mm}"), |b| {
            let r = r_mm as f32 / 1000.0;
            MeshData::default()
                .with(&prism(r * 1.4, 0.04, b.seg(32), true, true), Affine3A::IDENTITY)
                .with(&prism(r, r * 1.2, b.seg(40), true, true), at(Vec3::Z * 0.04))
        })
    }

    fn crate_box(&mut self, size_mm: u32) -> u32 {
        self.mesh(format!("crate_{size_mm}"), |_| {
            let s = size_mm as f32 / 1000.0;
            let mut m = block(Vec3::splat(s));
            for z in [0.2, 0.8] {
                m.append(&cuboid(Vec3::new(s * 1.02, s * 1.02, s * 0.06)), at(Vec3::Z * s * z));
            }
            m
        })
    }

    /// `crate_box` of `size_mm` pressed down to `h_mm`, with the same origin: its walls fold out
    /// twice between the two bands.
    fn crushed_crate(&mut self, size_mm: u32, h_mm: u32) -> u32 {
        self.mesh(format!("crate_{size_mm}_p{h_mm}"), |_| {
            let (s, h) = (size_mm as f32 / 1000.0, h_mm as f32 / 1000.0);
            // The walls below and above the folds stand as before.
            let end = 0.23 * s;
            // Each fold keeps the length of its wall, so it goes out as far as the height it lost.
            let (wall, fold) = ((s - 2.0 * end) / 2.0, (h - 2.0 * end) / 2.0);
            let out = 0.5 * (wall * wall - fold * fold).sqrt();
            let w = s * 0.5;
            let mut m = stack(&[
                (w, w, 0.0),
                (w, w, end),
                (w + out, w + out * 0.85, end + 0.5 * fold),
                (w, w, end + fold),
                (w + out * 0.85, w + out, end + 1.5 * fold),
                (w, w, h - end),
                (w, w, h),
            ]);
            for z in [0.2 * s, h - 0.2 * s] {
                m.append(&cuboid(Vec3::new(s * 1.02, s * 1.02, s * 0.06)), at(Vec3::Z * z));
            }
            m
        })
    }

    fn pallet(&mut self) -> u32 {
        self.mesh("pallet".into(), |_| {
            let mut m = MeshData::default();
            for y in [-0.5, 0.0, 0.5] {
                m.append(&block(Vec3::new(1.2, 0.1, 0.1)), at(Vec3::new(0.0, y * 0.7, 0.0)));
            }
            for x in 0..7 {
                m.append(
                    &block(Vec3::new(0.1, 0.8, 0.022)),
                    at(Vec3::new(-0.55 + x as f32 * 0.183, 0.0, 0.1)),
                );
            }
            m
        })
    }

    fn i_beam(&mut self, len_mm: u32, h_mm: u32) -> u32 {
        self.mesh(format!("ibeam_{len_mm}x{h_mm}"), |_| {
            let (l, h) = (len_mm as f32 / 1000.0, h_mm as f32 / 1000.0);
            let (w, t) = (h * 0.5, h * 0.06);
            MeshData::default()
                .with(&block(Vec3::new(w, w, t)), Affine3A::IDENTITY)
                .with(&block(Vec3::new(t, w, l - 2.0 * t)), at(Vec3::Z * t))
                .with(&block(Vec3::new(w, w, t)), at(Vec3::Z * (l - t)))
        })
    }

    // ---- assemblies ----------------------------------------------------------------------

    /// Bolt circle of `n` bolts with radius `r` in the plane through `xf`.
    fn bolt_circle(&mut self, xf: Affine3A, n: u32, r: f32, d_mm: u32, len_mm: u32) {
        let bolt = self.bolt(d_mm, len_mm);
        for i in 0..n {
            let a = i as f32 / n as f32 * TAU;
            self.put(
                bolt,
                xf * at(Vec3::new(a.cos() * r, a.sin() * r, 0.0)),
                color::STEEL_DARK,
            );
        }
    }

    fn conveyor_segment(&mut self, o: Affine3A, len: f32, v: u32) {
        let width = conveyor_width(v);
        let rail = self.channel((len * 1000.0) as u32, 160 + 10 * v);
        let leg = self.post(60, 760);
        let roller = self.roller(60 + 5 * (v % 3), (width * 1000.0) as u32 - 20);
        for side in [-1.0f32, 1.0] {
            let mirror = if side > 0.0 {
                Quat::from_rotation_z(PI)
            } else {
                Quat::IDENTITY
            };
            let pos = Vec3::new(if side > 0.0 { len } else { 0.0 }, side * width * 0.5, 0.85);
            self.put(rail, o * at_rot(pos, mirror), color::BLUE);
            for x in [0.1, len - 0.1] {
                self.put(leg, o * at(Vec3::new(x, side * width * 0.5, 0.0)), color::STEEL);
                self.bolt_circle(o * at(Vec3::new(x, side * width * 0.5, 0.01)), 4, 0.06, 10, 30);
            }
            // Rail-to-leg bolts.
            let bolt = self.bolt(8, 20);
            for x in [0.1, len - 0.1] {
                for z in [0.8, 0.9] {
                    let r = Quat::from_rotation_x(side * FRAC_PI_2);
                    self.put(
                        bolt,
                        o * at_rot(Vec3::new(x, side * (width * 0.5 + 0.006), z), r),
                        color::STEEL_DARK,
                    );
                }
            }
        }
        let n = (len / 0.1) as u32;
        for i in 0..n {
            self.put(
                roller,
                o * at(Vec3::new(0.05 + i as f32 * 0.1, 0.0, 0.9)),
                color::STEEL_LIGHT,
            );
        }
    }

    fn machine(&mut self, o: Affine3A, variant: u32, v: u32) {
        let (w, d, h) = [
            (2400, 1400, 2000),
            (1800, 1200, 1800),
            (3000, 1600, 2200),
            (1500, 1000, 1600),
        ][variant as usize % 4];
        let (w, d, h) = (w + 100 * v, d + 50 * v, h + 50 * (v % 4));
        let cab = self.cabinet(w, d, h);
        let colors = [color::ORANGE, color::GREEN, color::CYAN, color::PURPLE];
        let cab = self.put(cab, o, colors[variant as usize % 4]);
        self.under(cab, |b| b.machine_parts(o, variant, w, d, h));
    }

    /// Doors, control panel, motor, process connections and anchors of a machine whose cabinet
    /// is at `o`.
    fn machine_parts(&mut self, o: Affine3A, variant: u32, w: u32, d: u32, h: u32) {
        let colors = [color::ORANGE, color::GREEN, color::CYAN, color::PURPLE];
        let (wf, df, hf) = (w as f32 / 1000.0, d as f32 / 1000.0, h as f32 / 1000.0);
        // Doors with handles and hinges on the aisle side.
        let door_w = (w / 3).max(400);
        let door = self.door(door_w, 20, h - 400);
        let handle = self.handle();
        let hinge = self.bolt(8, 12);
        for k in 0..3 {
            let x = -wf * 0.5 + wf / 6.0 + k as f32 * wf / 3.0;
            let hinge_x = x - door_w as f32 / 2000.0;
            let leaf = self.put(
                door,
                o * at(Vec3::new(hinge_x, -df * 0.5 - 0.01, 0.2)),
                colors[variant as usize % 4],
            );
            self.under(leaf, |b| {
                b.put(
                    handle,
                    o * at(Vec3::new(x + wf / 8.0, -df * 0.5 - 0.02, hf * 0.5)),
                    color::STEEL_DARK,
                )
            });
            for z in [0.4, hf * 0.5, hf - 0.4] {
                self.put(
                    hinge,
                    o * at_rot(
                        Vec3::new(x - wf / 7.0, -df * 0.5 - 0.02, z),
                        Quat::from_rotation_x(FRAC_PI_2),
                    ),
                    color::STEEL_DARK,
                );
            }
        }
        // Control panel on a stand.
        let panel = self.plate(600, 80, 400);
        let stand = self.post(50, 1200);
        self.put(stand, o * at(Vec3::new(wf * 0.5 + 0.4, -df * 0.5, 0.0)), color::STEEL);
        self.put(
            panel,
            o * at(Vec3::new(wf * 0.5 + 0.4, -df * 0.5, 1.2)),
            color::STEEL_LIGHT,
        );
        let button = self.mesh("button".into(), |b| prism(0.015, 0.02, b.seg(12), true, true));
        for i in 0..12 {
            let p = Vec3::new(
                wf * 0.5 + 0.2 + (i % 4) as f32 * 0.12,
                -df * 0.5 - 0.04,
                1.3 + (i / 4) as f32 * 0.1,
            );
            self.put(
                button,
                o * at_rot(p, Quat::from_rotation_x(FRAC_PI_2)),
                [color::GREEN, color::RED, color::YELLOW][i % 3],
            );
        }
        // Motor on a bracket with a flanged process connection and bolts.
        let frame = [90, 112, 132, 160][variant as usize % 4];
        let motor = self.motor(frame);
        let mp = Vec3::new(-wf * 0.25, 0.0, hf + frame as f32 / 1000.0 * 1.2);
        self.put(motor, o * at(mp), color::BLUE);
        let foot_bolt = self.bolt(12, 40);
        for (dx, dy) in [(0.1, -0.15), (0.1, 0.15), (0.4, -0.15), (0.4, 0.15)] {
            self.put(foot_bolt, o * at(mp + Vec3::new(dx, dy, -0.16)), color::STEEL_DARK);
        }
        let dn = [50, 80, 100, 65][variant as usize % 4];
        let fl = self.flange(dn);
        let elbow = self.elbow(dn);
        let pipe = self.pipe(dn, 1500);
        let r = dn as f32 / 2000.0;
        for k in 0..2 {
            let base = Vec3::new(wf * 0.25 + k as f32 * 0.6, 0.0, hf);
            self.put(fl, o * at(base), color::STEEL);
            self.bolt_circle(o * at(base + Vec3::Z * (0.02 + r * 0.1)), 8, r * 1.5, 12, 50);
            let nut = self.nut(12);
            for i in 0..8 {
                let a = i as f32 / 8.0 * TAU;
                self.put(
                    nut,
                    o * at(base + Vec3::new(a.cos() * r * 1.5, a.sin() * r * 1.5, -0.02)),
                    color::STEEL_DARK,
                );
            }
            let up = Vec3::new(base.x - r * 3.0, base.y, base.z + 0.1);
            self.put(
                elbow,
                o * at_rot(up, Quat::from_rotation_x(FRAC_PI_2)),
                color::STEEL_LIGHT,
            );
            self.put(
                pipe,
                o * at_rot(up + Vec3::new(0.0, 0.0, r * 3.0), Quat::from_rotation_z(PI)),
                color::STEEL_LIGHT,
            );
        }
        // Anchor bolts at the plinth.
        let anchor = self.bolt(16, 120);
        for (sx, sy) in [
            (-1.0, -1.0),
            (1.0, -1.0),
            (-1.0, 1.0),
            (1.0, 1.0),
            (0.0, -1.0),
            (0.0, 1.0),
        ] {
            self.put(
                anchor,
                o * at(Vec3::new(sx * (wf * 0.5 - 0.06), sy * (df * 0.5 - 0.06), 0.01)),
                color::STEEL_DARK,
            );
        }
    }

    fn robot(&mut self, o: Affine3A, variant: u32, phase: f32) {
        let base = self.robot_base(300 + 50 * (variant % 3));
        let mut parent = self.put(base, o, color::GOLD);
        self.under(parent, |b| {
            b.bolt_circle(o * at(Vec3::Z * 0.04), 12, 0.38 + 0.06 * (variant % 3) as f32, 16, 60)
        });
        let links = [(800, 140), (900, 110), (700, 90), (300, 70), (150, 55)];
        let mut xf = o * at(Vec3::Z * (0.44 + 0.06 * (variant % 3) as f32)) * Affine3A::from_rotation_z(phase);
        for (k, (len, r)) in links.iter().enumerate() {
            let link = self.robot_link(*len, *r);
            let bend_angle = [0.6, -1.2, 0.9, -0.5, 0.3][k] + phase * 0.2;
            xf *= Affine3A::from_rotation_y(bend_angle);
            // Each link hangs on the one before it, the first on the base.
            parent = self.under(parent, |b| b.put(link, xf, color::GOLD));
            self.under(parent, |b| {
                b.bolt_circle(
                    xf * at_rot(Vec3::new(0.0, -(*r as f32) / 1000.0 * 1.1, 0.0), z_to_y()),
                    8,
                    *r as f32 / 1000.0 * 0.7,
                    8,
                    20,
                )
            });
            xf *= at(Vec3::Z * (*len as f32 / 1000.0));
        }
        let gripper = self.plate(160, 40, 120);
        self.under(parent, |b| {
            for s in [-1.0f32, 1.0] {
                b.put(gripper, xf * at(Vec3::new(0.0, s * 0.06, 0.0)), color::STEEL_DARK);
            }
        });
    }

    fn pipe_rack(&mut self, o: Affine3A, len: f32, v: u32) {
        let post = self.post(150, 6000 + 100 * v);
        let beam = self.channel(1400 + 50 * v, 160);
        let pipe = self.pipe(100, 6000);
        let small = self.pipe(50, 6000);
        let clamp = self.mesh("pipe_clamp".into(), |b| tube(0.07, 0.055, 0.04, b.seg(16)));
        let bolt = self.bolt(10, 40);
        let n = (len / 6.0) as u32;
        for i in 0..=n {
            let x = i as f32 * 6.0;
            self.put(post, o * at(Vec3::new(x, 0.0, 0.0)), color::YELLOW);
            self.bolt_circle(o * at(Vec3::new(x, 0.0, 0.01)), 4, 0.15, 16, 80);
            self.put(
                beam,
                o * at_rot(Vec3::new(x, 0.0, 5.8), Quat::from_rotation_z(-FRAC_PI_2)),
                color::YELLOW,
            );
            for k in 0..4 {
                self.put(
                    clamp,
                    o * at_rot(Vec3::new(x, -0.2 - k as f32 * 0.3, 5.88), z_to_x()),
                    color::STEEL,
                );
                self.put(
                    bolt,
                    o * at(Vec3::new(x, -0.12 - k as f32 * 0.3, 5.88)),
                    color::STEEL_DARK,
                );
            }
        }
        for i in 0..n {
            for k in 0..4 {
                let p = if k < 2 { pipe } else { small };
                self.put(
                    p,
                    o * at(Vec3::new(i as f32 * 6.0, -0.2 - k as f32 * 0.3, 5.95)),
                    [color::GREEN, color::BLUE, color::RED, color::STEEL_LIGHT][k],
                );
            }
        }
    }

    fn cable_tray(&mut self, o: Affine3A, len: f32) {
        let tray = self.mesh("tray_3000".into(), |_| {
            MeshData::default()
                .with(&block(Vec3::new(3.0, 0.3, 0.003)), at(Vec3::new(1.5, 0.0, 0.0)))
                .with(&block(Vec3::new(3.0, 0.003, 0.08)), at(Vec3::new(1.5, -0.15, 0.0)))
                .with(&block(Vec3::new(3.0, 0.003, 0.08)), at(Vec3::new(1.5, 0.15, 0.0)))
        });
        let hanger = self.post(30, 600);
        let bolt = self.bolt(6, 16);
        let n = (len / 3.0) as u32;
        for i in 0..n {
            let x = i as f32 * 3.0;
            self.put(tray, o * at(Vec3::new(x, 0.0, 0.0)), color::STEEL_LIGHT);
            self.put(hanger, o * at(Vec3::new(x, 0.0, 0.0)), color::STEEL);
            for k in 0..4 {
                self.put(
                    bolt,
                    o * at(Vec3::new(x + 0.05 * k as f32, -0.1, 0.004)),
                    color::STEEL_DARK,
                );
            }
        }
    }

    fn fence(&mut self, o: Affine3A, len: f32) {
        let post = self.post(50, 2000);
        let panel = self.mesh("fence_panel".into(), |_| {
            let mut m = MeshData::default();
            for z in 0..5 {
                m.append(
                    &block(Vec3::new(1.95, 0.02, 0.02)),
                    at(Vec3::new(1.0, 0.0, 0.1 + z as f32 * 0.4)),
                );
            }
            for x in 0..10 {
                m.append(
                    &block(Vec3::new(0.01, 0.01, 1.8)),
                    at(Vec3::new(0.05 + x as f32 * 0.2, 0.0, 0.1)),
                );
            }
            m
        });
        let bolt = self.bolt(10, 80);
        let n = (len / 2.0) as u32;
        for i in 0..=n {
            let x = i as f32 * 2.0;
            self.put(post, o * at(Vec3::new(x, 0.0, 0.0)), color::YELLOW);
            for k in 0..4 {
                self.put(
                    bolt,
                    o * at(Vec3::new(
                        x + if k % 2 == 0 { -0.06 } else { 0.06 },
                        if k < 2 { -0.06 } else { 0.06 },
                        0.01,
                    )),
                    color::STEEL_DARK,
                );
            }
            if i < n {
                self.put(panel, o * at(Vec3::new(x, 0.0, 0.0)), color::YELLOW);
            }
        }
    }

    fn storage(&mut self, o: Affine3A) {
        let upright = self.post(90, 4000);
        let beam = self.channel(2700, 120);
        let crate_mesh = [self.crate_box(400), self.crate_box(600)];
        let pallet = self.pallet();
        for bay in 0..3 {
            let x = bay as f32 * 2.8;
            for (dx, dy) in [(0.0, 0.0), (0.0, 1.1), (2.8, 0.0), (2.8, 1.1)] {
                self.put(upright, o * at(Vec3::new(x + dx, dy, 0.0)), color::ORANGE);
            }
            for level in 0..4 {
                let z = 0.2 + level as f32 * 1.0;
                for dy in [0.0, 1.1] {
                    self.put(beam, o * at(Vec3::new(x + 0.05, dy, z)), color::BLUE);
                }
                for p in 0..2 {
                    let px = x + 0.7 + p as f32 * 1.4;
                    self.put(pallet, o * at(Vec3::new(px, 0.55, z + 0.06)), color::CONCRETE);
                    let k = self.rng.u32(0..2) as usize;
                    let c = [color::BLUE, color::ORANGE, color::GREEN][self.rng.usize(0..3)];
                    self.put(crate_mesh[k], o * at(Vec3::new(px, 0.55, z + 0.18)), c);
                }
            }
        }
    }

    /// Hood over the conveyor of width variant `v`, open on one side along the line: parts come out of
    /// the `infeed` and go into the `outfeed`. Its origin is on the rollers, in the middle.
    fn hood(&mut self, o: Affine3A, v: u32, infeed: bool) {
        let (len, height, t) = (1.2, 0.75, 0.03);
        let width = conveyor_width(v) + 0.14;
        let (name, back, c) = if infeed {
            ("infeed", -1.0, color::GREEN)
        } else {
            ("outfeed", 1.0, color::ORANGE)
        };
        let mesh = self.mesh(format!("{name}_1200x{}", (width * 1000.0).round()), |_| {
            // The side walls hang over the rails.
            let mut m = MeshData::default();
            for s in [-1.0, 1.0] {
                let wall = block(Vec3::new(len, t, height + 0.1));
                m.append(&wall, at(Vec3::new(0.0, s * (width - t) * 0.5, -0.1)));
            }
            m.append(&block(Vec3::new(len, width, t)), at(Vec3::Z * height));
            let end = block(Vec3::new(t, width - 2.0 * t, height - 0.02));
            m.append(&end, at(Vec3::new(back * (len - t) * 0.5, 0.0, 0.02)));
            m
        });
        self.put(mesh, o * at(Vec3::Z * conveyor_top(v)), c);
    }

    /// `n` small crates on pallets, 24 to each, the highest first.
    fn stock(&mut self, o: Affine3A, n: u32) {
        let (crate_box, pallet) = (self.crate_box(400), self.pallet());
        let mut left = n;
        for k in 0..n.div_ceil(24) {
            let po = o * at(Vec3::new(0.0, k as f32 * 1.1, 0.0));
            self.put(pallet, po, color::CONCRETE);
            let here = left.min(24);
            left -= here;
            for i in (0..here).rev() {
                let (x, y, z) = (i % 3, i / 3 % 2, i / 6);
                let p = Vec3::new(
                    x as f32 * 0.41 - 0.41,
                    y as f32 * 0.41 - 0.205,
                    0.123 + z as f32 * 0.401,
                );
                self.put(crate_box, po * at(p), color::GREEN);
            }
        }
    }

    /// Crates on the conveyor and a pallet for the line's first robot, which stands at x = 9 m.
    fn cell(&mut self, o: Affine3A, v: u32) {
        let top = conveyor_top(v);
        for (size, x, c) in [(400, 6.5, color::GREEN), (600, 4.5, color::ORANGE)] {
            let mesh = self.crate_box(size);
            self.put(mesh, o * at(Vec3::new(x, 0.0, top)), c);
        }
        let pallet = self.pallet();
        self.put(pallet, o * at(Vec3::new(6.8, -2.2, 0.0)), color::CONCRETE);
    }

    /// Press over the conveyor, its ram raised. The ram's rods hang on the ram; the frame spans the
    /// widest conveyor and stands clear of its legs.
    fn press(&mut self, o: Affine3A) {
        // Shapes the parts it presses take.
        for (size, h) in [(400, 300), (400, 200), (600, 450), (600, 300)] {
            self.crushed_crate(size, h);
        }
        let (x, y, clear, ram_z) = (0.45, 0.85, 2.3, 1.75);
        let column = self.mesh("press_column_2300".into(), |_| {
            block(Vec3::new(0.32, 0.32, 0.03)).with(&block(Vec3::new(0.16, 0.16, clear)), Affine3A::IDENTITY)
        });
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let c = o * at(Vec3::new(sx * x, sy * y, 0.0));
            let id = self.put(column, c, color::STEEL_DARK);
            self.under(id, |b| {
                let turned = c * at_rot(Vec3::Z * 0.03, Quat::from_rotation_z(PI / 4.0));
                b.bolt_circle(turned, 4, 0.18, 20, 60)
            });
        }
        // Beams under the rollers take the ram's force to the columns.
        let beam = self.mesh("press_beam_1540".into(), |_| {
            block(Vec3::new(0.12, 2.0 * y - 0.16, 0.12))
        });
        for sx in [-1.0, 1.0] {
            self.put(beam, o * at(Vec3::new(sx * 0.32, 0.0, 0.62)), color::STEEL_DARK);
        }
        let head = self.mesh("press_head_1100x1900".into(), |b| {
            block(Vec3::new(1.1, 1.9, 0.22))
                .with(&prism(0.15, 0.68, b.seg(24), true, true), at(Vec3::Z * 0.2))
                .with(&prism(0.19, 0.05, b.seg(24), true, true), at(Vec3::Z * 0.88))
        });
        self.put(head, o * at(Vec3::Z * clear), color::BLUE);
        let ram = self.mesh("ram_700x700x100".into(), |_| {
            // The upper plate is smaller, so the pressing one reads as a plate.
            block(Vec3::new(0.7, 0.7, 0.06)).with(&block(Vec3::new(0.56, 0.56, 0.05)), at(Vec3::Z * 0.05))
        });
        let ram = self.put(ram, o * at(Vec3::Z * ram_z), color::STEEL_LIGHT);
        // Long enough to stay in the head over the ram's whole way.
        let piston = self.mesh("rod_1200x45".into(), |b| prism(0.045, 1.2, b.seg(16), true, true));
        let guide = self.mesh("rod_1300x20".into(), |b| prism(0.02, 1.3, b.seg(12), true, true));
        self.under(ram, |b| {
            b.put(piston, o * at(Vec3::Z * (ram_z + 0.1)), color::STEEL_LIGHT);
            for s in [-1.0, 1.0] {
                b.put(guide, o * at(Vec3::new(0.0, s * 0.24, ram_z + 0.1)), color::STEEL_LIGHT);
            }
        });
    }

    /// The `index`th production line with its origin at the conveyor start, X along the line.
    /// Each conveyor segment, machine and robot, and the line-long rack, tray, fence and storage,
    /// is a station: a group of the line that also joins the zone it stands in.
    fn line(&mut self, o: Affine3A, index: usize) {
        let v = self.rng.u32(0..self.variety.max(1));
        let (key, name) = (format!("line/{index}"), format!("Line {index}"));
        let p = props(json!({"type": "production line", "index": index, "length_m": LINE_LEN}));
        self.group(key.clone(), name.clone(), p, |b| {
            let seg_len = 3.0;
            for i in 0..(LINE_LEN / seg_len) as u32 {
                let so = o * at(Vec3::new(i as f32 * seg_len, 0.0, 0.0));
                let p = props(json!({"type": "conveyor segment", "index": i, "length_m": seg_len}));
                let (k, n) = (format!("{key}/conveyor/{i}"), format!("{name} conveyor segment {i}"));
                b.station(k, n, p, so, |b| b.conveyor_segment(so, seg_len, v));
            }
            for m in 0..6 {
                let variant = b.rng.u32(0..4);
                let mo = o * at(Vec3::new(5.0 + m as f32 * 9.5, 2.8, 0.0));
                let p = props(json!({"type": "machine", "index": m, "variant": variant}));
                let (k, n) = (format!("{key}/machine/{m}"), format!("{name} machine {m}"));
                b.station(k, n, p, mo, |b| b.machine(mo, variant, v));
            }
            for r in 0..4 {
                let variant = b.rng.u32(0..3);
                let phase = b.rng.f32() * TAU;
                let ro = o * at(Vec3::new(9.0 + r as f32 * 13.0, -2.2, 0.0));
                let p = props(json!({"type": "robot", "index": r, "variant": variant, "axes": 6}));
                let (k, n) = (format!("{key}/robot/{r}"), format!("{name} robot {r}"));
                b.station(k, n, p, ro, |b| b.robot(ro, variant, phase));
            }
            let po = o * at(Vec3::new(0.0, 5.2, 0.0));
            let p = props(json!({"type": "pipe rack", "length_m": LINE_LEN}));
            let (k, n) = (format!("{key}/pipe-rack"), format!("{name} pipe rack"));
            b.station(k, n, p, po, |b| b.pipe_rack(po, LINE_LEN, v));
            let to = o * at(Vec3::new(0.0, -1.2, 3.6));
            let p = props(json!({"type": "cable tray", "length_m": LINE_LEN}));
            let (k, n) = (format!("{key}/cable-tray"), format!("{name} cable tray"));
            b.station(k, n, p, to, |b| b.cable_tray(to, LINE_LEN));
            let fo = o * at(Vec3::new(0.0, -4.4, 0.0));
            let p = props(json!({"type": "safety fence", "length_m": LINE_LEN}));
            let (k, n) = (format!("{key}/fence"), format!("{name} safety fence"));
            b.station(k, n, p, fo, |b| b.fence(fo, LINE_LEN));
            let st = o * at(Vec3::new(LINE_LEN + 1.5, -3.0, 0.0));
            let p = props(json!({"type": "storage rack", "bays": 3, "levels": 4}));
            let (k, n) = (format!("{key}/storage"), format!("{name} storage"));
            b.station(k, n, p, st, |b| b.storage(st));
            if b.cell && index == 0 {
                let p = props(json!({"type": "handling cell"}));
                b.station(format!("{key}/cell"), format!("{name} handling cell"), p, o, |b| {
                    b.cell(o, v)
                });
            }
            if b.stock > 0 && index == 0 {
                let n = b.stock;
                let so = o * at(Vec3::new(-1.6, 0.0, 0.0));
                let p = props(json!({"type": "crate stock", "crates": n}));
                b.station(format!("{key}/stock"), format!("{name} stock"), p, so, |b| {
                    b.stock(so, n)
                });
                // Beside the second and the third robot, where the cell's pallet is beside the first.
                for r in 1..3 {
                    let po = o * at(Vec3::new(6.8 + r as f32 * 13.0, -2.2, 0.0));
                    let p = props(json!({"type": "bin", "robot": r}));
                    let (k, n) = (format!("{key}/bin/{r}"), format!("{name} bin {r}"));
                    b.station(k, n, p, po, |b| {
                        let pallet = b.pallet();
                        b.put(pallet, po, color::CONCRETE)
                    });
                }
                for (part, x) in [("infeed", 1.0), ("outfeed", 42.0)] {
                    let ho = o * at(Vec3::X * x);
                    let p = props(json!({"type": part}));
                    b.station(format!("{key}/{part}"), format!("{name} {part}"), p, ho, |b| {
                        b.hood(ho, v, part == "infeed")
                    });
                }
            }
            if (b.cell || b.stock > 0) && index == 0 {
                // Over the middle of a conveyor segment, so it can stop by itself, unless the crates of the
                // cell need the press nearer.
                let ro = o * at(Vec3::X * if b.cell { 12.0 } else { 13.5 });
                let p = props(json!({"type": "press", "stroke_m": 0.7}));
                b.station(format!("{key}/press"), format!("{name} press"), p, ro, |b| b.press(ro));
            }
        });
    }

    fn hall(&mut self, size: Vec3) {
        let tile = self.plate(10_000, 10_000, 200);
        let column = self.i_beam(12_000, 600);
        let truss = self.mesh("truss_24m".into(), |_| {
            let mut m = MeshData::default()
                .with(&cuboid(Vec3::new(0.3, 24.0, 0.3)), at(Vec3::new(0.0, 12.0, 0.0)))
                .with(&cuboid(Vec3::new(0.3, 24.0, 0.3)), at(Vec3::new(0.0, 12.0, 1.8)));
            for k in 0..12 {
                let y = k as f32 * 2.0 + 1.0;
                let r = Quat::from_rotation_x(if k % 2 == 0 { 0.73 } else { -0.73 });
                m.append(&cuboid(Vec3::new(0.12, 0.12, 2.6)), at_rot(Vec3::new(0.0, y, 0.9), r));
            }
            m
        });
        // 10 m tiles; the last row and column overlap the previous one to end at the hall edge.
        let (nx, ny) = ((size.x / 10.0).ceil() as u32, (size.y / 10.0).ceil() as u32);
        let floor = props(json!({"type": "floor", "tile_m": 10.0}));
        self.group("hall/floor".into(), "Hall floor".into(), floor, |b| {
            for i in 0..nx {
                for j in 0..ny {
                    let x = (i as f32 * 10.0 + 5.0).min(size.x - 5.0);
                    let y = (j as f32 * 10.0 + 5.0).min(size.y - 5.0);
                    b.put(tile, at(Vec3::new(x, y, -0.2)), color::CONCRETE);
                }
            }
        });
        let (cx, cy) = ((size.x / BAY).round() as u32, (size.y / BAY).round() as u32);
        let structure = props(json!({"type": "structure", "column_pitch_m": BAY}));
        self.group("hall/structure".into(), "Hall structure".into(), structure, |b| {
            for i in 0..=cx {
                for j in 0..=cy {
                    b.put(column, at(Vec3::new(i as f32 * BAY, j as f32 * BAY, 0.0)), color::STEEL);
                    if j < cy {
                        b.put(truss, at(Vec3::new(i as f32 * BAY, j as f32 * BAY, 12.0)), color::STEEL);
                    }
                }
            }
        });
    }
}

/// Between the rails of a conveyor of width variant `v`, m.
fn conveyor_width(v: u32) -> f32 {
    0.8 + 0.05 * v as f32
}

/// Height of its rollers' tops, m: `conveyor_segment` puts their axes at 0.9 m.
fn conveyor_top(v: u32) -> f32 {
    0.9 + (60 + 5 * (v % 3)) as f32 / 2000.0
}

/// Drops group members cut off by the part count, then the groups with no part below them,
/// and renumbers the rest.
pub(crate) fn prune(mut groups: Vec<Group>, parts: usize) -> Vec<Group> {
    for g in &mut groups {
        g.parts.retain(|&p| (p as usize) < parts);
    }
    // Members can come before or after their group (zones are added late), so memoize.
    fn full(i: usize, groups: &[Group], memo: &mut [Option<bool>]) -> bool {
        if let Some(k) = memo[i] {
            return k;
        }
        let mut k = !groups[i].parts.is_empty();
        for &c in &groups[i].groups {
            k |= full(c as usize, groups, memo);
        }
        memo[i] = Some(k);
        k
    }
    let mut memo = vec![None; groups.len()];
    let keep: Vec<bool> = (0..groups.len()).map(|i| full(i, &groups, &mut memo)).collect();
    let mut index = vec![None; groups.len()];
    let mut n = 0u32;
    for (i, &k) in keep.iter().enumerate() {
        if k {
            index[i] = Some(n);
            n += 1;
        }
    }
    groups
        .into_iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(mut g, _)| {
            g.groups = g.groups.iter().filter_map(|&c| index[c as usize]).collect();
            g
        })
        .collect()
}

/// Builds a factory with exactly `params.parts` instances.
pub fn factory(params: &FactoryParams) -> Scene {
    // Measure one line to size the hall grid.
    let per_line = {
        // Without the cell and the stock, which must not change the layout.
        let mut probe = Builder::new(&FactoryParams {
            cell: false,
            stock: 0,
            ..params.clone()
        });
        probe.line(Affine3A::IDENTITY, 0);
        probe.instances.len().max(1)
    };
    let lines = params.parts.div_ceil(per_line).max(1);
    // Rows along Y and columns along X, close to a square footprint.
    let rows = ((lines as f32 * PITCH_X / PITCH_Y).sqrt().round() as usize).clamp(1, lines);
    let cols = lines.div_ceil(rows);
    // Hall size on the 24 m column grid, covering every line.
    let grid = |x: f32| (x / 24.0).ceil() * 24.0;
    let size = Vec3::new(
        grid(cols as f32 * PITCH_X + 4.0),
        grid(rows as f32 * PITCH_Y + 8.0),
        12.0,
    );

    let mut b = Builder::new(params);
    let hall = props(json!({"type": "hall", "size_m": [size.x, size.y, size.z]}));
    let hall = b.add_group("hall".into(), "Hall".into(), hall);
    b.hall = Some(hall);
    b.group = Some(hall);
    b.hall(size);
    let mut placed = Vec::new();
    'grid: for r in 0..rows {
        for c in 0..cols {
            if b.instances.len() >= params.parts {
                break 'grid;
            }
            let origin = Vec3::new(c as f32 * PITCH_X + 4.0, r as f32 * PITCH_Y + 8.0, 0.0);
            b.line(at(origin), placed.len());
            placed.push(origin);
        }
    }
    b.group = None;
    b.instances.truncate(params.parts);
    b.names.truncate(params.parts);
    b.part_properties.truncate(params.parts);
    let groups = prune(b.groups, params.parts);

    let bounds = (Vec3::new(0.0, 0.0, -0.2), size + Vec3::Z * 2.0);
    debug_assert!(
        placed
            .iter()
            .all(|p| p.x + LINE_LEN + 12.0 <= size.x && p.y + 6.0 <= size.y)
    );
    let views = views(bounds, &placed, rows, cols);
    Scene {
        meshes: b.meshes,
        instances: b.instances,
        names: b.names,
        part_properties: b.part_properties,
        property_sets: b.property_sets,
        groups,
        bounds,
        views,
    }
}

/// Benchmark views. `overview` sees the whole factory; `aisle` stands at eye height between
/// lines (heavy occlusion); `closeup` faces one machine; `mezzanine` looks across several
/// lines from 8 m; `flythrough` moves from the overview down into the aisle.
fn views(bounds: (Vec3, Vec3), lines: &[Vec3], rows: usize, cols: usize) -> Vec<View> {
    let (lo, hi) = bounds;
    let center = (lo + hi) * 0.5 * Vec3::new(1.0, 1.0, 0.0);
    let extent = (hi - lo).truncate().length();
    let fov = 60.0f32;
    let dir = Vec3::new(-0.55, -0.65, 0.52).normalize();
    let overview_eye = center + dir * (extent * 0.5 / (fov.to_radians() * 0.5).tan()) * 1.05;
    // Middle line of the grid; the aisle runs along the robot side.
    let mid = lines[(rows / 2 * cols + cols / 2).min(lines.len() - 1)];
    let aisle_y = mid.y - 3.3;
    let aisle_eye = Vec3::new(mid.x - 4.0, aisle_y, 1.7);
    let aisle_target = Vec3::new(mid.x + 30.0, aisle_y, 1.4);
    let machine = mid + Vec3::new(5.0 + 2.0 * 9.5, 2.8, 1.0);
    let closeup_eye = machine + Vec3::new(-2.5, -4.5, 1.2);
    let mezz_eye = Vec3::new(mid.x - 25.0, mid.y - 30.0, 8.0);
    let mezz_target = Vec3::new(mid.x + 30.0, mid.y + 10.0, 0.0);
    let v = |name: &str, keys: Vec<(Vec3, Vec3)>| View {
        name: name.into(),
        keys: keys.into_iter().map(|(e, t)| (e.to_array(), t.to_array())).collect(),
        fov_y_deg: fov,
    };
    vec![
        v("overview", vec![(overview_eye, center)]),
        v("aisle", vec![(aisle_eye, aisle_target)]),
        v("closeup", vec![(closeup_eye, machine)]),
        v("mezzanine", vec![(mezz_eye, mezz_target)]),
        v(
            "flythrough",
            vec![
                (overview_eye, center),
                (mezz_eye, mezz_target),
                (aisle_eye, aisle_target),
                (aisle_eye + Vec3::X * 50.0, aisle_target + Vec3::X * 50.0),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_part_count_and_deterministic() {
        for parts in [1_000, 10_000, 50_000] {
            let p = FactoryParams {
                parts,
                ..Default::default()
            };
            let a = factory(&p);
            let b = factory(&p);
            assert_eq!(a.instances.len(), parts);
            assert_eq!(a.meshes.len(), b.meshes.len());
            assert_eq!(a.instanced_triangles(), b.instanced_triangles());
            let last = |s: &Scene| s.instances.last().map(|i| i.transform.translation);
            assert_eq!(last(&a), last(&b));
            assert_eq!(a.names, b.names);
            assert_eq!(a.groups, b.groups);
        }
    }

    #[test]
    fn every_part_is_named_and_grouped_and_stations_are_shared() {
        use std::collections::HashSet;
        let s = factory(&FactoryParams {
            parts: 20_000,
            ..Default::default()
        });
        let n = s.instances.len();
        assert_eq!((s.names.len(), s.part_properties.len()), (n, n));
        assert_eq!(s.names.iter().collect::<HashSet<_>>().len(), n, "part names are unique");
        assert!(s.names.iter().all(|x| x.starts_with("Hall ") || x.starts_with("Line ")));
        assert_eq!(s.groups[0].key, "hall");
        let keys: HashSet<&str> = s.groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys.len(), s.groups.len(), "group keys are unique");
        // A part is a direct member of exactly one group unless it hangs on a parent.
        let mut owners = vec![0u32; n];
        let mut containers = vec![Vec::new(); s.groups.len()];
        for g in &s.groups {
            assert!(!g.parts.is_empty() || !g.groups.is_empty(), "{} is empty", g.key);
            for &p in &g.parts {
                owners[p as usize] += 1;
            }
            for &c in &g.groups {
                containers[c as usize].push(g.key.as_str());
            }
        }
        for (i, inst) in s.instances.iter().enumerate() {
            assert_eq!(owners[i], u32::from(inst.parent.is_none()), "instance {i}");
            assert!((s.part_properties[i] as usize) < s.property_sets.len());
        }
        // Every group but the hall has a container; every station is in its line and one zone.
        let mut stations = 0;
        for (i, g) in s.groups.iter().enumerate().skip(1) {
            assert!(!containers[i].is_empty(), "{} has no container", g.key);
            if g.key.starts_with("line/") && g.key.matches('/').count() >= 2 {
                stations += 1;
                let line = g.key.splitn(3, '/').take(2).collect::<Vec<_>>().join("/");
                let mut c = containers[i].clone();
                c.sort_unstable();
                assert_eq!(c.len(), 2, "{}: {c:?}", g.key);
                assert_eq!(c[0], line);
                assert!(c[1].starts_with("zone/"), "{}: {c:?}", g.key);
            }
        }
        assert!(stations > 0);
    }

    #[test]
    fn instances_reference_valid_meshes_inside_bounds() {
        let s = factory(&FactoryParams {
            parts: 20_000,
            ..Default::default()
        });
        let (lo, hi) = s.bounds;
        for i in &s.instances {
            assert!((i.mesh as usize) < s.meshes.len());
            let t = Vec3::from(i.transform.translation);
            assert!(
                t.cmpge(lo - 2.0).all() && t.cmple(hi + 2.0).all(),
                "{t} outside {lo}..{hi}"
            );
        }
        assert!(s.meshes.iter().all(|m| m.triangle_count() > 0));
    }

    #[test]
    fn the_cell_adds_crates_a_pallet_and_a_press_to_the_first_line() {
        let plain = FactoryParams {
            parts: 5_000,
            ..Default::default()
        };
        let cell = factory(&FactoryParams {
            cell: true,
            ..plain.clone()
        });
        let plain = factory(&plain);
        assert_eq!((plain.instances.len(), cell.instances.len()), (5_000, 5_000));
        assert!(plain.groups.iter().all(|g| g.key != "line/0/cell"));
        let g = cell.groups.iter().find(|g| g.key == "line/0/cell").unwrap();
        let first = g.parts[0] as usize;
        // Everything before the cell is as it was without it.
        assert!(plain.names[..first] == cell.names[..first]);
        let mesh = |&p: &u32| cell.meshes[cell.instances[p as usize].mesh as usize].name.as_str();
        assert_eq!(
            g.parts.iter().map(mesh).collect::<Vec<_>>(),
            ["crate_400", "crate_600", "pallet"]
        );
        let press = cell.groups.iter().find(|g| g.key == "line/0/press").unwrap();
        let of = |family: &str| -> Vec<usize> {
            (press.parts.iter().map(|&p| p as usize))
                .filter(|&p| crate::family(mesh(&(p as u32))) == family)
                .collect()
        };
        assert_eq!((of("press").len(), of("ram").len(), press.parts.len()), (7, 1, 8));
        let box_of = |p: usize| {
            let (lo, hi) = cell.meshes[cell.instances[p].mesh as usize].bounds();
            let t = Vec3::from(cell.instances[p].transform.translation);
            (lo + t, hi + t)
        };
        // Lowered by its stroke, the ram clears the conveyor and its rods are still in the head.
        let ram = of("ram")[0];
        let (_, belt) = box_of(
            cell.instances
                .iter()
                .position(|i| i.color == color::STEEL_LIGHT)
                .unwrap(),
        );
        assert!(box_of(ram).0.z - 0.7 > belt.z + 0.1);
        let head = (of("press").into_iter().map(box_of)).fold(0.0f32, |z, b| if b.0.z > 1.0 { b.0.z } else { z });
        let rods: Vec<usize> = (0..cell.instances.len())
            .filter(|&i| cell.instances[i].parent == Some(ram as u32))
            .collect();
        assert!(rods.len() == 3 && rods.iter().all(|&r| box_of(r).1.z - 0.7 > head));
    }

    #[test]
    fn the_stock_adds_crates_two_hoods_and_a_press_to_the_first_line() {
        let params = FactoryParams {
            parts: 5_000,
            ..Default::default()
        };
        let s = factory(&FactoryParams {
            stock: 30,
            ..params.clone()
        });
        let plain = factory(&params);
        let group = |key: &str| s.groups.iter().find(|g| g.key == key).unwrap();
        let first = group("line/0/stock").parts[0] as usize;
        assert!(plain.names[..first] == s.names[..first] && s.instances.len() == 5_000);
        let mesh = |p: u32| s.meshes[s.instances[p as usize].mesh as usize].name.as_str();
        let origin = |p: u32| Vec3::from(s.instances[p as usize].transform.translation);
        let crates: Vec<u32> = (group("line/0/stock").parts.iter().copied())
            .filter(|&p| mesh(p) == "crate_400")
            .collect();
        assert_eq!((crates.len(), group("line/0/stock").parts.len()), (30, 32));
        // None in another, and each pallet's highest first, so the stock goes down from the top.
        for (i, &a) in crates.iter().enumerate() {
            for &b in &crates[..i] {
                let d = (origin(a) - origin(b)).abs();
                assert!(d.max_element() >= 0.4, "{a} and {b} overlap: {d}");
            }
        }
        assert!(origin(crates[0]).z > origin(crates[23]).z + 1.0);
        // The hoods stand over the conveyor, one before and one after the press.
        let [infeed, press, outfeed] = ["infeed", "press", "outfeed"].map(|k| group(&format!("line/0/{k}")).parts[0]);
        assert!(crate::family(mesh(infeed)) == "infeed" && crate::family(mesh(outfeed)) == "outfeed");
        assert!(origin(infeed).x + 5.0 < origin(press).x && origin(press).x + 5.0 < origin(outfeed).x);
        let ram = |g: &Group| g.parts.iter().filter(|&&p| crate::family(mesh(p)) == "ram").count();
        assert_eq!(ram(group("line/0/press")), 1);
        // The press stands over one segment, and each bin in reach of its robot.
        let at = origin(press) - origin(group("line/0/conveyor/4").parts[0]);
        assert!((at.x - 1.5).abs() < 0.5, "{at}");
        for r in [1, 2] {
            let [bin, robot] = ["bin", "robot"].map(|k| origin(group(&format!("line/0/{k}/{r}")).parts[0]));
            assert!((robot.x - bin.x - 2.2).abs() < 1e-3 && (robot.y - bin.y).abs() < 1e-3);
        }
    }

    #[test]
    fn crushed_crates_keep_their_footprint_and_have_the_height_in_their_name() {
        let mut b = Builder::new(&FactoryParams::default());
        for (size, h) in [(400, 300), (400, 200), (600, 450), (600, 300)] {
            let m = b.crushed_crate(size, h);
            let m = &b.meshes[m as usize];
            let (lo, hi) = m.bounds();
            assert!(
                lo.z.abs() < 1e-6 && (hi.z - h as f32 / 1000.0).abs() < 1e-5,
                "{lo} {hi}"
            );
            // It bulges, and still fits the narrowest conveyor.
            assert!(
                hi.x > size as f32 / 2000.0 * 1.05 && hi.x < 0.4 && lo.x == -hi.x,
                "{lo} {hi}"
            );
            assert_eq!(crate::family(&m.name), "crate");
            for t in m.indices.chunks(3) {
                let p = [0, 1, 2].map(|k| Vec3::from(m.positions[t[k] as usize]));
                let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize();
                assert!(n.dot(m.normals[t[0] as usize].into()) > 0.99, "{}: {p:?}", m.name);
            }
        }
    }

    #[test]
    fn parents_come_first_and_chain_robots() {
        let s = factory(&FactoryParams {
            parts: 20_000,
            ..Default::default()
        });
        for (i, inst) in s.instances.iter().enumerate() {
            assert!(inst.parent.is_none_or(|p| (p as usize) < i), "instance {i}");
        }
        let name = |i: usize| s.meshes[s.instances[i].mesh as usize].name.as_str();
        let (mut links, mut doors) = (0, 0);
        for (i, inst) in s.instances.iter().enumerate() {
            let p = inst.parent.map(|p| name(p as usize));
            if name(i).starts_with("robot_link") {
                links += 1;
                assert!(p.is_some_and(|p| p.starts_with("robot_link") || p.starts_with("robotbase")));
            }
            if name(i).starts_with("door") {
                doors += 1;
                assert!(p.is_some_and(|p| p.starts_with("cabinet")));
            }
        }
        assert!(links > 0 && doors > 0);
    }
}

//! CPU culling for `Tier::WebGl2`: the same tests as `shaders/select.wgsl` and `shaders/cull.wgsl`
//! (frustum, minimum size, LOD pick, cluster frustum), writing the visible list the raster and
//! shading passes read. All views of a frame go into one list, because uploads land before any
//! draw of the frame.

use crate::renderer::{CameraUniform, INSTANCE_HIDDEN, INSTANCE_MESH, INSTANCE_SEE_THROUGH, Layer};
use crate::scene::{GpuCluster, GpuInstance, GpuLod, GpuMesh, RenderScene};
use glam::{Vec3, Vec4};

/// One instanced draw of a cluster size class: `count` entries of the visible list from `base`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Draw {
    pub base: u32,
    pub count: u32,
}

/// World bounding sphere of an instance and the largest axis scale of its transform.
#[derive(Clone, Copy)]
struct Bound {
    center: Vec3,
    radius: f32,
    scale: f32,
}

pub struct CpuCull {
    meshes: Vec<GpuMesh>,
    lods: Vec<GpuLod>,
    clusters: Vec<GpuCluster>,
    bounds: Vec<Bound>,
    /// Per size class scratch of the view being culled.
    classes: [Vec<[u32; 2]>; 4],
    /// (instance, cluster) of every draw of the frame.
    pub visible: Vec<[u32; 2]>,
    /// Longest visible list the table can grow to.
    limit: usize,
    warned: bool,
}

fn point(i: &GpuInstance, p: Vec3) -> Vec3 {
    let q = p.extend(1.0);
    Vec3::from_array(i.rows.map(|r| Vec4::from_array(r).dot(q)))
}

fn bound(i: &GpuInstance, meshes: &[GpuMesh]) -> Bound {
    let s = meshes[(i.mesh & INSTANCE_MESH) as usize].sphere;
    let column = |k: usize| Vec3::new(i.rows[0][k], i.rows[1][k], i.rows[2][k]).length_squared();
    let scale = column(0).max(column(1)).max(column(2)).sqrt();
    Bound {
        center: point(i, Vec3::new(s[0], s[1], s[2])),
        radius: s[3] * scale,
        scale,
    }
}

/// Smallest signed distance of `c` to the frustum planes: below -r a sphere is outside, from r on
/// it is fully inside.
fn inside(planes: &[Vec4], c: Vec3) -> f32 {
    let q = c.extend(1.0);
    planes.iter().fold(f32::INFINITY, |d, p| d.min(p.dot(q)))
}

impl CpuCull {
    pub fn new(scene: &RenderScene, limit: usize) -> Self {
        Self {
            meshes: scene.meshes.clone(),
            lods: scene.lods.clone(),
            clusters: scene.clusters.clone(),
            bounds: scene.instances.iter().map(|i| bound(i, &scene.meshes)).collect(),
            classes: Default::default(),
            visible: Vec::new(),
            limit,
            warned: false,
        }
    }

    /// Updates the bounds of `instances`, which start at index `first`.
    pub fn moved(&mut self, first: usize, instances: &[GpuInstance]) {
        for (b, i) in self.bounds[first..].iter_mut().zip(instances) {
            *b = bound(i, &self.meshes);
        }
    }

    /// Appends the clusters `cam` sees to `visible` and returns the draw of each size class.
    pub fn view(&mut self, instances: &[GpuInstance], cam: &CameraUniform) -> [Draw; 4] {
        let planes = cam.planes.map(Vec4::from_array);
        let eye = Vec3::new(cam.eye[0], cam.eye[1], cam.eye[2]);
        let ortho = cam.proj[0] >= 0.5;
        // Plane 5 of a perspective view is a constant 1: its far plane is at infinity.
        let planes = &planes[..if ortho { 6 } else { 5 }];
        for c in &mut self.classes {
            c.clear();
        }
        let count = cam.counts[0] as usize;
        for (k, (inst, b)) in instances.iter().zip(&self.bounds).enumerate().take(count) {
            if inst.mesh & INSTANCE_HIDDEN != 0 {
                continue;
            }
            let layer = if inst.mesh & INSTANCE_SEE_THROUGH == 0 {
                Layer::Solid
            } else {
                Layer::SeeThrough
            };
            if cam.counts[3] != Layer::All as u32 && cam.counts[3] != layer as u32 {
                continue;
            }
            let d = inside(planes, b.center);
            if d < -b.radius {
                continue;
            }
            // Pixels (or shadow texels) per meter at the part.
            let px_per_m = if ortho {
                cam.eye[3]
            } else {
                cam.eye[3] / (b.center.distance(eye) - b.radius).max(0.01)
            };
            if 2.0 * b.radius * px_per_m < cam.params[3] {
                continue;
            }
            let mesh = &self.meshes[(inst.mesh & INSTANCE_MESH) as usize];
            let lods = &self.lods[mesh.lod_offset as usize..][..mesh.lod_count as usize];
            // Coarsest LOD whose error stays under the pixel tolerance.
            let lod = lods
                .iter()
                .rev()
                .find(|l| l.error * px_per_m <= cam.params[2])
                .unwrap_or(&lods[0]);
            let whole = d >= b.radius;
            let first = lod.cluster_offset;
            let clusters = &self.clusters[first as usize..][..lod.cluster_count as usize];
            for (c, cl) in (first..).zip(clusters) {
                let s = cl.sphere;
                if whole || inside(planes, point(inst, Vec3::new(s[0], s[1], s[2]))) >= -s[3] * b.scale {
                    self.classes[cl.class as usize].push([k as u32, c]);
                }
            }
        }
        let mut draws = [Draw::default(); 4];
        for (draw, class) in draws.iter_mut().zip(&self.classes) {
            let room = self.limit - self.visible.len();
            if class.len() > room && !self.warned {
                log::warn!("more than {} visible clusters; the rest are not drawn", self.limit);
                self.warned = true;
            }
            let n = class.len().min(room);
            *draw = Draw {
                base: self.visible.len() as u32,
                count: n as u32,
            };
            self.visible.extend_from_slice(&class[..n]);
        }
        draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shadow;
    use bytemuck::Zeroable;
    use glam::Mat4;

    /// One mesh with a fine LOD (two clusters of class 1) and a coarse one (one of class 0).
    fn scene(at: &[Vec3]) -> RenderScene {
        let cluster = |x: f32, class| GpuCluster {
            sphere: [x, 0.0, 0.0, 0.5],
            vertex_offset: 0,
            triangle_offset: 0,
            triangle_count: 1,
            class,
        };
        let lod = |cluster_offset, cluster_count, error| GpuLod {
            cluster_offset,
            cluster_count,
            triangle_count: 1,
            error,
        };
        RenderScene {
            clusters: vec![cluster(-0.5, 1), cluster(0.5, 1), cluster(0.0, 0)],
            lods: vec![lod(0, 2, 0.0), lod(2, 1, 0.05)],
            meshes: vec![GpuMesh {
                sphere: [0.0, 0.0, 0.0, 1.0],
                lod_offset: 0,
                lod_count: 2,
                _pad: [0; 2],
            }],
            instances: at
                .iter()
                .map(|p| GpuInstance {
                    rows: [[1.0, 0.0, 0.0, p.x], [0.0, 1.0, 0.0, p.y], [0.0, 0.0, 1.0, p.z]],
                    mesh: 0,
                    material: 0,
                    part_lo: 0,
                    part_hi: 0,
                })
                .collect(),
            ..Default::default()
        }
    }

    /// A camera at the origin looking along +X, 1000 px high, 90 degrees.
    fn camera() -> CameraUniform {
        let view = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, Vec3::X, Vec3::Z);
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(90f32.to_radians(), 1.0, 0.05);
        let vp: Mat4 = proj * view;
        CameraUniform {
            planes: shadow::planes(vp, true).map(|p| p.to_array()),
            eye: [0.0, 0.0, 0.0, 500.0],
            params: [1000.0, 1000.0, 1.0, 1.0],
            counts: [u32::MAX, 0, 0, Layer::All as u32],
            ..CameraUniform::zeroed()
        }
    }

    #[test]
    fn culls_and_picks_the_lod() {
        // Near (fine LOD), far (0.05 m is under a pixel past 25 m), behind, too small, hidden.
        let mut s = scene(&[
            Vec3::new(5.0, 0.0, 0.0),
            Vec3::new(100.0, 0.0, 0.0),
            Vec3::new(-5.0, 0.0, 0.0),
            Vec3::new(2000.0, 0.0, 0.0),
            Vec3::new(5.0, 1.0, 0.0),
        ]);
        s.instances[4].mesh |= INSTANCE_HIDDEN;
        let mut cull = CpuCull::new(&s, 100);
        let draws = cull.view(&s.instances, &camera());
        assert_eq!(cull.visible, vec![[1, 2], [0, 0], [0, 1]]);
        assert_eq!(draws[0], Draw { base: 0, count: 1 });
        assert_eq!(draws[1], Draw { base: 1, count: 2 });
        // A second view appends after the first.
        let draws = cull.view(&s.instances, &camera());
        assert_eq!(draws[0].base, 3);
    }

    #[test]
    fn each_part_is_in_the_layer_of_its_bit() {
        let mut s = scene(&[Vec3::new(100.0, 0.0, 0.0), Vec3::new(100.0, 1.0, 0.0)]);
        s.instances[1].mesh |= INSTANCE_SEE_THROUGH;
        let mut cull = CpuCull::new(&s, 100);
        let mut seen = |layer: Layer, count| {
            let mut cam = camera();
            cam.counts = [count, 0, 0, layer as u32];
            cull.visible.clear();
            cull.view(&s.instances, &cam);
            cull.visible.iter().map(|v| v[0]).collect::<Vec<u32>>()
        };
        assert_eq!(seen(Layer::All, 2), [0, 1]);
        assert_eq!(seen(Layer::Solid, 2), [0]);
        assert_eq!(seen(Layer::SeeThrough, 2), [1]);
        // A view that is not drawn has no instances.
        assert!(seen(Layer::All, 0).is_empty());
    }

    #[test]
    fn clusters_outside_the_frustum_are_dropped_and_moves_count() {
        // The part straddles the left frustum side (y = x); only its cluster at x + 0.5 is in view.
        let mut s = scene(&[Vec3::new(5.0, 6.0, 0.0)]);
        let mut cull = CpuCull::new(&s, 100);
        cull.view(&s.instances, &camera());
        assert_eq!(cull.visible, vec![[0, 1]]);
        s.instances[0].rows[1][3] = 0.0;
        cull.moved(0, &s.instances);
        cull.visible.clear();
        cull.view(&s.instances, &camera());
        assert_eq!(cull.visible, vec![[0, 0], [0, 1]]);
    }

    #[test]
    fn the_list_stops_at_its_limit() {
        let s = scene(&[Vec3::new(5.0, 0.0, 0.0), Vec3::new(6.0, 0.0, 0.0)]);
        let mut cull = CpuCull::new(&s, 3);
        let draws = cull.view(&s.instances, &camera());
        assert_eq!((cull.visible.len(), draws[1].count), (3, 3));
    }
}

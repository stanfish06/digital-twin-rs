//! Scene input and its GPU layout. `build` welds vertices by position and normal, builds a LOD
//! chain per mesh and cuts each LOD into clusters of at most 128 triangles. It needs
//! meshoptimizer (C++), so it runs natively; the browser loads the result through
//! `RenderScene::from_bytes`.

use crate::material::Material;
use bytemuck::{Pod, Zeroable};
use glam::Affine3A;
#[cfg(not(target_arch = "wasm32"))]
use glam::Vec3;

/// Triangle capacity of each cluster size class. Each class gets one indirect draw whose vertex
/// count is 3 x capacity; shorter clusters emit degenerate triangles for the rest.
pub const CLASS_TRIS: [u32; 4] = [16, 32, 64, 128];
#[cfg(not(target_arch = "wasm32"))]
const MAX_CLUSTER_VERTS: usize = 128;
#[cfg(not(target_arch = "wasm32"))]
const MAX_CLUSTER_TRIS: usize = 128;

/// One source mesh: triangle list with per-vertex normals, in meters.
pub struct MeshInput<'a> {
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub indices: &'a [u32],
}

/// One placed part.
#[derive(Clone, Copy, Debug)]
pub struct InstanceInput {
    /// Rigid transform; scale is allowed but culling assumes it is small.
    pub transform: Affine3A,
    pub mesh: u32,
    /// Index into the scene's material list.
    pub material: u32,
    pub part_id: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuInstance {
    /// Rows of the 3x4 world transform.
    pub rows: [[f32; 4]; 3],
    pub mesh: u32,
    pub material: u32,
    pub part_lo: u32,
    pub part_hi: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuMesh {
    /// Bounding sphere in mesh space: center xyz, radius w.
    pub sphere: [f32; 4],
    pub lod_offset: u32,
    pub lod_count: u32,
    pub _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuLod {
    pub cluster_offset: u32,
    pub cluster_count: u32,
    pub triangle_count: u32,
    /// Geometric error in meters relative to LOD 0.
    pub error: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuCluster {
    pub sphere: [f32; 4],
    /// Offset into `cluster_vertices`, which holds indices into `vertices`.
    pub vertex_offset: u32,
    /// Offset into `cluster_triangles`, one u32 per triangle with three 8-bit local indices.
    pub triangle_offset: u32,
    pub triangle_count: u32,
    pub class: u32,
}

/// Clusters one or more instances can put into the cull lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClusterCost {
    /// Clusters to test.
    pub work: u64,
    /// Visible clusters per size class.
    pub classes: [u64; 4],
}

impl ClusterCost {
    pub fn add(&mut self, o: &Self) {
        self.work += o.work;
        for (t, n) in self.classes.iter_mut().zip(o.classes) {
            *t += n;
        }
    }

    pub fn remove(&mut self, o: &Self) {
        self.work -= o.work;
        for (t, n) in self.classes.iter_mut().zip(o.classes) {
            *t -= n;
        }
    }

    /// An eighth more, so lists that grow do not grow again for each further instance.
    pub fn with_room(&self) -> Self {
        let more = |n: u64| n + n.div_ceil(8);
        Self {
            work: more(self.work),
            classes: self.classes.map(more),
        }
    }
}

/// Everything the renderer uploads.
#[derive(Default)]
pub struct RenderScene {
    /// Per vertex: position xyz as f32 bits, then the octahedral normal as two snorm16.
    pub vertices: Vec<[u32; 4]>,
    pub cluster_vertices: Vec<u32>,
    pub cluster_triangles: Vec<u32>,
    pub clusters: Vec<GpuCluster>,
    pub lods: Vec<GpuLod>,
    pub meshes: Vec<GpuMesh>,
    pub instances: Vec<GpuInstance>,
    pub materials: Vec<Material>,
    /// World-space bounds of all instances: min xyz, max xyz.
    pub bounds: [f32; 6],
}

impl RenderScene {
    /// Upper bound on what drawing one instance of each mesh takes from the cull lists, at any LOD.
    pub fn mesh_costs(&self) -> Vec<ClusterCost> {
        (self.meshes.iter())
            .map(|m| {
                let mut out = ClusterCost::default();
                for lod in self.mesh_lods(m) {
                    // Coarse LODs can have more small clusters than LOD 0.
                    let mut n = [0u64; 4];
                    for c in &self.clusters[lod.cluster_offset as usize..][..lod.cluster_count as usize] {
                        n[c.class as usize] += 1;
                    }
                    out.work = out.work.max(lod.cluster_count as u64);
                    for (o, k) in out.classes.iter_mut().zip(n) {
                        *o = (*o).max(k);
                    }
                }
                out
            })
            .collect()
    }

    fn mesh_lods(&self, m: &GpuMesh) -> impl Iterator<Item = &GpuLod> {
        self.lods[m.lod_offset as usize..][..m.lod_count as usize].iter()
    }
}

/// Octahedral encoding of a unit normal into two snorm16 packed in a u32.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub fn pack_normal(n: [f32; 3]) -> u32 {
    let l1 = n[0].abs() + n[1].abs() + n[2].abs();
    let (mut x, mut y) = if l1 > 0.0 { (n[0] / l1, n[1] / l1) } else { (0.0, 0.0) };
    if n[2] < 0.0 {
        let (ox, oy) = (x, y);
        x = (1.0 - oy.abs()) * ox.signum();
        y = (1.0 - ox.abs()) * oy.signum();
    }
    let q = |v: f32| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16) as u16 as u32;
    q(x) | (q(y) << 16)
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct PrepOptions {
    /// Maximum LOD levels per mesh, including LOD 0.
    pub max_lods: usize,
    /// Each LOD targets this fraction of the previous LOD's triangles.
    pub lod_ratio: f32,
    /// Stop adding LODs below this triangle count.
    pub min_lod_triangles: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for PrepOptions {
    fn default() -> Self {
        Self {
            max_lods: 6,
            lod_ratio: 0.5,
            min_lod_triangles: 8,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn sphere(points: impl Iterator<Item = Vec3> + Clone) -> [f32; 4] {
    let (lo, hi) = points
        .clone()
        .fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), p| {
            (a.min(p), b.max(p))
        });
    let c = (lo + hi) * 0.5;
    let r = points.map(|p| p.distance(c)).fold(0.0f32, f32::max);
    [c.x, c.y, c.z, r]
}

#[cfg(not(target_arch = "wasm32"))]
fn class_of(tris: usize) -> u32 {
    CLASS_TRIS
        .iter()
        .position(|&c| tris as u32 <= c)
        .expect("cluster within 128 triangles") as u32
}

/// Vertex key for welding: position and normal, so hard edges keep split normals.
#[cfg(not(target_arch = "wasm32"))]
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct WeldVertex {
    p: [f32; 3],
    n: [f32; 3],
}

#[cfg(not(target_arch = "wasm32"))]
pub fn build(
    meshes: &[MeshInput],
    instances: &[InstanceInput],
    materials: Vec<Material>,
    opts: &PrepOptions,
) -> RenderScene {
    let mut g = RenderScene {
        materials,
        ..Default::default()
    };
    for mesh in meshes {
        let src: Vec<WeldVertex> = mesh
            .positions
            .iter()
            .zip(mesh.normals)
            .map(|(&p, &n)| WeldVertex { p, n })
            .collect();
        let (count, remap) = meshopt::generate_vertex_remap(&src, Some(mesh.indices));
        let mut welded = vec![WeldVertex::default(); count];
        for (s, &dst) in remap.iter().enumerate() {
            if dst != u32::MAX {
                welded[dst as usize] = src[s];
            }
        }
        let positions: Vec<[f32; 3]> = welded.iter().map(|v| v.p).collect();
        let indices = meshopt::remap_index_buffer(Some(mesh.indices), count, &remap);
        let adapter =
            meshopt::VertexDataAdapter::new(bytemuck::cast_slice(&positions), 12, 0).expect("tightly packed positions");
        let scale = meshopt::simplify_scale(&adapter);

        let mut chain = vec![(meshopt::optimize_vertex_cache(&indices, count), 0.0f32)];
        while chain.len() < opts.max_lods {
            let (prev, prev_err) = chain.last().expect("LOD 0 exists");
            let tris = prev.len() / 3;
            if tris <= opts.min_lod_triangles {
                break;
            }
            let target = ((tris as f32 * opts.lod_ratio) as usize).max(1) * 3;
            let mut err = 0.0f32;
            let next = meshopt::simplify(
                prev,
                &adapter,
                target,
                1.0,
                meshopt::SimplifyOptions::None,
                Some(&mut err),
            );
            // Stop when simplification stalls; the remaining shape needs its triangles.
            if next.is_empty() || next.len() as f32 > prev.len() as f32 * 0.9 {
                break;
            }
            let err = prev_err + err * scale;
            chain.push((next, err));
        }

        let base = g.vertices.len() as u32;
        g.vertices.extend(welded.iter().map(|v| {
            let len = (v.n[0] * v.n[0] + v.n[1] * v.n[1] + v.n[2] * v.n[2]).sqrt().max(1e-12);
            [
                v.p[0].to_bits(),
                v.p[1].to_bits(),
                v.p[2].to_bits(),
                pack_normal(v.n.map(|c| c / len)),
            ]
        }));
        let lod_offset = g.lods.len() as u32;
        for (lod_indices, err) in &chain {
            let meshlets = meshopt::build_meshlets(lod_indices, &adapter, MAX_CLUSTER_VERTS, MAX_CLUSTER_TRIS, 0.0);
            let cluster_offset = g.clusters.len() as u32;
            for m in meshlets.iter() {
                let tri_count = m.triangles.len() / 3;
                let vertex_offset = g.cluster_vertices.len() as u32;
                g.cluster_vertices.extend(m.vertices.iter().map(|v| base + v));
                let triangle_offset = g.cluster_triangles.len() as u32;
                g.cluster_triangles.extend(
                    m.triangles
                        .chunks(3)
                        .map(|t| t[0] as u32 | (t[1] as u32) << 8 | (t[2] as u32) << 16),
                );
                let pts = m.vertices.iter().map(|&v| Vec3::from(positions[v as usize]));
                g.clusters.push(GpuCluster {
                    sphere: sphere(pts),
                    vertex_offset,
                    triangle_offset,
                    triangle_count: tri_count as u32,
                    class: class_of(tri_count),
                });
            }
            g.lods.push(GpuLod {
                cluster_offset,
                cluster_count: g.clusters.len() as u32 - cluster_offset,
                triangle_count: (lod_indices.len() / 3) as u32,
                error: *err,
            });
        }
        g.meshes.push(GpuMesh {
            sphere: sphere(positions.iter().map(|p| Vec3::from(*p))),
            lod_offset,
            lod_count: chain.len() as u32,
            _pad: [0; 2],
        });
    }
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    g.instances = instances
        .iter()
        .map(|i| {
            let s = g.meshes[i.mesh as usize].sphere;
            let c = i.transform.transform_point3(Vec3::new(s[0], s[1], s[2]));
            lo = lo.min(c - s[3]);
            hi = hi.max(c + s[3]);
            let m = i.transform.matrix3;
            let t = i.transform.translation;
            GpuInstance {
                rows: [
                    [m.x_axis.x, m.y_axis.x, m.z_axis.x, t.x],
                    [m.x_axis.y, m.y_axis.y, m.z_axis.y, t.y],
                    [m.x_axis.z, m.y_axis.z, m.z_axis.z, t.z],
                ],
                mesh: i.mesh,
                material: i.material,
                part_lo: i.part_id as u32,
                part_hi: (i.part_id >> 32) as u32,
            }
        })
        .collect();
    if g.instances.is_empty() {
        (lo, hi) = (Vec3::ZERO, Vec3::ZERO);
    }
    g.bounds = [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z];
    g
}

const MAGIC: &[u8; 4] = b"DTR1";
const VERSION: u32 = 1;

impl RenderScene {
    /// Scene file: magic, version, JSON metadata length and bytes, then each array as a u64 byte
    /// length followed by its bytes, in field order. `meta` is opaque to the renderer.
    pub fn to_bytes(&self, meta: &serde_json::Value) -> Vec<u8> {
        let json = serde_json::to_vec(meta).expect("meta serializes");
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);
        let sections: [&[u8]; 9] = [
            bytemuck::cast_slice(&self.vertices),
            bytemuck::cast_slice(&self.cluster_vertices),
            bytemuck::cast_slice(&self.cluster_triangles),
            bytemuck::cast_slice(&self.clusters),
            bytemuck::cast_slice(&self.lods),
            bytemuck::cast_slice(&self.meshes),
            bytemuck::cast_slice(&self.instances),
            bytemuck::cast_slice(&self.materials),
            bytemuck::cast_slice(&self.bounds),
        ];
        for s in sections {
            out.extend_from_slice(&(s.len() as u64).to_le_bytes());
            out.extend_from_slice(s);
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<(serde_json::Value, RenderScene)> {
        use anyhow::{Context, bail, ensure};
        let mut at = 0usize;
        let mut take = |n: usize| -> anyhow::Result<&[u8]> {
            let s = bytes.get(at..at + n).context("scene file truncated")?;
            at += n;
            Ok(s)
        };
        ensure!(take(4)? == MAGIC, "not a render scene file");
        let version = u32::from_le_bytes(take(4)?.try_into()?);
        if version != VERSION {
            bail!("scene file version {version}, expected {VERSION}; re-export it");
        }
        let json_len = u32::from_le_bytes(take(4)?.try_into()?) as usize;
        let meta: serde_json::Value = serde_json::from_slice(take(json_len)?)?;
        let mut section = || -> anyhow::Result<&[u8]> {
            let n = u64::from_le_bytes(take(8)?.try_into()?) as usize;
            take(n)
        };
        // pod_collect_to_vec copies, so the file bytes need no alignment.
        let mut g = RenderScene {
            vertices: bytemuck::pod_collect_to_vec(section()?),
            cluster_vertices: bytemuck::pod_collect_to_vec(section()?),
            cluster_triangles: bytemuck::pod_collect_to_vec(section()?),
            clusters: bytemuck::pod_collect_to_vec(section()?),
            lods: bytemuck::pod_collect_to_vec(section()?),
            meshes: bytemuck::pod_collect_to_vec(section()?),
            instances: bytemuck::pod_collect_to_vec(section()?),
            materials: bytemuck::pod_collect_to_vec(section()?),
            ..Default::default()
        };
        let bounds: Vec<f32> = bytemuck::pod_collect_to_vec(section()?);
        ensure!(bounds.len() == 6, "bounds have {} values", bounds.len());
        g.bounds.copy_from_slice(&bounds);
        Ok((meta, g))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(p: u32) -> [f32; 3] {
        let s = |v: u32| (v as u16 as i16) as f32 / 32767.0;
        let (mut x, mut y) = (s(p & 0xffff), s(p >> 16));
        let z = 1.0 - x.abs() - y.abs();
        if z < 0.0 {
            let (ox, oy) = (x, y);
            x = (1.0 - oy.abs()) * ox.signum();
            y = (1.0 - ox.abs()) * oy.signum();
        }
        let l = (x * x + y * y + z * z).sqrt();
        [x / l, y / l, z / l]
    }

    #[test]
    fn octahedral_normals_round_trip() {
        let dirs = [
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [1.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.577, 0.577, -0.577],
            [-0.3, 0.8, -0.52],
        ];
        for d in dirs {
            let d: [f32; 3] = d;
            let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let n = d.map(|c| c / l);
            let r = unpack(pack_normal(n));
            let dot = n[0] * r[0] + n[1] * r[1] + n[2] * r[2];
            assert!(dot > 0.99999, "{n:?} -> {r:?}");
        }
    }

    #[test]
    fn welding_keeps_hard_edges_and_scene_file_round_trips() {
        // A unit cube with per-face normals: 24 corners, 8 positions.
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut indices = Vec::new();
        for axis in 0..3 {
            for sign in [-1.0f32, 1.0] {
                let mut n = [0.0; 3];
                n[axis] = sign;
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let base = positions.len() as u32;
                for (a, b) in [(-0.5f32, -0.5f32), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
                    let mut p = [0.0; 3];
                    p[axis] = 0.5 * sign;
                    p[u] = a;
                    p[v] = b;
                    positions.push(p);
                    normals.push(n);
                }
                if sign > 0.0 {
                    indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                } else {
                    indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
                }
            }
        }
        let mesh = MeshInput {
            positions: &positions,
            normals: &normals,
            indices: &indices,
        };
        let inst = InstanceInput {
            transform: Affine3A::from_translation(Vec3::new(10.0, 0.0, 0.0)),
            mesh: 0,
            material: 0,
            part_id: 7,
        };
        let g = build(&[mesh], &[inst], vec![Material::galvanized()], &PrepOptions::default());
        // Welding by position alone would leave 8 vertices and smooth the cube's edges.
        assert_eq!(g.vertices.len(), 24);
        assert!((g.bounds[0] - (10.0 - 0.75f32.sqrt())).abs() < 1e-4);
        let bytes = g.to_bytes(&serde_json::json!({"name": "cube"}));
        let (meta, g2) = RenderScene::from_bytes(&bytes).expect("parses");
        assert_eq!(meta["name"], "cube");
        assert_eq!(g2.to_bytes(&meta), bytes);
        assert_eq!(g2.materials.len(), 1);
    }
}

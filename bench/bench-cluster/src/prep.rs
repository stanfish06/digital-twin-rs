//! Converts a generated scene into the GPU layout: welded vertex positions, a LOD chain per mesh,
//! clusters of at most 128 triangles per LOD, and one record per instance.

use bytemuck::{Pod, Zeroable};
use dt_scenegen::{Scene, palette_linear};
use glam::Vec3;

/// Triangle capacity of each cluster size class. Each class gets one indirect draw whose vertex
/// count is 3 x capacity; shorter clusters emit degenerate triangles for the rest.
pub const CLASS_TRIS: [u32; 4] = [16, 32, 64, 128];
const MAX_CLUSTER_VERTS: usize = 128;
const MAX_CLUSTER_TRIS: usize = 128;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuInstance {
    /// Rows of the 3x4 world transform.
    pub rows: [[f32; 4]; 3],
    pub mesh: u32,
    pub color: u32,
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
    /// Offset into `cluster_vertices`, which holds indices into `positions`.
    pub vertex_offset: u32,
    /// Offset into `cluster_triangles`, one u32 per triangle with three 8-bit local indices.
    pub triangle_offset: u32,
    pub triangle_count: u32,
    pub class: u32,
}

/// Indexed draw range of one LOD in `GpuScene::indices`, for the looped draw mode.
#[derive(Clone, Copy, Debug)]
pub struct LodRange {
    pub first_index: u32,
    pub index_count: u32,
    /// Offset of the mesh's first vertex in `positions`; indices are mesh-local.
    pub base_vertex: i32,
}

#[derive(Clone, Debug)]
pub struct PrepOptions {
    /// Maximum LOD levels per mesh, including LOD 0.
    pub max_lods: usize,
    /// Each LOD targets this fraction of the previous LOD's triangles.
    pub lod_ratio: f32,
    /// Stop adding LODs below this triangle count.
    pub min_lod_triangles: usize,
}

impl Default for PrepOptions {
    fn default() -> Self {
        Self {
            max_lods: 6,
            lod_ratio: 0.5,
            min_lod_triangles: 8,
        }
    }
}

#[derive(Default)]
pub struct GpuScene {
    pub positions: Vec<[f32; 4]>,
    pub cluster_vertices: Vec<u32>,
    pub cluster_triangles: Vec<u32>,
    pub clusters: Vec<GpuCluster>,
    pub lods: Vec<GpuLod>,
    pub meshes: Vec<GpuMesh>,
    pub instances: Vec<GpuInstance>,
    pub palette: [[f32; 4]; 16],
    /// Mesh-local triangle indices of every LOD (looped mode).
    pub indices: Vec<u32>,
    /// Draw range of each LOD in `indices`, parallel to `lods`.
    pub lod_ranges: Vec<LodRange>,
}

impl GpuScene {
    /// Clusters of each size class if every instance were drawn at LOD 0. Sizes the output lists.
    /// Upper bound on visible clusters per size class: every instance in view, each at the LOD
    /// with the most clusters of that class. Coarse LODs have smaller clusters than LOD 0.
    pub fn worst_case_per_class(&self) -> [u64; 4] {
        let mut per_mesh = vec![[0u64; 4]; self.meshes.len()];
        for (m, out) in self.meshes.iter().zip(&mut per_mesh) {
            for lod in self.mesh_lods(m) {
                let mut n = [0u64; 4];
                for c in &self.clusters[lod.cluster_offset as usize..][..lod.cluster_count as usize] {
                    n[c.class as usize] += 1;
                }
                for (o, k) in out.iter_mut().zip(n) {
                    *o = (*o).max(k);
                }
            }
        }
        let mut total = [0u64; 4];
        for i in &self.instances {
            for (t, n) in total.iter_mut().zip(per_mesh[i.mesh as usize]) {
                *t += n;
            }
        }
        total
    }

    pub fn worst_case_work(&self) -> u64 {
        let per_mesh: Vec<u64> = self
            .meshes
            .iter()
            .map(|m| self.mesh_lods(m).map(|l| l.cluster_count as u64).max().unwrap_or(0))
            .collect();
        self.instances.iter().map(|i| per_mesh[i.mesh as usize]).sum()
    }

    fn mesh_lods(&self, m: &GpuMesh) -> impl Iterator<Item = &GpuLod> {
        self.lods[m.lod_offset as usize..][..m.lod_count as usize].iter()
    }
}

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

fn class_of(tris: usize) -> u32 {
    CLASS_TRIS
        .iter()
        .position(|&c| tris as u32 <= c)
        .expect("cluster within 128 triangles") as u32
}

pub fn build(scene: &Scene, opts: &PrepOptions) -> GpuScene {
    let mut g = GpuScene::default();
    for (i, p) in g.palette.iter_mut().enumerate() {
        let c = palette_linear(i as u8);
        *p = [c[0], c[1], c[2], 1.0];
    }
    for mesh in &scene.meshes {
        // Weld by position: shading uses face normals, so normal seams need not split vertices.
        let (count, remap) = meshopt::generate_vertex_remap(&mesh.positions, Some(&mesh.indices));
        let mut welded = vec![[0.0f32; 3]; count];
        for (src, &dst) in remap.iter().enumerate() {
            if dst != u32::MAX {
                welded[dst as usize] = mesh.positions[src];
            }
        }
        let indices = meshopt::remap_index_buffer(Some(&mesh.indices), count, &remap);
        let adapter =
            meshopt::VertexDataAdapter::new(bytemuck::cast_slice(&welded), 12, 0).expect("tightly packed positions");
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

        let base = g.positions.len() as u32;
        g.positions.extend(welded.iter().map(|p| [p[0], p[1], p[2], 1.0]));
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
                let pts = m.vertices.iter().map(|&v| Vec3::from(welded[v as usize]));
                g.clusters.push(GpuCluster {
                    sphere: sphere(pts),
                    vertex_offset,
                    triangle_offset,
                    triangle_count: tri_count as u32,
                    class: class_of(tri_count),
                });
            }
            g.lod_ranges.push(LodRange {
                first_index: g.indices.len() as u32,
                index_count: lod_indices.len() as u32,
                base_vertex: base as i32,
            });
            g.indices.extend_from_slice(lod_indices);
            g.lods.push(GpuLod {
                cluster_offset,
                cluster_count: g.clusters.len() as u32 - cluster_offset,
                triangle_count: (lod_indices.len() / 3) as u32,
                error: *err,
            });
        }
        g.meshes.push(GpuMesh {
            sphere: sphere(welded.iter().map(|p| Vec3::from(*p))),
            lod_offset,
            lod_count: chain.len() as u32,
            _pad: [0; 2],
        });
    }
    g.instances = scene
        .instances
        .iter()
        .map(|i| {
            let m = i.transform.matrix3;
            let t = i.transform.translation;
            GpuInstance {
                rows: [
                    [m.x_axis.x, m.y_axis.x, m.z_axis.x, t.x],
                    [m.x_axis.y, m.y_axis.y, m.z_axis.y, t.y],
                    [m.x_axis.z, m.y_axis.z, m.z_axis.z, t.z],
                ],
                mesh: i.mesh,
                color: i.color as u32,
                part_lo: i.part_id as u32,
                part_hi: (i.part_id >> 32) as u32,
            }
        })
        .collect();
    g
}

#[cfg(test)]
mod tests {
    use super::*;
    use dt_scenegen::{FactoryParams, factory};

    #[test]
    fn clusters_cover_every_lod_triangle_and_lods_shrink() {
        let scene = factory(&FactoryParams {
            parts: 5_000,
            ..Default::default()
        });
        let g = build(&scene, &PrepOptions::default());
        assert_eq!(g.meshes.len(), scene.meshes.len());
        for m in &g.meshes {
            let lods = &g.lods[m.lod_offset as usize..][..m.lod_count as usize];
            assert!(
                lods.windows(2)
                    .all(|w| w[1].triangle_count < w[0].triangle_count && w[1].error >= w[0].error)
            );
            let ranges = &g.lod_ranges[m.lod_offset as usize..][..m.lod_count as usize];
            for (lod, r) in lods.iter().zip(ranges) {
                assert_eq!(r.index_count, lod.triangle_count * 3);
                assert_eq!(r.base_vertex, ranges[0].base_vertex);
            }
            // Every LOD indexes into LOD 0's vertices (simplification keeps the welded vertex set).
            let lod0 = &g.indices[ranges[0].first_index as usize..][..ranges[0].index_count as usize];
            let verts = lod0.iter().max().map_or(0, |&i| i + 1);
            for r in ranges {
                let idx = &g.indices[r.first_index as usize..][..r.index_count as usize];
                assert!(idx.iter().all(|&i| i < verts));
            }
            for lod in lods {
                let clusters = &g.clusters[lod.cluster_offset as usize..][..lod.cluster_count as usize];
                let sum: u32 = clusters.iter().map(|c| c.triangle_count).sum();
                assert_eq!(sum, lod.triangle_count);
                for c in clusters {
                    assert!(c.triangle_count <= CLASS_TRIS[c.class as usize]);
                    assert!(c.class == 0 || c.triangle_count > CLASS_TRIS[c.class as usize - 1]);
                }
            }
        }
        // LOD 0 keeps the source triangle count.
        for (src, m) in scene.meshes.iter().zip(&g.meshes) {
            assert_eq!(
                g.lods[m.lod_offset as usize].triangle_count as usize,
                src.triangle_count()
            );
        }
    }
}

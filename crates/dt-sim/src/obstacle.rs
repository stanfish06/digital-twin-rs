//! Obstacle voxelization and exact 3D Euclidean signed-distance field bake.
//!
//! Uses Felzenszwalb & Huttenlocher's separable O(N) squared distance transform so anisotropic
//! voxel sizes `(hx, hy, hz)` still yield exact Euclidean distances in meters. Normals and signed
//! distance pack into `vec4<f32>` for a WebGPU core storage buffer without requiring filterable 3D
//! float textures.

use glam::Vec3;

const INF: f32 = 1e18;

/// Axis-aligned obstacle box in world meters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObstacleBox {
    pub min: Vec3,
    pub max: Vec3,
}

impl ObstacleBox {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self {
            min: min.min(max),
            max: min.max(max),
        }
    }
}

/// Boxes over the cells of a `dims` grid on `[domain_min, domain_max]` whose `points`, each with a
/// weight, add up to at least `min_weight`: scanned surfaces as obstacles for an `ObstacleSdf` with that domain and
/// grid. A scan has no inside, so walls come out one cell thick.
pub fn occupied_cells(
    domain_min: Vec3,
    domain_max: Vec3,
    dims: [u32; 3],
    points: impl Iterator<Item = (Vec3, f32)>,
    min_weight: f32,
) -> Vec<ObstacleBox> {
    let dims = dims.map(|d| d.max(2));
    let cell = (domain_max - domain_min).max(Vec3::splat(1e-3)) / Vec3::from(dims.map(|d| d as f32));
    let mut weights = vec![0f32; dims.iter().map(|d| *d as usize).product()];
    let size = glam::UVec3::from(dims);
    for (p, weight) in points {
        let q = (p - domain_min) / cell;
        // Also false for NaN.
        if !(q.cmpge(Vec3::ZERO).all() && q.cmplt(size.as_vec3()).all()) {
            continue;
        }
        let i = q.as_uvec3();
        weights[((i.z * dims[1] + i.y) * dims[0] + i.x) as usize] += weight;
    }
    // Slightly smaller than the cell, so that rounding cannot reach into the next one.
    let inset = cell * 1e-3;
    weights
        .iter()
        .enumerate()
        .filter(|(_, w)| **w > 0.0 && **w >= min_weight)
        .map(|(i, _)| {
            let i = i as u32;
            let at = glam::UVec3::new(i % dims[0], i / dims[0] % dims[1], i / dims[0] / dims[1]).as_vec3();
            let lo = domain_min + at * cell;
            ObstacleBox::new(lo + inset, lo + cell - inset)
        })
        .collect()
}

/// 3D signed-distance field `(nx, ny, nz, signed_dist_m)` over `[domain_min, domain_max]`.
/// Positive outside obstacles, negative inside.
#[derive(Clone, Debug)]
pub struct ObstacleSdf {
    pub domain_min: Vec3,
    pub domain_max: Vec3,
    pub dims: [u32; 3],
    /// Packed `(nx, ny, nz, dist_m)` in X-fastest order: `x + nx * (y + ny * z)`.
    pub data: Vec<[f32; 4]>,
    pub solid_voxels: u32,
}

impl ObstacleSdf {
    /// Voxelizes `obstacles` into a `dims` grid over `[domain_min, domain_max]` and bakes the
    /// Euclidean signed distance and outward unit normal at every cell center.
    pub fn bake(domain_min: Vec3, domain_max: Vec3, dims: [u32; 3], obstacles: &[ObstacleBox]) -> Self {
        let nx = dims[0].max(2) as usize;
        let ny = dims[1].max(2) as usize;
        let nz = dims[2].max(2) as usize;
        let dims = [nx as u32, ny as u32, nz as u32];
        let total = nx * ny * nz;
        let extent = (domain_max - domain_min).max(Vec3::splat(1e-3));
        let cell = Vec3::new(extent.x / nx as f32, extent.y / ny as f32, extent.z / nz as f32);

        let mut solid = vec![false; total];
        let mut solid_voxels = 0u32;
        for b in obstacles {
            if b.max.x < domain_min.x
                || b.min.x > domain_max.x
                || b.max.y < domain_min.y
                || b.min.y > domain_max.y
                || b.max.z < domain_min.z
                || b.min.z > domain_max.z
            {
                continue;
            }
            let ix0 = (((b.min.x - domain_min.x) / cell.x).floor() as isize).clamp(0, nx as isize - 1) as usize;
            let ix1 = ((((b.max.x - domain_min.x) / cell.x).ceil() as isize) - 1)
                .max(ix0 as isize)
                .clamp(0, nx as isize - 1) as usize;
            let iy0 = (((b.min.y - domain_min.y) / cell.y).floor() as isize).clamp(0, ny as isize - 1) as usize;
            let iy1 = ((((b.max.y - domain_min.y) / cell.y).ceil() as isize) - 1)
                .max(iy0 as isize)
                .clamp(0, ny as isize - 1) as usize;
            let iz0 = (((b.min.z - domain_min.z) / cell.z).floor() as isize).clamp(0, nz as isize - 1) as usize;
            let iz1 = ((((b.max.z - domain_min.z) / cell.z).ceil() as isize) - 1)
                .max(iz0 as isize)
                .clamp(0, nz as isize - 1) as usize;
            for z in iz0..=iz1 {
                for y in iy0..=iy1 {
                    let row = (z * ny + y) * nx;
                    for x in ix0..=ix1 {
                        if !solid[row + x] {
                            solid[row + x] = true;
                            solid_voxels += 1;
                        }
                    }
                }
            }
        }

        let max_dist = extent.length();
        let mut dist = vec![max_dist; total];
        if solid_voxels > 0 && (solid_voxels as usize) < total {
            let mut out_sq = vec![INF; total];
            let mut in_sq = vec![INF; total];
            for i in 0..total {
                if solid[i] {
                    out_sq[i] = 0.0;
                } else {
                    in_sq[i] = 0.0;
                }
            }
            edt_3d(&mut out_sq, nx, ny, nz, cell);
            edt_3d(&mut in_sq, nx, ny, nz, cell);
            // Half-voxel shift places the zero-isosurface on the boundary between solid and air cells.
            let half_cell = 0.5 * cell.min_element();
            for i in 0..total {
                let d_out = out_sq[i].sqrt();
                let d_in = in_sq[i].sqrt();
                dist[i] = if solid[i] {
                    -(d_in - half_cell).max(0.0)
                } else {
                    (d_out - half_cell).max(0.0)
                };
            }
        } else if solid_voxels as usize == total {
            dist.fill(-max_dist);
        }

        let mut data = vec![[0.0f32, 0.0, 1.0, max_dist]; total];
        let at = |x: usize, y: usize, z: usize| dist[(z * ny + y) * nx + x];
        for z in 0..nz {
            let zm = z.saturating_sub(1);
            let zp = (z + 1).min(nz - 1);
            let dz = ((zp - zm) as f32 * cell.z).max(1e-5);
            for y in 0..ny {
                let ym = y.saturating_sub(1);
                let yp = (y + 1).min(ny - 1);
                let dy = ((yp - ym) as f32 * cell.y).max(1e-5);
                let row = (z * ny + y) * nx;
                for x in 0..nx {
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(nx - 1);
                    let dx = ((xp - xm) as f32 * cell.x).max(1e-5);
                    let g = Vec3::new(
                        (at(xp, y, z) - at(xm, y, z)) / dx,
                        (at(x, yp, z) - at(x, ym, z)) / dy,
                        (at(x, y, zp) - at(x, y, zm)) / dz,
                    );
                    let n = if g.length_squared() > 1e-10 {
                        g.normalize()
                    } else {
                        Vec3::Z
                    };
                    data[row + x] = [n.x, n.y, n.z, dist[row + x]];
                }
            }
        }

        Self {
            domain_min,
            domain_max,
            dims,
            data,
            solid_voxels,
        }
    }

    /// Trilinear lookup of `(outward_unit_normal, signed_distance_m)` at world point `p`.
    pub fn sample(&self, p: Vec3) -> (Vec3, f32) {
        let [nx, ny, nz] = self.dims;
        let extent = (self.domain_max - self.domain_min).max(Vec3::splat(1e-3));
        let uvw = ((p - self.domain_min) / extent).clamp(Vec3::ZERO, Vec3::ONE);
        let gx = (uvw.x * nx as f32 - 0.5).clamp(0.0, (nx - 1) as f32);
        let gy = (uvw.y * ny as f32 - 0.5).clamp(0.0, (ny - 1) as f32);
        let gz = (uvw.z * nz as f32 - 0.5).clamp(0.0, (nz - 1) as f32);
        let x0 = gx.floor() as u32;
        let y0 = gy.floor() as u32;
        let z0 = gz.floor() as u32;
        let x1 = (x0 + 1).min(nx - 1);
        let y1 = (y0 + 1).min(ny - 1);
        let z1 = (z0 + 1).min(nz - 1);
        let fx = gx - x0 as f32;
        let fy = gy - y0 as f32;
        let fz = gz - z0 as f32;

        let load = |x: u32, y: u32, z: u32| -> glam::Vec4 {
            let idx = ((z * ny + y) * nx + x) as usize;
            glam::Vec4::from_array(self.data[idx])
        };
        let c000 = load(x0, y0, z0);
        let c100 = load(x1, y0, z0);
        let c010 = load(x0, y1, z0);
        let c110 = load(x1, y1, z0);
        let c001 = load(x0, y0, z1);
        let c101 = load(x1, y0, z1);
        let c011 = load(x0, y1, z1);
        let c111 = load(x1, y1, z1);

        let c00 = c000.lerp(c100, fx);
        let c10 = c010.lerp(c110, fx);
        let c01 = c001.lerp(c101, fx);
        let c11 = c011.lerp(c111, fx);
        let c0 = c00.lerp(c10, fy);
        let c1 = c01.lerp(c11, fy);
        let c = c0.lerp(c1, fz);
        let n = c.truncate();
        let n = if n.length_squared() > 1e-8 {
            n.normalize()
        } else {
            Vec3::Z
        };
        (n, c.w)
    }
}

/// 1D squared Euclidean distance transform with physical spacing `h`.
fn edt_1d(f: &[f32], out: &mut [f32], h: f32, v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    let h2 = h * h;
    let mut k: isize = -1;
    for (q, &fq) in f.iter().enumerate() {
        if fq >= INF * 0.5 {
            continue;
        }
        let qf = q as f32;
        loop {
            if k < 0 {
                k = 0;
                v[0] = q;
                z[0] = f32::NEG_INFINITY;
                z[1] = f32::INFINITY;
                break;
            }
            let vk = v[k as usize];
            let vkf = vk as f32;
            let s = ((fq - f[vk]) / h2 + (qf * qf - vkf * vkf)) / (2.0 * (qf - vkf));
            if s <= z[k as usize] {
                k -= 1;
            } else {
                k += 1;
                v[k as usize] = q;
                z[k as usize] = s;
                z[k as usize + 1] = f32::INFINITY;
                break;
            }
        }
    }
    if k < 0 {
        out.fill(INF);
        return;
    }
    let mut ki = 0usize;
    for (q, slot) in out.iter_mut().enumerate().take(n) {
        let qf = q as f32;
        while z[ki + 1] < qf {
            ki += 1;
        }
        let dq = (qf - v[ki] as f32) * h;
        *slot = dq * dq + f[v[ki]];
    }
}

fn edt_3d(grid: &mut [f32], nx: usize, ny: usize, nz: usize, cell: Vec3) {
    let max_n = nx.max(ny).max(nz);
    let mut line = vec![0.0f32; max_n];
    let mut out = vec![0.0f32; max_n];
    let mut v = vec![0usize; max_n];
    let mut z = vec![0.0f32; max_n + 1];

    // Pass 1: X
    for iz in 0..nz {
        for iy in 0..ny {
            let base = (iz * ny + iy) * nx;
            line[..nx].copy_from_slice(&grid[base..base + nx]);
            edt_1d(&line[..nx], &mut out[..nx], cell.x, &mut v, &mut z);
            grid[base..base + nx].copy_from_slice(&out[..nx]);
        }
    }
    // Pass 2: Y
    for iz in 0..nz {
        for ix in 0..nx {
            for iy in 0..ny {
                line[iy] = grid[(iz * ny + iy) * nx + ix];
            }
            edt_1d(&line[..ny], &mut out[..ny], cell.y, &mut v, &mut z);
            for iy in 0..ny {
                grid[(iz * ny + iy) * nx + ix] = out[iy];
            }
        }
    }
    // Pass 3: Z
    for iy in 0..ny {
        for ix in 0..nx {
            for iz in 0..nz {
                line[iz] = grid[(iz * ny + iy) * nx + ix];
            }
            edt_1d(&line[..nz], &mut out[..nz], cell.z, &mut v, &mut z);
            for iz in 0..nz {
                grid[(iz * ny + iy) * nx + ix] = out[iz];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanned_wall_blocks_and_strays_do_not() {
        let (lo, hi, dims) = (Vec3::ZERO, Vec3::splat(10.0), [20, 20, 20]);
        // A wall at x = 5.2, sampled every 5 cm, one stray point and points outside the domain.
        let wall = (0..200).flat_map(|i| (0..200).map(move |j| Vec3::new(5.2, i as f32 * 0.05, j as f32 * 0.05)));
        let points = wall.chain([
            Vec3::new(2.2, 5.0, 5.0),
            Vec3::splat(-0.1),
            Vec3::splat(10.0),
            Vec3::splat(f32::NAN),
        ]);
        let boxes = occupied_cells(lo, hi, dims, points.map(|p| (p, 1.0)), 5.0);
        assert_eq!(boxes.len(), 400);
        let sdf = ObstacleSdf::bake(lo, hi, dims, &boxes);
        // One cell thick: no box reaches into its neighbours.
        assert_eq!(sdf.solid_voxels, 400);
        assert!(sdf.sample(Vec3::new(5.25, 5.0, 5.0)).1 < 0.0);
        let (n, d) = sdf.sample(Vec3::new(2.25, 5.0, 5.0));
        assert!(d > 2.0 && n.x < -0.95, "{d} {n}");
    }

    #[test]
    fn obstacle_sdf_exact_distances_and_normals() {
        let domain_min = Vec3::new(0.0, 0.0, 0.0);
        let domain_max = Vec3::new(10.0, 10.0, 10.0);
        let box_obs = ObstacleBox::new(Vec3::new(4.0, 4.0, 4.0), Vec3::new(6.0, 6.0, 6.0));
        let sdf = ObstacleSdf::bake(domain_min, domain_max, [20, 20, 20], &[box_obs]);
        assert!(sdf.solid_voxels > 0);

        // Center of box is strictly negative.
        let (_, d_in) = sdf.sample(Vec3::new(5.0, 5.0, 5.0));
        assert!(d_in < -0.4, "expected negative inside distance, got {d_in}");

        // Point 2 m past +X face (x = 8, y = 5, z = 5): distance ~2 m, normal ~+X.
        let (n_px, d_px) = sdf.sample(Vec3::new(8.0, 5.0, 5.0));
        assert!((d_px - 2.0).abs() < 0.35, "expected ~2.0 m, got {d_px}");
        assert!(n_px.x > 0.95, "expected +X normal, got {n_px:?}");

        // Point 2 m past +Z face (x = 5, y = 5, z = 8): normal ~+Z.
        let (n_pz, d_pz) = sdf.sample(Vec3::new(5.0, 5.0, 8.0));
        assert!((d_pz - 2.0).abs() < 0.35, "expected ~2.0 m, got {d_pz}");
        assert!(n_pz.z > 0.95, "expected +Z normal, got {n_pz:?}");
    }
}

//! Fits one oriented disk to each point of a cloud, one tile at a time.
//!
//! The `NEIGHBOURS` nearest points give a plane (their covariance's smallest axis is the normal)
//! and a local point spacing. The disk lies in that plane and is as large as the spacing asks
//! for, so dense and sparse parts of a scan both close into a surface.

use crate::knn::KdTree;
use crate::scan::{CHUNK_DISKS, Disk, quantized_normal, tangent_basis};
use crate::tree::Built;
use bytemuck::{Pod, Zeroable};
use glam::{DMat3, DVec3, Vec2, Vec3};
use rayon::prelude::*;

const NEIGHBOURS: usize = 16;
/// Longest over shortest radius. At edges and along cables the neighbours form a strip and the disk
/// follows it; uncapped, a disk on a single scan line would become a sliver.
const MAX_ANISOTROPY: f32 = 2.0;
/// A point whose spacing is this many times its neighbours' median spacing is noise in the air.
/// Compared with neighbours and not the whole scan, since spacing grows with scanner distance.
const OUTLIER: f32 = 4.0;
/// Neighbours that give the spacing of a point in a cluster smaller than `NEIGHBOURS`.
const FEW: usize = 6;
/// Largest disk over the scan's median disk. Beyond it the points are too far apart to tell a
/// surface from separate returns, and they stay separate dots.
const MAX_SIZE: f32 = 8.0;

#[derive(Clone, Copy, Debug)]
pub struct FitOptions {
    /// Keeps at most one point per cube of this edge, in source units; 0 keeps all.
    pub spacing: f64,
    /// Upper limit on kept points: the spacing grows until the cloud fits.
    pub max_disks: u64,
    /// Disk standard deviation over local point spacing.
    pub overlap: f32,
}

impl Default for FitOptions {
    fn default() -> Self {
        Self {
            spacing: 0.0,
            max_disks: u64::MAX,
            overlap: 0.6,
        }
    }
}

/// A point on its way to a disk. Tiles on disk hold these.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Point {
    /// Relative to the scan's origin.
    pub at: [f32; 3],
    /// Index in the source file.
    pub source: u32,
    pub rgb: [u8; 3],
    pub class: u8,
    /// Scaled to 0 to 255.
    pub intensity: u32,
}

/// What the tiles of a scan share.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// Box that the order of the points is computed in, relative to the origin.
    pub lo: DVec3,
    pub extent: f64,
    /// Median disk radius, when known before the fit.
    pub median_radius: Option<f32>,
}

/// Smallest cell edge: keeps a cloud without extent from dividing by zero.
const MIN_CELL: f64 = 1e-9;

/// Cubic cells along a Z-order curve. Points outside the box count to its border cells.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    lo: DVec3,
    cell: f64,
    top: DVec3,
}

impl Grid {
    /// Cells of at least `spacing`, or as fine as the keys allow.
    pub fn new(shape: &Shape, spacing: f64) -> Self {
        let last = ((1u64 << 21) - 1) as f64;
        let cell = (shape.extent / last).max(spacing).max(MIN_CELL);
        Self {
            lo: shape.lo,
            cell,
            top: DVec3::splat((shape.extent / cell).min(last)),
        }
    }

    pub fn key(&self, p: Vec3) -> u64 {
        let q = ((p.as_dvec3() - self.lo) / self.cell)
            .clamp(DVec3::ZERO, self.top)
            .as_u64vec3();
        spread(q.x) | spread(q.y) << 1 | spread(q.z) << 2
    }
}

/// Spreads the low 21 bits of `v` to every third bit.
fn spread(v: u64) -> u64 {
    let mut x = v & 0x1f_ffff;
    x = (x | x << 32) & 0x001f_0000_0000_ffff;
    x = (x | x << 16) & 0x001f_0000_ff00_00ff;
    x = (x | x << 8) & 0x100f_00f0_0f00_f00f;
    x = (x | x << 4) & 0x10c3_0c30_c30c_30c3;
    (x | x << 2) & 0x1249_2492_4924_9249
}

/// (Morton key, point index) in key order, with one point per cell when `spacing` > 0. The kept point
/// is the first in the file, so results do not depend on thread timing.
fn sorted_cells(at: &[Vec3], shape: &Shape, spacing: f64) -> Vec<(u64, u32)> {
    let grid = Grid::new(shape, spacing);
    let mut keys: Vec<(u64, u32)> = at
        .par_iter()
        .zip(0u32..at.len() as u32)
        .map(|(p, i)| (grid.key(*p), i))
        .collect();
    keys.par_sort_unstable();
    if spacing > 0.0 {
        keys.dedup_by_key(|k| k.0);
    }
    keys
}

/// The finest thinning that leaves at most `limit` points, to within 10% of the limit, and its
/// spacing.
fn thin(at: &[Vec3], shape: &Shape, spacing: f64, limit: usize) -> (Vec<(u64, u32)>, f64) {
    const STEPS: usize = 12;
    let cells = sorted_cells(at, shape, spacing);
    if cells.len() <= limit {
        return (cells, spacing);
    }
    let goal = 0.95 * limit as f64;
    // Too fine so far, and coarse enough so far.
    let (mut fine, mut coarse) = (spacing, f64::INFINITY);
    let mut best = Vec::new();
    let mut s = (shape.extent / goal.sqrt()).max(spacing * 1.05).max(MIN_CELL);
    for step in 0.. {
        let cells = sorted_cells(at, shape, s);
        let n = cells.len();
        if n > limit {
            fine = s;
        } else {
            (coarse, best) = (s, cells);
            if n as f64 >= 0.9 * limit as f64 || step >= STEPS {
                break;
            }
        }
        // Surfaces: the point count falls with the square of the spacing.
        let guess = s * (n as f64 / goal).sqrt();
        s = if guess > fine && guess < coarse {
            guess
        } else if coarse.is_finite() {
            0.5 * (fine + coarse)
        } else {
            2.0 * s
        };
    }
    (best, coarse)
}

/// Eigenvalues (largest first) and eigenvectors of a symmetric matrix, by Jacobi rotations.
fn eigen(mut m: DMat3) -> ([f64; 3], [DVec3; 3]) {
    let mut v = DMat3::IDENTITY;
    for _ in 0..12 {
        let off = m.col(1)[0].abs() + m.col(2)[0].abs() + m.col(2)[1].abs();
        if off <= 1e-14 * (m.col(0)[0].abs() + m.col(1)[1].abs() + m.col(2)[2].abs()) {
            break;
        }
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            let a = m.col(q)[p];
            if a == 0.0 {
                continue;
            }
            let theta = (m.col(q)[q] - m.col(p)[p]) / (2.0 * a);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            let mut g = DMat3::IDENTITY;
            g.col_mut(p)[p] = c;
            g.col_mut(q)[q] = c;
            g.col_mut(q)[p] = s;
            g.col_mut(p)[q] = -s;
            m = g.transpose() * m * g;
            v *= g;
        }
    }
    let mut order = [0, 1, 2];
    order.sort_by(|a, b| m.col(*b)[*b].total_cmp(&m.col(*a)[*a]));
    (order.map(|i| m.col(i)[i].max(0.0)), order.map(|i| v.col(i)))
}

/// Plane, long axis and local spacing at one point.
#[derive(Clone, Copy)]
struct Frame {
    normal: Vec3,
    long: Vec3,
    aspect: f32,
    spacing: f32,
    near: [u32; NEIGHBOURS],
    len: u8,
}

fn frame(tree: &KdTree, pts: &[Vec3], p: Vec3) -> Frame {
    let nn = tree.nearest::<NEIGHBOURS>(p);
    let near = &nn.index[..nn.len];
    let mean = near.iter().map(|i| (pts[*i as usize] - p).as_dvec3()).sum::<DVec3>() / nn.len as f64;
    let mut cov = DMat3::ZERO;
    for i in near {
        let d = (pts[*i as usize] - p).as_dvec3() - mean;
        cov += DMat3::from_cols(d * d.x, d * d.y, d * d.z);
    }
    let (val, vec) = eigen(cov);
    // The first neighbour is the point itself: len points cover a disk of the farthest one's
    // distance, so each has pi d^2 / len of the surface, a square of this edge.
    let spacing = |k: usize| (nn.dist2[k - 1] * std::f32::consts::PI / k as f32).sqrt();
    // In a small cluster the last neighbours lie on other objects: the first ones count.
    let (all, few) = (spacing(nn.len), spacing(nn.len.min(FEW)));
    Frame {
        normal: vec[2].as_vec3().normalize_or(Vec3::Z),
        long: vec[0].as_vec3().normalize_or(Vec3::X),
        aspect: ((val[0] / val[1].max(1e-18)).sqrt() as f32).clamp(1.0, MAX_ANISOTROPY),
        spacing: if all > 2.0 * few && few > 0.0 { few } else { all },
        near: nn.index,
        len: nn.len as u8,
    }
}

pub fn median(v: &mut [f32]) -> f32 {
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// Point spacing around each of `points`.
pub fn spacings(points: &[Vec3]) -> Vec<f32> {
    let tree = KdTree::new(points);
    points.par_iter().map(|p| frame(&tree, points, *p).spacing).collect()
}

/// Disks for the points of one tile, in chunks, and the median radius. `halo` holds the points of
/// other tiles close to this one: they shape the disks at its border and get none here. At most
/// `limit` points are kept.
pub fn fit_tile(
    points: &[Point],
    halo: &[Vec3],
    shape: &Shape,
    options: &FitOptions,
    limit: usize,
) -> (Vec<Built>, f32) {
    let at: Vec<Vec3> = points.iter().map(|p| Vec3::from(p.at)).collect();
    let (cells, spacing) = thin(&at, shape, options.spacing.max(0.0), limit.max(1));
    let own = cells.len();
    let mut pts: Vec<Vec3> = cells.iter().map(|(_, i)| at[*i as usize]).collect();
    drop(at);
    pts.extend(
        sorted_cells(halo, shape, spacing)
            .iter()
            .map(|(_, i)| halo[*i as usize]),
    );

    let tree = KdTree::new(&pts);
    let frames: Vec<Frame> = pts.par_iter().map(|p| frame(&tree, &pts, *p)).collect();
    let kept: Vec<u32> = (0..own as u32)
        .into_par_iter()
        .filter(|i| {
            let f = &frames[*i as usize];
            let mut s = f.near.map(|j| frames[j as usize].spacing);
            f.spacing <= OUTLIER * median(&mut s[..f.len as usize]).max(1e-9)
        })
        .collect();
    if kept.is_empty() {
        return (Vec::new(), 0.0);
    }
    let median_radius = shape.median_radius.unwrap_or_else(|| {
        let mut spacings: Vec<f32> = kept.iter().map(|k| frames[*k as usize].spacing).collect();
        median(&mut spacings) * options.overlap
    });

    let disk = |k: u32| -> (Disk, u32) {
        let (f, p) = (&frames[k as usize], &points[cells[k as usize].1 as usize]);
        let normal = quantized_normal(f.normal);
        let (t, b) = tangent_basis(normal);
        let long = f.long;
        let r = (f.spacing * options.overlap).min(MAX_SIZE * median_radius);
        let stretch = f.aspect.sqrt();
        (
            Disk {
                position: pts[k as usize],
                normal,
                angle: long.dot(b).atan2(long.dot(t)),
                radius: Vec2::new(r * stretch, r / stretch),
                rgb: p.rgb,
                intensity: p.intensity as u8,
                class: p.class,
            },
            p.source,
        )
    };
    let leaves = kept
        .par_chunks(CHUNK_DISKS)
        .map(|run| Built::new(&run.iter().map(|k| disk(*k)).collect::<Vec<_>>(), 0.0))
        .collect();
    (leaves, median_radius)
}

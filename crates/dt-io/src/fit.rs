//! Fits one oriented disk to each point of a cloud.
//!
//! The `NEIGHBOURS` nearest points give a plane (their covariance's smallest axis is the normal)
//! and a local point spacing. The disk lies in that plane and is as large as the spacing asks
//! for, so dense and sparse parts of a scan both close into a surface.

use crate::PointCloud;
use crate::knn::KdTree;
use crate::scan::{CHUNK_DISKS, Disk, LEVELS, PackedDisk, Scan, ScanChunk, ScanMeta, quantized_normal, tangent_basis};
use anyhow::{Result, ensure};
use glam::{DMat3, DVec3, Vec2, Vec3};
use rayon::prelude::*;
use std::collections::HashSet;

const NEIGHBOURS: usize = 16;
/// Longest over shortest radius. At edges and along cables the neighbours form a strip and the disk
/// follows it; uncapped, a disk on a single scan line would become a sliver.
const MAX_ANISOTROPY: f32 = 2.0;
/// A point whose spacing is this many times its neighbours' median spacing is noise in the air.
/// Compared with neighbours and not the whole scan, since spacing grows with scanner distance.
const OUTLIER: f32 = 4.0;
/// Neighbours that give the spacing of a point in a cluster smaller than `NEIGHBOURS`.
const FEW: usize = 6;
/// The box that point order is computed in reaches this many times the width of the middle 98% of
/// the points, on each axis. A stray return kilometers away would otherwise stretch it.
const BOX: f64 = 64.0;
/// Largest disk over the scan's median disk. Beyond it the points are too far apart to tell a
/// surface from separate returns, and they stay separate dots.
const MAX_SIZE: f32 = 8.0;

#[derive(Clone, Copy, Debug)]
pub struct FitOptions {
    /// Keeps at most one point per cube of this edge, in source units; 0 keeps all.
    pub spacing: f64,
    /// Upper limit on disks: the spacing grows until the cloud fits.
    pub max_disks: usize,
    /// Disk standard deviation over local point spacing.
    pub overlap: f32,
}

impl Default for FitOptions {
    fn default() -> Self {
        Self {
            spacing: 0.0,
            max_disks: 20_000_000,
            overlap: 0.6,
        }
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

/// Smallest cell edge: keeps a cloud without extent from dividing by zero.
const MIN_CELL: f64 = 1e-9;

/// (Morton key, point index) in key order, with one point per cell when `spacing` > 0. Points
/// outside the box at `lo` count to its border cells. The kept point is the first in the file, so
/// results do not depend on thread timing.
fn sorted_cells(local: &[Vec3], lo: DVec3, extent: f64, spacing: f64) -> Vec<(u64, u32)> {
    let last = ((1u64 << 21) - 1) as f64;
    let cell = (extent / last).max(spacing).max(MIN_CELL);
    let mut keys: Vec<(u64, u32)> = local
        .par_iter()
        .zip(0u32..local.len() as u32)
        .map(|(p, i)| {
            let q = ((p.as_dvec3() - lo) / cell)
                .clamp(DVec3::ZERO, DVec3::splat((extent / cell).min(last)))
                .as_u64vec3();
            (spread(q.x) | spread(q.y) << 1 | spread(q.z) << 2, i)
        })
        .collect();
    keys.par_sort_unstable();
    if spacing > 0.0 {
        keys.dedup_by_key(|k| k.0);
    }
    keys
}

/// The finest thinning that leaves at most `limit` points, to within 10% of the limit.
fn thin(local: &[Vec3], lo: DVec3, extent: f64, spacing: f64, limit: usize) -> Vec<(u64, u32)> {
    const STEPS: usize = 12;
    let cells = sorted_cells(local, lo, extent, spacing);
    if cells.len() <= limit {
        return cells;
    }
    let goal = 0.95 * limit as f64;
    // Too fine so far, and coarse enough so far.
    let (mut fine, mut coarse) = (spacing, f64::INFINITY);
    let mut best = Vec::new();
    let mut s = (extent / goal.sqrt()).max(spacing * 1.05).max(MIN_CELL);
    for step in 0.. {
        let cells = sorted_cells(local, lo, extent, s);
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
    best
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

fn median(v: &mut [f32]) -> f32 {
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// Coarse to fine order of the points in a cube of edge `size` at `lo`, and the length of the prefix
/// that fills each level (see `ScanChunk`). Dense spots thin out first and sparse ones keep their
/// points, which a random subset would not do.
fn progressive(points: &[Vec3], lo: Vec3, size: f32) -> (Vec<usize>, [u16; LEVELS]) {
    // Bit-reversed index into the Morton-sorted run: neighbours in the file are not neighbours here,
    // so that the pick within a cell follows no scan line.
    let bits = CHUNK_DISKS.trailing_zeros();
    let mut rest: Vec<usize> = (0..CHUNK_DISKS as u32)
        .map(|i| (i.reverse_bits() >> (32 - bits)) as usize)
        .filter(|i| *i < points.len())
        .collect();
    let mut order = Vec::with_capacity(points.len());
    let mut levels = [0; LEVELS];
    let mut filled = HashSet::with_capacity(points.len());
    for (l, end) in levels.iter_mut().enumerate() {
        let cells = (1u32 << l) as f32;
        let cell = |i: usize| {
            ((points[i] - lo) / size * cells)
                .min(Vec3::splat(cells - 1.0))
                .as_uvec3()
        };
        filled.clear();
        filled.extend(order.iter().map(|i| cell(*i)));
        rest.retain(|i| {
            let new = filled.insert(cell(*i));
            if new {
                order.push(*i);
            }
            !new
        });
        *end = order.len() as u16;
    }
    order.extend(rest);
    (order, levels)
}

/// 1st, 50th and 99th percentile of the finite positions on each axis, from up to a million points.
fn percentiles(positions: &[[f64; 3]]) -> [DVec3; 3] {
    let mut out = [DVec3::ZERO; 3];
    let finite = |p: &&[f64; 3]| p.iter().all(|v| v.is_finite());
    let step = (positions.iter().filter(finite).count() / 1_000_000).max(1);
    for axis in 0..3 {
        let mut v: Vec<f64> = positions.iter().filter(finite).step_by(step).map(|p| p[axis]).collect();
        v.sort_unstable_by(f64::total_cmp);
        for (o, q) in out.iter_mut().zip([0.01, 0.5, 0.99]) {
            o[axis] = v[((v.len() - 1) as f64 * q) as usize];
        }
    }
    out
}

/// 1st and 99th percentile, so a few mirror-like returns do not darken everything else.
fn intensity_range(v: &[f32]) -> [f32; 2] {
    let step = (v.len() / 1_000_000).max(1);
    let mut s: Vec<f32> = v.iter().copied().step_by(step).filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return [0.0, 1.0];
    }
    s.sort_unstable_by(f32::total_cmp);
    let at = |q: f32| s[((s.len() - 1) as f32 * q) as usize];
    let (lo, hi) = (at(0.01), at(0.99));
    if hi > lo { [lo, hi] } else { [lo, lo + 1.0] }
}

pub fn fit(cloud: &PointCloud, name: &str, options: &FitOptions) -> Result<Scan> {
    let finite = |p: &&[f64; 3]| p.iter().all(|v| v.is_finite());
    let (lo, hi) = cloud
        .positions
        .iter()
        .filter(finite)
        .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(DVec3::from(*p)), hi.max(DVec3::from(*p)))
        });
    ensure!(lo.is_finite() && hi.is_finite(), "{name} has no finite points");
    // The origin lies amid the points and not at their minimum: one stray return at (0, 0, 0) of a
    // georeferenced scan would put it so far away that f32 positions step by half a meter.
    let [q01, middle, q99] = percentiles(&cloud.positions);
    let origin = middle.floor();
    let reach = BOX * (q99 - q01).max_element();
    let (lo, hi) = if reach > 0.0 {
        (lo.max(middle - reach), hi.min(middle + reach))
    } else {
        (lo, hi)
    };
    let index: Vec<u32> = (0..cloud.positions.len() as u32)
        .filter(|i| cloud.positions[*i as usize].iter().all(|v| v.is_finite()))
        .collect();
    let local: Vec<Vec3> = index
        .iter()
        .map(|i| (DVec3::from(cloud.positions[*i as usize]) - origin).as_vec3())
        .collect();
    let cells = thin(
        &local,
        lo - origin,
        (hi - lo).max_element(),
        options.spacing.max(0.0),
        options.max_disks.max(1),
    );
    let pts: Vec<Vec3> = cells.iter().map(|(_, i)| local[*i as usize]).collect();
    ensure!(
        pts.len() >= 3,
        "{name} has {} distinct points, too few for a surface",
        pts.len()
    );

    let tree = KdTree::new(&pts);
    let frames: Vec<Frame> = pts.par_iter().map(|p| frame(&tree, &pts, *p)).collect();
    let kept: Vec<u32> = (0..pts.len() as u32)
        .into_par_iter()
        .filter(|i| {
            let f = &frames[*i as usize];
            let mut s = f.near.map(|j| frames[j as usize].spacing);
            f.spacing <= OUTLIER * median(&mut s[..f.len as usize]).max(1e-9)
        })
        .collect();

    ensure!(!kept.is_empty(), "{name}: every point was an outlier");
    let mut spacings: Vec<f32> = kept.iter().map(|k| frames[*k as usize].spacing).collect();
    let median_radius = median(&mut spacings) * options.overlap;

    let range = intensity_range(&cloud.intensity);
    let disk = |k: u32| -> (Disk, u32) {
        let (f, src) = (&frames[k as usize], index[cells[k as usize].1 as usize]);
        let normal = quantized_normal(f.normal);
        let (t, b) = tangent_basis(normal);
        let long = f.long;
        let r = (f.spacing * options.overlap).min(MAX_SIZE * median_radius);
        let stretch = f.aspect.sqrt();
        let i = src as usize;
        (
            Disk {
                position: pts[k as usize],
                normal,
                angle: long.dot(b).atan2(long.dot(t)),
                radius: Vec2::new(r * stretch, r / stretch),
                rgb: cloud.rgb.get(i).copied().unwrap_or([255; 3]),
                intensity: cloud.intensity.get(i).map_or(255, |v| {
                    ((v - range[0]) / (range[1] - range[0]) * 255.0).clamp(0.0, 255.0) as u8
                }),
                class: cloud.class.get(i).copied().unwrap_or(0),
            },
            src,
        )
    };
    type Fitted = (ScanChunk, Vec<PackedDisk>, Vec<u32>, Vec3, Vec3);
    let fitted: Vec<Fitted> = kept
        .par_chunks(CHUNK_DISKS)
        .map(|run| {
            let points: Vec<Vec3> = run.iter().map(|k| pts[*k as usize]).collect();
            let (lo, hi) = points
                .iter()
                .fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
            let size = (hi - lo).max_element().max(1e-6);
            let (order, levels) = progressive(&points, lo, size);
            let disks: Vec<(Disk, u32)> = order.iter().map(|i| disk(run[*i])).collect();
            let chunk = ScanChunk {
                origin: lo.to_array(),
                size,
                count: run.len() as u32,
                radius: disks.iter().map(|(d, _)| d.radius.x).fold(0.0, f32::max),
                levels,
            };
            let packed = disks.iter().map(|(d, _)| PackedDisk::pack(d, &chunk)).collect();
            (chunk, packed, disks.iter().map(|d| d.1).collect(), lo, hi)
        })
        .collect();

    let mut scan = Scan {
        meta: ScanMeta {
            source: name.into(),
            origin: origin.to_array(),
            min: [0.0; 3],
            max: [0.0; 3],
            source_points: cloud.positions.len() as u64,
            has_rgb: !cloud.rgb.is_empty(),
            has_intensity: !cloud.intensity.is_empty(),
            has_class: !cloud.class.is_empty(),
            intensity_range: range,
            median_radius,
        },
        chunks: Vec::with_capacity(fitted.len()),
        disks: Vec::with_capacity(kept.len()),
        source_index: Vec::with_capacity(kept.len()),
    };
    let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
    for (chunk, disks, source, a, b) in fitted {
        scan.chunks.push(chunk);
        scan.disks.extend(disks);
        scan.source_index.extend(source);
        (lo, hi) = (lo.min(a), hi.max(b));
    }
    scan.meta.min = lo.to_array();
    scan.meta.max = hi.to_array();
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic values in [0, 1).
    fn noise(seed: u32) -> impl FnMut() -> f64 {
        let mut s = seed;
        move || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f64 / (1u32 << 24) as f64
        }
    }

    fn cloud(positions: Vec<[f64; 3]>) -> PointCloud {
        PointCloud {
            positions,
            ..Default::default()
        }
    }

    #[test]
    fn sphere_disks_face_outwards_and_cover_it() {
        // Fibonacci sphere of radius 2 m, 20 000 points, far from the coordinate origin.
        let n = 20_000;
        let center = DVec3::new(494_000.0, 4_877_000.0, 130.0);
        let dir = |i: usize| {
            let z = 1.0 - (2 * i + 1) as f64 / n as f64;
            let a = i as f64 * 2.399_963_229_728_653;
            DVec3::new((1.0 - z * z).sqrt() * a.cos(), (1.0 - z * z).sqrt() * a.sin(), z)
        };
        let scan = fit(
            &cloud((0..n).map(|i| (center + dir(i) * 2.0).to_array()).collect()),
            "sphere",
            &FitOptions::default(),
        )
        .unwrap();
        assert_eq!(scan.disks.len(), n);
        assert_eq!(scan.chunks.len(), n.div_ceil(CHUNK_DISKS));
        // One point per 4 pi r^2 / n of surface.
        let spacing = (4.0 * std::f64::consts::PI * 4.0 / n as f64).sqrt() as f32;
        let mut seen = vec![false; n];
        for i in 0..n {
            let src = scan.source_index[i] as usize;
            assert!(!std::mem::replace(&mut seen[src], true), "each point once");
            let p = DVec3::from(scan.source_position(i).unwrap());
            assert!(
                (p - center - dir(src) * 2.0).length() < 1e-3,
                "georeferenced position kept"
            );
            let d = scan.disk(i).unwrap();
            assert!(d.normal.as_dvec3().dot(dir(src)).abs() > 3f64.to_radians().cos());
            let r = (d.radius.x * d.radius.y).sqrt();
            assert!(
                (r / (0.6 * spacing) - 1.0).abs() < 0.25,
                "radius {r}, spacing {spacing}"
            );
        }
    }

    #[test]
    fn disks_follow_a_narrow_strip() {
        // A tilted strip 2 m long and three points wide, 10 mm apart: neighbours lie along it.
        let q = glam::DQuat::from_rotation_y(0.7) * glam::DQuat::from_rotation_z(0.4);
        let pts = (0..3)
            .flat_map(|j| (0..200).map(move |i| DVec3::new(i as f64 * 0.01, j as f64 * 0.01, 0.0)))
            .map(|p| (q * p).to_array())
            .collect();
        let scan = fit(&cloud(pts), "strip", &FitOptions::default()).unwrap();
        let (n, along) = ((q * DVec3::Z).as_vec3(), (q * DVec3::X).as_vec3());
        for i in 0..scan.disks.len() {
            let d = scan.disk(i).unwrap();
            assert!(d.normal.dot(n).abs() > 0.999, "disk {i} leaves the plane");
            let (t, b) = tangent_basis(d.normal);
            let long = t * d.angle.cos() + b * d.angle.sin();
            assert!(long.dot(along).abs() > 0.99, "disk {i} lies across the strip");
            let aspect = d.radius.x / d.radius.y;
            assert!((1.5..=MAX_ANISOTROPY * 1.1).contains(&aspect), "aspect {aspect}");
        }
    }

    #[test]
    fn noise_in_the_air_goes_and_sparse_surfaces_stay() {
        let mut r = noise(3);
        // A dense floor and, 20 m away, one with 1/100 of its density.
        let mut pts: Vec<[f64; 3]> = (0..20_000).map(|_| [r() * 2.0, r() * 2.0, 0.0]).collect();
        pts.extend((0..200).map(|_| [20.0 + r() * 2.0, r() * 2.0, 0.0]));
        let surface = pts.len();
        pts.extend([[1.0, 1.0, 1.5], [0.4, 1.2, 2.5]]);
        let scan = fit(&cloud(pts), "noise", &FitOptions::default()).unwrap();
        assert!(
            scan.source_index.iter().all(|i| (*i as usize) < surface),
            "floating points dropped"
        );
        let sparse = scan.source_index.iter().filter(|i| **i >= 20_000).count();
        assert!(sparse >= 195, "{sparse} of 200 sparse points kept");
    }

    #[test]
    fn spacing_and_disk_limit_thin_evenly() {
        let mut r = noise(9);
        let pts: Vec<[f64; 3]> = (0..50_000).map(|_| [r(), r(), 0.0]).collect();
        let by_spacing = fit(
            &cloud(pts.clone()),
            "s",
            &FitOptions {
                spacing: 0.02,
                ..Default::default()
            },
        )
        .unwrap();
        // 50 x 50 cells, some shared by the edge row.
        assert!(
            (2300..=2650).contains(&by_spacing.disks.len()),
            "{}",
            by_spacing.disks.len()
        );
        let limited = fit(
            &cloud(pts),
            "m",
            &FitOptions {
                max_disks: 5000,
                ..Default::default()
            },
        )
        .unwrap();
        assert!((4500..=5000).contains(&limited.disks.len()), "{}", limited.disks.len());
    }

    #[test]
    fn a_far_stray_point_costs_no_precision() {
        // A 2 m floor in UTM coordinates, and one return that the scanner wrote as zeros.
        let mut r = noise(5);
        let mut pts: Vec<[f64; 3]> = (0..20_000)
            .map(|_| [494_000.0 + r() * 2.0, 4_878_354.0 + r() * 2.0, 130.0])
            .collect();
        pts.push([0.0; 3]);
        let scan = fit(&cloud(pts.clone()), "utm", &FitOptions::default()).unwrap();
        assert_eq!(scan.disks.len(), 20_000, "the stray is gone");
        for i in 0..scan.disks.len() {
            let p = DVec3::from(scan.source_position(i).unwrap());
            let source = DVec3::from(pts[scan.source_index[i] as usize]);
            assert!(p.distance(source) < 1e-4, "{p} is not {source}");
        }
        // Chunks stay as compact as they are without the stray.
        pts.pop();
        let clean = fit(&cloud(pts), "utm", &FitOptions::default()).unwrap();
        let size = |s: &Scan| s.chunks.iter().map(|c| c.size).sum::<f32>();
        assert!(size(&scan) < 1.5 * size(&clean), "{} {}", size(&scan), size(&clean));
    }

    #[test]
    fn units_do_not_matter() {
        // The same surface in meters and in micrometers.
        let mut r = noise(7);
        let pts: Vec<[f64; 3]> = (0..5000).map(|_| [r(), r(), 0.0]).collect();
        let small = fit(&cloud(pts.clone()), "m", &FitOptions::default()).unwrap();
        let large = pts.iter().map(|p| p.map(|v| v * 1e6)).collect();
        let large = fit(&cloud(large), "um", &FitOptions::default()).unwrap();
        for i in 0..5000 {
            let (a, b) = (small.disk(i).unwrap().radius, large.disk(i).unwrap().radius);
            assert!((b.x / a.x / 1e6 - 1.0).abs() < 0.1, "{a} {b}");
        }
    }

    #[test]
    fn each_level_reaches_every_cell_and_thins_dense_spots_first() {
        // 15/16 of the points in one corner tile, the rest over the whole unit square.
        let mut r = noise(5);
        let pts: Vec<Vec3> = (0..CHUNK_DISKS)
            .map(|i| Vec3::new(r() as f32, r() as f32, 0.0) * if i % 16 == 0 { 1.0 } else { 0.125 })
            .collect();
        let (order, levels) = progressive(&pts, Vec3::ZERO, 1.0);
        let mut seen = order.clone();
        seen.sort_unstable();
        assert!(seen.into_iter().eq(0..pts.len()), "each point once");
        assert_eq!(levels[0], 1);
        for (l, end) in levels.iter().enumerate() {
            let cells = |part: &[usize]| {
                let at = |i: &usize| (pts[*i] * (1u32 << l) as f32).as_uvec3();
                part.iter().map(at).collect::<HashSet<_>>()
            };
            assert_eq!(cells(&order[..*end as usize]), cells(&order), "level {l}");
        }
        // At a cell of 1/8 the dense tile counts like any other.
        let dense = order[..levels[3] as usize]
            .iter()
            .filter(|i| pts[**i].max_element() < 0.125)
            .count();
        assert!(levels[3] <= 64 && dense <= 2, "{dense} of {}", levels[3]);
    }

    #[test]
    fn small_clusters_keep_small_disks() {
        // A 1 m plate sampled every 1 cm, and 40 clusters of 8 points 5 mm apart, 1 m from each other.
        let plate = (0..100).flat_map(|i| (0..100).map(move |j| [i as f64 * 0.01, j as f64 * 0.01, 0.0]));
        let clusters =
            (0..40).flat_map(|c| (0..8).map(move |i| [3.0 + c as f64, (i % 3) as f64 * 0.005, (i / 3) as f64 * 0.005]));
        let scan = fit(
            &cloud(plate.chain(clusters).collect()),
            "clusters",
            &FitOptions::default(),
        )
        .unwrap();
        assert!(scan.disks.len() > 10_000, "clusters stay");
        let largest = (0..scan.disks.len())
            .map(|i| scan.disk(i).unwrap().radius.x)
            .fold(0.0, f32::max);
        assert!(largest < 0.02, "{largest}");
    }

    #[test]
    fn a_limit_on_coinciding_points_ends() {
        let options = FitOptions {
            max_disks: 10,
            ..Default::default()
        };
        let all_one = fit(&cloud(vec![[1.0; 3]; 50]), "one place", &options);
        assert!(all_one.unwrap_err().to_string().contains("1 distinct points"));
    }

    #[test]
    fn degenerate_clouds() {
        assert!(fit(&cloud(vec![[f64::NAN; 3]; 5]), "nan", &FitOptions::default()).is_err());
        assert!(fit(&cloud(vec![[0.0; 3]; 2]), "two", &FitOptions::default()).is_err());
        // Points on a line and repeated points have no plane, but still fit without NaN.
        for pts in [
            (0..50).map(|i| [i as f64 * 0.1, 0.0, 0.0]).collect::<Vec<_>>(),
            vec![[1.0; 3]; 50],
        ] {
            let s = fit(&cloud(pts), "line", &FitOptions::default()).unwrap();
            for i in 0..s.disks.len() {
                let d = s.disk(i).unwrap();
                assert!(d.position.is_finite() && d.normal.is_normalized() && d.radius.is_finite());
            }
        }
    }
}

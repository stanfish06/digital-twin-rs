//! Builds the detail tree of a scan while its leaves arrive, and writes the file.
//!
//! Eight chunks in a row are neighbours in space. They become one coarser chunk: a grid is laid over
//! them, as fine as `CHUNK_DISKS` filled cells allow, and the disks of a cell merge into one that
//! fills it. Eight of those merge again, up to one root. A level is held in memory only until its
//! chunks have merged.

use crate::scan::{
    CHUNK_DISKS, Disk, HEAD, LEVELS, PackedDisk, ScanChunk, ScanData, ScanIndex, ScanMeta, ScanNode, head,
    quantized_normal, tangent_basis,
};
use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::io::{Seek, SeekFrom, Write};

/// Chunks that merge into one.
const BRANCH: usize = 8;
/// Radius of a merged disk over its cell, as `FILL` in `scan.wgsl` for a chunk drawn in part.
const FILL: f32 = 0.7;

/// A chunk with its disks, before it has a place in the file.
pub struct Built {
    pub chunk: ScanChunk,
    pub spacing: f32,
    pub data: ScanData,
}

impl Built {
    /// Orders up to `CHUNK_DISKS` disks from coarse to fine and packs them.
    pub fn new(disks: &[(Disk, u32)], spacing: f32) -> Self {
        let points: Vec<Vec3> = disks.iter().map(|(d, _)| d.position).collect();
        let (lo, hi) = bounds(&points);
        let size = (hi - lo).max_element().max(1e-6);
        let (order, levels) = progressive(&points, lo, size);
        let chunk = ScanChunk {
            origin: lo.to_array(),
            size,
            count: disks.len() as u32,
            radius: disks.iter().map(|(d, _)| d.radius.max_element()).fold(0.0, f32::max),
            levels,
        };
        Self {
            data: ScanData {
                disks: order.iter().map(|i| PackedDisk::pack(&disks[*i].0, &chunk)).collect(),
                source: order.iter().map(|i| disks[*i].1).collect(),
            },
            chunk,
            spacing,
        }
    }
}

fn bounds(points: &[Vec3]) -> (Vec3, Vec3) {
    points
        .iter()
        .fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)))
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

fn to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(v: f32) -> u8 {
    let v = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

/// One disk for the disks of a cell of edge `cell`. It stands on the one nearest to their middle, so
/// that a click names a point that was measured, and has their mean color and direction.
fn join(disks: &[(Disk, u32)], group: &[u32], cell: f32) -> (Disk, u32) {
    let of = || group.iter().map(|i| &disks[*i as usize]);
    let area = |d: &Disk| (d.radius.x * d.radius.y).max(f32::MIN_POSITIVE);
    let total: f32 = of().map(|(d, _)| area(d)).sum();
    let mean = |f: &dyn Fn(&Disk) -> Vec3| of().map(|(d, _)| f(d) * (area(d) / total)).sum::<Vec3>();
    // Relative to the first disk, as sums of large coordinates lose their small digits.
    let base = disks[group[0] as usize].0.position;
    let middle = base + mean(&|d| d.position - base);
    let (own, source) = of()
        .min_by(|a, b| {
            let far = |d: &Disk| d.position.distance_squared(middle);
            far(&a.0).total_cmp(&far(&b.0))
        })
        .expect("a cell with disks");
    // The sign of a normal has no meaning: turn all to the side of the kept one.
    let normal = mean(&|d| d.normal * if d.normal.dot(own.normal) < 0.0 { -1.0 } else { 1.0 });
    let normal = quantized_normal(normal.try_normalize().unwrap_or(own.normal));
    let (t, b) = tangent_basis(own.normal);
    let long = t * own.angle.cos() + b * own.angle.sin();
    let (t, b) = tangent_basis(normal);
    let color = mean(&|d| Vec3::from_array(d.rgb.map(to_linear)));
    let intensity = mean(&|d| Vec3::splat(d.intensity as f32)).x;
    (
        Disk {
            normal,
            angle: long.dot(b).atan2(long.dot(t)),
            radius: own.radius.max(Vec2::splat(FILL * cell)),
            rgb: color.to_array().map(to_srgb),
            intensity: intensity.round() as u8,
            ..*own
        },
        *source,
    )
}

/// The chunk that stands for `children` from afar.
fn merge(children: &[Built]) -> Built {
    let disks: Vec<(Disk, u32)> = children
        .iter()
        .flat_map(|c| {
            c.data
                .disks
                .iter()
                .map(|d| d.unpack(&c.chunk))
                .zip(c.data.source.iter().copied())
        })
        .collect();
    let points: Vec<Vec3> = disks.iter().map(|(d, _)| d.position).collect();
    let (lo, hi) = bounds(&points);
    let size = (hi - lo).max_element().max(1e-6);
    let key = |p: Vec3, cell: f32| ((p - lo) / cell).as_uvec3();
    let fits = |cell: f32| {
        let mut seen = HashSet::with_capacity(CHUNK_DISKS + 1);
        points.iter().all(|p| {
            seen.insert(key(*p, cell));
            seen.len() <= CHUNK_DISKS
        })
    };
    // The finest cell that fits, to 1%: never finer than the children, or a view could need them and
    // not this chunk's own parent.
    let finest = children.iter().map(|c| c.spacing).fold(size * 1e-6, f32::max);
    let cell = if fits(finest) {
        finest
    } else {
        let (mut fine, mut coarse) = (finest, (2.0 * size).max(2.0 * finest));
        while coarse / fine > 1.01 {
            let middle = (fine * coarse).sqrt();
            if fits(middle) { coarse = middle } else { fine = middle }
        }
        coarse
    };
    let mut groups: Vec<Vec<u32>> = Vec::with_capacity(CHUNK_DISKS);
    let mut at = HashMap::with_capacity(CHUNK_DISKS);
    for (i, p) in points.iter().enumerate() {
        let g = *at.entry(key(*p, cell)).or_insert(groups.len());
        if g == groups.len() {
            groups.push(Vec::new());
        }
        groups[g].push(i as u32);
    }
    // Leaves that fit into one chunk as they are, such as the last one alone, keep every point.
    if groups.len() == disks.len() && children.iter().all(|c| c.spacing == 0.0) {
        return Built::new(&disks, 0.0);
    }
    let merged: Vec<(Disk, u32)> = groups.iter().map(|g| join(&disks, g, cell)).collect();
    Built::new(&merged, cell)
}

/// One level of the tree. Node numbers count within the level until `finish`.
#[derive(Default)]
struct Level {
    chunks: Vec<ScanChunk>,
    nodes: Vec<ScanNode>,
    /// Chunks at the end of the level that wait for others to merge with.
    waiting: Vec<Built>,
}

pub struct ScanWriter<W> {
    out: W,
    at: u64,
    /// The leaves first.
    levels: Vec<Level>,
    lo: Vec3,
    hi: Vec3,
    disks: u64,
}

impl<W: Write + Seek> ScanWriter<W> {
    pub fn new(mut out: W) -> Result<Self> {
        out.write_all(&[0; HEAD])?;
        Ok(Self {
            out,
            at: HEAD as u64,
            levels: Vec::new(),
            lo: Vec3::MAX,
            hi: Vec3::MIN,
            disks: 0,
        })
    }

    /// Adds the next leaves, in an order that keeps neighbours together.
    pub fn add(&mut self, leaves: Vec<Built>) -> Result<()> {
        for c in &leaves {
            let (lo, hi) = bounds(
                &c.data
                    .disks
                    .iter()
                    .map(|d| d.unpack(&c.chunk).position)
                    .collect::<Vec<_>>(),
            );
            (self.lo, self.hi) = (self.lo.min(lo), self.hi.max(hi));
            self.disks += c.chunk.count as u64;
        }
        self.put(0, leaves.into_iter().map(|c| (c, 0, 0)).collect())
    }

    /// Writes chunks, each with its (first child, children), at the end of `level` and merges those
    /// that are complete.
    fn put(&mut self, level: usize, built: Vec<(Built, u32, u32)>) -> Result<()> {
        if self.levels.len() == level {
            self.levels.push(Level::default());
        }
        let l = &mut self.levels[level];
        for (c, first, children) in built {
            l.chunks.push(c.chunk);
            l.nodes.push(ScanNode {
                offset: self.at,
                spacing: c.spacing,
                first,
                children,
                reserved: 0,
            });
            self.at += c.data.write(&mut self.out)?;
            l.waiting.push(c);
        }
        let ready = l.waiting.len() / BRANCH * BRANCH;
        if ready > 0 { self.merge(level, ready) } else { Ok(()) }
    }

    /// Merges the first `n` waiting chunks of a level.
    fn merge(&mut self, level: usize, n: usize) -> Result<()> {
        let l = &mut self.levels[level];
        let start = l.nodes.len() - l.waiting.len();
        let group: Vec<Built> = l.waiting.drain(..n).collect();
        let merged = group
            .par_chunks(BRANCH)
            .enumerate()
            .map(|(i, c)| (merge(c), (start + i * BRANCH) as u32, c.len() as u32))
            .collect();
        self.put(level + 1, merged)
    }

    /// Merges what is left up to one root and writes the index. `meta` gets the box and disk count.
    pub fn finish(mut self, meta: ScanMeta) -> Result<(W, ScanIndex)> {
        ensure!(self.disks > 0, "a scan without disks");
        let mut level = 0;
        while self.levels[level].nodes.len() > 1 {
            let n = self.levels[level].waiting.len();
            if n > 0 {
                self.merge(level, n)?;
            }
            level += 1;
        }
        // The root's level comes first in the file's numbering and the leaves last.
        self.levels.truncate(level + 1);
        let total: usize = self.levels.iter().map(|l| l.nodes.len()).sum();
        u32::try_from(total).context("too many chunks")?;
        let (mut chunks, mut nodes) = (Vec::with_capacity(total), Vec::with_capacity(total));
        for l in self.levels.iter().rev() {
            let below = (nodes.len() + l.nodes.len()) as u32;
            chunks.extend_from_slice(&l.chunks);
            nodes.extend(l.nodes.iter().map(|n| ScanNode {
                first: if n.children > 0 { n.first + below } else { 0 },
                ..*n
            }));
        }
        let index = ScanIndex {
            meta: ScanMeta {
                min: self.lo.to_array(),
                max: self.hi.to_array(),
                disks: self.disks,
                ..meta
            },
            chunks,
            nodes,
        };
        let bytes = index.to_bytes();
        self.out.write_all(&bytes)?;
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&head(self.at..self.at + bytes.len() as u64))?;
        self.out.flush()?;
        Ok((self.out, index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A flat square of n x n disks, 1 cm apart, red in one half and blue in the other.
    fn plate(n: usize) -> Vec<Built> {
        let mut disks: Vec<(Disk, u32)> = (0..n * n)
            .map(|i| {
                let (x, y) = (i % n, i / n);
                let disk = Disk {
                    position: Vec3::new(x as f32 * 0.01, y as f32 * 0.01, 5.0),
                    normal: if i % 3 == 0 { Vec3::Z } else { Vec3::NEG_Z },
                    angle: 0.3,
                    radius: Vec2::splat(0.006),
                    rgb: if 2 * x < n { [200, 0, 0] } else { [0, 0, 200] },
                    intensity: 100,
                    class: 2,
                };
                (disk, i as u32)
            })
            .collect();
        // Rows of tiles stand in for the Morton order.
        disks.sort_by_key(|(_, i)| {
            let (x, y) = (*i as usize % n, *i as usize / n);
            (y / 64, x / 64)
        });
        disks.chunks(CHUNK_DISKS).map(|c| Built::new(c, 0.0)).collect()
    }

    fn write_scan(leaves: Vec<Built>, batch: usize) -> (Vec<u8>, ScanIndex) {
        let mut w = ScanWriter::new(Cursor::new(Vec::new())).unwrap();
        let mut leaves = leaves.into_iter();
        loop {
            let some: Vec<Built> = leaves.by_ref().take(batch).collect();
            if some.is_empty() {
                break;
            }
            w.add(some).unwrap();
        }
        let meta = ScanMeta {
            source: "plate".into(),
            origin: [0.0; 3],
            min: [0.0; 3],
            max: [0.0; 3],
            source_points: 0,
            disks: 0,
            has_rgb: true,
            has_intensity: true,
            has_class: true,
            intensity_range: [0.0, 1.0],
            median_radius: 0.006,
        };
        let (out, index) = w.finish(meta).unwrap();
        (out.into_inner(), index)
    }

    fn read_back(bytes: &[u8]) -> ScanIndex {
        let at = ScanIndex::locate(&bytes[..HEAD]).unwrap();
        ScanIndex::parse(&bytes[at.start as usize..at.end as usize], at.start).unwrap()
    }

    fn disks(bytes: &[u8], index: &ScanIndex, i: u32) -> Vec<(Disk, u32)> {
        let r = index.range(i);
        let data = index.read(i, &bytes[r.start as usize..r.end as usize]).unwrap();
        let unpacked = data.disks.iter().map(|d| d.unpack(&index.chunks[i as usize]));
        unpacked.zip(data.source).collect()
    }

    #[test]
    fn every_level_covers_the_surface() {
        const N: usize = 600;
        let (bytes, index) = write_scan(plate(N), 7);
        assert_eq!(read_back(&bytes), index, "the file holds what the writer returns");
        assert_eq!(index.meta.disks, (N * N) as u64);
        // 88 leaves, 11, 2 and 1.
        assert_eq!(index.nodes.len(), 88 + 11 + 2 + 1);
        let mut level = vec![0u32];
        let mut last = f32::INFINITY;
        while !level.is_empty() {
            let all: Vec<(Disk, u32)> = level.iter().flat_map(|i| disks(&bytes, &index, *i)).collect();
            let spacing = level
                .iter()
                .map(|i| index.nodes[*i as usize].spacing)
                .fold(0.0, f32::max);
            assert!(spacing < last);
            last = spacing;
            // Each spot of the plate lies on a disk: they are drawn out to 2 standard deviations. At
            // the rim the plate loses up to a cell.
            let (rim, side) = (spacing, 0.01 * (N - 1) as f32 - 2.0 * spacing);
            for (x, y) in (0..40).flat_map(|x| (0..40).map(move |y| (x, y))) {
                let p = Vec3::new(x as f32, y as f32, 0.0) * (side / 39.0) + Vec3::new(rim, rim, 5.0);
                let reach = all.iter().map(|(d, _)| d.position.distance(p) / d.radius.x);
                let reach = reach.fold(f32::INFINITY, f32::min);
                assert!(reach < 2.0, "{p} is {reach} radii from a disk at spacing {spacing}");
            }
            for (d, source) in &all {
                let (x, y) = (*source as usize % N, *source as usize / N);
                let at = Vec3::new(x as f32 * 0.01, y as f32 * 0.01, 5.0);
                assert!(d.position.distance(at) < 1e-3, "a disk stands on the point it names");
                assert!(d.normal.z.abs() > 0.999, "opposite normals do not cancel out");
                // Away from the seam a merged color is the color.
                if (x as f32 * 0.01 - 0.005 * N as f32).abs() > 3.0 * spacing + 0.02 {
                    let want = if 2 * x < N { [200, 0, 0] } else { [0, 0, 200] };
                    assert_eq!(d.rgb, want);
                }
                assert_eq!((d.intensity, d.class), (100, 2));
            }
            level = level
                .iter()
                .map(|i| &index.nodes[*i as usize])
                .flat_map(|n| n.first..n.first + n.children)
                .collect();
        }
    }

    #[test]
    fn a_leaf_alone_keeps_its_points() {
        // 9 leaves: 8 merge, and the last has a parent of its own.
        let (bytes, index) = write_scan(plate(185), 100);
        assert_eq!(index.nodes.len(), 9 + 2 + 1);
        let (eight, one) = (&index.nodes[1], &index.nodes[2]);
        assert_eq!((eight.children, one.children), (8, 1));
        assert!(eight.spacing > 0.005, "{}", eight.spacing);
        assert_eq!(one.spacing, 0.0, "nothing was merged");
        let points = |i| disks(&bytes, &index, i).iter().map(|d| d.1).collect::<HashSet<_>>();
        assert_eq!(points(2), points(one.first));
    }

    #[test]
    fn batches_do_not_change_the_file() {
        let (all, _) = write_scan(plate(300), 1000);
        let (few, _) = write_scan(plate(300), 3);
        // Chunks lie in the order they were complete, so only the trees compare.
        let shape = |b: &[u8]| {
            let i = read_back(b);
            (
                i.chunks,
                i.nodes.iter().map(|n| (n.first, n.children)).collect::<Vec<_>>(),
            )
        };
        assert_eq!(shape(&all), shape(&few));
        let (_, one) = write_scan(plate(20), 1);
        assert_eq!(
            (one.nodes.len(), one.nodes[0].children),
            (1, 0),
            "a small scan is its root"
        );
    }

    /// Deterministic values in [0, 1).
    fn noise(seed: u32) -> impl FnMut() -> f32 {
        let mut s = seed;
        move || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    #[test]
    fn each_level_reaches_every_cell_and_thins_dense_spots_first() {
        // 15/16 of the points in one corner tile, the rest over the whole unit square.
        let mut r = noise(5);
        let pts: Vec<Vec3> = (0..CHUNK_DISKS)
            .map(|i| Vec3::new(r(), r(), 0.0) * if i % 16 == 0 { 1.0 } else { 0.125 })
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
}

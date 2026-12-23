//! Turns a point cloud file into a packed scan (record D8). A cloud that fits in memory is fitted at
//! once. A larger one is read twice: the first pass finds its box, value ranges and density, the
//! second sorts the points into tiles on disk, which are then fitted one after the other.

use crate::fit::{FitOptions, Grid, Point, Shape, fit_tile, median, spacings};
use crate::points::{NO_COLOR, PointCloud, read_blocks};
use crate::scan::{ScanIndex, ScanMeta};
use crate::tree::ScanWriter;
use anyhow::{Context, Result, ensure};
use glam::{DVec3, Vec3};
use rayon::prelude::*;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Points per tile. Fitting takes about 200 bytes per point.
const TILE: usize = 12_000_000;
/// Most tiles: two files each are open at a time, and systems allow 256 by default.
const MAX_TILES: usize = 100;
/// Points that value ranges and densities are taken from.
const SAMPLE: usize = 1_000_000;
/// Points farther out than this many times the width of the middle 98% of them, on each axis, are
/// left out. Scanners write (0, 0, 0) for lost returns, which in a georeferenced scan is thousands of
/// kilometers away: a chunk that reached there would place its other points to 75 m.
const BOX: f64 = 64.0;
/// Tiles see the points of others this many point spacings away. The 16 neighbours that shape a disk
/// lie within 2.3 spacings, and theirs decide whether it is an outlier.
const HALO: f64 = 5.0;

type Each<'a> = &'a mut dyn FnMut(PointCloud) -> Result<()>;

/// What a pass over the whole cloud finds.
struct Survey {
    points: u64,
    finite: u64,
    lo: DVec3,
    hi: DVec3,
    /// Every `step`-th finite point and its intensity.
    sample: Vec<([f64; 3], f32)>,
    step: u64,
    has_rgb: bool,
    /// Some color value needs more than 8 bits.
    wide: bool,
    has_intensity: bool,
    has_class: bool,
}

impl Survey {
    fn new() -> Self {
        Self {
            points: 0,
            finite: 0,
            lo: DVec3::INFINITY,
            hi: DVec3::NEG_INFINITY,
            sample: Vec::new(),
            step: 1,
            has_rgb: false,
            wide: false,
            has_intensity: false,
            has_class: false,
        }
    }

    fn add(&mut self, b: &PointCloud) {
        self.points += b.positions.len() as u64;
        for (i, p) in b.positions.iter().enumerate() {
            if !p.iter().all(|v| v.is_finite()) {
                continue;
            }
            self.lo = self.lo.min(DVec3::from(*p));
            self.hi = self.hi.max(DVec3::from(*p));
            if self.finite.is_multiple_of(self.step) {
                self.sample.push((*p, b.intensity.get(i).copied().unwrap_or(f32::NAN)));
                if self.sample.len() == 2 * SAMPLE {
                    let mut n = 0;
                    self.sample.retain(|_| {
                        n += 1;
                        n % 2 == 1
                    });
                    self.step *= 2;
                }
            }
            self.finite += 1;
        }
        let zeros_count = !b.fixed_fields;
        self.has_rgb |= b.rgb.iter().flatten().any(|v| zeros_count || *v != 0);
        self.wide |= b.rgb.iter().flatten().any(|v| *v > 255);
        self.has_intensity |= b.intensity.iter().any(|v| !v.is_nan() && (zeros_count || *v != 0.0));
        self.has_class |= b.class.iter().any(|v| zeros_count || *v != 0);
    }

    /// 1st, 50th and 99th percentile of the positions on each axis.
    fn percentiles(&self) -> [DVec3; 3] {
        let mut out = [DVec3::ZERO; 3];
        for axis in 0..3 {
            let mut v: Vec<f64> = self.sample.iter().map(|(p, _)| p[axis]).collect();
            v.sort_unstable_by(f64::total_cmp);
            for (o, q) in out.iter_mut().zip([0.01, 0.5, 0.99]) {
                o[axis] = v[((v.len() - 1) as f64 * q) as usize];
            }
        }
        out
    }

    /// 1st and 99th percentile, so a few mirror-like returns do not darken everything else.
    fn intensity_range(&self) -> [f32; 2] {
        let mut s: Vec<f32> = self.sample.iter().map(|s| s.1).filter(|v| v.is_finite()).collect();
        if s.is_empty() || !self.has_intensity {
            return [0.0, 1.0];
        }
        s.sort_unstable_by(f32::total_cmp);
        let at = |q: f32| s[((s.len() - 1) as f32 * q) as usize];
        let (lo, hi) = (at(0.01), at(0.99));
        if hi > lo { [lo, hi] } else { [lo, lo + 1.0] }
    }
}

/// How source points become `Point`s.
struct Frame {
    /// Points outside this box are no part of the scan.
    lo: DVec3,
    hi: DVec3,
    origin: DVec3,
    range: [f32; 2],
    /// Bits to drop from a color value: LAS color is 16-bit, but some writers store 8-bit values.
    shift: u32,
    has_intensity: bool,
}

impl Frame {
    /// The points in the box of a block whose first point is number `first` of the file.
    fn points(&self, b: &PointCloud, first: u64) -> Vec<Point> {
        let [lo, hi] = self.range;
        b.positions
            .par_iter()
            .enumerate()
            .filter(|(_, p)| {
                let p = DVec3::from(**p);
                // False for NaN too.
                p.cmpge(self.lo).all() && p.cmple(self.hi).all()
            })
            .map(|(i, p)| Point {
                at: (DVec3::from(*p) - self.origin).as_vec3().to_array(),
                source: (first + i as u64) as u32,
                rgb: b
                    .rgb
                    .get(i)
                    .map_or(NO_COLOR.map(|v| v as u8), |c| c.map(|v| (v >> self.shift) as u8)),
                class: b.class.get(i).copied().unwrap_or(0),
                intensity: match b.intensity.get(i) {
                    _ if !self.has_intensity => 255,
                    // A missing one is NaN, which becomes 0.
                    Some(v) => ((v - lo) / (hi - lo) * 255.0).clamp(0.0, 255.0) as u32,
                    None => 0,
                },
            })
            .collect()
    }
}

/// A new folder for tiles that is deleted with this value.
struct Spill(PathBuf);

impl Spill {
    fn new(parent: &Path, name: &str) -> Result<Self> {
        // Two scans of one name can be converted at the same time.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!(".{name}.tiles-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads a point cloud file and writes it to `out` as a packed scan. Tiles of a large cloud go to a
/// folder in `spill` for as long as this runs; they take 25 bytes per point. `say` gets progress.
pub fn convert<W: Write + Seek>(
    path: &Path,
    options: &FitOptions,
    out: W,
    spill: &Path,
    say: &dyn Fn(String),
) -> Result<(W, ScanIndex)> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let read = |each: Each| read_blocks(path, each);
    convert_blocks(&name.unwrap_or_default(), &read, options, TILE, out, spill, say)
}

fn convert_blocks<W: Write + Seek>(
    name: &str,
    read: &dyn Fn(Each) -> Result<()>,
    options: &FitOptions,
    tile: usize,
    out: W,
    spill: &Path,
    say: &dyn Fn(String),
) -> Result<(W, ScanIndex)> {
    let mut survey = Survey::new();
    // The blocks as long as they all fit.
    let mut all = Some(Vec::new());
    read(&mut |b| {
        survey.add(&b);
        if survey.points > tile as u64 {
            all = None;
        }
        if let Some(all) = &mut all {
            all.push(b);
        }
        Ok(())
    })?;
    ensure!(
        survey.finite >= 3,
        "{name} has {} points, too few for a surface",
        survey.finite
    );
    ensure!(
        u32::try_from(survey.points).is_ok(),
        "{name} has {} points, more than 32-bit indices reach",
        survey.points
    );
    say(format!("{} points", survey.points));

    // The origin lies amid the points and not at their minimum: one stray return at (0, 0, 0) of a
    // georeferenced scan would put it so far away that f32 positions step by half a meter.
    let [q01, middle, q99] = survey.percentiles();
    let reach = BOX * (q99 - q01).max_element();
    let (lo, hi) = if reach > 0.0 {
        (survey.lo.max(middle - reach), survey.hi.min(middle + reach))
    } else {
        (survey.lo, survey.hi)
    };
    let frame = Frame {
        lo,
        hi,
        origin: middle.floor(),
        range: survey.intensity_range(),
        shift: if survey.wide { 8 } else { 0 },
        has_intensity: survey.has_intensity,
    };
    let mut shape = Shape {
        lo: lo - frame.origin,
        extent: (hi - lo).max_element(),
        median_radius: None,
    };
    let mut writer = ScanWriter::new(out)?;
    let median_radius = if let Some(all) = all {
        let mut points = Vec::with_capacity(survey.finite as usize);
        let mut first = 0;
        for b in all {
            points.extend(frame.points(&b, first));
            first += b.positions.len() as u64;
        }
        let limit = usize::try_from(options.max_disks).unwrap_or(usize::MAX);
        let (leaves, radius) = fit_tile(&points, &[], &shape, options, limit);
        writer.add(leaves)?;
        radius
    } else {
        let (radius, halo) = density(&survey, &frame, options);
        shape.median_radius = Some(radius);
        fit_tiles(
            name,
            read,
            options,
            tile,
            &survey,
            &frame,
            &shape,
            halo,
            spill,
            &mut writer,
            say,
        )?;
        radius
    };
    say("writing the index".into());
    writer
        .finish(ScanMeta {
            source: name.into(),
            origin: frame.origin.to_array(),
            min: [0.0; 3],
            max: [0.0; 3],
            source_points: survey.points,
            disks: 0,
            has_rgb: survey.has_rgb,
            has_intensity: survey.has_intensity,
            has_class: survey.has_class,
            intensity_range: frame.range,
            median_radius,
        })
        .with_context(|| format!("{name}: every point was an outlier"))
}

/// Median disk radius and halo width of a cloud, from its sample: on a surface, the spacing of all
/// points is that of the sample times the root of the sample's share.
fn density(survey: &Survey, frame: &Frame, options: &FitOptions) -> (f32, f32) {
    let sample: Vec<Vec3> = survey
        .sample
        .iter()
        .map(|(p, _)| (DVec3::from(*p) - frame.origin).as_vec3())
        .collect();
    let kept = survey.finite.min(options.max_disks) as f64;
    let share = (sample.len() as f64 / kept).sqrt() as f32;
    let mut s: Vec<f32> = spacings(&sample)
        .iter()
        .map(|s| (s * share).max(options.spacing as f32))
        .collect();
    let middle = median(&mut s);
    let at = s.len() * 95 / 100;
    let wide = *s.select_nth_unstable_by(at, f32::total_cmp).1;
    (middle * options.overlap, wide * HALO as f32)
}

/// Sorts the points into tiles on disk and fits them in the order of the grid.
#[allow(clippy::too_many_arguments)]
fn fit_tiles<W: Write + Seek>(
    name: &str,
    read: &dyn Fn(Each) -> Result<()>,
    options: &FitOptions,
    tile: usize,
    survey: &Survey,
    frame: &Frame,
    shape: &Shape,
    halo: f32,
    spill: &Path,
    writer: &mut ScanWriter<W>,
    say: &dyn Fn(String),
) -> Result<()> {
    let grid = Grid::new(shape, 0.0);
    let mut keys: Vec<u64> = survey
        .sample
        .par_iter()
        .map(|(p, _)| grid.key((DVec3::from(*p) - frame.origin).as_vec3()))
        .collect();
    keys.par_sort_unstable();
    let tiles = (survey.finite as usize).div_ceil(tile * 9 / 10).min(MAX_TILES);
    // First key of every tile but the first: each gets as many points of the sample.
    let mut starts: Vec<u64> = (1..tiles).map(|i| keys[i * keys.len() / tiles]).collect();
    starts.dedup();
    let tile_of = |p: Vec3| starts.partition_point(|s| *s <= grid.key(p));

    let dir = Spill::new(spill, name)?;
    let create = |kind: &str| -> Result<Vec<BufWriter<File>>> {
        let mut open = File::options();
        open.read(true).write(true).create_new(true);
        (0..=starts.len())
            .map(|i| {
                let file = open.open(dir.0.join(format!("{kind}-{i}")))?;
                Ok(BufWriter::with_capacity(1 << 18, file))
            })
            .collect()
    };
    let (mut own, mut near) = (create("own")?, create("near")?);
    // Unix keeps files without a name for as long as they are open, so a run that is killed leaves
    // nothing behind. Elsewhere the folder goes at the end.
    #[cfg(unix)]
    drop(dir);
    let (mut first, mut told) = (0u64, 0);
    read(&mut |b| {
        let points = frame.points(&b, first);
        first += b.positions.len() as u64;
        let places: Vec<(usize, Vec<usize>)> = points
            .par_iter()
            .map(|p| {
                let at = Vec3::from(p.at);
                let home = tile_of(at);
                let mut others = Vec::new();
                for i in (0..27).filter(|i| *i != 13) {
                    let step = Vec3::new((i % 3) as f32, (i / 3 % 3) as f32, (i / 9) as f32) - 1.0;
                    let t = tile_of(at + step * halo);
                    if t != home && !others.contains(&t) {
                        others.push(t);
                    }
                }
                (home, others)
            })
            .collect();
        for (p, (home, others)) in points.iter().zip(places) {
            own[home].write_all(bytemuck::bytes_of(p))?;
            for t in others {
                near[t].write_all(bytemuck::bytes_of(&p.at))?;
            }
        }
        let done = first * 10 / survey.points;
        if done > told {
            told = done;
            say(format!("sorted {}%", done * 10));
        }
        Ok(())
    })?;
    // Reads a tile and closes its file, which frees its space.
    let load = |f: BufWriter<File>| -> Result<Vec<u8>> {
        let mut f = f.into_inner().map_err(|e| e.into_error()).context("writing tiles")?;
        f.rewind()?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    for (i, (own, near)) in own.into_iter().zip(near).enumerate() {
        let points: Vec<Point> = bytemuck::pod_collect_to_vec(&load(own)?);
        let near: Vec<Vec3> = bytemuck::pod_collect_to_vec(&load(near)?);
        // Each tile gets its share of the limit.
        let limit = options.max_disks as u128 * points.len() as u128 / survey.finite as u128;
        let (leaves, _) = fit_tile(
            &points,
            &near,
            shape,
            options,
            usize::try_from(limit).unwrap_or(usize::MAX),
        );
        writer.add(leaves)?;
        say(format!("fitted tile {} of {}", i + 1, starts.len() + 1));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{CHUNK_DISKS, Disk, PackedDisk, ScanChunk, tangent_basis};
    use std::io::Cursor;

    /// The leaves of a scan in one list.
    #[derive(Debug)]
    struct Scan {
        index: ScanIndex,
        chunks: Vec<ScanChunk>,
        disks: Vec<Disk>,
        source_index: Vec<u32>,
    }

    impl Scan {
        fn disk(&self, i: usize) -> Option<Disk> {
            self.disks.get(i).copied()
        }

        fn source_position(&self, i: usize) -> Option<[f64; 3]> {
            Some(self.index.source_position(self.disk(i)?.position))
        }
    }

    /// Converts a cloud that comes in blocks of 7000 points, in tiles of about `tile`.
    fn fit_tiled(cloud: &PointCloud, name: &str, options: &FitOptions, tile: usize) -> Result<Scan> {
        let read = |each: Each| {
            for at in cloud.positions.chunks(7000) {
                each(PointCloud {
                    positions: at.to_vec(),
                    ..Default::default()
                })?;
            }
            Ok(())
        };
        let spill = std::env::temp_dir();
        let (out, index) = convert_blocks(name, &read, options, tile, Cursor::new(Vec::new()), &spill, &|_| {})?;
        let bytes = out.into_inner();
        let mut scan = Scan {
            chunks: Vec::new(),
            disks: Vec::new(),
            source_index: Vec::new(),
            index,
        };
        for i in (0..scan.index.nodes.len()).filter(|i| scan.index.nodes[*i].children == 0) {
            let r = scan.index.range(i as u32);
            let data = scan.index.read(i as u32, &bytes[r.start as usize..r.end as usize])?;
            let chunk = scan.index.chunks[i];
            scan.chunks.push(chunk);
            scan.disks
                .extend(data.disks.iter().map(|d: &PackedDisk| d.unpack(&chunk)));
            scan.source_index.extend(data.source);
        }
        Ok(scan)
    }

    fn fit(cloud: &PointCloud, name: &str, options: &FitOptions) -> Result<Scan> {
        fit_tiled(cloud, name, options, TILE)
    }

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
            assert!((1.5..=2.0 * 1.1).contains(&aspect), "aspect {aspect}");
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
        let all_one = fit(&cloud(vec![[1.0; 3]; 50]), "one place", &options).unwrap();
        assert_eq!(all_one.disks.len(), 1);
    }

    #[test]
    fn zeros_are_values_unless_the_format_always_has_the_field() {
        let survey = |fixed_fields| {
            let mut s = Survey::new();
            s.add(&PointCloud {
                rgb: vec![[0; 3]; 4],
                intensity: vec![0.0; 4],
                class: vec![0; 4],
                fixed_fields,
                ..cloud(vec![[1.0; 3]; 4])
            });
            [s.has_rgb, s.has_intensity, s.has_class]
        };
        assert_eq!(survey(false), [true; 3], "a black PLY cloud stays black");
        assert_eq!(survey(true), [false; 3], "LAS without measured fields");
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

    #[test]
    fn tiles_leave_no_seams() {
        // A wavy surface with ten times as many points on one side.
        let mut r = noise(11);
        let pts: Vec<[f64; 3]> = (0..120_000)
            .map(|i| {
                let (x, y) = (if i % 11 == 0 { 1.0 + r() } else { r() }, r());
                [500_000.0 + x, y, 0.05 * (6.0 * x).sin()]
            })
            .collect();
        let cloud = cloud(pts);
        let whole = fit(&cloud, "w", &FitOptions::default()).unwrap();
        let tiled = fit_tiled(&cloud, "t", &FitOptions::default(), 9000).unwrap();
        let by_source = |s: &Scan| {
            let mut out = vec![None; cloud.positions.len()];
            for (d, i) in s.disks.iter().zip(&s.source_index) {
                assert!(out[*i as usize].replace(*d).is_none(), "point {i} twice");
            }
            out
        };
        let (a, b) = (by_source(&whole), by_source(&tiled));
        assert_eq!(a.iter().flatten().count(), cloud.positions.len());
        for (i, (a, b)) in a.iter().zip(&b).enumerate() {
            let (a, b) = (a.unwrap(), b.unwrap_or_else(|| panic!("point {i} got lost")));
            assert!(a.position.distance(b.position) < 1e-4);
            assert!(a.normal.dot(b.normal).abs() > 0.99, "{i}: {a:?} {b:?}");
            let r = |d: Disk| (d.radius.x * d.radius.y).sqrt();
            assert!((r(b) / r(a) - 1.0).abs() < 0.15, "{i}: {a:?} {b:?}");
        }
        let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
        let ours = format!(".t.tiles-{}", std::process::id());
        assert!(!left.into_iter().any(|e| *e.file_name() == *ours), "tiles are deleted");
    }

    #[test]
    fn lost_returns_at_zero_stay_out() {
        // 20 of them: each other's neighbours, so no outliers by distance.
        let mut r = noise(17);
        let floor = (0..30_000).map(|_| [494_000.0 + 2.0 * r(), 4_877_000.0 + 2.0 * r(), 130.0]);
        let pts: Vec<[f64; 3]> = std::iter::repeat_n([0.0; 3], 20).chain(floor).collect();
        for tile in [TILE, 9000] {
            let scan = fit_tiled(&cloud(pts.clone()), "zeros", &FitOptions::default(), tile).unwrap();
            assert!(scan.source_index.iter().all(|i| *i >= 20));
            assert!(scan.disks.len() > 29_000, "{}", scan.disks.len());
            for (i, c) in scan.index.chunks.iter().enumerate() {
                assert!(c.size < 2.1, "chunk {i} is {} m wide", c.size);
            }
        }
    }

    #[test]
    fn scans_of_one_name_convert_side_by_side() {
        let mut r = noise(19);
        let pts: Vec<[f64; 3]> = (0..60_000).map(|_| [r(), r(), 0.0]).collect();
        std::thread::scope(|s| {
            let run = || fit_tiled(&cloud(pts.clone()), "same", &FitOptions::default(), 9000);
            let all: Vec<_> = (0..4).map(|_| s.spawn(run)).collect();
            for t in all {
                assert!(t.join().unwrap().unwrap().disks.len() > 59_000);
            }
        });
        let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
        let mine = format!(".same.tiles-{}-", std::process::id());
        assert_eq!(
            left.filter(|f| f.file_name().to_string_lossy().starts_with(&mine))
                .count(),
            0
        );
    }

    #[test]
    fn a_limit_holds_over_all_tiles() {
        let mut r = noise(13);
        let pts: Vec<[f64; 3]> = (0..60_000).map(|_| [r(), r(), 0.0]).collect();
        let options = FitOptions {
            max_disks: 10_000,
            ..Default::default()
        };
        let n = fit_tiled(&cloud(pts), "l", &options, 9000).unwrap().disks.len();
        assert!((8500..=10_000).contains(&n), "{n}");
    }
}

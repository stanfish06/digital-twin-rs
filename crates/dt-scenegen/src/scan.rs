//! Scans a generated factory with a simulated laser scanner on a tripod, moved through the hall as a
//! surveyor would, and writes the cloud as LAZ: test data of any size without a download.

use anyhow::{Context, Result, ensure};
use clap::Parser;
use dt_scenegen::{FactoryParams, PALETTE_SRGB, Scene, Surface, factory};
use glam::{Affine3A, Vec3, Vec3A};
use las::point::Classification;
use parry3d::bounding_volume::Aabb;
use parry3d::partitioning::{Bvh, BvhBuildStrategy};
use parry3d::query::{Ray, RayCast};
use parry3d::shape::{FeatureId, TriMesh};
use rayon::prelude::*;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::path::PathBuf;
use std::time::Instant;

/// Height of the scanner's mirror above the floor, in meters.
const TRIPOD: f32 = 1.8;
/// The tripod hides what lies steeper below the scanner than this, in degrees.
const LOWEST_DEG: f32 = -62.0;
/// Space kept free around the scanner, in meters.
const CLEARANCE: f32 = 0.5;
/// Resolution of the file in meters.
const STEP: f64 = 0.0005;
/// Columns that are scanned in parallel and then written.
const BATCH: usize = 64;

#[derive(Parser)]
#[command(about = "Scan a generated factory with a simulated laser scanner and write a LAZ file")]
struct Args {
    /// File to write.
    out: PathBuf,
    /// Points to measure, about.
    #[arg(long, default_value_t = 100_000_000)]
    points: u64,
    /// Places where the scanner stands.
    #[arg(long, default_value_t = 24)]
    stations: usize,
    /// Parts of the factory (see `make scene`).
    #[arg(long, default_value_t = 20_000)]
    parts: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Farthest distance measured, in meters.
    #[arg(long, default_value_t = 80.0)]
    range: f32,
    /// Standard deviation of a measured distance, in meters.
    #[arg(long, default_value_t = 0.001)]
    noise: f32,
}

/// The factory, ready for rays.
struct World {
    meshes: Vec<TriMesh>,
    /// Mesh, world to mesh, color and class of each instance.
    parts: Vec<(u32, Affine3A, [f32; 3], u8)>,
    boxes: Vec<Aabb>,
    tree: Bvh,
}

struct Hit {
    distance: f32,
    /// Unit normal in world space, towards the scanner.
    normal: Vec3,
    part: u32,
}

impl World {
    fn new(scene: &Scene) -> Result<Self> {
        let meshes: Vec<TriMesh> = scene
            .meshes
            .iter()
            .map(|m| {
                let at = m.positions.iter().map(|p| Vec3::from(*p)).collect();
                let triangles = m.indices.as_chunks().0.to_vec();
                TriMesh::new(at, triangles).with_context(|| format!("mesh {}", m.name))
            })
            .collect::<Result<_>>()?;
        let boxes: Vec<Aabb> = scene
            .instances
            .iter()
            .map(|i| {
                let (lo, hi) = scene.meshes[i.mesh as usize].bounds();
                let (middle, half) = ((lo + hi) * 0.5, (hi - lo) * 0.5);
                let at = i.transform.transform_point3(middle);
                let m = i.transform.matrix3;
                let half = Vec3::from(m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z);
                Aabb::new(at - half, at + half)
            })
            .collect();
        let parts = scene
            .instances
            .iter()
            .map(|i| {
                let color = PALETTE_SRGB[i.color as usize % PALETTE_SRGB.len()].map(|c| c as f32 / 255.0);
                // Ground and unclassified in the classes of the LAS standard.
                let class = if i.surface == Surface::Concrete { 2 } else { 1 };
                (i.mesh, i.transform.inverse(), color, class)
            })
            .collect();
        Ok(Self {
            meshes,
            parts,
            tree: Bvh::from_leaves(BvhBuildStrategy::Ploc, &boxes),
            boxes,
        })
    }

    fn cast(&self, from: Vec3, dir: Vec3, range: f32) -> Option<Hit> {
        let local = |part: u32| {
            let (mesh, inverse, ..) = &self.parts[part as usize];
            let ray = Ray::new(inverse.transform_point3(from), inverse.transform_vector3(dir));
            (&self.meshes[*mesh as usize], ray)
        };
        let (part, distance) = self.tree.cast_ray(&Ray::new(from, dir), range, |part, best| {
            let (mesh, ray) = local(part);
            mesh.cast_local_ray(&ray, best, false)
        })?;
        if distance >= range {
            return None;
        }
        let (mesh, ray) = local(part);
        let hit = mesh.cast_local_ray_and_get_normal(&ray, distance * 1.001 + 1e-3, false)?;
        // Normals of triangles, not of their edges.
        let FeatureId::Face(_) = hit.feature else {
            return None;
        };
        let to_world = self.parts[part as usize].1.matrix3.transpose();
        let normal = Vec3::from(to_world * Vec3A::from(hit.normal)).normalize_or_zero();
        Some(Hit {
            distance: hit.time_of_impact,
            normal: if normal.dot(dir) > 0.0 { -normal } else { normal },
            part,
        })
    }

    /// Whether a tripod fits at `foot` on the floor.
    fn free(&self, foot: Vec3) -> bool {
        let room = Vec3::new(CLEARANCE, CLEARANCE, 0.0);
        let tripod = Aabb::new(
            foot - room + Vec3::Z * 0.1,
            foot + room + Vec3::Z * (TRIPOD + CLEARANCE),
        );
        let blocked = |b: &Aabb| b.mins.cmple(tripod.maxs).all() && b.maxs.cmpge(tripod.mins).all();
        !self.boxes.iter().any(blocked)
    }
}

/// Places for the scanner: one free spot in each cell of a grid over the hall.
fn stations(world: &World, bounds: (Vec3, Vec3), n: usize, rng: &mut fastrand::Rng) -> Result<Vec<Vec3>> {
    let (lo, hi) = bounds;
    let size = hi - lo;
    let columns = ((n as f32 * size.x / size.y).sqrt().round() as usize).clamp(1, n);
    let mut out = Vec::new();
    for i in 0..n {
        let row = i / columns;
        let rows = n.div_ceil(columns);
        // The last row may hold fewer.
        let in_row = columns.min(n - row * columns);
        let cell = Vec3::new(size.x / in_row as f32, size.y / rows as f32, 0.0);
        let corner = Vec3::new(lo.x, lo.y, 0.0) + cell * Vec3::new((i % columns) as f32, row as f32, 0.0);
        let spot = (0..1000)
            .map(|_| corner + cell * Vec3::new(0.1 + 0.8 * rng.f32(), 0.1 + 0.8 * rng.f32(), 0.0))
            .find(|p| world.free(*p));
        out.push(spot.with_context(|| format!("no room for station {}", i + 1))? + Vec3::Z * TRIPOD);
    }
    Ok(out)
}

/// Direction of ray (`column`, `row`) when neighbours are `step` radians apart.
fn direction(column: usize, row: usize, step: f32) -> Vec3 {
    let (azimuth, elevation) = (column as f32 * step, LOWEST_DEG.to_radians() + row as f32 * step);
    let (sin, cos) = elevation.sin_cos();
    Vec3::new(cos * azimuth.cos(), cos * azimuth.sin(), sin)
}

/// Columns and rows of a scan.
fn grid(step: f32) -> (usize, usize) {
    let height = FRAC_PI_2 - LOWEST_DEG.to_radians();
    ((TAU / step) as usize, (height / step) as usize)
}

/// Normally distributed around 0 with deviation 1.
fn normal(rng: &mut fastrand::Rng) -> f32 {
    (-2.0 * (1.0 - rng.f32()).ln()).sqrt() * (TAU * rng.f32()).cos()
}

fn main() -> Result<()> {
    let a = Args::parse();
    ensure!(a.stations > 0 && a.points > 0, "nothing to scan");
    let start = Instant::now();
    let scene = factory(&FactoryParams {
        parts: a.parts,
        seed: a.seed,
        detail: 1.0,
        variety: 8,
    });
    let world = World::new(&scene)?;
    let mut rng = fastrand::Rng::with_seed(a.seed);
    let stations = stations(&world, scene.bounds, a.stations, &mut rng)?;

    // A coarse scan tells how many rays hit something, and with that the step for `points`.
    let coarse = 0.01;
    let (columns, rows) = grid(coarse);
    let hits: usize = stations
        .iter()
        .map(|s| {
            let column = |c| {
                (0..rows)
                    .filter(|r| world.cast(*s, direction(c, *r, coarse), a.range).is_some())
                    .count()
            };
            (0..columns).into_par_iter().map(column).sum::<usize>()
        })
        .sum();
    ensure!(hits > 0, "the scanner sees nothing");
    let step = coarse * (hits as f64 / a.points as f64).sqrt() as f32;
    let (columns, rows) = grid(step);
    eprintln!(
        "{} stations with {columns} x {rows} rays, {:.4} degrees apart",
        stations.len(),
        step.to_degrees()
    );

    let mut header = las::Builder::from((1, 2));
    // Color, no time.
    header.point_format = las::point::Format::new(2)?;
    header.generating_software = "dt-scenegen".into();
    let axis = las::Transform {
        scale: STEP,
        offset: 0.0,
    };
    header.transforms = las::Vector {
        x: axis,
        y: axis,
        z: axis,
    };
    if let Some(dir) = a.out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A run that is stopped leaves no file that looks finished. The name still ends in .laz, which
    // tells the writer to compress.
    let part = a.out.with_extension("part.laz");
    let mut out = las::Writer::from_path(&part, header.into_header()?)?;
    let mut total = 0u64;
    for (k, s) in stations.iter().enumerate() {
        for first in (0..columns).step_by(BATCH) {
            let batch: Vec<Vec<las::Point>> = (first..columns.min(first + BATCH))
                .into_par_iter()
                .map(|c| {
                    let mut rng = fastrand::Rng::with_seed(a.seed ^ ((k as u64) << 32 | c as u64));
                    (0..rows)
                        .filter_map(|r| {
                            let dir = direction(c, r, step);
                            let hit = world.cast(*s, dir, a.range)?;
                            let at = (*s + dir * (hit.distance + a.noise * normal(&mut rng))).as_dvec3();
                            let (.., color, class) = &world.parts[hit.part as usize];
                            // Light from a bright sky, as a photo from the scanner has it.
                            let light = 0.55 + 0.45 * hit.normal.dot(Vec3::new(0.36, 0.48, 0.8)).max(0.0);
                            let [red, green, blue] = color.map(|c| (c * light * 65535.0) as u16);
                            let facing = -hit.normal.dot(dir);
                            Some(las::Point {
                                x: at.x,
                                y: at.y,
                                z: at.z,
                                intensity: (facing * color[1] * 65535.0) as u16,
                                return_number: 1,
                                number_of_returns: 1,
                                classification: Classification::new(*class).unwrap_or_default(),
                                point_source_id: k as u16 + 1,
                                color: Some(las::Color { red, green, blue }),
                                ..Default::default()
                            })
                        })
                        .collect()
                })
                .collect();
            for p in batch.into_iter().flatten() {
                out.write_point(p)?;
                total += 1;
            }
        }
        let at = s.to_array().map(|v| (v * 10.0).round() / 10.0);
        eprintln!(
            "{:6.1} s  station {} of {} at {at:?}: {total} points",
            start.elapsed().as_secs_f64(),
            k + 1,
            stations.len()
        );
    }
    out.close()?;
    drop(out);
    std::fs::rename(&part, &a.out)?;
    println!(
        "{}: {total} points, {:.0} MB, {:.0} s",
        a.out.display(),
        std::fs::metadata(&a.out)?.len() as f64 / 1e6,
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

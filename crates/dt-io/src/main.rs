//! Converts a point cloud into the packed scan file that browsers load.

use anyhow::{Context, Result};
use clap::Parser;
use dt_io::{FitOptions, fit, read_points};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser, Debug)]
#[command(
    name = "scan-convert",
    about = "Fits a point cloud (.las, .laz, .e57, .ply) with disks and writes a .dtscan file"
)]
struct Args {
    input: PathBuf,
    /// Output file; the input's name with .dtscan by default.
    output: Option<PathBuf>,
    /// Keep at most one point per cube of this edge, in the file's units (0 keeps all).
    #[arg(long, default_value_t = FitOptions::default().spacing)]
    spacing: f64,
    /// Thin the cloud until it has at most this many disks.
    #[arg(long, default_value_t = FitOptions::default().max_disks)]
    max_disks: usize,
    /// Disk standard deviation over local point spacing; larger closes gaps and blurs edges.
    #[arg(long, default_value_t = FitOptions::default().overlap)]
    overlap: f32,
    /// Print the source coordinates of this point of the input, read straight from the file, and
    /// write nothing.
    #[arg(long)]
    point: Option<usize>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let output = args
        .output
        .clone()
        .unwrap_or_else(|| args.input.with_extension("dtscan"));
    let name = args
        .input
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let t = Instant::now();
    let cloud = read_points(&args.input)?;
    if let Some(i) = args.point {
        let p = cloud
            .positions
            .get(i)
            .with_context(|| format!("{name} has {} points", cloud.positions.len()))?;
        println!("{}", serde_json::to_string(p)?);
        return Ok(());
    }
    let read = t.elapsed();
    let options = FitOptions {
        spacing: args.spacing,
        max_disks: args.max_disks,
        overlap: args.overlap,
    };
    let scan = fit(&cloud, &name, &options)?;
    let fitted = t.elapsed() - read;
    let bytes = scan.to_bytes();
    std::fs::write(&output, &bytes).with_context(|| format!("writing {}", output.display()))?;
    let m = &scan.meta;
    println!(
        "{}: {} points, read in {:.1} s",
        name,
        m.source_points,
        read.as_secs_f64()
    );
    println!(
        "{}: {} disks in {} chunks, {:.1} MB, fitted in {:.1} s",
        output.display(),
        scan.disks.len(),
        scan.chunks.len(),
        bytes.len() as f64 / 1e6,
        fitted.as_secs_f64()
    );
    println!(
        "origin {:?}, box {:?} to {:?}, median radius {:.4}, rgb {}, intensity {}, class {}",
        m.origin, m.min, m.max, m.median_radius, m.has_rgb, m.has_intensity, m.has_class
    );
    Ok(())
}

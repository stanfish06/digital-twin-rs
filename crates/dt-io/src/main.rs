//! Converts a point cloud into the packed scan file that viewers stream.

use anyhow::{Context, Result};
use clap::Parser;
use dt_io::{FitOptions, convert, read_blocks};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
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
    /// Thin the cloud until it has at most this many points; without it all are kept.
    #[arg(long)]
    max_disks: Option<u64>,
    /// Disk standard deviation over local point spacing; larger closes gaps and blurs edges.
    #[arg(long, default_value_t = FitOptions::default().overlap)]
    overlap: f32,
    /// Print the source coordinates of this point of the input, read straight from the file, and
    /// write nothing.
    #[arg(long)]
    point: Option<usize>,
}

/// Coordinates of point `i` of a point cloud file.
fn point(path: &Path, i: usize) -> Result<[f64; 3]> {
    let (mut first, mut found) = (0, None);
    read_blocks(path, &mut |b| {
        found = found.or(i.checked_sub(first).and_then(|k| b.positions.get(k).copied()));
        first += b.positions.len();
        Ok(())
    })?;
    found.with_context(|| format!("{} has {first} points", path.display()))
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(i) = args.point {
        println!("{}", serde_json::to_string(&point(&args.input, i)?)?);
        return Ok(());
    }
    let output = args.output.unwrap_or_else(|| args.input.with_extension("dtscan"));
    let options = FitOptions {
        spacing: args.spacing,
        max_disks: args.max_disks.unwrap_or(FitOptions::default().max_disks),
        overlap: args.overlap,
    };
    let start = Instant::now();
    // Written beside its place and moved there when complete, so that no viewer meets half a file.
    let part = output.with_extension("dtscan.part");
    let file = std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
    let folder = part
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let say = |what: String| eprintln!("{:6.1} s  {what}", start.elapsed().as_secs_f64());
    let index = match convert(
        &args.input,
        &options,
        BufWriter::with_capacity(1 << 20, file),
        folder,
        &say,
    ) {
        Ok((_, index)) => index,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    std::fs::rename(&part, &output).with_context(|| format!("writing {}", output.display()))?;
    let m = &index.meta;
    println!(
        "{}: {} of {} points of {} in {} chunks, {:.1} MB, {:.1} s",
        output.display(),
        m.disks,
        m.source_points,
        m.source,
        index.nodes.len(),
        std::fs::metadata(&output)?.len() as f64 / 1e6,
        start.elapsed().as_secs_f64()
    );
    println!(
        "origin {:?}, box {:?} to {:?}, median radius {:.4}, rgb {}, intensity {}, class {}",
        m.origin, m.min, m.max, m.median_radius, m.has_rgb, m.has_intensity, m.has_class
    );
    Ok(())
}

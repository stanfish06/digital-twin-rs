//! Prints statistics of a generated factory scene.

use clap::Parser;
use dt_scenegen::{FactoryParams, factory};
use std::time::Instant;

#[derive(Parser)]
#[command(about = "Generate a factory scene and print its statistics")]
struct Args {
    /// Number of parts (instances).
    #[arg(long, default_value_t = 100_000)]
    parts: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Segment-count multiplier for round parts.
    #[arg(long, default_value_t = 1.0)]
    detail: f32,
    /// Dimension variants per part family.
    #[arg(long, default_value_t = 8)]
    variety: u32,
    /// Add the handling cell to line 0.
    #[arg(long)]
    cell: bool,
    /// Add a stock of this many crates, an infeed, a press and an outfeed to line 0.
    #[arg(long, default_value_t = 0)]
    stock: u32,
}

fn main() {
    let a = Args::parse();
    let t = Instant::now();
    let s = factory(&FactoryParams {
        parts: a.parts,
        seed: a.seed,
        detail: a.detail,
        variety: a.variety,
        cell: a.cell,
        stock: a.stock,
    });
    let ms = t.elapsed().as_secs_f64() * 1e3;
    let size = s.bounds.1 - s.bounds.0;
    println!("parts                {}", s.instances.len());
    println!("unique meshes        {}", s.meshes.len());
    println!("unique triangles     {}", s.unique_triangles());
    println!("instanced triangles  {}", s.instanced_triangles());
    println!(
        "triangles per part   {:.1}",
        s.instanced_triangles() as f64 / s.instances.len() as f64
    );
    println!("groups               {}", s.groups.len());
    println!("footprint            {:.0} m x {:.0} m", size.x, size.y);
    println!(
        "views                {}",
        s.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")
    );
    println!("generated in         {ms:.0} ms");
}

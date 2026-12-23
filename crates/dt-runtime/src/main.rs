//! Headless runtime: serves the API of `dt-api` with a document (bindings, panels, rules) loaded
//! from a file. Rendering clients (`dt-viewer --connect`) and data clients connect to `/v1/stream`.
//! With `--parts` it also generates the factory scene, serves its part model at `/v1/model` and
//! simulates the document's rigid bodies (`/v1/physics`, record D35), and with `--render` it
//! renders PNG snapshots of that scene at `/v1/snapshots` on the GPU.

mod factory;
mod physics;
mod render;

use anyhow::Context;
use clap::Parser;

#[derive(Parser)]
#[command(about = "dt-runtime API server")]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8320")]
    listen: std::net::SocketAddr,
    /// Document: JSON object with `bindings`, `panels` and `rules`.
    #[arg(long)]
    document: Option<std::path::PathBuf>,
    /// Parts in the generated factory whose model `/v1/model` serves; no model without it.
    /// Use the viewers' `--parts`, `--seed`, `--variety`, `--cell` and `--stock` so part ids agree.
    #[arg(long)]
    parts: Option<usize>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Unique mesh variants per part family.
    #[arg(long, default_value_t = 8)]
    variety: u32,
    /// Add the handling cell to line 0: crates on the conveyor and a pallet for its first robot.
    #[arg(long)]
    cell: bool,
    /// Add a stock of this many crates to line 0, with an infeed, a press and an outfeed.
    #[arg(long, default_value_t = 0)]
    stock: u32,
    /// Render snapshots of the factory at `POST /v1/snapshots` (needs `--parts` and a GPU).
    #[arg(long)]
    render: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    let document: dt_data::Document = match &args.document {
        Some(p) => serde_json::from_slice(&std::fs::read(p).with_context(|| format!("reading {}", p.display()))?)
            .with_context(|| format!("parsing {}", p.display()))?,
        None => Default::default(),
    };
    log::info!(
        "{} bindings, {} panels, {} rules",
        document.bindings.len(),
        document.panels.len(),
        document.rules.len()
    );
    if args.render && args.parts.is_none() {
        anyhow::bail!("--render draws the generated factory; give --parts");
    }
    let hub = match args.parts {
        Some(parts) => {
            let t = std::time::Instant::now();
            let scene = dt_scenegen::factory(&dt_scenegen::FactoryParams {
                parts,
                seed: args.seed,
                variety: args.variety,
                cell: args.cell,
                stock: args.stock,
                ..Default::default()
            });
            // The renderer reads the scene before its meshes move into the model.
            let prepared = args.render.then(|| render::Prepared::new(&scene));
            let model =
                dt_data::Model::new(factory::model(scene)).map_err(|e| anyhow::anyhow!("factory model: {e}"))?;
            log::info!("factory model built in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
            let hub = dt_api::server::Hub::with_model(document, model)
                .map_err(|e| anyhow::anyhow!("document groups: {e}"))?;
            let (link_hub, link) = dt_api::physics::link();
            let hub = hub.with_physics(link_hub);
            physics::spawn(hub.clone(), hub.model().expect("the hub has the model"), link);
            match prepared {
                Some(p) => {
                    let (snapshots, queue) = dt_api::snapshot::queue(p.views());
                    let hub = hub.with_snapshots(snapshots);
                    render::spawn(hub.clone(), p, queue);
                    hub
                }
                None => hub,
            }
        }
        None => {
            if document.physics.is_some() {
                log::warn!("the document's physics entry needs a part model (--parts); not simulated");
            }
            dt_api::server::Hub::new(document)
        }
    };
    dt_api::server::serve(args.listen, hub).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn shipped_documents_parse() {
        for name in ["factory.json", "launch.json", "scifi.json"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("documents")
                .join(name);
            let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {name}: {e}"));
            let doc: dt_data::Document = serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("parse {name}: {e}"));
            assert!(!doc.panels.is_empty(), "{name} should define panels");
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("documents/physics.json");
        let doc: dt_data::Document = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert!(doc.physics.is_some_and(|p| !p.bodies.is_empty()));
    }
}

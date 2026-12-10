//! Headless runtime: serves the API of `dt-api` with a binding document loaded from a file.
//! Rendering clients (`dt-viewer --connect`) and data clients connect to `/v1/stream`.

use anyhow::Context;
use clap::Parser;

#[derive(Parser)]
#[command(about = "dt-runtime API server")]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8320")]
    listen: std::net::SocketAddr,
    /// Binding document (JSON array of bindings).
    #[arg(long)]
    bindings: Option<std::path::PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    let bindings: Vec<dt_data::Binding> = match &args.bindings {
        Some(p) => serde_json::from_slice(&std::fs::read(p).with_context(|| format!("reading {}", p.display()))?)
            .with_context(|| format!("parsing {}", p.display()))?,
        None => Vec::new(),
    };
    log::info!("{} bindings", bindings.len());
    dt_api::server::serve(args.listen, dt_api::server::Hub::new(bindings)).await?;
    Ok(())
}

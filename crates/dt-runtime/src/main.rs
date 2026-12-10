//! Headless runtime: serves the API of `dt-api` with a document (bindings, panels, rules) loaded
//! from a file. Rendering clients (`dt-viewer --connect`) and data clients connect to `/v1/stream`.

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
    dt_api::server::serve(args.listen, dt_api::server::Hub::new(document)).await?;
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
    }
}

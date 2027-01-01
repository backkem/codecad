//! cadview-server: Rust server for runtime DWG loading + Yrs sync.
//!
//! Serves the cadview WASM app over HTTP and syncs document state
//! with the browser via WebTransport + Yrs CRDT.
//!
//! Multi-document: uses a DocumentRegistry backed by a DocumentStore
//! (single file or folder). Documents are lazy-loaded on first access.

pub mod assets;
mod bake;
mod cli;
mod doc_io;
mod http;
mod paths;
pub mod registry;
mod render;
mod reply;
mod rpc;
pub mod script;
mod solids;
pub mod store;
mod transport;

use anyhow::{anyhow, bail, Context};
use cadview_core::Document;
use cli::{Cli, Command};
use registry::DocumentRegistry;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use store::{FolderStore, SingleFileStore};
use tokio::sync::Mutex;

const HTTP_PORT: u16 = 8765;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    match cli::parse(std::env::args().skip(1)).map_err(|e| anyhow!(e))? {
        Command::Help => print!("{}", cli::USAGE),
        Command::Version => println!("codecad {}", env!("CARGO_PKG_VERSION")),
        // Headless mode: no HTTP/WebTransport server.
        Command::Run(cli) if cli.exec.is_some() || cli.render.is_some() => {
            run_headless(&cli).await?
        }
        Command::Run(cli) => serve(&cli).await?,
    }
    Ok(())
}

// ── Server ──────────────────────────────────────────────────────────

async fn serve(cli: &Cli) -> anyhow::Result<()> {
    let dist = dist_assets(cli.dist.as_deref())?;
    let token = std::env::var("CADVIEW_TOKEN").unwrap_or_else(|_| "cadview-local-dev".to_string());

    let registry = open_registry(cli.path.as_deref())?;
    tracing::info!("{} document(s) available", registry.list_available().len());
    let registry = Arc::new(Mutex::new(registry));

    // Initialize the sandbox for server-side script execution.
    tracing::info!("Initializing script sandbox (the first start compiles the JS engine)");
    let sandbox = create_sandbox().await?;
    tracing::info!("Script sandbox initialized");

    // TLS for WebTransport
    let identity = wtransport::Identity::self_signed(["localhost", "127.0.0.1", "::1"])?;
    let cert_hash = identity.certificate_chain().as_slice()[0]
        .hash()
        .as_ref()
        .to_vec();
    let (wt_port, endpoints) = transport::bind_loopback(&identity)?;
    tracing::info!("WebTransport listening on port {wt_port}");

    let router = http::router(Arc::new(http::HttpState {
        dist,
        cert_hash,
        wt_port,
        registry: registry.clone(),
        token,
        sandbox: sandbox.clone(),
    }));
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, HTTP_PORT));
    let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| {
        format!("Failed to bind port {HTTP_PORT}. Is another instance already running?")
    })?;
    tracing::info!("HTTP server: http://localhost:{HTTP_PORT}");
    tracing::info!("Ready. Open http://localhost:{HTTP_PORT} in browser.");

    tokio::select! {
        r = axum::serve(listener, router) => {
            tracing::error!("HTTP server exited: {r:?}");
        }
        () = transport::serve(endpoints, registry, sandbox) => {
            tracing::error!("WebTransport server exited");
        }
    }
    Ok(())
}

fn dist_assets(folder: Option<&Path>) -> anyhow::Result<Box<dyn assets::AssetProvider>> {
    match folder {
        Some(path) => {
            tracing::info!("Dist from disk: {}", path.display());
            Ok(Box::new(assets::DiskAssets::new(path.to_path_buf())))
        }
        None => assets::default_dist(),
    }
}

async fn create_sandbox() -> anyhow::Result<script::ScriptSandbox> {
    script::create_sandbox()
        .await
        .context("Failed to initialize script sandbox")
}

/// The documents to serve: a folder of drawings, or one drawing (loaded
/// right away). Without a path, the working directory.
fn open_registry(path: Option<&str>) -> anyhow::Result<DocumentRegistry> {
    let Some(given) = path else {
        tracing::info!("No path specified, scanning cwd for .dwg files");
        return Ok(folder_registry(std::env::current_dir()?));
    };
    let path = PathBuf::from(given);
    if path.is_dir() {
        tracing::info!("Folder mode: scanning {} for .dwg files", path.display());
        return Ok(folder_registry(path));
    }
    if !path.is_file() {
        bail!("Path '{given}' is neither a file nor a directory");
    }
    tracing::info!("Single file mode: {}", path.display());
    let abs = std::fs::canonicalize(&path)?;
    let source = abs.to_string_lossy().to_string();
    let store = SingleFileStore::new(abs);
    let key = store.key().to_string();
    let mut registry = DocumentRegistry::new(Box::new(store));
    registry.insert(key, load_drawing(given)?, Some(source));
    Ok(registry)
}

fn folder_registry(folder: PathBuf) -> DocumentRegistry {
    DocumentRegistry::new(Box::new(FolderStore::new(folder)))
}

fn load_drawing(path: &str) -> anyhow::Result<Document> {
    let doc = cadview_core::load_dwg(path)?;
    tracing::info!("Loaded {} entities from {path}", doc.entities.len());
    Ok(doc)
}

// ── Headless ────────────────────────────────────────────────────────

/// Headless mode: load an optional DWG, run an optional script, render an
/// optional PNG, print output, exit.
async fn run_headless(cli: &Cli) -> anyhow::Result<()> {
    let doc = match &cli.exec {
        Some(script) => exec_headless(cli.path.as_deref(), script).await?,
        // Render only: no sandbox needed.
        None => load_drawing(
            cli.path
                .as_deref()
                .ok_or_else(|| anyhow!("--render needs a .dwg PATH or --exec <SCRIPT>"))?,
        )?,
    };
    if let Some(args) = &cli.render {
        let cwd = std::env::current_dir()?;
        let result = render::render_to_file(&doc, &args.to_json(), &cwd).map_err(|e| anyhow!(e))?;
        println!("{result}");
    }
    Ok(())
}

/// Run a script file on the drawing at `path` (or an empty document) and
/// print what it printed and returned. Returns the document it leaves.
async fn exec_headless(path: Option<&str>, script: &str) -> anyhow::Result<Document> {
    const KEY: &str = "default";
    let sandbox = create_sandbox().await?;
    let mut registry = folder_registry(std::env::current_dir()?);
    match path.filter(|p| Path::new(p).is_file()) {
        Some(path) => registry.insert(KEY.into(), load_drawing(path)?, Some(path.into())),
        None => registry.insert(KEY.into(), Document::default(), None),
    };
    let registry = Arc::new(Mutex::new(registry));

    let output = script::exec_file(&sandbox, &registry, KEY, script, None)
        .await
        .map_err(|e| anyhow!(e))?;
    print!("{}", output.stdout);
    eprint!("{}", output.stderr);
    if let Some(value) = &output.value {
        println!("{value}");
    }

    let mut registry = registry.lock().await;
    let slot = registry
        .get_mut(KEY)
        .ok_or_else(|| anyhow!("the document is missing after the script"))?;
    Ok(std::mem::take(&mut slot.document))
}

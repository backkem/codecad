//! WebTransport: the endpoints, and the streams of each connected browser.
//!
//! A browser opens bidi streams, and the first message of each says what it
//! is for:
//! - `{"type": "document", "id": ...}`: a long-lived Yrs sync stream for
//!   one document (see [`sync_stream`]);
//! - `{"method": ..., "args": ..., "doc_id": ...}`: one RPC call and its
//!   reply (see `rpc.rs`).
//!
//! Messages are framed by a 4-byte big-endian length.

use crate::registry::{lock_document, DocumentRegistry};
use crate::script::ScriptSandbox;
use anyhow::{anyhow, Context};
use serde_json::Value;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinSet;
use wtransport::endpoint::endpoint_side::Server;
use wtransport::endpoint::IncomingSession;
use wtransport::{Connection, Endpoint, Identity, RecvStream, SendStream, ServerConfig};

type Registry = Arc<Mutex<DocumentRegistry>>;

/// Messages above this size are refused.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

// ── Endpoints ───────────────────────────────────────────────────────

/// The WebTransport endpoints on this machine's loopback addresses, all on
/// one port. Nothing outside the machine can reach them.
///
/// The page connects to `https://localhost:<port>`. Chromium resolves
/// `localhost` itself, to `::1` and then `127.0.0.1`. For HTTP it tries the
/// second when the first refuses, so that server binds 127.0.0.1 only, but
/// a WebTransport connection goes to the first address and nowhere else. So
/// `::1` has to be bound; `127.0.0.1` is for clients that resolve
/// `localhost` to that. It takes two sockets: a dual-stack one serves both
/// only when bound to `::`, which is every interface.
pub fn bind_loopback(identity: &Identity) -> anyhow::Result<(u16, Vec<Endpoint<Server>>)> {
    let sockets = loopback_sockets().context("binding the WebTransport port")?;
    let port = sockets[0].local_addr()?.port();
    let endpoints = sockets
        .into_iter()
        .map(|socket| {
            let config = ServerConfig::builder()
                .with_bind_socket(socket)
                .with_identity(identity.clone_identity())
                .build();
            Endpoint::server(config)
        })
        .collect::<Result<_, _>>()?;
    Ok((port, endpoints))
}

/// A free port bound on `127.0.0.1` and, where there is IPv6, on `::1`.
fn loopback_sockets() -> std::io::Result<Vec<UdpSocket>> {
    // The system picks a port that is free on IPv4; on IPv6 it may be taken.
    const TRIES: usize = 20;
    for _ in 0..TRIES {
        let v4 = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        match UdpSocket::bind((Ipv6Addr::LOCALHOST, v4.local_addr()?.port())) {
            Ok(v6) => return Ok(vec![v4, v6]),
            // Windows reports a port reserved by another program as denied.
            Err(e) if matches!(e.kind(), ErrorKind::AddrInUse | ErrorKind::PermissionDenied) => {}
            Err(e) => {
                tracing::warn!(
                    "No IPv6 loopback ({e}): WebTransport on 127.0.0.1 only, \
                     which a browser may not try"
                );
                return Ok(vec![v4]);
            }
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AddrInUse,
        "no port is free on both 127.0.0.1 and ::1",
    ))
}

/// Accept sessions on every endpoint, for as long as the server runs.
pub async fn serve(endpoints: Vec<Endpoint<Server>>, registry: Registry, sandbox: ScriptSandbox) {
    let mut loops = JoinSet::new();
    for endpoint in endpoints {
        loops.spawn(accept_sessions(endpoint, registry.clone(), sandbox.clone()));
    }
    while let Some(ended) = loops.join_next().await {
        tracing::error!("WebTransport endpoint stopped: {ended:?}");
    }
}

/// Each session gets a task of its own, its handshake included: one that
/// fails or stalls must not stop or delay the others.
async fn accept_sessions(endpoint: Endpoint<Server>, registry: Registry, sandbox: ScriptSandbox) {
    loop {
        let incoming = endpoint.accept().await;
        let (registry, sandbox) = (registry.clone(), sandbox.clone());
        tokio::spawn(async move {
            match handshake(incoming).await {
                Ok(conn) => handle_session(conn, registry, sandbox).await,
                Err(e) => tracing::warn!("WebTransport handshake failed: {e:#}"),
            }
        });
    }
}

async fn handshake(incoming: IncomingSession) -> anyhow::Result<Connection> {
    let request = incoming.await.context("connecting")?;
    request.accept().await.context("accepting the session")
}

// ── Sessions and streams ────────────────────────────────────────────

async fn handle_session(conn: Connection, registry: Registry, sandbox: ScriptSandbox) {
    tracing::info!("WebTransport session connected");
    let default_key = registry.lock().await.default_key();
    loop {
        let (send, recv) = match conn.accept_bi().await {
            Ok(streams) => streams,
            Err(e) => {
                tracing::debug!("Session ended: {e}");
                break;
            }
        };
        let (registry, sandbox) = (registry.clone(), sandbox.clone());
        let default_key = default_key.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_stream(send, recv, &registry, &default_key, &sandbox).await {
                tracing::warn!("WebTransport stream: {e:#}");
            }
        });
    }
    tracing::info!("WebTransport session disconnected");
}

async fn handle_stream(
    mut send: SendStream,
    mut recv: RecvStream,
    registry: &Registry,
    default_key: &str,
    sandbox: &ScriptSandbox,
) -> anyhow::Result<()> {
    let first = read_message(&mut recv).await?;
    let header: Value = serde_json::from_slice(&first).context("the first message is not JSON")?;
    if header.get("method").is_some() {
        let reply = crate::rpc::handle(&header, registry, default_key, sandbox).await;
        return write_message(&mut send, reply.as_bytes()).await;
    }
    match (header["type"].as_str(), header["id"].as_str()) {
        (Some("document"), Some(key)) => sync_stream(send, recv, registry, key)
            .await
            .with_context(|| format!("syncing '{key}'")),
        _ => Err(anyhow!("the first message is no RPC and no document sync")),
    }
}

/// Keep one client and the server's copy of a document the same.
///
/// 1. client: its state vector
/// 2. server: the updates the client misses, then its own state vector
/// 3. client: the updates the server misses
/// 4. both: every later update, as it happens
async fn sync_stream(
    mut send: SendStream,
    mut recv: RecvStream,
    registry: &Registry,
    key: &str,
) -> anyhow::Result<()> {
    let client_sv = read_message(&mut recv).await?;
    let (missing, our_sv, mut updates) = {
        let mut reg = registry.lock().await;
        // Loads the document, or creates it: a new drawing starts here.
        let slot = reg.get_or_load(key)?;
        // Subscribed under the same lock as the diff, so that an update is
        // in one or the other, never in neither.
        let updates = slot.update_tx.subscribe();
        let missing = slot.sync_doc.encode_diff(&client_sv)?;
        (missing, slot.sync_doc.state_vector(), updates)
    };
    write_message(&mut send, &missing).await?;
    write_message(&mut send, &our_sv).await?;

    // What the client drew while it was away is news to the other clients.
    let from_client = read_message(&mut recv).await?;
    apply_client_update(registry, key, from_client).await?;
    tracing::info!("Yrs initial sync complete for '{key}'");

    // Reading a message takes several steps, so it must not be dropped half
    // way when an update goes out meanwhile: each direction runs on its own.
    tokio::select! {
        r = receive_updates(&mut recv, registry, key) => r,
        r = send_updates(&mut send, &mut updates, registry, key) => r,
    }
}

async fn receive_updates(
    recv: &mut RecvStream,
    registry: &Registry,
    key: &str,
) -> anyhow::Result<()> {
    loop {
        match read_message(recv).await {
            Ok(update) => apply_client_update(registry, key, update).await?,
            Err(e) => {
                tracing::debug!("Yrs sync stream closed for '{key}': {e}");
                return Ok(());
            }
        }
    }
}

async fn send_updates(
    send: &mut SendStream,
    updates: &mut broadcast::Receiver<Vec<u8>>,
    registry: &Registry,
    key: &str,
) -> anyhow::Result<()> {
    loop {
        let update = match updates.recv().await {
            Ok(update) => update,
            Err(RecvError::Lagged(n)) => {
                tracing::warn!("Client lagged {n} updates for '{key}', sending full state");
                match registry.lock().await.get(key) {
                    Some(slot) => slot.sync_doc.encode_state(),
                    None => return Err(anyhow!("the document went away")),
                }
            }
            Err(RecvError::Closed) => return Ok(()),
        };
        write_message(send, &update).await?;
    }
}

async fn apply_client_update(
    registry: &Registry,
    key: &str,
    update: Vec<u8>,
) -> anyhow::Result<()> {
    let bytes = update.len();
    let _held = lock_document(registry, key).await;
    let mut reg = registry.lock().await;
    let slot = reg
        .get_mut(key)
        .ok_or_else(|| anyhow!("the document went away"))?;
    slot.apply_client_update(update)?;
    tracing::info!(
        "Applied client update for '{key}' ({bytes} bytes, {} entities)",
        slot.document.entities.len()
    );
    Ok(())
}

// ── Framing ─────────────────────────────────────────────────────────

async fn write_message(send: &mut SendStream, data: &[u8]) -> anyhow::Result<()> {
    let mut frame = Vec::with_capacity(4 + data.len());
    frame.extend_from_slice(&(data.len() as u32).to_be_bytes());
    frame.extend_from_slice(data);
    send.write_all(&frame).await?;
    Ok(())
}

async fn read_message(recv: &mut RecvStream) -> anyhow::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(anyhow!("message too large: {len} bytes"));
    }
    let mut message = vec![0u8; len];
    recv.read_exact(&mut message).await?;
    Ok(message)
}

#[cfg(test)]
mod tests;

//! End to end, with real WebTransport clients.

use super::*;
use crate::script::tests::SANDBOX;
use cadview_core::sync::SyncDoc;
use cadview_core::Document;
use serde_json::json;
use std::time::Duration;
use wtransport::ClientConfig;

/// Long enough for a busy machine; a passing test never waits for it.
const PATIENCE: Duration = Duration::from_secs(20);

struct TestServer {
    port: u16,
    identity: Identity,
    registry: Registry,
    _dir: tempfile::TempDir,
}

impl TestServer {
    /// A running server on free loopback ports, without drawings.
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::FolderStore::new(dir.path().to_path_buf());
        let registry = Arc::new(Mutex::new(DocumentRegistry::new(Box::new(store))));
        let identity = Identity::self_signed(["localhost", "127.0.0.1", "::1"]).unwrap();
        let (port, endpoints) = bind_loopback(&identity).unwrap();
        tokio::spawn(serve(endpoints, registry.clone(), SANDBOX.clone()));
        TestServer {
            port,
            identity,
            registry,
            _dir: dir,
        }
    }

    async fn connect(&self) -> Connection {
        let url = format!("https://127.0.0.1:{}", self.port);
        connect(&url, &self.identity).await.unwrap()
    }
}

/// Connect to `url`, trusting only the certificate of `identity`.
async fn connect(url: &str, identity: &Identity) -> anyhow::Result<Connection> {
    let hash = identity.certificate_chain().as_slice()[0].hash();
    let config = ClientConfig::builder()
        .with_bind_default()
        .with_server_certificate_hashes([hash])
        .build();
    Ok(Endpoint::client(config)?.connect(url).await?)
}

async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(PATIENCE, f)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

/// A client's copy of a document, and its sync stream.
struct Peer {
    sync: SyncDoc,
    doc: Document,
    send: SendStream,
    recv: RecvStream,
}

impl Peer {
    fn new(id: u64, (send, recv): (SendStream, RecvStream)) -> Self {
        // A page marks the ids it gives out, so they never meet the server's.
        let mut doc = Document::new();
        doc.set_id_tag(cadview_core::ids::tag_from_client_id(id));
        Peer {
            sync: SyncDoc::new(id),
            doc,
            send,
            recv,
        }
    }

    /// Steps 1 and 2 of the handshake. Returns the server's state vector.
    async fn greet(&mut self, key: &str) -> Vec<u8> {
        let header = json!({ "type": "document", "id": key }).to_string();
        write_message(&mut self.send, header.as_bytes())
            .await
            .unwrap();
        write_message(&mut self.send, &self.sync.state_vector())
            .await
            .unwrap();
        self.receive().await;
        within("the server's state vector", read_message(&mut self.recv))
            .await
            .unwrap()
    }

    /// Step 3: what the server misses.
    async fn finish(&mut self, server_sv: &[u8]) {
        let update = self.sync.encode_diff(server_sv).unwrap();
        write_message(&mut self.send, &update).await.unwrap();
    }

    /// Draw a line locally. Returns the update to send.
    fn draw(&mut self) -> Vec<u8> {
        let line = r#"{"start":[0,0],"end":[10,0]}"#;
        let (_, update) = self
            .sync
            .apply_mutation(&mut self.doc, "addLine", line)
            .unwrap();
        update
    }

    async fn receive(&mut self) {
        let update = within("an update", read_message(&mut self.recv))
            .await
            .unwrap();
        self.sync.apply_update(&update).unwrap();
        // Like a page: the rebuilt document keeps this peer's id tag.
        self.doc.replace_keeping_solids(self.sync.to_document());
    }

    async fn receive_until(&mut self, entities: usize) {
        while self.doc.entities.len() < entities {
            self.receive().await;
        }
    }
}

async fn open(conn: &Connection) -> (SendStream, RecvStream) {
    conn.open_bi().await.unwrap().await.unwrap()
}

async fn rpc(conn: &Connection, request: Value) -> Value {
    let (mut send, mut recv) = open(conn).await;
    write_message(&mut send, request.to_string().as_bytes())
        .await
        .unwrap();
    let reply = within("an RPC reply", read_message(&mut recv))
        .await
        .unwrap();
    serde_json::from_slice(&reply).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_loopback_is_bound_and_localhost_reaches_it() {
    let identity = Identity::self_signed(["localhost"]).unwrap();
    let (port, endpoints) = bind_loopback(&identity).unwrap();
    for endpoint in &endpoints {
        let addr = endpoint.local_addr().unwrap();
        assert!(addr.ip().is_loopback(), "{addr}");
        assert_eq!(addr.port(), port);
    }

    let server = TestServer::start();
    let mut hosts = vec!["127.0.0.1", "localhost"];
    if endpoints.len() == 2 {
        hosts.push("[::1]");
    }
    for host in hosts {
        let url = format!("https://{host}:{}", server.port);
        let conn = within(host, connect(&url, &server.identity)).await;
        assert!(conn.is_ok(), "{host}: {:?}", conn.err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_handshake_does_not_stop_the_server() {
    let server = TestServer::start();
    let url = format!("https://127.0.0.1:{}", server.port);
    // A client that expects another certificate gives up half way.
    let other = Identity::self_signed(["localhost"]).unwrap();
    for _ in 0..3 {
        let refused = within("the refusal", connect(&url, &other)).await;
        assert!(refused.is_err());
    }
    within("a good client", server.connect()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_handshake_does_not_hold_up_others() {
    let server = TestServer::start();
    // A client behind a relay that passes its packets on and swallows every
    // answer: the server waits for a handshake that never completes.
    let relay = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let relay_port = relay.local_addr().unwrap().port();
    let server_port = server.port;
    let (relayed, mut first) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        let out = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut buf = [0u8; 2048];
        while let Ok(n) = relay.recv(&mut buf).await {
            let _ = out.send_to(&buf[..n], ("127.0.0.1", server_port)).await;
            let _ = relayed.try_send(());
        }
    });
    let url = format!("https://127.0.0.1:{relay_port}");
    let identity = server.identity.clone_identity();
    let stalled = tokio::spawn(async move { connect(&url, &identity).await.map(|_| ()) });
    within("the stalled client's first packet", first.recv()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let waiting = tokio::time::timeout(Duration::from_secs(5), server.connect());
    assert!(waiting.await.is_ok(), "held up by the stalled client");
    assert!(!stalled.is_finished(), "the stalled client is still trying");
    stalled.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_client_brings_along_reaches_the_others() {
    let server = TestServer::start();
    let conn = server.connect().await;
    let mut first = Peer::new(11, open(&conn).await);
    let sv = first.greet("new.dwg").await;
    first.finish(&sv).await;

    // The second client drew before it connected.
    let other = server.connect().await;
    let mut second = Peer::new(12, open(&other).await);
    second.draw();
    let sv = second.greet("new.dwg").await;
    second.finish(&sv).await;

    first.receive_until(1).await;
    let reg = server.registry.lock().await;
    assert_eq!(reg.get("new.dwg").unwrap().document.entities.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_during_the_handshake_is_not_lost() {
    let server = TestServer::start();
    let conn = server.connect().await;
    let mut slow = Peer::new(11, open(&conn).await);
    let sv = slow.greet("new.dwg").await;

    // The server has computed what this client misses; now that changes.
    let request = json!({
        "method": "addLine", "doc_id": "new.dwg",
        "args": { "start": [0, 0], "end": [10, 0] },
    });
    let reply = rpc(&conn, request).await;
    assert!(reply.get("error").is_none(), "{reply}");

    slow.finish(&sv).await;
    slow.receive_until(1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_arriving_in_pieces_survives_an_update_going_out() {
    let server = TestServer::start();
    let conn = server.connect().await;
    let mut peer = Peer::new(11, open(&conn).await);
    let sv = peer.greet("new.dwg").await;
    peer.finish(&sv).await;

    let update = peer.draw();
    let mut frame = (update.len() as u32).to_be_bytes().to_vec();
    frame.extend(update);
    let (start, rest) = frame.split_at(10);
    peer.send.write_all(start).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let request = json!({
        "method": "addCircle", "doc_id": "new.dwg",
        "args": { "center": [0, 0], "radius": 5 },
    });
    rpc(&conn, request).await;
    peer.receive().await;
    peer.send.write_all(rest).await.unwrap();

    within("the whole message", async {
        loop {
            let line_arrived = {
                let reg = server.registry.lock().await;
                let doc = &reg.get("new.dwg").unwrap().document;
                doc.entities
                    .iter()
                    .any(|e| matches!(e.shape, cadview_core::Shape::Line(_)))
            };
            if line_arrived {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_says_nothing_known_is_closed_and_the_session_goes_on() {
    let server = TestServer::start();
    let conn = server.connect().await;
    for first in [&b"\x00\x01"[..], b"{}", br#"{"type":"document"}"#] {
        let (mut send, mut recv) = open(&conn).await;
        write_message(&mut send, first).await.unwrap();
        let reply = within("the stream to close", read_message(&mut recv)).await;
        assert!(reply.is_err(), "{first:?}");
    }
    let reply = rpc(&conn, json!({ "method": "describe", "doc_id": "x" })).await;
    assert_eq!(reply["error"], "document 'x' not loaded");
}

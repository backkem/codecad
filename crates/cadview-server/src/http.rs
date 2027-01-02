//! HTTP server: serves dist/, document list API, cert hash injection, auth.

use crate::assets::{self, AssetProvider};
use crate::registry::DocumentRegistry;
use crate::reply;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Json};
use axum::routing::{get, post};
use axum::Router;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

pub struct HttpState {
    pub dist: Box<dyn AssetProvider>,
    pub cert_hash: Vec<u8>,
    pub wt_port: u16,
    pub registry: Arc<Mutex<DocumentRegistry>>,
    pub token: String,
    pub sandbox: crate::script::ScriptSandbox,
}

pub fn router(state: Arc<HttpState>) -> Router {
    Router::new()
        .route("/api/documents", get(documents_handler))
        .route("/api/run", post(run_handler))
        .route("/api/bake3d", get(bake3d_handler))
        .route("/api/jobs", get(jobs_handler))
        .route("/api/jobs/{id}", get(job_handler).delete(job_handler))
        .route("/", get(index_handler))
        .route("/{*path}", get(static_handler))
        .with_state(state)
}

// ── API handlers ────────────────────────────────────────────────────

async fn documents_handler(
    State(state): State<Arc<HttpState>>,
    req: axum::http::Request<axum::body::Body>,
) -> impl IntoResponse {
    // Auth check
    if let Err(resp) = check_bearer(&state.token, &req) {
        return resp.into_response();
    }
    let reg = state.registry.lock().await;
    let docs = reg.list_available();
    Json(docs).into_response()
}

fn check_bearer(
    expected: &str,
    req: &axum::http::Request<axum::body::Body>,
) -> Result<(), (StatusCode, String)> {
    let Some(auth) = req.headers().get(header::AUTHORIZATION) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            "Missing Authorization header".to_string(),
        ));
    };
    let Ok(val) = auth.to_str() else {
        return Err((
            StatusCode::UNAUTHORIZED,
            "Invalid Authorization header".to_string(),
        ));
    };
    let Some(token) = val.strip_prefix("Bearer ") else {
        return Err((
            StatusCode::UNAUTHORIZED,
            "Expected Bearer token".to_string(),
        ));
    };
    if token != expected {
        return Err((StatusCode::FORBIDDEN, "Invalid token".to_string()));
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct BakeQuery {
    /// Document key (default: the first available).
    doc: Option<String>,
    /// `cad.render`-style options as JSON (view, colours, materials, ...).
    options: Option<String>,
}

/// `GET /api/bake3d?doc=<key>[&options=<json>]`: the document's parts as
/// a prebaked 3D scene (the bytes `cad.bake3d` writes). The browser's 3D
/// view shows it until the page evaluates parts itself.
async fn bake3d_handler(
    State(state): State<Arc<HttpState>>,
    axum::extract::Query(q): axum::extract::Query<BakeQuery>,
    req: axum::http::Request<axum::body::Body>,
) -> impl IntoResponse {
    if let Err(resp) = check_bearer(&state.token, &req) {
        return resp.into_response();
    }
    let opts: serde_json::Value = match q.options.as_deref() {
        None | Some("") => serde_json::json!({}),
        Some(s) => match serde_json::from_str(s) {
            Ok(v) => v,
            Err(e) => return (StatusCode::BAD_REQUEST, format!("options: {e}")).into_response(),
        },
    };
    let key = match q.doc {
        Some(k) => k,
        None => state.registry.lock().await.default_key(),
    };
    // Waits for a script running on this document (its result is what a
    // viewer wants), never on the registry; bakes on a blocking thread.
    let asked = std::time::Instant::now();
    let baked = crate::registry::with_document_blocking(&state.registry, &key, true, move |doc| {
        let waited = asked.elapsed();
        (waited, crate::bake::bake_bytes(doc, &opts))
    })
    .await;
    let (waited, baked) = match baked {
        Ok(b) => b,
        Err(e) => return (StatusCode::NOT_FOUND, e).into_response(),
    };
    match baked {
        Ok((bytes, v)) => {
            let wait_ms = waited.as_secs_f64() * 1000.0;
            let bake_ms = v["ms"].as_f64().unwrap_or(0.0);
            tracing::info!(
                "GET /api/bake3d '{key}': waited {wait_ms:.0} ms for the document, baked in \
                 {bake_ms:.0} ms ({} parts, {} solids, {} triangles, {} bytes)",
                v["parts"],
                v["solids"],
                v["triangles"],
                bytes.len()
            );
            (
                [
                    (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    // How long the request waited for the document (a script
                    // running on it) and how long the bake took.
                    (
                        header::HeaderName::from_static("server-timing"),
                        format!("wait;dur={wait_ms:.1}, bake;dur={bake_ms:.1}"),
                    ),
                ],
                bytes,
            )
                .into_response()
        }
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, e).into_response(),
    }
}

/// `GET /api/jobs`: the server's jobs (`cad.jobs.list()`).
async fn jobs_handler(
    State(state): State<Arc<HttpState>>,
    req: axum::http::Request<axum::body::Body>,
) -> impl IntoResponse {
    if let Err(resp) = check_bearer(&state.token, &req) {
        return resp.into_response();
    }
    job_reply("jobs", serde_json::Value::Null)
}

/// `GET /api/jobs/<id>`: one job. `DELETE`: cancel it.
async fn job_handler(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    req: axum::http::Request<axum::body::Body>,
) -> impl IntoResponse {
    if let Err(resp) = check_bearer(&state.token, &req) {
        return resp.into_response();
    }
    let method = match *req.method() {
        axum::http::Method::DELETE => "cancelJob",
        _ => "job",
    };
    job_reply(method, serde_json::json!({ "job": id }))
}

fn job_reply(method: &str, args: serde_json::Value) -> axum::response::Response {
    match crate::jobs::jobs().call(method, &args) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(reply::error(e))).into_response(),
    }
}

// ── Static file handlers ────────────────────────────────────────────

async fn index_handler(State(state): State<Arc<HttpState>>) -> impl IntoResponse {
    let bytes = match state.dist.get("index.html") {
        Some(b) => b,
        None => {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Cannot read index.html").into_response();
        }
    };
    let html = String::from_utf8_lossy(&bytes).into_owned();

    // Inject cert hash, WT port, and auth token
    let hash_hex: Vec<String> = state
        .cert_hash
        .iter()
        .map(|b| format!("0x{b:02x}"))
        .collect();
    let inject = format!(
        r#"<script>window.__CADVIEW_WT_PORT={};window.__CADVIEW_CERT_HASH=new Uint8Array([{}]);window.__CADVIEW_TOKEN="{}";</script>"#,
        state.wt_port,
        hash_hex.join(","),
        state.token,
    );
    let html = html.replace("</head>", &format!("{inject}\n</head>"));

    Html(html).into_response()
}

async fn static_handler(
    State(state): State<Arc<HttpState>>,
    axum::extract::Path(path): axum::extract::Path<String>,
) -> impl IntoResponse {
    match state.dist.get(&path) {
        Some(bytes) => {
            let ct = assets::content_type(&path);
            ([(header::CONTENT_TYPE, ct)], bytes.into_owned()).into_response()
        }
        None => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

// ── Script execution ────────────────────────────────────────────────

async fn run_handler(
    State(state): State<Arc<HttpState>>,
    req: axum::http::Request<axum::body::Body>,
) -> impl IntoResponse {
    if let Err(resp) = check_bearer(&state.token, &req) {
        return resp.into_response();
    }

    let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("body: {e}")).into_response(),
    };
    let params: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("json: {e}")).into_response(),
    };

    let timeout = match timeout_param(&params["timeout"]) {
        Ok(t) => t,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(reply::error(e))).into_response(),
    };
    let doc_id = match params["doc_id"].as_str() {
        Some(id) => id.to_string(),
        None => state.registry.lock().await.default_key(),
    };

    let (sandbox, registry) = (&state.sandbox, &state.registry);
    let run = if let Some(path) = params["exec"].as_str() {
        // exec mode: load .js file from disk
        crate::script::exec_file(sandbox, registry, &doc_id, path, timeout).await
    } else {
        // program mode: run inline script
        let program = params["program"].as_str().unwrap_or("");
        let base_dir = std::env::current_dir().unwrap_or_default();
        crate::script::run_script(sandbox, registry, &doc_id, program, &base_dir, timeout).await
    };
    match run {
        Ok(output) => Json(output.to_reply()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(reply::error(e))).into_response(),
    }
}

/// The longest `timeout` a request may ask for, in seconds: a day.
const MAX_TIMEOUT_SECS: f64 = 86_400.0;

/// The `timeout` of a run in seconds (absent or null: the default).
fn timeout_param(given: &serde_json::Value) -> Result<Option<Duration>, String> {
    if given.is_null() {
        return Ok(None);
    }
    given
        .as_f64()
        .filter(|s| (0.0..=MAX_TIMEOUT_SECS).contains(s))
        .map(|s| Some(Duration::from_secs_f64(s)))
        .ok_or_else(|| {
            format!("timeout must be a number of seconds from 0 to {MAX_TIMEOUT_SECS}, got {given}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server on a free port, serving `dist` and the drawings next to it.
    async fn serve(dir: &std::path::Path) -> std::net::SocketAddr {
        let store = crate::store::FolderStore::new(dir.to_path_buf());
        let state = HttpState {
            dist: Box::new(assets::DiskAssets::new(dir.join("dist"))),
            cert_hash: vec![1, 2],
            wt_port: 1,
            registry: Arc::new(Mutex::new(DocumentRegistry::new(Box::new(store)))),
            token: "t".into(),
            sandbox: crate::script::tests::SANDBOX.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router(Arc::new(state))).await });
        addr
    }

    /// Send a request exactly as written (a client library would tidy up
    /// `..`), and return the status code and the body.
    async fn send(addr: std::net::SocketAddr, head: &str, body: &str) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "{head} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer t\r\n\
             Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, body.to_string())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn static_files_come_from_dist_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("dist")).unwrap();
        std::fs::write(dir.path().join("dist/app.js"), "app").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "secret").unwrap();
        let addr = serve(dir.path()).await;

        assert_eq!(send(addr, "GET /app.js", "").await, (200, "app".into()));
        for path in [
            "/../outside.txt",
            "/%2e%2e/outside.txt",
            "/..%2foutside.txt",
        ] {
            let (status, body) = send(addr, &format!("GET {path}"), "").await;
            assert_eq!(status, 404, "{path}: {body}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_timeout_is_a_bad_request() {
        let dir = tempfile::tempdir().unwrap();
        let addr = serve(dir.path()).await;
        for timeout in ["-1", "1e300", "1e19", "\"soon\""] {
            let body = format!(r#"{{"program":"return 1","timeout":{timeout}}}"#);
            let (status, reply) = send(addr, "POST /api/run", &body).await;
            assert_eq!(status, 400, "{timeout}: {reply}");
            let reply: Value = serde_json::from_str(&reply).unwrap();
            assert!(
                reply["error"].as_str().unwrap().contains("timeout"),
                "{reply}"
            );
        }
        for timeout in ["null", "20", "20.5"] {
            let body = format!(r#"{{"program":"return 1","timeout":{timeout}}}"#);
            let (status, reply) = send(addr, "POST /api/run", &body).await;
            assert_eq!(status, 200, "{timeout}: {reply}");
            let reply: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(
                reply,
                json!({ "ok": true, "value": "1", "stdout": "", "stderr": "" })
            );
        }
    }

    #[test]
    fn a_timeout_is_never_nan_or_infinite() {
        // JSON has no way to write these; `json!` turns them into null.
        assert_eq!(timeout_param(&json!(f64::NAN)), Ok(None));
        assert_eq!(timeout_param(&json!(0)), Ok(Some(Duration::ZERO)));
        assert!(timeout_param(&json!(MAX_TIMEOUT_SECS + 1.0)).is_err());
    }
}

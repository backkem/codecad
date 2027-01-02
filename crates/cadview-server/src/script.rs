//! Server-side script execution in a codelib sandbox.
//!
//! Scripts run in codelib's embedded JavaScript engine. Two preludes give
//! them the `cad` global: [`BRIDGE`] defines the `__cadCall` / `__rpcCall` /
//! `__readFile` functions over codelib's `host.call`, then `cad-api-setup.js`
//! (built from `web/src/cad-api.ts`) builds `cad` on top of them.
//!
//! The document is moved into the run's state and codelib hands it back when
//! the run ends, whatever the script did. All mutations are batched into a
//! single Yrs update that gets broadcast to connected browsers.

use crate::doc_io;
use crate::jobs::jobs;
use crate::paths::resolve_inside;
use crate::registry::DocumentRegistry;
use crate::reply;
use cadview_core::Document;
use codelib::{BoxFuture, Console, Failure, HostCalls, Limits, RunError, Sandbox};
use serde_json::{json, Value};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// The sandbox scripts run in. Cheap to clone.
pub type ScriptSandbox = Sandbox<RunState>;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Cap on the JS engine's memory. The document itself lives on the host.
const MEMORY_LIMIT: usize = 512 * 1024 * 1024;
/// Cap on captured stdout and stderr, each (what the old sandbox allowed).
const CONSOLE_LIMIT: usize = 64 * 1024 * 1024;
/// How deep `cad.exec` may nest.
const MAX_EXEC_DEPTH: u32 = 8;
/// A nested `exec` must end this long before its parent's deadline, so the
/// parent is never interrupted while the nested run holds the document.
const EXEC_MARGIN: Duration = Duration::from_millis(250);

/// Builds `globalThis.cad` from the bridge functions below.
const CAD_API_SETUP: &str = include_str!("../../../cad-client/cad-api-setup.js");

/// Script libraries that come with CodeCAD, by the name `cad.use` takes.
const BUNDLED: &[(&str, &str)] = &[(
    "flythrough",
    include_str!("../../../cad-client/lib/flythrough.js"),
)];

/// The globals `cad-api-setup.js` expects, on top of codelib's `host.call`.
///
/// They use `host.callRaw`, which passes strings through untouched: the JSON
/// text built by `cad-api-setup.js` reaches the host as-is and the host's
/// JSON text comes back as-is.
const BRIDGE: &str = r#"
const call = (method, text) => {
  try {
    return host.callRaw(method, text);
  } catch (e) {
    // Uncaught, this reads "Error: <message>", as it always has.
    if (e instanceof host.HostError) throw new Error(e.message);
    throw e;
  }
};
globalThis.__cadCall = (method, argsJson) => call("cad." + method, argsJson);
globalThis.__rpcCall = (method, argsJson) => call("rpc." + method, argsJson);
globalThis.__readFile = (path) => call("readFile", path);
globalThis.__loadLibrary = (name) => call("lib.load", String(name));
"#;

/// Output from a successful run.
#[derive(Debug, Clone)]
pub struct RunOutput {
    /// The program's return value: strings as-is, anything else as JSON.
    /// `None` when it returned nothing (or null, or "").
    pub value: Option<String>,
    /// Captured stdout (console.log output).
    pub stdout: String,
    /// Captured stderr (console.error output).
    pub stderr: String,
}

impl RunOutput {
    /// What every caller of a run gets back.
    pub fn to_reply(&self) -> Value {
        json!({
            "ok": true,
            "value": self.value,
            "stdout": self.stdout,
            "stderr": self.stderr,
        })
    }
}

/// What a run works on: the document, and where its file access is rooted.
pub struct RunState {
    pub document: Document,
    /// The DWG the document came from, for `saveDwg` with an `overlay`.
    source_dwg: Option<String>,
    /// Reads (`readFile`, `loadDwg`, `exec`, ...) resolve against this: the
    /// script's directory, or the working directory for inline scripts.
    read_base: PathBuf,
    /// Writes (`save`, `saveDwg`, `savePdf`, `render`) resolve against this.
    write_base: PathBuf,
    /// When this run will be interrupted.
    deadline: Instant,
    /// How many `exec`s deep this run is.
    depth: u32,
    /// The sandbox this run is on, for nested `exec`.
    sandbox: ScriptSandbox,
}

/// Build the sandbox. Call once at startup: the first start on a machine
/// compiles the JS engine (tens of seconds; cached on disk afterwards).
pub async fn create_sandbox() -> anyhow::Result<ScriptSandbox> {
    Ok(tokio::task::spawn_blocking(build_sandbox).await??)
}

fn build_sandbox() -> Result<ScriptSandbox, codelib::Error> {
    Sandbox::<RunState>::builder()
        .prelude("cad-bridge.js", BRIDGE)
        .prelude("cad-api-setup.js", CAD_API_SETUP)
        .host_calls(CadHost)
        .limits(
            Limits::default()
                .timeout(DEFAULT_TIMEOUT)
                .memory(MEMORY_LIMIT)
                .console(CONSOLE_LIMIT),
        )
        .build()
}

/// Run a script string against a document.
pub async fn run_script(
    sandbox: &ScriptSandbox,
    registry: &Arc<Mutex<DocumentRegistry>>,
    doc_key: &str,
    program: &str,
    base_dir: &Path,
    timeout: Option<Duration>,
) -> Result<RunOutput, String> {
    run_on_document(
        sandbox,
        registry,
        doc_key,
        program.to_string(),
        "script.js".to_string(),
        base_dir,
        timeout,
    )
    .await
}

/// Run a .js file from disk against a document.
pub async fn exec_file(
    sandbox: &ScriptSandbox,
    registry: &Arc<Mutex<DocumentRegistry>>,
    doc_key: &str,
    script_path: &str,
    timeout: Option<Duration>,
) -> Result<RunOutput, String> {
    let path = PathBuf::from(script_path);
    let abs_path = if path.is_absolute() {
        path.clone()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("cwd: {e}"))?
            .join(&path)
    };

    let program = std::fs::read_to_string(&abs_path)
        .map_err(|e| format!("read '{}': {e}", abs_path.display()))?;

    let base_dir = abs_path.parent().unwrap_or(Path::new("."));

    run_on_document(
        sandbox,
        registry,
        doc_key,
        program,
        script_path.to_string(),
        base_dir,
        timeout,
    )
    .await
}

async fn run_on_document(
    sandbox: &ScriptSandbox,
    registry: &Arc<Mutex<DocumentRegistry>>,
    doc_key: &str,
    program: String,
    name: String,
    base_dir: &Path,
    timeout: Option<Duration>,
) -> Result<RunOutput, String> {
    let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT);
    let sandbox = sandbox.clone();
    let registry = registry.clone();
    let doc_key = doc_key.to_string();
    let read_base = base_dir
        .canonicalize()
        .unwrap_or_else(|_| base_dir.to_path_buf());

    // On a task of its own, so a caller that goes away (an HTTP client
    // disconnecting) cannot drop the run while it holds the document.
    tokio::spawn(async move {
        // Hold the document for the whole run (runs on it are exclusive),
        // and the registry only to move the document out and back in, so
        // other requests do not wait for the script.
        let _held = crate::registry::lock_document(&registry, &doc_key).await;
        let (document, source_dwg) = {
            let mut reg = registry.lock().await;
            let slot = reg
                .get_or_load(&doc_key)
                .map_err(|e| format!("document '{}': {e}", doc_key))?;
            // Begin batch: all mutations produce a single Yrs update.
            slot.sync_doc.begin_batch(&slot.document);
            (
                std::mem::take(&mut slot.document),
                slot.source_dwg_path.clone(),
            )
        };

        let state = RunState {
            document,
            source_dwg,
            read_base,
            write_base: std::env::current_dir().unwrap_or_default(),
            deadline: Instant::now() + timeout,
            depth: 0,
            sandbox: sandbox.clone(),
        };
        let outcome = sandbox
            .script(program)
            .name(name)
            .timeout(timeout)
            .run_with(state)
            .await;

        // The state always comes back, error or not.
        let mut reg = registry.lock().await;
        let slot = reg
            .get_mut(&doc_key)
            .ok_or_else(|| format!("document '{}' went away during the run", doc_key))?;
        slot.document = outcome.state.document;
        slot.source_dwg_path = outcome.state.source_dwg;

        // End batch, broadcast single Yrs update.
        let update = slot.sync_doc.end_batch(&slot.document);
        slot.broadcast(update);
        drop(reg);

        to_output(outcome.result, outcome.console)
    })
    .await
    .map_err(|e| format!("script task: {e}"))?
}

/// Turn a run's result into what callers have always received.
fn to_output(result: Result<Value, RunError>, console: Console) -> Result<RunOutput, String> {
    let value = match result {
        Ok(Value::Null) => None,
        Ok(Value::String(s)) if s.is_empty() => None,
        Ok(Value::String(s)) => Some(s),
        Ok(other) => Some(other.to_string()),
        Err(RunError::Script(error)) => {
            let mut message = format!("program error: {}: {}", error.name, error.message);
            // Where it happened, in the user's program (not the preludes).
            if let Some(at) = error.stack.as_deref().and_then(program_frame) {
                message.push_str(&format!(" (at {at})"));
            }
            return Err(message);
        }
        Err(RunError::Timeout(timeout)) => {
            return Err(format!("execution timed out after {timeout:?}"))
        }
        Err(error) => return Err(format!("execution failed: {error}")),
    };
    Ok(RunOutput {
        value,
        stdout: console.stdout,
        stderr: console.stderr,
    })
}

/// The innermost stack frame that is not in a prelude, as `file:line:col`.
/// (`ScriptError::location` only reports the very first frame, which for an
/// error thrown from a `cad.*` call is inside a prelude.)
fn program_frame(stack: &str) -> Option<&str> {
    stack
        .lines()
        .filter_map(|frame| frame.split_once('@').map(|(_, at)| at.trim()))
        .find(|at| {
            !at.is_empty()
                && !at.starts_with("cad-bridge.js")
                && !at.starts_with("cad-api-setup.js")
        })
}

// ── Host side of `host.call` ────────────────────────────────────────

/// Answers the bridge's `cad.*`, `rpc.*` and `readFile` calls.
struct CadHost;

impl HostCalls<RunState> for CadHost {
    fn call<'a>(
        &'a self,
        state: &'a mut RunState,
        method: &'a str,
        args: &'a str,
    ) -> BoxFuture<'a, Result<String, Failure>> {
        Box::pin(async move {
            // `args` and the result are the raw strings of `host.callRaw`.
            let result = match method.split_once('.') {
                Some(("cad", m)) => {
                    guarded(|| cadview_core::cad_call(&mut state.document, m, args))
                }
                Some(("rpc", "exec")) => exec(state, args).await,
                Some(("rpc", m)) => guarded(|| rpc_call(state, m, args)),
                Some(("lib", "load")) => Ok(load_library(&state.read_base, args).to_string()),
                None if method == "readFile" => read_file(&state.read_base, args),
                _ => return Err(Failure::unknown_method(method)),
            };
            result.map_err(|message| Failure::new("cad", message))
        })
    }
}

/// Run a synchronous handler, turning a panic into an error so the
/// document stays in the run's state. A handler can be CPU-heavy (the
/// kernel evaluating parts, a render, a bake): on the multi-threaded
/// runtime it runs in `block_in_place`, so the executor moves its other
/// tasks (HTTP requests, sync streams) to other threads meanwhile.
fn guarded(f: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    let multi = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    let run = || std::panic::catch_unwind(AssertUnwindSafe(f));
    let result = if multi {
        tokio::task::block_in_place(run)
    } else {
        run()
    };
    result.unwrap_or_else(|panic| Err(reply::panic_message(panic)))
}

/// Resolve a read path relative to the script's directory.
fn resolve_read(base: &Path, p: &str) -> Result<PathBuf, String> {
    doc_io::under(base, p)
        .canonicalize()
        .map_err(|e| format!("resolve '{p}': {e}"))
}

/// `cad.readFile`: reads stay inside the script's directory.
fn read_file(root: &Path, path: &str) -> Result<String, String> {
    let resolved = resolve_inside(root, path)?;
    std::fs::read_to_string(&resolved).map_err(|e| format!("read '{path}': {e}"))
}

/// Read the images that render options `args` name (textures and cards)
/// into the document, relative to the script and under the same rule as
/// `cad.readFile`. An image already loaded under that name is kept.
fn load_images(doc: &mut Document, root: &Path, args: &str) -> Result<(), String> {
    let a = parse_args(args)?;
    for name in cadview_core::solid::scene::texture_names(&a) {
        if doc.images.contains_key(&name) {
            continue;
        }
        let bytes = resolve_inside(root, &name)
            .and_then(|path| std::fs::read(path).map_err(|e| e.to_string()))
            .map_err(|e| format!("image '{name}': {e}"))?;
        doc.add_image(&name, &bytes)?;
    }
    Ok(())
}

/// `cad.use(name)`: the text of the script `lib/<name>.js` under `root`,
/// as the JSON `{id, code}`, or `{error}`. A name is a plain word (letters,
/// digits, `-`, `_`), so it is never a path; the file is read under the
/// same rule as `cad.readFile`. Without such a file, a library of that name
/// that comes with CodeCAD ([`BUNDLED`]).
pub fn load_library(root: &Path, name: &str) -> Value {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !plain {
        return reply::error(format!(
            "a library name is letters, digits, '-' and '_', got {name:?}"
        ));
    }
    let id = format!("lib/{name}.js");
    let own = BUNDLED.iter().find(|(n, _)| *n == name);
    match read_file(root, &id) {
        Ok(code) => json!({ "id": id, "code": code }),
        Err(_) if own.is_some() && !root.join(&id).exists() => {
            json!({ "id": id, "code": own.expect("checked").1 })
        }
        Err(_) if !root.join(&id).exists() => {
            reply::error(format!("library \"{name}\" not found (no file {id})"))
        }
        Err(e) => reply::error(format!("library \"{name}\": {e}")),
    }
}

fn parse_args(args: &str) -> Result<Value, String> {
    serde_json::from_str(args).map_err(|e| e.to_string())
}

/// The synchronous rpc methods: file operations, with the script's path
/// rules. Everything else goes straight to `cadview_core::cad_call`.
fn rpc_call(state: &mut RunState, method: &str, args: &str) -> Result<String, String> {
    let doc = &mut state.document;
    let reply = match method {
        "loadElmt" | "loadElmtDir" | "loadDwgAsBlock" => {
            let mut a = parse_args(args)?;
            let path = a["path"]
                .as_str()
                .ok_or(format!("{method}: path required"))?;
            let resolved = resolve_read(&state.read_base, path)?;
            a["path"] = Value::String(resolved.to_string_lossy().to_string());
            return doc_io::document_call(doc, method, &a.to_string());
        }
        "save" | "saveDwg" | "saveJson" | "savePdf" => {
            let source = state.source_dwg.as_deref();
            doc_io::save(doc, method, &parse_args(args)?, source, |p| {
                doc_io::under(&state.write_base, p)
            })?
        }
        "loadDwg" | "loadJson" => {
            let loaded = doc_io::load(doc, method, &parse_args(args)?, |p| {
                resolve_read(&state.read_base, p)
            })?;
            if loaded.source_dwg.is_some() {
                state.source_dwg = loaded.source_dwg;
            }
            loaded.reply
        }
        "render" => {
            load_images(doc, &state.read_base, args)?;
            doc_io::render(doc, args, &state.write_base)?
        }
        "bake3d" => {
            load_images(doc, &state.read_base, args)?;
            doc_io::bake(doc, args, &state.write_base)?
        }
        "renderVideo" => {
            load_images(doc, &state.read_base, args)?;
            doc_io::render_video(doc, args, &state.write_base)?
        }
        "jobs" | "job" | "cancelJob" => jobs().call(method, &parse_args(args)?)?,
        _ => return cadview_core::cad_call(doc, method, args),
    };
    Ok(reply.to_string())
}

/// `cad.exec(path)`: run another script file against the same document.
///
/// The nested run gets the document by value and hands it back through its
/// own outcome, exactly like a top-level run. Its time budget ends before
/// this run's deadline, so the parent is never interrupted while the nested
/// run holds the document.
async fn exec(state: &mut RunState, args: &str) -> Result<String, String> {
    let a = parse_args(args)?;
    let path_str = a["path"].as_str().ok_or("exec: path required")?;
    let resolved = resolve_read(&state.read_base, path_str)?;
    let program = std::fs::read_to_string(&resolved)
        .map_err(|e| format!("exec read '{}': {e}", resolved.display()))?;
    if state.depth >= MAX_EXEC_DEPTH {
        return Err(format!("exec: nested more than {MAX_EXEC_DEPTH} deep"));
    }
    let left = state
        .deadline
        .saturating_duration_since(Instant::now())
        .saturating_sub(EXEC_MARGIN);
    if left.is_zero() {
        return Err("exec: no time left".to_string());
    }
    let timeout = left.min(DEFAULT_TIMEOUT);

    let nested = RunState {
        document: std::mem::take(&mut state.document),
        source_dwg: state.source_dwg.take(),
        read_base: resolved
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf(),
        write_base: state.write_base.clone(),
        deadline: Instant::now() + timeout,
        depth: state.depth + 1,
        sandbox: state.sandbox.clone(),
    };
    let outcome = state
        .sandbox
        .script(program)
        .name(path_str)
        .timeout(timeout)
        .run_with(nested)
        .await;
    state.document = outcome.state.document;
    state.source_dwg = outcome.state.source_dwg;

    let output = to_output(outcome.result, outcome.console).map_err(|e| format!("exec: {e}"))?;
    Ok(output.to_reply().to_string())
}

#[cfg(test)]
pub(crate) mod tests;

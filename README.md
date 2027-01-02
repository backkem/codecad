<p align="center" style="font-size:2em;font-weight:bold">CodeCAD</p>

**CodeCAD: CAD you can program.** Exact 2D drawings and 3D solid models
from one script. Drawings are what you hand over. Models are where you
think.

Write a script that models parts, checks them with rules you write, and
documents them: drawings, part lists, DWG and PDF. Every operation is a
function call, so an AI agent can drive it too. Open .dwg files in the
browser and edit them live across browsers.

The name is the design. **Code** brings the meaning: the use case, the
domain, the rules. **CAD** is the core: generic, exact drawing and shape
work. The two meet in one function-call API, built agent-first.

<p align="center">
  <img src="docs/brand/readme-hero.png" alt="CodeCAD" width="100%">
</p>

**[Try it in your browser](https://backkem.github.io/codecad/app/)** -- no install needed.
**[Examples](https://backkem.github.io/codecad/gallery.html)**: models and
drawings, each with its script.

Built in Rust and WASM. No license server, no vendor lock-in. You own the
tool and the data.

## Features

**Drawings (2D)**

- **DWG viewer and editor**: opens .dwg files (R13-R2018) with infinite
  vector zoom. Dual renderer: Vello (GPU compute, WebGPU) with egui CPU
  fallback.
- **Multi-document tabs**: several drawings side-by-side, each with
  isolated camera, layers, and undo history.
- **Scriptable**: every drawing operation is a function call you can
  drive from the console, a script, or your own code.
- **Output**: DWG, PDF and PNG.

**Models (3D)**

- **Solid parts**: extrude, revolve, sweep, loft, cut, union, holes,
  fillets and chamfers, kept as exact feature trees. Copies share one
  definition; attributes say what a part is.
- **Checks**: set queries (overlaps, contacts, distances, containment) for
  rules you write in script.
- **Renders**: a fast working render and a path-traced presentation
  render, in the viewer and to PNG; a realtime render close to the
  path-traced look, for films and PNGs.
- **Films**: a camera written as a function of time, exported as AV1 in
  MP4 and played in the 3D view.
- **Drawings from models**: exact projected views (`cad.project`) for
  shop drawings, and part lists from attributes.
- **Prebaked scenes**: a model saved with `cad.bake3d` opens anywhere
  without the solid kernel; the kernel loads only when something new has
  to be built.

**One API, in the page or with the server.** The same calls and the same
core run in the browser and in `cadview-server`. Run the server when you
want:

- **Real-time sync**: edits propagate instantly to all connected browsers
  via Yrs CRDT over WebTransport.
- **Sandboxed scripts**: JS in a [codelib](https://github.com/backkem/codelib)
  sandbox (wasmtime) with direct document access, with files written to
  disk. Mutations batch and broadcast to all viewers.
- **HTTP API**: `POST /api/run` to execute scripts from curl, CI, or MCP.

**General by design**: the core knows geometry, not what it means. A floor
plan, a schematic, a machine part or a play tower is your script's
knowledge, built on the same generic calls and queries.

**Direction**: models as the input to fabrication (3D printing, CNC). Not
a feature today.

## Install

Grab a binary from the [latest release](https://github.com/backkem/codecad/releases/latest).
One file, no runtime deps: the frontend, the WASM renderer and the
script sandbox are all baked in.

```bash
# Linux / macOS (pick your target triple)
tar xzf codecad-v0.1.0-x86_64-unknown-linux-gnu.tar.gz
./codecad-v0.1.0-x86_64-unknown-linux-gnu/codecad path/to/file.dwg
```

Windows: unzip and run `codecad.exe`. On macOS, first run needs
`xattr -d com.apple.quarantine codecad` (the binaries are unsigned).

Builds are published for Windows x64, Linux x64/arm64, and macOS
Intel/Apple Silicon. Run `codecad --help` for flags.

## Quick start

Building from source needs `wasm-bindgen-cli`, Node.js + pnpm, and
[just](https://github.com/casey/just).

```bash
just build   # WASM + frontend + server

# Serve a DWG
RUST_LOG=info cargo run -p cadview-server --release -- path/to/file.dwg

# Or a folder of DWGs
RUST_LOG=info cargo run -p cadview-server --release -- ./drawings/
```

Opens at http://localhost:8765. Drag-and-drop .dwg files onto the page.

## Architecture

A Rust workspace and one TypeScript + React frontend. All CAD logic is in
`cadview-core`; the browser and the server are thin shells around it.

| Crate | Role |
|-------|------|
| `cadview-core` | Document model, DWG reading and writing, `cad_call` dispatcher, solid parts as feature trees, Yrs CRDT sync. Compiles for wasm32 and native. Links no solid kernel, GPU or network code. |
| `cadview-render`, `cadview-render3d` | Draw what core decides: 2D display lists (Vello on the GPU, or a CPU rasterizer) and 3D scenes (working raster, path tracer). |
| `cadview-video` | Encodes frames as AV1 in MP4 for film exports. |
| `cadview-solid`, `cadview-kernel-wasm` | The solid kernel behind core's `SolidKernel` trait, and the same kernel as a module the browser loads on demand. |
| `cadview-web` | The browser shell: sessions, canvases, wasm-bindgen exports. |
| `cadview-server` | The `codecad` binary: HTTP (axum) and WebTransport (wtransport), document store, server-side scripts on [codelib](https://github.com/backkem/codelib). |
| `mtext`, `cadview-elmt` | Parsers for DWG MText and QElectroTech symbols. |
| `solid-harness`, `solid-corpus` | Test tools for the solid kernel. Never shipped. |

The server is a local tool: it listens on this machine only. Scripts it
runs may read and write files as you can.

See [docs/architecture.md](docs/architecture.md) for the full design and
[AGENTS.md](AGENTS.md) for contributor/agent orientation.

## Docs

- [API surface](docs/api-surface.md) -- full JS API, block system, worked exercises
- [Drawing skill](SKILL.md) -- techniques, patterns, fillet/offset rules
- [2D examples](examples/index.md) and [3D examples](examples/3d/index.md) -- scripts with their outputs
- [Contributing](CONTRIBUTING.md) -- build, test, code style

## License

[MIT](LICENSE)

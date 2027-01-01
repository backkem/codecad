# CodeCAD architecture

<p align="center">
  <img src="brand/architecture-hero.png" alt="CodeCAD architecture" width="100%">
</p>

CodeCAD is CAD you can program: exact 2D drawings and 3D solid models
from one script. 2D is still the base: plans and documentation are what
you hand over. 3D is the thinking space: where you model and check, and
later the input to fabrication (printing, CNC), which is a direction and
not a feature today.

It is a browser viewer and editor with a Rust server backend. Reads DWG
via acadrust, dual GPU renderer (Vello compute-based + egui fallback),
syncs bidirectionally between server and browser(s) via Yrs CRDT over
WebTransport. Multi-document tabs with per-session isolation. Solid
parts live in the same document; the server's kernel builds them, and
the browser shows them from prebaked scenes or an optional kernel module
(`docs/3d-design.md`).

## Why this exists

.dwg floor plans are everywhere, but viewing and editing them still requires
heavyweight desktop software. We want to:

1. View them in a browser with infinite zoom (no rasterization)
2. Open multiple drawings side-by-side in tabs
3. Overlay electrical/plumbing/network plans
4. Edit via conversation with an AI agent, see changes in real time
5. Edit from multiple browser tabs or from server-side automation
6. Drag-and-drop new DWG files to view instantly
7. Model what a drawing documents as solid parts, check them by rules in
   script, and draw them again from the model

## Stack

```
 Browser (Chrome, WebGPU)                    Server (cadview-server)
 ┌──────────────────────────┐               ┌──────────────────────────┐
 │ React UI                 │   QUIC/TLS    │ axum (HTTP)              │
 │  TabBar + DocPicker      │◄════════════►│  GET /api/documents      │
 │  ViewportContainer(s)    │ WebTransport  │  serves dist/            │
 │                          │               │  bearer token auth       │
 │ SessionRegistry          │  per-doc      │                          │
 │  N sessions in memory    │  sync streams │ DocumentStore            │
 │  M visible (rendered)    │               │  SingleFileStore         │
 │  1 js_target for API     │               │  FolderStore             │
 │                          │               │                          │
 │ Per session:             │  per-doc      │ DocumentRegistry         │
 │  Document (cadview-core) │  Yrs sync     │  lazy load from store    │
 │  SyncDoc (Yrs peer)      │               │  auto-create empty slots │
 │  Camera + RenderCache    │               │                          │
 │  Vello/egui renderer     │  RPC          │ Per document:            │
 │  hidden layers           │  streams      │  Document + SyncDoc      │
 │                          │               │  broadcast channel       │
 │ cad.ts typed API         │               │                          │
 └──────────────────────────┘               │                          │
                                            │ Sandbox (codelib)        │
  curl / MCP / cad.exec()                   │  JS engine in wasmtime   │
  POST /api/run ───────────────────────────►│  host.call: cad, files   │
                                            │  batch -> Yrs broadcast  │
                                            └──────────────────────────┘
```

## Multi-document model

### Three-tier session state

| Tier | Meaning | Count |
|------|---------|-------|
| Open | In memory, syncing via Yrs over WebTransport | N (all open sessions) |
| Visible | Has a `<canvas>` and a renderer drawing it | M (currently 1, future: split view) |
| JS target | Which session `cad.*` calls operate on | 1 (set by `cad.useSession()`) |

### Document lifecycle

1. **Server-loaded**: CLI arg or folder scan, pre-loaded into registry
2. **Browser-opened**: user clicks in DocumentPicker, `cad.sessions.create(id)` opens sync stream, server lazy-loads from store
3. **Drag-and-drop**: user drops .dwg file, parsed in WASM via `session_load_dwg`, synced to server (auto-creates empty slot, Yrs pushes content)
4. **New drawing**: empty session created, synced to server, user draws via `cad.*` API

### Session isolation

Each `DocumentSession` (WASM side) bundles:
- `Document` (entity list, layers, blocks, undo/redo)
- `SyncDoc` (Yrs peer with entity/layer/block YMaps)
- `Camera` (center, zoom, initialized flag)
- `RenderCache` (egui path: tessellated fills, arcs, curves)
- `hidden_layers` (per-session layer visibility)
- `screen_size` (for zoomTo calculations)

No shared mutable state between sessions. `cadview-core` has zero
global state, so N documents run in parallel without interference.

### Document store

S3-like flat key space. Keys are slash-separated paths
(e.g. `sub/floor-plan.dwg`). UI groups by prefix as virtual folders.

| Implementation | CLI usage | Behavior |
|---------------|-----------|----------|
| `SingleFileStore` | `cadview-server file.dwg` | One key, pre-loaded |
| `FolderStore` | `cadview-server ./drawings/` | Recursive scan, lazy load |
| `FolderStore` | `cadview-server` (no args) | Scans cwd |

`DocumentRegistry` wraps the store. `get_or_load(key)` lazy-loads
from the store on first access. Unknown keys (new client drawings)
get empty slots created automatically.

## Crate layout

See [AGENTS.md](../AGENTS.md), "Crate layout": one annotated tree, kept in
one place.

## DWG parsing

acadrust reads DWG R13-R2018. Entity coverage (model space 99.8%,
block defs 90.5%):

| Type        | Count | kurbo mapping                        |
|-------------|------:|--------------------------------------|
| Line        | 4,262 | `kurbo::Line`                        |
| Hatch       | 457   | boundary paths -> Lines/Arcs/Polylines |
| Arc         | 273   | `kurbo::Arc` -> `BezPath`            |
| Insert      | 169   | affine transform + block flatten     |
| MText/Text  | 154   | skrifa glyph outlines -> polylines   |
| Dimension   | 105   | anonymous block (`*D*`) expansion    |
| Spline      | 71    | De Boor NURBS evaluation -> polyline |
| LwPolyline  | 33    | bulge-to-arc tessellation -> polyline|
| Circle      | 6     | `kurbo::Circle`                      |
| Ellipse     | 1     | parametric tessellation -> polyline  |

## Sync protocol

### Stream classification

Each bidi stream on a WebTransport connection is classified by its
first message:

| First message | Type | Behavior |
|--------------|------|----------|
| JSON with `method` field | RPC | One-shot request/response, `doc_id` field routes to document |
| JSON with `{type:"document", id}` | Sync header | Long-lived Yrs sync for the named document |

### Per-document sync

Each document gets its own sync stream + `tokio::sync::broadcast`
channel. Multiple documents can sync simultaneously on one WT
connection.

### Sync handshake

1. Client sends sync header: `{type:"document", id:"floor-plan.dwg"}`
2. Client sends Yrs state vector
3. Server sends update (diff against client SV)
4. Server sends its state vector
5. Client sends its update. The browser leaves this message empty and
   sends what the server is missing as its first ordinary update instead
6. Continuous: mutations on either side produce Yrs deltas, sent over
   the sync stream. The server applies each one and broadcasts it, byte
   for byte, to every client of the document, its sender included. An
   update that says nothing is neither sent nor broadcast.

The browser side is `web/src/sync.ts`. The echo of its own update tells a
page that the server has applied it: a save, render or other server call
first sends the pending edits of every session and waits for the echo of
the current one (up to 5 s, then it goes ahead with a console warning).
When the connection is lost, one loop reconnects (after 1 s, doubling up to
30 s) and syncs every open session again. A stream that ends on its own is
reopened the same way. Edits made in between are sent by the handshake.

### Peers and ids

Peers edit at the same time without asking each other, so two things must
differ between them:

- **The Yrs client id.** Yrs numbers each peer's edits under it. Two peers
  with one id never converge. `SyncDoc::with_random_id` picks a random one
  per peer and lifetime.
- **The ids of new entities, parts and definitions.** An id is a `u64`:
  `(tag << 32) | counter`. The server, scripts, files and standalone pages
  have tag 0, so their ids are `e_1`, `e_2`, ... A page that syncs takes a
  random 20-bit tag per document, so an entity drawn there is called, say,
  `e_2985002270720002`. The counter is one past the largest counter seen
  from any peer, and never goes back, not on undo either. Ids stay below
  2^53, so JavaScript numbers hold them.

Draw order is (counter, tag), not the plain number: `ids::draw_order` in
cadview-core, which also documents the scheme in full (`src/ids.rs`).

### Auth

- **HTTP**: `Authorization: Bearer <token>` on `/api/*` routes
- **WebTransport**: no token. Like HTTP, it listens on the loopback
  addresses only, and a page needs the certificate hash the server puts
  into the HTML
- **Default**: `CADVIEW_TOKEN` env var, falls back to `"cadview-local-dev"`

## Rendering

Dual renderer: Vello (GPU compute, default) with egui (CPU) fallback.
Both compile into the same WASM binary. JS host auto-detects WebGPU
at startup, override with `?renderer=egui` or `?renderer=vello`.

### Vello renderer (vello_render.rs)

Vello renders kurbo BezPaths directly on the GPU via compute shaders.
`Shape::to_bezpath()` (cadview-core) converts every entity type to a
BezPath once, cached per entity ID. No CPU tessellation or
zoom-dependent recomputation.

Pipeline: build `vello::Scene` (fills + strokes with single
world-to-screen Affine) -> `render_to_texture` (Rgba8Unorm
intermediate) -> `TextureBlitter::copy` to surface (Bgra8Unorm on
Windows). Demand-driven: input events schedule rAF, zero frames
when idle.

### egui renderer (main.rs, CadViewApp)

eframe `WebRunner` per canvas. CPU tessellation via `RenderCache`
(arcs, curves, fills cached per entity per zoom level). Only calls
`request_repaint()` on drag/scroll/zoom, idle otherwise.

### Shared across both renderers

WASM exports `start_renderer(canvas_id, session_id, renderer_type)`.
Both read from the same `SessionRegistry` (Document, Camera, layers).
Block/text expansion is cached per renderer instance.

### Screen-space LOD (both renderers)

Per-entity, per-frame:
1. **Frustum cull**: skip entities whose world-space bbox is outside viewport
2. **Size cull**: skip entities whose screen-space diagonal < 0.5px
3. **Alpha fade**: smoothstep from 0 to full opacity between 0.5-8px
4. **Full render**: entities > 8px draw at 1px stroke, full opacity

## AI-native drawing

The `cad_call` ABI enables "talk to Claude, Claude draws." Agents
write JS drawing code, execute via browser devtools or server RPC,
changes sync to all viewers in real time.

```js
// Agent selects which drawing to work on
cad.useSession("floor-plan.dwg")

// Then draws normally
cad.addCircle([4000, 300], 25, { layer: "F_SANITAIR" })
cad.addLine(...)

// cad_call -> Document mutation -> Yrs delta -> all browsers update
```

Multi-document support means an agent can work on multiple drawings
in sequence without reloading:

```js
cad.useSession("ground-floor.dwg")
// ... add electrical layout ...

cad.useSession("first-floor.dwg")
// ... add electrical layout ...
```

## Semantics live in code

The name is the split: CodeCAD is code plus CAD. Code brings the meaning
(the use case, the domain, the rules). CAD is the core, mostly generic
drawing and shape work. The package is agent-first: everything a script
or an agent needs is a function call.

CodeCAD is general because it does not know what a drawing means. The
core stores exact geometry, layers, blocks and (soon) solids, and answers
geometric questions. What the geometry stands for (a room, a wall
socket, a copper track on a net, a shelf in a cut list) is knowledge that
lives in the script that drew it, or in the data handed to that script.

This is a deliberate split, and it shapes the API:

- **The core gets mechanisms, the script gets meaning.** Before adding
  something to the core, ask whether another domain would need the same
  thing. A clearance rule between two nets is domain logic. "Which pairs
  from set A and set B are closer than d" is a mechanism: a floor plan, a
  circuit board and a sheet-metal layout all want it.
- **The ABI must be high bandwidth.** If meaning lives in the script, the
  script has to ask big questions cheaply. Queries work on whole sets,
  filter at the source, and return everything in one call: all pairs
  within a distance, all overlaps between two layers, the union or offset
  of a selection. A rule that needs one call per entity pair does not
  scale, so the expensive geometric primitive moves into the core while
  the rule that uses it stays in the script. No domain query language:
  results are plain arrays (see `docs/api-surface.md`, design principles).
- **Entities carry attributes the core does not interpret.** A script
  needs to mark geometry with its own facts (which net, which part
  number, which room) and get them back from queries. The core's job is
  to store such key and value pairs, keep them through save, sync and
  undo, and filter on them. It never acts on their meaning. Built in rung
  A8 (`attrs.rs`; `docs/api-surface.md`, "Attributes and set queries"),
  together with the set queries named in the point above
  (`pairsWithin`, `overlapping`, `inside`, `nearest` in `setquery.rs`).
- **Checks derive, then compare.** With meaning in one place and geometry
  in another, a domain library can verify its own output independently:
  recompute the fact from the finished geometry and compare it with what
  the script intended. Connectivity extracted from the drawn copper
  against the intended netlist is the example in
  `docs/pcb-direction.md`. The 3D test harness
  (`docs/3d-test-harness.md`) rests on the same idea.

Domain libraries follow from this. A library for a domain (drafting
conventions today, woodworking or circuit boards later) is TypeScript or
JavaScript that runs in the script sandbox and in the browser, and uses
only the public `cad.*` API. It is never compiled into the core and is not
part of the `cad` API prelude, so the core has no knowledge of any
domain and a library can live outside this repository.
`examples/lib/drafting.js` is the first one.

The limit of this split: it holds while code is the editor. A person who
drags an entity in the viewer changes geometry without the script's
knowledge, and nothing in the core can tell that a domain rule broke.
Domain libraries therefore treat the drawing as an output to be
re-checked, not as the place where meaning is kept.

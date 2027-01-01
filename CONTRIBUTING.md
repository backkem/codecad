# Contributing to CodeCAD

## Prerequisites

- **Rust** (stable toolchain) with the browser target:
  `rustup target add wasm32-unknown-unknown`
- **wasm-bindgen-cli**, in the version of the `wasm-bindgen` crate in
  `Cargo.lock`: `cargo install wasm-bindgen-cli --version <version>`
- **Node.js** (22+) and **pnpm** (10+)
- **just** (task runner): `cargo install just`
- **codelib**: the server's script sandbox, fetched by cargo as a git
  dependency (no checkout needed). Its JS engine is prebuilt; the first server start
  compiles it to native code (~25 s), cached afterwards.

## Building

```bash
just build          # full build: WASM + frontend + server
just build-wasm     # Rust -> WASM + wasm-bindgen
just build-web      # Vite bundles TS/React into dist/
just build-server   # native server binary
```

After changing Rust code in `cadview-web`, you need both `just build-wasm`
AND `just build-web` (Vite hashes the WASM filename).

## Running

```bash
# Serve a DWG file
RUST_LOG=info cargo run -p cadview-server --release -- path/to/file.dwg

# Serve a folder of DWGs
RUST_LOG=info cargo run -p cadview-server --release -- ./drawings/

# Frontend dev mode (Vite HMR, no server)
cd web && pnpm dev
```

## Running tests

```bash
just lint           # formatting, clippy, Biome, types: what CI checks
just test           # every crate except the two below
just test-solids    # kernel adapter and solid harness, release, minutes
cargo test -p cadview-core   # one crate
```

## Project layout

See [AGENTS.md](AGENTS.md) for the full crate layout and design decisions.

Short version: all CAD logic goes in `cadview-core`. The web and server
crates are thin shells for rendering and I/O. When adding functionality,
default to putting it in core unless it genuinely cannot compile on both
wasm32 and native targets.

## Code style

- `cargo clippy --workspace --all-targets` must pass with zero warnings.
  CI runs it with the Rust version pinned in `.github/workflows/ci.yml`.
- TypeScript: `pnpm lint` (Biome) must pass.
- Geometry in the document model is always abstract/mathematical (arcs as
  center+radius+angles, curves as BezPaths). Flattening happens at render
  time only.
- The `cad_call` ABI is the universal entry point for mutations and queries.
  Add new methods there, not as separate exports.

## Pull requests

- Keep PRs focused: one feature or fix per PR.
- Include tests for new `cad_call` methods, next to the method in
  `cadview-core/src/dispatch/`.
- Run `just lint` and `just test` before pushing, and `just test-solids`
  when you touch solid parts or the kernel adapter. CI runs all three.

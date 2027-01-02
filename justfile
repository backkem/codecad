# CodeCAD build recipes

# The film encoder's assembly: the same files several times faster. It needs
# nasm (2.15 or newer) on x86-64, so it is built in when that is there.
video_asm := `case "$(uname -m)" in arm64|aarch64) has=1;; *) command -v nasm >/dev/null 2>&1 && has=1;; esac; [ -n "${has:-}" ] && echo "--features video-asm" || true`

# Build everything: WASM + frontend + server
build: build-wasm build-web build-server

# Build WASM (cadview-web -> wasm32)
build-wasm:
    cargo build -p cadview-web --target wasm32-unknown-unknown --release
    wasm-bindgen target/wasm32-unknown-unknown/release/cadview-web.wasm --out-dir dist --web

# Build frontend (Vite bundles TS/React + WASM into dist/)
build-web:
    cd web && pnpm build

# Build sandbox API setup (cad-api.ts -> IIFE for server-side scripts)
build-sandbox-api:
    cd web && pnpm exec vite build --config vite.sandbox.config.ts

# Build server (rebuilds sandbox API first)
build-server: build-sandbox-api
    cargo build -p cadview-server --release {{video_asm}}

# Build single packed binary (frontend + WASM baked in)
build-packed: build-wasm build-web build-sandbox-api
    cargo build -p cadview-server --release --features embedded-dist {{video_asm}}

# Package an all-in-one release archive for the host platform.
# Mirrors .github/workflows/release.yml; tag defaults to "dev".
package tag="dev": build-wasm clean-dist build-web build-sandbox-api build-packed
    #!/usr/bin/env bash
    set -euo pipefail
    target=$(rustc -vV | sed -n 's/^host: //p')
    ext=""
    if [[ "$target" == *windows* ]]; then ext=".exe"; fi
    dir="codecad-{{tag}}-${target}"
    rm -rf "release/$dir" && mkdir -p "release/$dir"
    cp "target/release/cadview-server${ext}" "release/$dir/codecad${ext}"
    cp README.md LICENSE THIRD-PARTY-NOTICES.md "release/$dir/"
    cd release
    if [[ "$target" == *windows* ]]; then
      rm -f "$dir.zip" && 7z a "$dir.zip" "$dir" >/dev/null && archive="$dir.zip"
    else
      tar czf "$dir.tar.gz" "$dir" && archive="$dir.tar.gz"
    fi
    if command -v sha256sum >/dev/null; then
      sha256sum "$archive" > "$archive.sha256"
    else
      shasum -a 256 "$archive" > "$archive.sha256"
    fi
    echo "release/$archive"

# Build the solid kernel module the browser loads on demand (dist/kernel/:
# a content-hashed .wasm and manifest.json with its wire version). Optional:
# without it the page shows prebaked scenes and server bakes only.
build-kernel:
    #!/usr/bin/env bash
    set -euo pipefail
    # link.sh keeps only the module's own exports, so the linker drops the
    # code of the dependency tree the kernel never calls.
    cargo rustc -p cadview-kernel-wasm --lib --crate-type cdylib --target wasm32-unknown-unknown --release -- -C strip=symbols -C linker="$PWD/crates/cadview-kernel-wasm/link.sh"
    src=target/wasm32-unknown-unknown/release/cadview_kernel_wasm.wasm
    hash=$(sha256sum "$src" | cut -c1-64)
    file="cadview-kernel-${hash:0:16}.wasm"
    wire=$(sed -n 's/^pub const WIRE_VERSION: u32 = \([0-9]*\);/\1/p' crates/cadview-core/src/solid/remote.rs)
    mkdir -p dist/kernel
    rm -f dist/kernel/cadview-kernel-*.wasm
    cp "$src" "dist/kernel/$file"
    printf '{"file":"%s","wire":%s,"bytes":%s,"sha256":"%s"}\n' "$file" "$wire" "$(wc -c < "$src" | tr -d ' ')" "$hash" > dist/kernel/manifest.json
    echo "dist/kernel/$file ($(wc -c < "$src" | tr -d ' ') bytes, wire $wire)"

# Build embeddable viewer (ESM library, no React)
build-embed:
    cd web && pnpm exec vite build --config vite.embed.config.ts

# Build GH Pages site: homepage + gallery + example pages + app + embed +
# examples. The example files are copied as committed (drawings, scripts,
# renders, prebaked scenes): nothing is evaluated or rendered here, so the
# build needs no GPU and no server. The kernel module is built for the app.
build-site: build-wasm clean-dist build-web build-embed build-kernel
    rm -rf _site
    mkdir -p _site/app/kernel _site/embed _site/examples/lib _site/examples/3d/lib _site/assets
    cp site/*.html site/*.css site/*.js _site/
    cp dist/index.html _site/app/
    cp -r dist/assets _site/app/
    cp dist/cadview-web.js _site/app/
    cp dist/cadview-web_bg.wasm _site/app/
    # The solid kernel for the app only: fetched on the first call that needs
    # geometry. The embed viewer and the example pages show prebaked scenes.
    cp dist/kernel/* _site/app/kernel/
    cp dist-embed/codecad-viewer.js dist-embed/cadview-web.js dist-embed/cadview-web_bg.wasm _site/embed/
    cp examples/*.dwg examples/*.png examples/*.js _site/examples/
    cp examples/lib/*.js _site/examples/lib/
    cp examples/3d/*.js examples/3d/*.png examples/3d/*.dwg examples/3d/*.bake3d _site/examples/3d/
    cp examples/3d/lib/*.js _site/examples/3d/lib/
    cp docs/brand/icon-mark.svg _site/assets/favicon.svg
    cp docs/brand/logo.svg _site/assets/logo.svg

# Remove stale hashed assets from dist/
clean-dist:
    rm -f dist/assets/cadview-web_bg-*.wasm dist/assets/index-*.js dist/assets/index-*.css

# Full rebuild: WASM + frontend + server (in order)
rebuild: build-wasm build-web build-server

# Run server with a DWG file
run file:
    RUST_LOG=info cargo run -p cadview-server --release -- "{{file}}"

# Run the tests (the kernel harness is separate: test-solids)
test:
    cargo test --workspace --exclude cadview-solid --exclude solid-harness

# Run the kernel adapter's tests and the solid harness (release, minutes)
test-solids:
    cargo test --release -p cadview-solid -p solid-harness

# Everything CI lints
lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy --target wasm32-unknown-unknown -p cadview-web -p cadview-kernel-wasm -- -D warnings
    cd web && pnpm lint && pnpm exec tsc --noEmit -p .

# Dev mode (Vite HMR, no server)
dev:
    cd web && pnpm dev

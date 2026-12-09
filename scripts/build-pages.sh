#!/usr/bin/env bash
# Build Image2cnc (WebAssembly) for Cloudflare Pages deployment into dist/web.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOOLS="$ROOT/.pages-tools"
mkdir -p "$TOOLS/bin"
export PATH="$TOOLS/binaryen-version_133/bin:$TOOLS/bin:$HOME/.cargo/bin:$PATH"

ARCH="$(uname -m)"
OS="$(uname -s)"

# 1. Ensure Rust stable toolchain (>= 1.95) and wasm32-unknown-unknown target
if ! command -v rustup >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain stable
fi
rustup toolchain install stable --profile minimal --no-self-update
rustup default stable
rustup target add wasm32-unknown-unknown --toolchain stable
rustc --version

# 2. Ensure Trunk v0.22.2 is installed
if ! command -v trunk >/dev/null 2>&1; then
  if [[ "$OS" == "Linux" && "$ARCH" == "x86_64" ]]; then
    curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v0.22.2/trunk-x86_64-unknown-linux-gnu.tar.gz" \
      | tar -xz -C "$TOOLS/bin"
  elif [[ "$OS" == "Linux" && "$ARCH" == "aarch64" ]]; then
    curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v0.22.2/trunk-aarch64-unknown-linux-gnu.tar.gz" \
      | tar -xz -C "$TOOLS/bin"
  else
    cargo install trunk --version 0.22.2 --locked
  fi
fi
trunk --version

# 3. Ensure wasm-opt (binaryen version_133) is installed for release size optimization
if ! command -v wasm-opt >/dev/null 2>&1; then
  if [[ "$OS" == "Linux" && "$ARCH" == "x86_64" ]]; then
    curl -fsSL "https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-x86_64-linux.tar.gz" \
      | tar -xz -C "$TOOLS"
  elif [[ "$OS" == "Linux" && "$ARCH" == "aarch64" ]]; then
    curl -fsSL "https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-aarch64-linux.tar.gz" \
      | tar -xz -C "$TOOLS"
  fi
fi
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt --version
fi

# 4. Build optimized WebAssembly bundle -> dist/web
rm -rf "$ROOT/dist/web"
(cd "$ROOT/apps/vectorcraft-web" && trunk build --release --cargo-profile web-release)

# 5. Copy Cloudflare Pages headers rules and verify Pages 25 MiB per-file limit
cp "$ROOT/packaging/web/_headers" "$ROOT/dist/web/_headers"
rm -rf "$TOOLS"

if [[ ! -f "$ROOT/dist/web/index.html" ]]; then
  echo "error: dist/web/index.html was not produced" >&2
  exit 1
fi

MAX_BYTES=$((25 * 1024 * 1024))
while IFS= read -r -d '' file; do
  size=$(wc -c < "$file")
  if (( size > MAX_BYTES )); then
    echo "error: $file is $size bytes, exceeding Cloudflare Pages' 25 MiB per-file limit" >&2
    exit 1
  fi
done < <(find "$ROOT/dist/web" -type f -print0)

ls -lh "$ROOT/dist/web"

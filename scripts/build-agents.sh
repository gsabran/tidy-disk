#!/bin/bash
# Cross-compile the remote scanning agent for the platforms the app can
# deploy to over SSH, placing binaries where the bundle expects them
# (src-tauri/resources/agent/).
#
# Linux targets link with Rust's bundled rust-lld — no extra toolchain.
# The Windows target needs mingw-w64:  brew install mingw-w64
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=src-tauri/resources/agent
mkdir -p "$OUT"

build() {
  local target=$1 linker_var=$2 linker=$3 out_name=$4 bin_name=$5
  echo "== $target"
  rustup target add "$target" >/dev/null 2>&1
  env "$linker_var=$linker" cargo build --release -p disk-agent --target "$target"
  cp "target/$target/release/$bin_name" "$OUT/$out_name"
  echo "   -> $OUT/$out_name"
}

# macOS remotes (Apple Silicon + Intel): the host Xcode SDK links both.
build aarch64-apple-darwin \
  CARGO_UNUSED_LINKER_VAR "" \
  disk-agent-aarch64-macos disk-agent

build x86_64-apple-darwin \
  CARGO_UNUSED_LINKER_VAR "" \
  disk-agent-x86_64-macos disk-agent

build x86_64-unknown-linux-musl \
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER rust-lld \
  disk-agent-x86_64-linux disk-agent

build aarch64-unknown-linux-musl \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER rust-lld \
  disk-agent-aarch64-linux disk-agent

if command -v x86_64-w64-mingw32-gcc >/dev/null; then
  build x86_64-pc-windows-gnu \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER x86_64-w64-mingw32-gcc \
    disk-agent-x86_64-windows.exe disk-agent.exe
else
  echo "!! skipping Windows agent (brew install mingw-w64 to enable)"
fi

echo "Done. Rebuild the app (pnpm tauri build / dev) to bundle the agents."

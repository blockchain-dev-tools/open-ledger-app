#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
MANIFEST="$REPO_ROOT/crates/wasm-modules/Cargo.toml"
OUT_DIR="$REPO_ROOT/crates/wasm-modules/target/wasm32-unknown-unknown/release"

if ! rustup target list --installed | grep -qx "wasm32-unknown-unknown"; then
  echo "ERROR: wasm32-unknown-unknown target is not installed. Run:" >&2
  echo "  rustup target add wasm32-unknown-unknown" >&2
  exit 1
fi

echo "Building 7 standalone chain WASM modules..."
cargo build --manifest-path "$MANIFEST" --target wasm32-unknown-unknown --release

CHAINS=(ethereum bitcoin solana tron sui near ton)

if command -v wasm-opt >/dev/null 2>&1; then
  echo "Optimizing with wasm-opt -Oz..."
  for chain in "${CHAINS[@]}"; do
    wasm_path="$OUT_DIR/chain_wasm_${chain}.wasm"
    wasm-opt -Oz "$wasm_path" -o "$wasm_path"
  done
else
  echo "NOTE: wasm-opt not found in PATH; skipping wasm-opt -Oz post-processing."
fi

echo ""
echo "=== Built WASM Module Sizes ==="
for chain in "${CHAINS[@]}"; do
  wasm_path="$OUT_DIR/chain_wasm_${chain}.wasm"
  if [ ! -f "$wasm_path" ]; then
    echo "ERROR: missing $wasm_path" >&2
    exit 1
  fi
  bytes=$(wc -c < "$wasm_path" | tr -d ' ')
  kib=$(awk "BEGIN { printf \"%.1f\", $bytes / 1024 }")
  printf "  %-10s %8s bytes (%s KiB)  %s\n" "$chain" "$bytes" "$kib" "$wasm_path"
done

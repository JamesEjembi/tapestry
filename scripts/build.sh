#!/usr/bin/env bash
# Builds the Tapestry Soroban contracts into WASM under target/wasm32-unknown-unknown/release.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SOROBAN=${STELLAR_BIN:-stellar}

echo "==> Building contracts with $($SOROBAN --version | head -1)"

if ! rustup target list --installed | grep -q 'wasm32v1-none'; then
  echo "==> Adding wasm32v1-none target"
  rustup target add wasm32v1-none
fi

TARGET=wasm32v1-none

for pkg in tapestry-token tapestry-points-issuance tapestry-settlement; do
  echo "==> Building $pkg (wasm)"
  cargo build --release --target "$TARGET" -p "$pkg"
done

OUT="$ROOT/target/$TARGET/release"
mkdir -p "$ROOT/artifacts"
cp "$OUT/tapestry_token.wasm"            "$ROOT/artifacts/token.wasm"
cp "$OUT/tapestry_points_issuance.wasm"  "$ROOT/artifacts/points_issuance.wasm"
cp "$OUT/tapestry_settlement.wasm"       "$ROOT/artifacts/settlement.wasm"

echo "==> Artifacts:"
ls -la "$ROOT/artifacts"
echo "==> Build complete."
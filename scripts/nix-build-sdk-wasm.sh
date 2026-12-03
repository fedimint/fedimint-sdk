#!/usr/bin/env bash
#
# Builds rust/fedimint-sdk for the browser via Nix and prints the module's path.
#
#   scripts/nix-build-sdk-wasm.sh [--full]
#     -> prints <store path>/lib/fedimint_sdk.wasm
#
# `--full` builds the full flavor, `.#fedimint-sdk-full-wasm`, instead of `.#fedimint-sdk-wasm`:
# the crate's `full` feature as well (RELEASING.md, "Flavors").
#
# This is the module-only half, no bindings: the `.wasm` is the input the web binding generator
# reads (scripts/generate-sdk-web-bindings.sh), and building it here means iterating on the
# bindings needs no Rust rebuild. Nothing compiles if the Cachix cache is warm.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

case "$*" in
  "") attr=fedimint-sdk-wasm ;;
  --full) attr=fedimint-sdk-full-wasm ;;
  *)
    echo "usage: $0 [--full]" >&2
    exit 1
    ;;
esac
out="$(nix build "$ROOT#$attr" --accept-flake-config --no-link --print-out-paths)"
echo "$out/lib/fedimint_sdk.wasm"

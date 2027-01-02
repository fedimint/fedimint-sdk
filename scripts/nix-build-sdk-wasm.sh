#!/usr/bin/env bash
#
# Builds rust/fedimint-sdk for the browser via Nix and prints the module's path.
#
#   scripts/nix-build-sdk-wasm.sh [--flavor <flavor>]
#     -> prints <store path>/lib/fedimint_sdk.wasm
#
# `--flavor legacy-compat` and `--flavor omni` build that flavor, `.#fedimint-sdk-<flavor>-wasm`,
# instead of `.#fedimint-sdk-wasm` (RELEASING.md, "Flavors").
#
# This is the module-only half, no bindings: the `.wasm` is the input the web binding generator
# reads (scripts/generate-sdk-web-bindings.sh), and building it here means iterating on the
# bindings needs no Rust rebuild. Nothing compiles if the Cachix cache is warm.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

case "$*" in
  "" | "--flavor default") attr=fedimint-sdk-wasm ;;
  "--flavor legacy-compat") attr=fedimint-sdk-legacy-compat-wasm ;;
  "--flavor omni") attr=fedimint-sdk-omni-wasm ;;
  *)
    echo "usage: $0 [--flavor default|legacy-compat|omni]" >&2
    exit 1
    ;;
esac
out="$(nix build "$ROOT#$attr" --accept-flake-config --no-link --print-out-paths)"
echo "$out/lib/fedimint_sdk.wasm"

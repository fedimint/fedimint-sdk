#!/usr/bin/env bash
# Keep the first real federation alive while a second fixture runs the SDK suite.
# Invoked by run-sdk-integration-tests.sh, never directly.
set -euo pipefail

# The outer fixture's private file is federation A; the inner fixture supplies B
# through the standard devimint environment. Never print either invite credential.
export FM_SDK_PEER_INVITE_FILE="${FM_CLIENT_DIR:?}/invite-code"
if [[ ! -s "$FM_SDK_PEER_INVITE_FILE" ]]; then
  echo "error: the outer federation did not provide an invite file" >&2
  exit 1
fi
export FM_TEST_DIR="${FM_TEST_DIR:?}/peer-federation"
mkdir -p "$FM_TEST_DIR"
export TMPDIR="$FM_TEST_DIR"
# The pinned devimint allocates fresh ports; do not inherit a pinned outer port
# or invite. Its new Global overwrites generated client paths and daemon ports.
unset FM_INVITE_CODE FM_FAUCET_PORT FM_FEDERATIONS_BASE_PORT FM_GATEWAY_BASE_PORT FM_LINK_TEST_DIR
exec devimint wasm-test-setup --exec cargo test --locked \
  --features extension-api,multisig --test integration "$@"

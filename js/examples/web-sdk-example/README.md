# Browser SDK example

A small Vite and TypeScript app that opens `@fedimint/web-sdk`, previews and joins a federation,
and displays its ecash balance and live balance updates. Its mobile-first layout follows the
shared demo-wallet design used by the other platform examples.

## Requirements

- Node.js and pnpm, as used by the repository's JavaScript workspace.
- A federation invite code.
- A browser with module workers and Origin Private File System (OPFS) support.

The SDK needs a secure context because it stores wallet data in OPFS. Use `localhost` for local
development; a deployed app must use HTTPS.

## Run it

The WebAssembly module is generated locally rather than committed. From the repository root,
build and stage that module once (this uses the repository's Nix wasm shell without regenerating
the SDK bindings), then install and start the example:

```sh
nix develop --accept-flake-config .#wasm -c bash -c '
  module="$(scripts/nix-build-sdk-wasm.sh)"
  cp "$module" js/web/web-sdk/src/generated/fedimint_sdk.wasm
'
pnpm --dir js install
pnpm --dir js --filter web-sdk-example dev
```

Open the local URL Vite prints, paste a federation invite code, choose **Preview invite**, then
choose **Join federation**. The app stores wallet data in this browser origin under the name
`fedimint-browser-example`. Reusing the same invite code reconnects to the federation already
stored there. Choose **Close wallet session** when finished to shut down the SDK worker cleanly.

SDK calls are asynchronous because the browser SDK runs in a dedicated worker. The worker and
WebAssembly module are supplied by `@fedimint/web-sdk` and copied by Vite as part of the app build.

## Check it

```sh
pnpm --dir js --filter web-sdk-example typecheck
pnpm --dir js --filter web-sdk-example build
```

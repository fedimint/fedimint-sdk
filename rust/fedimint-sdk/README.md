# fedimint-sdk

The high-level Rust SDK over `fedimint-client`: one ergonomic API for wallets
and apps to join federations, hold ecash, and send/receive over Lightning and
on-chain. It is also the single surface every language binding (Swift,
Kotlin, JS/wasm) is generated from.

## Status

The surface documented throughout this crate is implemented behind every
facade: `Ecash`, `Lightning`, `Onchain`, `Meta`, and recovery on `Sdk`. This
crate builds against one fedimint release, required at an exact version in
`Cargo.toml`.

The language bindings are generated from this surface with UniFFI, behind
the `uniffi` feature. The exports hand out this crate's own types, so a
binding is a view of this API rather than a copy that can drift:

- [the Android SDK](../../android), in Kotlin
- [the iOS SDK](../../ios), in Swift
- [the browser SDK](../../js/web/web-sdk), in TypeScript
- the React Native bindings
  ([`js/react-native/react-native-bindings`](../../js/react-native/react-native-bindings))
  and the [`@fedimint/react-native`](../../js/react-native/react-native)
  package built over them

The Kotlin and the Swift are generated when their SDK is built. The browser
and React Native bindings are committed, and are regenerated with
`just generate-sdk-web-bindings` and `just generate-sdk-rn-bindings` when
this surface changes.

The design is tracked in
[fedimint-sdk#344](https://github.com/fedimint/fedimint-sdk/issues/344), the
RFC this crate implements.

## Module generations

Fedimint has two generations of its mint, wallet and lightning modules. By
default this crate has the V2 ones only (`mintv2`, `walletv2`, `lnv2`), and it
refuses a federation that runs the V1 ones (`mint`, `wallet`, `ln`) with
`UnsupportedFederation`. The `v1-modules` feature adds the V1 modules; a
federation must still run one generation, not both. The legacy-compat and omni
flavors of the bindings are built with it ("Flavors" in
[`RELEASING.md`](../../RELEASING.md)).

Without the feature, `Notes::parse` reads mintv2 notes only, and a V1
federation that a build with it stored is quarantined at startup unless it was closed:
`reopen_federation` and `forget_federation` refuse it with
`UnsupportedFederation` and change nothing that is stored. A federation whose
erase was already committed is the exception: the erase is finished, and
`reopen_federation` refuses it with `InvalidInput`. Building with
`features = ["v1-modules"]` gives a Rust app its retained V1 wallets back: an
open one reopens at startup, and a closed one stays closed until
`reopen_federation`.

## Extensions

With the `extension-api` feature, off by default, another crate can add
client modules this one does not ship. `SdkBuilder::extension` registers an
`Extension`: its modules run in every federation whose configuration has a
module of their kind, it can run work on each client a federation starts, and
`Federation::client` hands it the running client to reach its modules
through. An extension works with fedimint's own types, so it has to be built
against the exact fedimint release this crate requires, and this part of the
API is not covered by this crate's semver.

With the `multisig` feature too, an extension can back the `Multisig` facade,
accounts that a group's members pay out of together, by providing a
`MultisigBackend`. This crate defines the facade and ships no module behind
it, so without such an extension `Federation::multisig` is `None`. The
facade is off by default. The `omni` feature turns it on with every other
optional feature, and only the omni flavor of the Kotlin and JavaScript SDKs
is built with it (see "Flavors" in [`RELEASING.md`](../../RELEASING.md)).
No extension reaches a binding, so the facade is `None` there for now.

## Releases

The crate is published as `fedimint-sdk` on crates.io, and its release notes
are in [`CHANGELOG.md`](CHANGELOG.md). It is released together with the
Android SDK and the React Native packages, and
[`RELEASING.md`](../../RELEASING.md) at the repository root says how.

## Building

The crate's dependencies compile RocksDB and AWS-LC from source and generate
bindings for them, so a build needs a C and C++ compiler, CMake and libclang
on the host. On Ubuntu: `sudo apt-get install clang libclang-dev cmake`.

## Examples

`examples/` has four runnable examples, one per facade. Each is an ordinary command-line
program: `<data-dir> <invite-code>` first, then a subcommand of its own. It works against any
federation the invite code names, does its work, and prints what a person or another program
needs to act on next (an invoice, an address, some notes, an operation id), then waits.

- `walkthrough <data-dir> <invite-code> [invoice]`: the crate documentation's walkthrough, made
  runnable.
- `ecash <data-dir> <invite-code> send <amount-msats>`, `... receive <notes>`,
  `... cancel <operation-id>`: sending and redeeming out-of-band ecash.
- `lightning <data-dir> <invite-code> receive <amount-msats> [description]`,
  `... send <invoice>`: receiving and sending a lightning payment.
- `onchain <data-dir> <invite-code> receive`, `... send <address> <sats>`: depositing bitcoin
  into the federation and withdrawing it back out.

The data directory is created if it does not exist and is meant to be reused across runs: the
first run generates a seed and joins the federation, and every later run over the same directory
reopens it, which is how a send finds the balance an earlier receive brought in, and how an
operation id a previous run printed can be picked up again by a later one. Run one by hand
against any federation you already have an invite code for, for example:

```
cargo run --example lightning -- ./wallet <invite-code> receive 100000
```

A federation that runs the V1 modules needs the `v1-modules` feature:

```
cargo run --features v1-modules --example lightning -- ./wallet <invite-code> receive 100000
```

`scripts/run-sdk-examples.sh` runs all four against a federation it stands up with devimint,
playing every counterparty itself: paying and issuing invoices through devimint's faucet, and
depositing to and confirming with devimint's bitcoind. It enters the `.#wasm-tests` dev shell
itself, the only one with devimint and the rest of the federation's binaries on PATH, so it can
be started from a plain shell. Run all four against a fresh federation with:

```
scripts/run-sdk-examples.sh
```

or a single one by name, optionally on a specific module shape:

```
scripts/run-sdk-examples.sh v2 lightning
```

or hand the federation to your own shell instead, to run the examples by hand against it with
the invite code, a fresh data directory and the counterparty commands in the environment:

```
scripts/run-sdk-examples.sh v2 shell
```

The default and recommended shape is `v2`. On the `v1` shape the examples are built with the
`v1-modules` feature.

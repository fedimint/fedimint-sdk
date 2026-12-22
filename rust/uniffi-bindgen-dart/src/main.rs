//! Runs uniffi-dart against an already-built library.
//!
//! See this crate's Cargo.toml for why it is not a bin inside fedimint-sdk.

fn main() {
    if let Err(e) = uniffi_dart::main() {
        eprintln!("error: failed to generate Dart bindings: {e:?}");
        std::process::exit(1);
    }
}

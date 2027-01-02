#!/usr/bin/env bash
#
# Builds the whole Android SDK payload and drops it into the Gradle project:
#
#   -> android/fedimint-sdk/src/main/jniLibs/<abi>/{libfedimint_sdk,libc++_shared}.so
#   -> android/fedimint-sdk/src/main/java/org/fedimint/sdk/*.kt
#
# Both halves are gitignored: they are regenerated, not committed. There is
# no hand-written Kotlin — the generated bindings are the whole API, because
# the crate's `#[uniffi::export]`s hand out fedimint-sdk's real types rather
# than binding-only copies of them (see rust/uniffi-bindgen/DECISION.md).
#
#   scripts/build-android-sdk.sh            nix-build-android-so.sh, then
#                                            generate-android-bindings.sh: the
#                                            same two scripts CI runs as
#                                            android-native.yaml and
#                                            android-sdk.yaml
#   scripts/build-android-sdk.sh --local    cross-compile locally with
#                                            cargo-ndk instead of Nix, for a
#                                            machine that cannot or should not
#                                            use it, then the same
#                                            generate-android-bindings.sh
#
# Only the cargo-ndk build lives here; everything else is delegated, so a
# local build and CI can never run different bindgen invocations.
#
# Either way the library is the default flavor's, built with the crate's
# `uniffi` feature alone, as the published `org.fedimint:sdk` is (RELEASING.md,
# "Flavors"). `--flavor legacy-compat` adds the `v1-modules` feature and
# `--flavor omni` the `omni` one, after `--local` when both are given. The
# bindings are generated from what was built, so they are that flavor's too.
#
# The --local path needs the NDK, the Android Rust targets, cargo-ndk, and
# the cmake + gnumake + go aws-lc-sys's C sources need on PATH — `nix develop
# .#android` (or CI's non-Nix runner) supplies all of that; fully outside Nix,
# set ANDROID_NDK_HOME (or ANDROID_HOME/ANDROID_SDK_ROOT, from which the
# newest installed NDK is picked) and install cargo-ndk yourself.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CRATE_DIR="$ROOT/rust/fedimint-sdk"
SDK_MAIN="$ROOT/android/fedimint-sdk/src/main"
JNI_LIBS="$SDK_MAIN/jniLibs"
LIB_NAME="fedimint_sdk"
# Keep in sync with android/fedimint-sdk/build.gradle.kts defaultConfig.minSdk
MIN_SDK=28

MODE="nix"
if [[ "${1:-}" == "--local" ]]; then
    MODE="local"
    shift
fi
# The flavor, and the crate features nix/ffi.nix builds it with.
FLAVOR=default
case "$*" in
    "" | "--flavor default") FEATURES=uniffi ;;
    "--flavor legacy-compat") FLAVOR=legacy-compat FEATURES=uniffi,v1-modules ;;
    "--flavor omni") FLAVOR=omni FEATURES=uniffi,omni ;;
    *)
        echo "usage: $0 [--local] [--flavor default|legacy-compat|omni]" >&2
        exit 1
        ;;
esac

# ---------------------------------------------------------------------------
# Native library
# ---------------------------------------------------------------------------

if [[ "$MODE" == "nix" ]]; then
    "$ROOT/scripts/nix-build-android-so.sh" --flavor "$FLAVOR" "$JNI_LIBS"
else
    if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
        SDK_ROOT="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
        if [[ -n "$SDK_ROOT" && -d "$SDK_ROOT/ndk" ]]; then
            ANDROID_NDK_HOME="$(find "$SDK_ROOT/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n1)"
        fi
    fi
    : "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to an installed NDK (e.g. \$ANDROID_HOME/ndk/<version>)}"
    export ANDROID_NDK_HOME
    echo "Using ANDROID_NDK_HOME=$ANDROID_NDK_HOME"

    command -v cargo-ndk >/dev/null || {
        echo "cargo-ndk not found on PATH. Install with: cargo install cargo-ndk" >&2
        exit 1
    }

    # The manifest lists no `cdylib` (rust/fedimint-sdk/Cargo.toml says why), so
    # this build asks for one, with `lib` beside it so that rustc compiles the
    # crate as it does for every other build of it. cargo-ndk passes the
    # subcommand on to cargo, and copies the library out of the artifacts cargo
    # reports whichever subcommand it was.
    echo "==> Building arm64-v8a + x86_64 .so via cargo-ndk (release)"
    rm -rf "$JNI_LIBS"
    (cd "$CRATE_DIR" && cargo ndk \
        --target arm64-v8a \
        --target x86_64 \
        --platform "$MIN_SDK" \
        --output-dir "$JNI_LIBS" \
        rustc --release --lib --features "$FEATURES" --crate-type lib --crate-type cdylib)

    # cargo-ndk copies every cdylib it finds in the target dir, which sweeps up
    # a few dependency cdylibs (iroh's, at the time of writing) alongside ours.
    # They are never loaded — everything is statically linked into our one
    # .so — so packaging them would add megabytes to the AAR for nothing.
    echo "==> Pruning dependency cdylibs cargo-ndk swept into jniLibs"
    find "$JNI_LIBS" -name '*.so' ! -name "lib${LIB_NAME}.so" -print -delete

    # The library links the NDK's *shared* C++ runtime, because rocksdb and
    # aws-lc are C++ and that is what the NDK toolchain links by default.
    # Nothing else puts it in the APK, so without this the app dies at load
    # with `UnsatisfiedLinkError: dlopen failed: library "libc++_shared.so"
    # not found`. Nix's jniLibs output already includes it; the local path
    # has to copy it out of the NDK itself.
    echo "==> Copying libc++_shared.so out of the NDK"
    NDK_LIB_ROOT="$(dirname "$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" \
        -path '*/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so' | head -n1)")/.."
    for abi in arm64-v8a:aarch64-linux-android x86_64:x86_64-linux-android; do
        dest="$JNI_LIBS/${abi%%:*}"
        src="$NDK_LIB_ROOT/${abi##*:}/libc++_shared.so"
        [[ -f "$src" ]] || {
            echo "no libc++_shared.so for ${abi%%:*} at $src" >&2
            exit 1
        }
        cp "$src" "$dest/"
    done

    # Strips the symbol table as nix/ffi.nix does, keeping the UNIFFI_META_*
    # symbols the Kotlin bindings are generated from.
    echo "==> Stripping the symbol table"
    LLVM_STRIP="$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" -path '*/bin/llvm-strip' | head -n1)"
    [[ -x "$LLVM_STRIP" ]] || {
        echo "no llvm-strip in $ANDROID_NDK_HOME" >&2
        exit 1
    }
    for abi in arm64-v8a x86_64; do
        "$LLVM_STRIP" --strip-all --wildcard --keep-symbol='UNIFFI_META_*' \
            "$JNI_LIBS/$abi/lib${LIB_NAME}.so"
    done
fi

abis=(arm64-v8a x86_64)
if [[ "$MODE" == "nix" ]]; then
    case "${ANDROID_TARGETS:-all}" in
        arm64|arm64-v8a|arm64-only) abis=(arm64-v8a) ;;
    esac
fi
for abi in "${abis[@]}"; do
    [[ -f "$JNI_LIBS/$abi/lib${LIB_NAME}.so" ]] \
        || {
            echo "missing $abi/lib${LIB_NAME}.so after build" >&2
            exit 1
        }
done

# ---------------------------------------------------------------------------
# Kotlin bindings
# ---------------------------------------------------------------------------

"$ROOT/scripts/generate-android-bindings.sh" "$JNI_LIBS"

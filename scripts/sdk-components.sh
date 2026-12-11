# shellcheck shell=bash
#
# The components an SDK release is made of, for the release scripts to source:
# scripts/sdk-version.sh and scripts/sdk-changelog.sh.
#
# A component is one thing a release publishes. Each has its own version in the tree, its own
# release notes and its own release tags, and is published by its own workflow:
#
#   rust          the `fedimint-sdk` crate, to crates.io
#   android       the Android SDK, `org.fedimint:sdk`, `org.fedimint:sdk-legacy-compat` and
#                 `org.fedimint:sdk-omni`, to Maven Central
#   react-native  `@fedimint/react-native` and the three flavors of
#                 `@fedimint/react-native-bindings`, to npm
#   web           the three flavors of `@fedimint/web-sdk`, to npm
#
# They share one line of versions: a release takes the next version of the line and gives it
# to the components it publishes, which may be all of them or only some.
#
# Each binding goes out in three flavors at the same version, from the same tag: default, built
# with the crate's `uniffi` feature, which has the v2 modules only, legacy-compat, with its
# `v1-modules` feature as well, and omni, with its `omni` feature, which turns on everything. The
# names of the other two end in `-legacy-compat` and `-omni`. The React Native wrapper is the
# same for all three, so only its bindings have flavors. A beta can be published in one flavor
# alone: sdk-release.sh, rule 6.
#
# Sourcing this file defines names only. It runs nothing and reads no file.

COMPONENTS=(rust android react-native web)
# The components generated from the crate's UniFFI surface.
# shellcheck disable=SC2034 # Read by the scripts that source this file.
BINDINGS=(android react-native web)
# The flavors of a binding, in the order they are built and published.
# shellcheck disable=SC2034 # Read by the scripts that source this file.
FLAVORS=(default legacy-compat omni)

# Succeeds if $1 is a flavor. Otherwise says so on stderr and fails.
is_flavor() {
    case "${1:-}" in
        default | legacy-compat | omni) return 0 ;;
    esac
    echo "${1:-} is not a flavor: it must be default, legacy-compat or omni" >&2
    return 1
}

# What the names of the flavor $1 add to the default flavor's: nothing for the default flavor,
# `-legacy-compat` and `-omni` for the others.
flavor_suffix() {
    is_flavor "${1:-}" || return 1
    [[ "$1" == default ]] || echo "-$1"
}

# What a release's notes say of the flavor $1, before they show how to install it.
flavor_summary() {
    case "${1:-}" in
        default) echo "The default flavor, with the v2 modules only" ;;
        legacy-compat)
            echo "The legacy-compat flavor, with the v1 modules as well as the v2 ones"
            ;;
        omni) echo "The omni flavor, with every module and every optional feature of the SDK" ;;
        *) is_flavor "${1:-}" ;;
    esac
}

# What the description of a package of the flavor $1 ends with: nothing for the default flavor.
flavor_description() {
    case "${1:-}" in
        default) ;;
        legacy-compat)
            echo " (the legacy-compat flavor, with the v1 modules as well as the v2 ones)"
            ;;
        omni) echo " (the omni flavor, with every module and every optional feature of the SDK)" ;;
        *) is_flavor "${1:-}" ;;
    esac
}

# Says on stderr that $1 is not a component, and fails.
not_a_component() {
    local names="" name
    for name in "${COMPONENTS[@]}"; do
        names="${names:+$names, }$name"
    done
    echo "${1:-} is not a component: it must be one of $names" >&2
    return 1
}

# Succeeds if $1 is a component. Otherwise says so on stderr and fails, as does every other
# function here for a name that is not a component.
is_component() {
    local name
    for name in "${COMPONENTS[@]}"; do
        if [[ "${1:-}" == "$name" ]]; then
            return 0
        fi
    done
    not_a_component "${1:-}"
}

# What a release of the component $1 is called, as in "Android SDK 0.2.0".
component_title() {
    case "${1:-}" in
        rust) echo "Rust SDK" ;;
        android) echo "Android SDK" ;;
        react-native) echo "React Native SDK" ;;
        web) echo "Web SDK" ;;
        *) not_a_component "${1:-}" ;;
    esac
}

# The prefix of the release tags of the component $1: a release of version X is the tag
# `<prefix>X`.
component_tag_prefix() {
    case "${1:-}" in
        rust) echo "rust-sdk-v" ;;
        android) echo "android-sdk-v" ;;
        react-native) echo "react-native-sdk-v" ;;
        web) echo "web-sdk-v" ;;
        *) not_a_component "${1:-}" ;;
    esac
}

# The release notes of the component $1, relative to the repository.
component_changelog() {
    case "${1:-}" in
        rust) echo "rust/fedimint-sdk/CHANGELOG.md" ;;
        android) echo "android/CHANGELOG.md" ;;
        react-native) echo "js/react-native/CHANGELOG.md" ;;
        web) echo "js/web/web-sdk/CHANGELOG.md" ;;
        *) not_a_component "${1:-}" ;;
    esac
}

# The file name of the workflow that releases the component $1.
component_workflow() {
    case "${1:-}" in
        rust) echo "rust-sdk-release.yaml" ;;
        android) echo "android-sdk-release.yaml" ;;
        react-native) echo "react-native-sdk-release.yaml" ;;
        web) echo "web-sdk-release.yaml" ;;
        *) not_a_component "${1:-}" ;;
    esac
}

# The npm packages of the component $1, one per line, in the order a release publishes them. Every
# flavor of the React Native bindings comes first: the wrapper names their exact version as a
# peer, and an app installs another flavor under the name of the default one, so the wrapper must
# never be on npm before any of them. The crate and the Android SDK have none.
#
# With a flavor as $2, only the packages that a release of that flavor alone publishes: its own,
# and the React Native wrapper, which every release of the React Native SDK publishes.
component_npm_packages() {
    local only="${2:-}" flavor base
    case "${1:-}" in
        rust | android) return 0 ;;
        react-native) base=@fedimint/react-native-bindings ;;
        web) base=@fedimint/web-sdk ;;
        *)
            not_a_component "${1:-}"
            return
            ;;
    esac
    for flavor in "${FLAVORS[@]}"; do
        [[ -z "$only" || "$flavor" == "$only" ]] || continue
        echo "$base$(flavor_suffix "$flavor")"
    done
    [[ "$1" != react-native ]] || echo @fedimint/react-native
}

# What the component $1 is built from, one path per line, relative to the repository. A commit
# that touches none of them cannot change the component, so it does not belong in its notes. The
# directories include their Cargo lockfiles (rust/fedimint-sdk/Cargo.lock,
# rust/uniffi-bindgen/Cargo.lock, rust/ubrn/Cargo.lock), so a commit that only changes a dependency
# touches the component too; scripts/test-sdk-release-scripts.sh checks that.
#
# The Android SDK names nix/ffi.nix, which builds its native library, rather than the nix
# directory. The other file there, nix/web-bindgen.nix, provides the binding generators of the
# React Native packages (ubrn) and of the web SDK (ubrn and wasm-bindgen-cli), which the Android
# SDK does not use, so only the React Native packages and the web SDK list the whole directory:
# the web SDK's wasm module is built by nix/ffi.nix as well.
component_paths() {
    case "${1:-}" in
        rust)
            printf '%s\n' \
                rust/fedimint-sdk
            ;;
        android)
            printf '%s\n' \
                android/fedimint-sdk \
                android/gradle \
                android/build.gradle.kts \
                android/settings.gradle.kts \
                android/gradle.properties \
                rust/fedimint-sdk \
                rust/uniffi-bindgen \
                nix/ffi.nix \
                flake.nix \
                flake.lock \
                scripts/generate-android-bindings.sh \
                scripts/nix-build-android-so.sh
            ;;
        react-native)
            printf '%s\n' \
                js/react-native \
                rust/fedimint-sdk \
                rust/ubrn \
                nix \
                flake.nix \
                flake.lock \
                scripts/generate-sdk-rn-bindings.sh \
                scripts/assemble-rn-ios-xcframework.sh \
                scripts/react-native-sdk-pack.sh
            ;;
        web)
            printf '%s\n' \
                js/web/web-sdk \
                rust/fedimint-sdk \
                rust/ubrn \
                nix \
                flake.nix \
                flake.lock \
                scripts/generate-sdk-web-bindings.sh \
                scripts/nix-build-sdk-wasm.sh \
                scripts/web-sdk-pack.sh
            ;;
        *) not_a_component "${1:-}" ;;
    esac
}

# The scopes that mark a commit as not being about the component $1, one per line. The scope of a
# commit is the text in the parentheses of its conventional commit subject, as in
# `fix(flake): ...`. A commit with one of these scopes is left out of the component's notes, even
# though it touched something the component is built from (see component_paths). A scope is foreign
# to a component when it names
#
#   - the development environment or the repository's tooling: flake, ci, workflows, tests,
#     examples and release;
#   - or a part of the repository that the component does not ship: the web SDK (web, sdk-web,
#     web-sdk and vite-core), the React Native packages (react-native and rn-bindings), js (the
#     JavaScript workspace), swift and ios (the Swift SDK and iOS), and android.
#
# The web SDK's scopes are foreign to the crate, the Android SDK and the React Native packages, and
# the React Native scopes and js are foreign to the crate and the Android SDK, but not to the React
# Native packages, which ship them. The web SDK is in the JavaScript workspace, so js is not
# foreign to it, but it is built for browsers only: react-native, rn-bindings, swift, ios and
# android are foreign to it, because no Android or iOS code reaches its wasm module. `ios` is
# foreign to the Android SDK and the web SDK only: the React Native packages ship for iOS, and the
# crate runs on it. `android` is foreign to the web SDK only: the crate's Android code is in
# rust/fedimint-sdk, which the crate, the Android SDK and the React Native packages ship.
component_foreign_scopes() {
    case "${1:-}" in
        rust)
            printf '%s\n' \
                flake \
                ci \
                workflows \
                tests \
                examples \
                release \
                web \
                sdk-web \
                web-sdk \
                vite-core \
                react-native \
                rn-bindings \
                js \
                swift
            ;;
        android)
            printf '%s\n' \
                flake \
                ci \
                workflows \
                tests \
                examples \
                release \
                web \
                sdk-web \
                web-sdk \
                vite-core \
                react-native \
                rn-bindings \
                js \
                swift \
                ios
            ;;
        react-native)
            printf '%s\n' \
                flake \
                ci \
                workflows \
                tests \
                examples \
                release \
                web \
                sdk-web \
                web-sdk \
                vite-core \
                swift
            ;;
        web)
            printf '%s\n' \
                flake \
                ci \
                workflows \
                tests \
                examples \
                release \
                react-native \
                rn-bindings \
                swift \
                ios \
                android
            ;;
        *) not_a_component "${1:-}" ;;
    esac
}

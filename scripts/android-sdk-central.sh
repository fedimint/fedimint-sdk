#!/usr/bin/env bash
#
# Uploads a release of the Android SDK to Maven Central as one deployment, so that Central
# publishes every flavor of the release or none of them.
#
#   scripts/android-sdk-central.sh bundle <repository> <version> <zip> <artifact>...
#   scripts/android-sdk-central.sh publish <repository> <version> <zip> <artifact>...
#
# <repository> is the local Maven repository that Gradle published the release into, once per
# flavor (`./gradlew :fedimint-sdk:publishAllPublicationsToCentralBundleRepository
# -PsdkFlavor=<flavor> -PcentralBundle=<repository>`). Each <artifact> is a flavor of the release
# as Central names it, `sdk`, `sdk-legacy-compat` or `sdk-omni` of the group org.fedimint, and
# <version> the version
# of all of them.
#
# `bundle` checks the repository and writes <zip>, the file Central takes. The repository must
# hold exactly the artifacts named, each at <version> alone, and for each its AAR, POM, Gradle
# module file, sources jar and javadoc jar, every one with its signature (`.asc`) and its `.md5`
# and `.sha1`, which is what Central requires, and the `.sha1` must be the file's. Everything that
# is missing or wrong is reported, not only the first. The bundle is the repository's `org`
# directory without the `maven-metadata.xml` files, which Central writes itself.
#
# `publish` makes the bundle, uploads it to the Central Portal as one deployment that Central
# publishes by itself once it has validated it, and waits until Central reports the deployment
# published. A deployment holds every artifact of the bundle, and Central validates and publishes
# a deployment as a whole, so a flavor is never on Central without the other of its release. A
# deployment that fails validation fails the script with Central's reasons, and nothing is
# published. The credentials are the Central Portal user token, in MAVEN_CENTRAL_USERNAME and
# MAVEN_CENTRAL_PASSWORD.
#
# The wait lasts CENTRAL_TIMEOUT_SECONDS at most (3000, which is 50 minutes) and asks every
# CENTRAL_POLL_SECONDS (15). When it runs out the script fails although Central may still publish
# the deployment: "Releases" in android/README.md says what to do then. A version that Central
# has is never taken again, so running `publish` once more for a version that is out fails in
# validation and changes nothing.
#
# It needs `curl` 7.87 or later, `python3` and `shasum` or `sha1sum` on PATH.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION_SCRIPT="$ROOT/scripts/sdk-version.sh"
GROUP=org.fedimint
GROUP_PATH=org/fedimint
CENTRAL_URL=https://central.sonatype.com
# What each artifact consists of, as what follows `<artifact>-<version>` in the names of its files.
PARTS=(.aar .pom .module -sources.jar -javadoc.jar)
# What Central requires beside each of them.
COMPANIONS=(.asc .md5 .sha1)
SCRATCH=""

die() {
    echo "$*" >&2
    exit 1
}

usage() {
    sed -n '/^#   scripts/p' "${BASH_SOURCE[0]}" | sed 's/^#   /usage: /' >&2
    exit 2
}

cleanup() {
    [[ -z "$SCRATCH" ]] || rm -rf "$SCRATCH"
}

# Fails unless the tool $1 is on PATH. $2 says what it is needed for.
need() {
    command -v "$1" >/dev/null || die "$1 is not on PATH: it is needed $2"
}

# Prints the SHA-1 of the file $1.
sha1() {
    if command -v sha1sum >/dev/null; then
        sha1sum "$1" | cut -d' ' -f1
    else
        shasum -a 1 "$1" | cut -d' ' -f1
    fi
}

# Prints what is wrong with the repository $1 as a release of the version $2 of the artifacts
# $3..., one problem per line, and nothing when it can be bundled.
repository_problems() {
    local repository="$1" version="$2" artifact part companion dir file name found wanted
    shift 2
    if [[ ! -d "$repository/$GROUP_PATH" ]]; then
        echo "$repository holds no $GROUP_PATH: publish the release into it with Gradle first"
        return
    fi
    for dir in "$repository/$GROUP_PATH"/*/; do
        [[ -d "$dir" ]] || continue
        name="$(basename "$dir")"
        wanted=0
        for artifact in "$@"; do
            [[ "$name" != "$artifact" ]] || wanted=1
        done
        ((wanted)) ||
            echo "$GROUP_PATH/$name is in the repository and not among the artifacts to publish"
    done
    for artifact in "$@"; do
        dir="$repository/$GROUP_PATH/$artifact"
        if [[ ! -d "$dir/$version" ]]; then
            echo "$GROUP:$artifact:$version is not in the repository"
            continue
        fi
        for found in "$dir"/*/; do
            name="$(basename "$found")"
            [[ "$name" == "$version" ]] ||
                echo "$GROUP:$artifact is in the repository at $name as well as at $version"
        done
        for part in "${PARTS[@]}"; do
            file="$dir/$version/$artifact-$version$part"
            if [[ ! -s "$file" ]]; then
                echo "missing $GROUP_PATH/$artifact/$version/${file##*/}"
                continue
            fi
            for companion in "${COMPANIONS[@]}"; do
                [[ -s "$file$companion" ]] ||
                    echo "missing $GROUP_PATH/$artifact/$version/${file##*/}$companion"
            done
            if [[ -s "$file.sha1" && "$(tr -d '[:space:]' <"$file.sha1")" != "$(sha1 "$file")" ]]; then
                echo "$GROUP_PATH/$artifact/$version/${file##*/}.sha1 is not the SHA-1 of the file"
            fi
        done
    done
}

# bundle <repository> <version> <zip> <artifact>...: checks the repository and writes the zip.
bundle() {
    local repository="$1" version="$2" zip="$3" problems count
    shift 3
    [[ -d "$repository" ]] || die "$repository is not a directory; pass the local Maven repository"
    repository="$(cd "$repository" && pwd)"
    problems="$(repository_problems "$repository" "$version" "$@")"
    if [[ -n "$problems" ]]; then
        echo "$problems" >&2
        count="$(grep -c '' <<<"$problems")"
        die "found $count problem(s) in $repository; nothing was bundled or uploaded"
    fi
    mkdir -p "$(dirname "$zip")"
    rm -f "$zip"
    # Sorted, so that the same repository gives the same list of entries.
    python3 - "$repository" "$zip" <<'EOF'
import os
import sys
import zipfile

repository, target = sys.argv[1:]
names = []
for directory, _, files in os.walk(os.path.join(repository, 'org')):
    for name in files:
        if not name.startswith('maven-metadata'):
            names.append(os.path.relpath(os.path.join(directory, name), repository))
with zipfile.ZipFile(target, 'w', zipfile.ZIP_DEFLATED) as bundle:
    for name in sorted(names):
        bundle.write(os.path.join(repository, name), name)
print(f'{target}: {len(names)} files')
EOF
}

# Calls the Central Portal: curl with the arguments $@, the token from the scratch directory and
# no retry, so that an upload is never sent twice. Prints the body of the answer.
central() {
    curl --silent --show-error --fail-with-body --header @"$SCRATCH/authorization" "$@"
}

# Prints the member $1 of the JSON object on stdin, or nothing when it has none. Fails when stdin
# is not a JSON object.
member() {
    python3 -c '
import json
import sys

answer = json.load(sys.stdin)
if not isinstance(answer, dict):
    sys.exit(1)
value = answer.get(sys.argv[1])
if value is None:
    sys.exit(0)
print(value if isinstance(value, str) else json.dumps(value, indent=2))
' "$1"
}

# Waits until Central reports the deployment $1 published. $2 names what it holds.
wait_for() {
    local id="$1" what="$2" timeout="${CENTRAL_TIMEOUT_SECONDS:-3000}"
    local poll="${CENTRAL_POLL_SECONDS:-15}" started="$SECONDS" answer state last="" failures=0
    while true; do
        if answer="$(central --request POST --url-query "id=$id" \
            "$CENTRAL_URL/api/v1/publisher/status")" &&
            state="$(member deploymentState <<<"$answer")" && [[ -n "$state" ]]; then
            failures=0
        else
            # One answer that cannot be read says nothing about the deployment.
            failures=$((failures + 1))
            ((failures < 5)) ||
                die "Central did not say how deployment $id is doing, five times in a row. It" \
                    "may still publish $what: see \"Releases\" in android/README.md before" \
                    "running this again."
            state=""
        fi
        if [[ -n "$state" && "$state" != "$last" ]]; then
            echo "deployment $id: $state"
            last="$state"
        fi
        case "$state" in
            PUBLISHED)
                echo "Central published $what"
                return
                ;;
            FAILED)
                echo "Central refused deployment $id:" >&2
                member errors <<<"$answer" >&2 || true
                die "nothing of $what was published"
                ;;
        esac
        ((SECONDS - started < timeout)) ||
            die "Central has not published deployment $id after $timeout seconds. It may still" \
                "publish $what: see \"Releases\" in android/README.md before running this again."
        sleep "$poll"
    done
}

# publish <repository> <version> <zip> <artifact>...: bundles, uploads and waits.
publish() {
    local repository="$1" version="$2" zip="$3" artifact what="" id
    shift 3
    [[ -n "${MAVEN_CENTRAL_USERNAME:-}" && -n "${MAVEN_CENTRAL_PASSWORD:-}" ]] ||
        die "MAVEN_CENTRAL_USERNAME and MAVEN_CENTRAL_PASSWORD are not both set: they are the" \
            "Central Portal user token that uploads"
    need curl "to upload to Maven Central"
    bundle "$repository" "$version" "$zip" "$@"
    for artifact in "${@:1:$#-1}"; do
        what="${what:+$what, }$GROUP:$artifact:$version"
    done
    what="${what:+$what and }$GROUP:${!#}:$version"
    # In a file, so that the token is on no command line.
    (
        umask 077
        printf 'Authorization: Bearer %s\n' \
            "$(printf '%s:%s' "$MAVEN_CENTRAL_USERNAME" "$MAVEN_CENTRAL_PASSWORD" | base64 | tr -d '\n')" \
            >"$SCRATCH/authorization"
    )
    echo "uploading $what as one deployment"
    id="$(central --request POST --url-query "name=fedimint-sdk-$version" \
        --url-query publishingType=AUTOMATIC --form "bundle=@$zip" \
        "$CENTRAL_URL/api/v1/publisher/upload")" ||
        die "the upload to Maven Central failed${id:+: $id}; nothing was published"
    [[ "$id" =~ ^[A-Za-z0-9-]+$ ]] ||
        die "Central answered the upload with ${id:-nothing}, which is not the id of a" \
            "deployment. Look under Publishing → Deployments on central.sonatype.com for what" \
            "became of it before running this again."
    wait_for "$id" "$what"
}

mode="${1:-}"
[[ "$mode" == bundle || "$mode" == publish ]] || usage
shift
[[ $# -ge 4 ]] || usage
for argument in "$@"; do
    [[ -n "$argument" && "$argument" != -* ]] || usage
done
need python3 "to write the bundle and read Central's answers"
"$VERSION_SCRIPT" check-newer "$2" </dev/null >/dev/null ||
    die "$2 cannot be published; it has to be a release version"
seen=" "
for artifact in "${@:4}"; do
    [[ "$artifact" == sdk || "$artifact" == sdk-legacy-compat || "$artifact" == sdk-omni ]] ||
        die "$artifact is not an artifact of the Android SDK: it must be sdk, sdk-legacy-compat" \
            "or sdk-omni"
    [[ "$seen" != *" $artifact "* ]] || die "$artifact is named twice"
    seen="$seen$artifact "
done
SCRATCH="$(mktemp -d)"
trap cleanup EXIT
trap 'exit 1' INT TERM HUP
"$mode" "$@"

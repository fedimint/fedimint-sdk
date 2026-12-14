#!/usr/bin/env bash
#
# Tests scripts/android-sdk-central.sh: what it accepts as the local Maven repository of a
# release, what it puts into the bundle, and how it uploads the bundle and waits for Central.
#
#   scripts/test-android-sdk-central.sh
#
# Nothing reaches the network. A fake `curl`, first on PATH, stands in for the Central Portal: it
# records every call and answers from files in a directory of the case. The repositories are made
# here, with files of a few bytes for the artifacts and their signatures and real checksums.
# Nothing beyond bash, python3, unzip and the POSIX tools the script uses is needed.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

central="$ROOT/scripts/android-sdk-central.sh"
VERSION=0.2.0-beta.1
# Every artifact of a release in every flavor, and how the script names them together.
ALL=(sdk sdk-legacy-compat sdk-omni)
ALL_NAMES="org.fedimint:sdk:$VERSION, org.fedimint:sdk-legacy-compat:$VERSION and"
ALL_NAMES="$ALL_NAMES org.fedimint:sdk-omni:$VERSION"
ID=6e0bbd15-0d5a-4fa3-9d0b-3c2a55a1b3f4
passed=0
failed=0

pass() {
    passed=$((passed + 1))
    echo "  ok    $1"
}

fail() {
    failed=$((failed + 1))
    echo "  FAIL  $1"
    [[ -z "${2:-}" ]] || printf '        %s\n' "${2//$'\n'/$'\n'        }"
}

# run <command...>: leaves the command's output in $OUT and its exit status in $STATUS.
run() {
    STATUS=0
    OUT="$("$@" 2>&1)" || STATUS=$?
}

expect_equal() {
    if [[ "$3" == "$2" ]]; then
        pass "$1"
    else
        fail "$1" "expected: $2"$'\n'"got: $3"
    fi
}

expect_contains() {
    if [[ "$3" == *"$2"* ]]; then
        pass "$1"
    else
        fail "$1" "expected to find: $2"$'\n'"in: $3"
    fi
}

# expect_fail <name> <expected text in output> -- <command...>
expect_fail() {
    local name="$1" want="$2" out
    shift 3
    if out="$("$@" 2>&1)"; then
        fail "$name" "expected a failure, got: $out"
    elif [[ "$out" == *"$want"* ]]; then
        pass "$name"
    else
        fail "$name" "expected the error to mention: $want"$'\n'"got: $out"
    fi
}

# expect_usage <name> -- <command...>: fails with status 2 and prints the usage lines.
expect_usage() {
    local name="$1" out status=0
    shift 2
    out="$("$@" 2>&1)" || status=$?
    if [[ "$status" -eq 2 && "$out" == *usage* ]]; then
        pass "$name"
    else
        fail "$name" "expected exit status 2 and a usage message, got status $status: $out"
    fi
}

sha1_of() {
    if command -v sha1sum >/dev/null; then
        sha1sum "$1" | cut -d' ' -f1
    else
        shasum -a 1 "$1" | cut -d' ' -f1
    fi
}

# artifact <repository> <artifact> [<version>]: what Gradle publishes for the artifact into the
# repository: its five files, each with a signature and checksums, and the metadata of the
# artifact, which is no part of a bundle.
artifact() {
    local dir="$1/org/fedimint/$2/${3:-$VERSION}" base part file
    base="$2-${3:-$VERSION}"
    mkdir -p "$dir"
    for part in .aar .pom .module -sources.jar -javadoc.jar; do
        file="$dir/$base$part"
        echo "$base$part" >"$file"
        echo "signature of $base$part" >"$file.asc"
        echo md5 >"$file.md5"
        sha1_of "$file" >"$file.sha1"
        echo sha512 >"$file.sha512"
        echo md5 >"$file.asc.md5"
    done
    echo metadata >"$1/org/fedimint/$2/maven-metadata.xml"
    echo sha1 >"$1/org/fedimint/$2/maven-metadata.xml.sha1"
}

# repository [<artifact>...]: a fresh repository with the artifacts, every flavor by default.
# Prints its path.
repository() {
    local dir name
    local -a names=("$@")
    ((${#names[@]} > 0)) || names=("${ALL[@]}")
    dir="$(mktemp -d "$WORK/repository.XXXX")"
    for name in "${names[@]}"; do
        artifact "$dir" "$name"
    done
    echo "$dir"
}

# The fake curl answers from files in $FAKE_CENTRAL and records every call in its `calls` file,
# and the headers it was given in `headers`:
#   .../api/v1/publisher/upload   fails with the answer `denied` when `upload-fails` exists,
#                                 else prints `upload-answer` when it exists, else the id $ID
#   .../api/v1/publisher/status   takes the first line of `states`, and removes it unless it is
#                                 the last: DOWN fails without an answer, GARBAGE answers with
#                                 text that is no JSON, and any other word is the state of the
#                                 deployment, with the content of `errors` as its errors
# Any other call fails loudly.
mkdir "$WORK/bin"
cat >"$WORK/bin/curl" <<'EOF'
#!/usr/bin/env bash
echo "$*" >>"$FAKE_CENTRAL/calls"
previous=""
for argument in "$@"; do
    if [[ "$previous" == --header && "$argument" == @* ]]; then
        cat "${argument#@}" >>"$FAKE_CENTRAL/headers"
    fi
    previous="$argument"
done
url="${*: -1}"
case "$url" in
    */api/v1/publisher/upload)
        if [[ -f "$FAKE_CENTRAL/upload-fails" ]]; then
            echo denied
            exit 22
        fi
        if [[ -f "$FAKE_CENTRAL/upload-answer" ]]; then
            cat "$FAKE_CENTRAL/upload-answer"
        else
            printf '%s' "$FAKE_ID"
        fi
        ;;
    */api/v1/publisher/status)
        state="$(sed -n 1p "$FAKE_CENTRAL/states")"
        if [[ "$(grep -c '' "$FAKE_CENTRAL/states")" -gt 1 ]]; then
            sed 1d "$FAKE_CENTRAL/states" >"$FAKE_CENTRAL/states.rest"
            mv "$FAKE_CENTRAL/states.rest" "$FAKE_CENTRAL/states"
        fi
        case "$state" in
            DOWN) exit 7 ;;
            GARBAGE) echo "<html>try later</html>" ;;
            *)
                errors='{}'
                [[ ! -f "$FAKE_CENTRAL/errors" ]] || errors="$(cat "$FAKE_CENTRAL/errors")"
                printf '{"deploymentId":"%s","deploymentState":"%s","errors":%s}\n' \
                    "$FAKE_ID" "$state" "$errors"
                ;;
        esac
        ;;
    *)
        echo "unexpected curl call: $*" >&2
        exit 9
        ;;
esac
EOF
chmod +x "$WORK/bin/curl"
export PATH="$WORK/bin:$PATH"
export FAKE_CENTRAL FAKE_ID="$ID"
export CENTRAL_POLL_SECONDS=0
export MAVEN_CENTRAL_USERNAME=user MAVEN_CENTRAL_PASSWORD=secret

# portal <state>...: a fresh fake Central whose deployment goes through the states.
portal() {
    FAKE_CENTRAL="$(mktemp -d "$WORK/central.XXXX")"
    printf '%s\n' "$@" >"$FAKE_CENTRAL/states"
}

# calls: the calls the fake curl saw, one per line, or nothing.
calls() {
    cat "$FAKE_CENTRAL/calls" 2>/dev/null || true
}

echo "android-sdk-central.sh bundle"

portal PUBLISHED
r="$(repository)"
zip="$WORK/out/bundle.zip"
run "$central" bundle "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "a repository with every flavor is bundled" 0 "$STATUS"
expect_contains "the bundle reports how many files it holds" "$zip: 90 files" "$OUT"
entries="$(unzip -Z1 "$zip" | LC_ALL=C sort)"
expect_equal "the bundle holds the files of both artifacts and nothing else" \
    "$(cd "$r" && find org -type f ! -name 'maven-metadata*' | LC_ALL=C sort)" "$entries"
expect_equal "the bundle leaves the metadata of the repository out" 0 \
    "$(grep -c maven-metadata <<<"$entries" || true)"
expect_contains "the bundle holds a signature beside an artifact" \
    "org/fedimint/sdk-omni/$VERSION/sdk-omni-$VERSION.aar.asc" "$entries"
expect_equal "a bundle asks Central nothing" "" "$(calls)"
r="$(repository sdk-omni)"
run "$central" bundle "$r" "$VERSION" "$zip" sdk-omni
expect_equal "a repository with one flavor is bundled for a release of that flavor" 0 "$STATUS"
expect_equal "the bundle of one flavor replaces the file that was there" 30 \
    "$(unzip -Z1 "$zip" | grep -c '')"

# Everything that is wrong with the repository is reported, and nothing is written.
r="$(repository)"
rm "$r/org/fedimint/sdk/$VERSION/sdk-$VERSION.aar.asc" \
    "$r/org/fedimint/sdk-omni/$VERSION/sdk-omni-$VERSION-javadoc.jar" \
    "$r/org/fedimint/sdk-omni/$VERSION/sdk-omni-$VERSION.pom.md5"
echo changed >>"$r/org/fedimint/sdk/$VERSION/sdk-$VERSION.module"
artifact "$r" sdk 0.1.0
artifact "$r" sdk-extra
rm -f "$zip"
run "$central" bundle "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "a repository with problems is refused" 1 "$STATUS"
expect_contains "a missing signature is named" \
    "missing org/fedimint/sdk/$VERSION/sdk-$VERSION.aar.asc" "$OUT"
expect_contains "a missing file is named" \
    "missing org/fedimint/sdk-omni/$VERSION/sdk-omni-$VERSION-javadoc.jar" "$OUT"
expect_contains "a missing checksum is named" \
    "missing org/fedimint/sdk-omni/$VERSION/sdk-omni-$VERSION.pom.md5" "$OUT"
expect_contains "a checksum that is not the file's is named" \
    "org/fedimint/sdk/$VERSION/sdk-$VERSION.module.sha1 is not the SHA-1 of the file" "$OUT"
expect_contains "another version of an artifact is named" \
    "org.fedimint:sdk is in the repository at 0.1.0 as well as at $VERSION" "$OUT"
expect_contains "an artifact that is not to be published is named" \
    "org/fedimint/sdk-extra is in the repository and not among the artifacts to publish" "$OUT"
expect_contains "the problems are counted" "found 6 problem(s)" "$OUT"
expect_equal "no bundle is written for a repository with problems" absent \
    "$([[ -e "$zip" ]] && echo present || echo absent)"
r="$(repository)"
expect_fail "a flavor that the release does not publish must not be in the repository" \
    "org/fedimint/sdk-omni is in the repository and not among the artifacts to publish" -- \
    "$central" bundle "$r" "$VERSION" "$zip" sdk
r="$(repository sdk)"
expect_fail "a flavor of the release that is not in the repository is named" \
    "org.fedimint:sdk-omni:$VERSION is not in the repository" -- \
    "$central" bundle "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_fail "a directory that is no repository of the SDK is refused" \
    "holds no org/fedimint" -- "$central" bundle "$WORK/bin" "$VERSION" "$zip" sdk
expect_fail "a repository that is not there is refused" "is not a directory" -- \
    "$central" bundle "$WORK/nowhere" "$VERSION" "$zip" sdk

r="$(repository)"
expect_fail "an artifact that is not the SDK's is refused" \
    "app is not an artifact of the Android SDK: it must be sdk, sdk-legacy-compat or sdk-omni" -- \
    "$central" bundle "$r" "$VERSION" "$zip" sdk app
expect_fail "an artifact named twice is refused" "sdk is named twice" -- \
    "$central" bundle "$r" "$VERSION" "$zip" sdk sdk
expect_fail "a snapshot is refused" "0.2.0-SNAPSHOT cannot be published" -- \
    "$central" bundle "$r" 0.2.0-SNAPSHOT "$zip" sdk
expect_usage "no arguments" -- "$central"
expect_usage "a command that does not exist" -- "$central" upload "$r" "$VERSION" "$zip" sdk
expect_usage "bundle without an artifact" -- "$central" bundle "$r" "$VERSION" "$zip"
expect_usage "an option" -- "$central" bundle --force "$r" "$VERSION" "$zip" sdk
expect_usage "an empty argument" -- "$central" bundle "$r" "$VERSION" "$zip" ""

echo
echo "android-sdk-central.sh publish"

UPLOAD="--silent --show-error --fail-with-body --header @"
STATUS_URL="https://central.sonatype.com/api/v1/publisher/status"
UPLOAD_URL="https://central.sonatype.com/api/v1/publisher/upload"

portal PENDING VALIDATING VALIDATING PUBLISHING PUBLISHED
r="$(repository)"
run "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "a release that Central publishes succeeds" 0 "$STATUS"
expect_contains "it says what it uploads, as one deployment" \
    "uploading $ALL_NAMES as one deployment" \
    "$OUT"
expect_contains "it reports each state of the deployment once" \
    "deployment $ID: PENDING"$'\n'"deployment $ID: VALIDATING"$'\n'"deployment $ID: PUBLISHING"$'\n'"deployment $ID: PUBLISHED" \
    "$OUT"
expect_contains "it ends by saying what Central published" \
    "Central published $ALL_NAMES" "$OUT"
expect_equal "every flavor goes up in one upload" 1 "$(calls | grep -c "$UPLOAD_URL\$")"
upload="$(calls | grep "$UPLOAD_URL\$")"
expect_contains "the upload is a POST that never retries" "$UPLOAD" "$upload"
expect_equal "the upload does not retry" 0 "$(grep -c -- --retry <<<"$upload" || true)"
expect_contains "the upload names the deployment after the version" \
    "--url-query name=fedimint-sdk-$VERSION" "$upload"
expect_contains "Central publishes the deployment by itself once it is valid" \
    "--url-query publishingType=AUTOMATIC" "$upload"
expect_contains "the upload sends the bundle" "--form bundle=@$zip" "$upload"
expect_equal "Central is asked for the state until the deployment is published" 5 \
    "$(calls | grep -c "$STATUS_URL\$")"
expect_contains "the state is asked for by the id the upload returned" \
    "--request POST --url-query id=$ID $STATUS_URL" "$(calls)"
expect_equal "every call carries the user token, as Central wants it" \
    "Authorization: Bearer $(printf 'user:secret' | base64)" \
    "$(sort -u "$FAKE_CENTRAL/headers")"
expect_equal "the token is on no command line" 0 \
    "$(calls | grep -c -e secret -e "$(printf 'user:secret' | base64)" || true)"
expect_equal "the bundle that was uploaded holds every flavor" 90 "$(unzip -Z1 "$zip" | grep -c '')"

portal PUBLISHED
r="$(repository sdk-omni)"
run "$central" publish "$r" "$VERSION" "$zip" sdk-omni
expect_equal "a release of one flavor alone is published" 0 "$STATUS"
expect_contains "it names the one flavor" "Central published org.fedimint:sdk-omni:$VERSION" "$OUT"

# Central refuses a deployment as a whole.
portal VALIDATING FAILED
echo '{"pkg:maven/org.fedimint/sdk-omni":["Component already exists"]}' >"$FAKE_CENTRAL/errors"
r="$(repository)"
run "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "a deployment that Central refuses fails the release" 1 "$STATUS"
expect_contains "Central's reasons are printed" "Component already exists" "$OUT"
expect_contains "it says that neither flavor was published" \
    "nothing of $ALL_NAMES was published" "$OUT"
expect_equal "Central is not asked again once the deployment failed" 2 \
    "$(calls | grep -c "$STATUS_URL\$")"

portal PUBLISHED
r="$(repository)"
rm "$r/org/fedimint/sdk-omni/$VERSION/sdk-omni-$VERSION.aar.asc"
run "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "a repository with problems is not uploaded" 1 "$STATUS"
expect_equal "Central is not called for a repository with problems" "" "$(calls)"

portal PUBLISHED
: >"$FAKE_CENTRAL/upload-fails"
r="$(repository)"
run "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "an upload that Central refuses fails the release" 1 "$STATUS"
expect_contains "the answer of the refused upload is printed" \
    "the upload to Maven Central failed: denied; nothing was published" "$OUT"
expect_equal "nothing is asked after an upload that failed" 1 "$(calls | grep -c '')"

portal PUBLISHED
echo '<html>welcome</html>' >"$FAKE_CENTRAL/upload-answer"
run "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "an answer to the upload that is no deployment id fails the release" 1 "$STATUS"
expect_contains "it says where to look for the deployment" \
    "which is not the id of a deployment" "$OUT"

# The wait ends, and an answer that cannot be read says nothing about the deployment.
portal VALIDATING
run env CENTRAL_TIMEOUT_SECONDS=0 "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "a deployment that is not published in time fails the release" 1 "$STATUS"
expect_contains "it says that Central may still publish" \
    "Central has not published deployment $ID after 0 seconds. It may still publish" "$OUT"
portal DOWN GARBAGE VALIDATING DOWN PUBLISHED
run "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "answers that cannot be read are asked for again" 0 "$STATUS"
expect_equal "the state is asked for until it is read as published" 5 \
    "$(calls | grep -c "$STATUS_URL\$")"
portal DOWN
run "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "Central not answering five times in a row fails the release" 1 "$STATUS"
expect_contains "it says that Central did not answer" \
    "Central did not say how deployment $ID is doing, five times in a row" "$OUT"
expect_equal "it stops asking after five answers that cannot be read" 5 \
    "$(calls | grep -c "$STATUS_URL\$")"

portal PUBLISHED
expect_fail "publish needs the user token" \
    "MAVEN_CENTRAL_USERNAME and MAVEN_CENTRAL_PASSWORD are not both set" -- \
    env -u MAVEN_CENTRAL_PASSWORD "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_fail "publish refuses an empty user name" \
    "MAVEN_CENTRAL_USERNAME and MAVEN_CENTRAL_PASSWORD are not both set" -- \
    env MAVEN_CENTRAL_USERNAME= "$central" publish "$r" "$VERSION" "$zip" "${ALL[@]}"
expect_equal "nothing is uploaded without the user token" "" "$(calls)"
expect_usage "publish without an artifact" -- "$central" publish "$r" "$VERSION" "$zip"

echo
echo "$passed passed, $failed failed"
[[ "$failed" -eq 0 ]]

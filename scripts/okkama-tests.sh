#!/usr/bin/env bash
# The Okkama side end to end, the way a user's project gets the package:
#
#  1. a new Blade project (`blade new`, .test/blade/app) that depends on a copy of this
#     repository as git would ship it (.test/blade/redb), declared as a path
#     dependency with [native] allow, installed into pkg/redb by `blade sync`;
#  2. `blade build` (the extension through cargo build --release --locked)
#     and `blade run` of the README quickstart, compared with
#     examples/quickstart.expected;
#  3. every tests/*.ok suite with `okkama run -t --ext` on the library Blade
#     built; crash.ok starts a second okkama process
#     (tests/support/writer.ok) and kills it mid-write.
#
# Needs okkama and blade 0.7.3 on PATH, Rust, and the Okkama Rust SDK
# (okkama-ext 0.1.0, ABI 1). Until okkama-ext is on crates.io (Okkama #1238):
#
#   OKKAMA_SDK_CANDIDATE  an OUT_DIR of scripts/sdk-candidate.sh: the SDK
#                         packed by Okkama's tools/sdk/check.py plus the
#                         locked crates.io packages, as a Cargo directory
#                         source. Its config.toml (crates.io replaced by that
#                         directory) becomes the generated project's
#                         .cargo/config.toml; native/Cargo.toml keeps asking
#                         for okkama-ext = "0.1.0", with no path, git or patch.
#   OKKAMA_SDK_PUBLISHED=1
#                         okkama-ext 0.1.0 is on crates.io; Cargo needs no help.
#
# With neither, the script stops after step 1 with BLOCKED (exit 3).
#
#     scripts/sdk-candidate.sh /path/to/okkama "$TMPDIR/sdk"
#     OKKAMA_SDK_CANDIDATE="$TMPDIR/sdk" scripts/okkama-tests.sh
#
# OKKAMA_REDB_CHECK_ONLY=1 stops after step 1 and type-checks the quickstart
# and the suites against pkg/redb (no Cargo, no SDK). OKKAMA_EXT_CHECK=1 is
# passed on to okkama (checked ABI views).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
work="${OKKAMA_REDB_TEST_DIR:-$here/.test/blade}"
rm -rf "$work"
mkdir -p "$work/redb"

# The package exactly as git would ship it (tracked plus new, unignored files).
(cd "$here" && git ls-files -co --exclude-standard | grep -v '^\.test/' | rsync -a --files-from=- ./ "$work/redb/")

# A new project as `blade new` makes it; its [dependencies] table ends the file.
cd "$work"
blade new app > /dev/null
cd app
tail -1 blade.toml | grep -qx '\[dependencies\]' || { echo "blade new: blade.toml does not end with [dependencies]" >&2; exit 1; }
cat >> blade.toml <<TOML
redb = { path = "../redb", version = "0.1.0" }

[native]
allow = ["redb"]
TOML
mkdir -p tests/support
cp "$here/examples/quickstart.ok" src/main.ok
for suite in "$here"/tests/*.ok "$here"/tests/support/*.ok; do
    # The suites import the package as its own root does; here it is pkg/.
    target="tests/${suite#"$here"/tests/}"
    sed 's|import "src/redb"|import "pkg/redb/src/redb"|' "$suite" > "$target"
done

echo "== blade sync"
blade sync
for f in src/main.ok tests/*.ok tests/support/*.ok; do
    echo "== okkama check $f"
    okkama check "$f"
done
okkama lint src/main.ok
if [[ "${OKKAMA_REDB_CHECK_ONLY:-}" == 1 ]]; then
    echo "compiled against pkg/redb (native build not attempted)"
    exit 0
fi
if [[ -n "${OKKAMA_SDK_CANDIDATE:-}" ]]; then
    mkdir -p .cargo
    cp "$OKKAMA_SDK_CANDIDATE/config.toml" .cargo/config.toml
    echo "== SDK candidate packed locally: $OKKAMA_SDK_CANDIDATE"
elif [[ "${OKKAMA_SDK_PUBLISHED:-0}" != 1 ]]; then
    echo "BLOCKED: the Okkama Rust SDK (okkama-ext 0.1.0) is not published (Okkama-lang/okkama#1238)," >&2
    echo "BLOCKED: so the native extension cannot be built here. Pack a candidate with" >&2
    echo "BLOCKED: scripts/sdk-candidate.sh and set OKKAMA_SDK_CANDIDATE to its output." >&2
    exit 3
fi

echo "== blade build"
blade build
lib="$(ls "$PWD"/target/native/redb/extension.* | head -1)"
echo "== blade run (README quickstart)"
blade run > "$work/quickstart.out"
diff -u "$here/examples/quickstart.expected" "$work/quickstart.out"
echo "quickstart output matches examples/quickstart.expected"
echo "== blade run --no-native refuses cleanly"
if blade run --no-native > /dev/null 2>&1; then
    echo "expected a refusal without the native library" >&2
    exit 1
fi

export REDB_EXT="$lib"
export REDB_CRASH_WRITER="tests/support/writer.ok"
status=0
for suite in transactions cursors lifecycle crash; do
    echo "== okkama run -t --ext ... tests/$suite.ok"
    okkama run -t --ext "$lib" "tests/$suite.ok" || status=1
done
[[ $status == 0 ]] && echo "Okkama suites passed" || echo "OKKAMA SUITES FAILED" >&2
exit $status

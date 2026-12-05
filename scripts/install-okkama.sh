#!/usr/bin/env bash
# Installs a released Okkama toolchain (okkama, blade, sparrow) into PREFIX,
# after checking the archive against the release's .sha256 file and against
# the checksum pinned here (0.7.2, 0.7.3).
#
#     scripts/install-okkama.sh 0.7.3 linux-x86_64 "$HOME/okkama-0.7.3"
#     scripts/install-okkama.sh 0.7.3 macos-aarch64 "$PWD/.test/okkama"
set -euo pipefail
version="${1:?version, e.g. 0.7.3}"
platform="${2:?platform: linux-x86_64 or macos-aarch64}"
prefix="${3:?install prefix}"
name="okkama-$version-$platform.tar.gz"
base="https://github.com/Okkama-lang/okkama/releases/download/v$version"
case "$version/$platform" in
    0.7.2/linux-x86_64) pinned="a2f20fea1d38506cd62a1848946b16a77c1ab62428d4235254ed02d38c31dbc5" ;;
    0.7.2/macos-aarch64) pinned="af91f8a9ae0762e150a407381a4ad7d1b80bbf793c187e6196178721646b97ea" ;;
    0.7.3/linux-x86_64) pinned="e93a96fcbafbd64d27b8c395f6ef08b4f6982c7e247bde56ff6e24586627b612" ;;
    0.7.3/macos-aarch64) pinned="4a59e1f363728b38f4a67c8eec4f9d969309bd57c4129be559959a07e5649891" ;;
    *) pinned="" ;;
esac
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL -o "$work/$name" "$base/$name"
curl -fsSL -o "$work/$name.sha256" "$base/$name.sha256"
expected="$(awk '{print $1}' "$work/$name.sha256")"
if command -v sha256sum >/dev/null; then
    actual="$(sha256sum "$work/$name" | awk '{print $1}')"
else
    actual="$(shasum -a 256 "$work/$name" | awk '{print $1}')"
fi
if [[ -z "$expected" || "$expected" != "$actual" ]]; then
    echo "checksum mismatch for $name: release says '$expected', got '$actual'" >&2
    exit 1
fi
if [[ -n "$pinned" && "$pinned" != "$actual" ]]; then
    echo "checksum of $name differs from the one pinned in this script" >&2
    exit 1
fi
echo "$name: sha256 $actual (matches the release${pinned:+ and the pin})"
mkdir -p "$work/x"
tar -xzf "$work/$name" -C "$work/x"
"$work/x/okkama-$version-$platform/install.sh" --prefix "$prefix"
"$prefix/bin/okkama" --version
"$prefix/bin/blade" --version

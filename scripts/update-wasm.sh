#!/usr/bin/env bash
# Update the bundled googlesql.wasm pin in build.rs to a given release.
#
# Usage: scripts/update-wasm.sh vX.Y.Z
#
# Downloads the goccy/googlesql-wasm release asset for the requested version,
# recomputes its SHA256, and rewrites WASM_URL / WASM_SHA256 in
# build.rs, then moves WASM_VERSION in scripts/native-guest.lock (which also
# re-derives RELEASE_TAG / TARBALL_URL). Safe to re-run: passing the current
# version reproduces the same values and leaves the files unchanged.
#
# If WASM2RS_DIR points at a wasm2rs checkout at the lock's WASM2RS_REF, the
# native guest is regenerated too and CONTENT_SHA256 is rewritten
# (scripts/update-native-guest-lock.sh). Without it the lock's CONTENT_SHA256 is
# left STALE and a warning says so. Publishing the Release asset and remapping
# the SVC_*/MID_* ids (scripts/check-wasm-abi.py shows what drifted) stay manual.
set -euo pipefail

ver="${1:?usage: update-wasm.sh vX.Y.Z}"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
build_rs="${repo_root}/build.rs"
url="https://github.com/goccy/googlesql-wasm/releases/download/${ver}/googlesql.wasm"

# Compute the SHA256 of the release asset (sha256sum on Linux, shasum on macOS).
if command -v sha256sum >/dev/null 2>&1; then
  hasher=(sha256sum)
else
  hasher=(shasum -a 256)
fi
wasm_tmp="$(mktemp)"
trap 'rm -f "$wasm_tmp"' EXIT
curl -fsSL "$url" -o "$wasm_tmp"
sha="$("${hasher[@]}" "$wasm_tmp" | cut -d' ' -f1)"

if [ -z "$sha" ]; then
  echo "failed to compute sha256 for ${url}" >&2
  exit 1
fi

sed -i.bak -E \
  -e "s|(WASM_VERSION: &str = \")[^\"]*|\1${ver}|" \
  -e "s|(WASM_SHA256: &str = \")[^\"]*|\1${sha}|" \
  -e "s|(download/)v[0-9][0-9A-Za-z.-]*(/googlesql\.wasm)|\1${ver}\2|" \
  "$build_rs"
rm -f "${build_rs}.bak"

echo "updated build.rs -> ${ver} (sha256=${sha})"

lock_tool="${repo_root}/scripts/set-native-guest-lock.sh"
if [ -n "${WASM2RS_DIR:-}" ]; then
  GOOGLESQL_WASM="$wasm_tmp" "${repo_root}/scripts/update-native-guest-lock.sh" "WASM_VERSION=${ver}"
else
  "$lock_tool" "WASM_VERSION=${ver}"
  echo "warning: WASM2RS_DIR not set; native-guest.lock CONTENT_SHA256 is stale." >&2
  echo "         Regenerate: WASM2RS_DIR=<wasm2rs checkout> GOOGLESQL_WASM=<wasm> scripts/update-native-guest-lock.sh" >&2
fi

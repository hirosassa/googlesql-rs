#!/usr/bin/env bash
# Regenerates the native guest from the wasm + the wasm2rs checkout and rewrites
# CONTENT_SHA256 (and the derived RELEASE_TAG / TARBALL_URL) in
# scripts/native-guest.lock.
#
# Usage: GOOGLESQL_WASM=/path/googlesql.wasm WASM2RS_DIR=/path/wasm2rs \
#          scripts/update-native-guest-lock.sh [KEY=VALUE...]
#   KEY=VALUE pairs (e.g. WASM_VERSION=v0.6.0 WASM2RS_REF=<sha> WASM2RS_VERSION=v0.8.0)
#   are applied to the lock first (see scripts/set-native-guest-lock.sh), so the
#   guest is generated from the new inputs. WASM2RS_DIR must already be checked
#   out at the WASM2RS_REF the lock will hold.
#
# This does NOT publish anything: the Release asset is uploaded separately by
# .github/workflows/release-native-guest.yaml (an outward-facing step).
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
: "${GOOGLESQL_WASM:?set GOOGLESQL_WASM to the wasm the lock should be generated from}"
: "${WASM2RS_DIR:?set WASM2RS_DIR to a wasm2rs checkout at the WASM2RS_REF in the lock}"

# The wasm must be the one build.rs pins, or the digest would describe a module
# that no build ever uses.
pinned="$(grep -oE 'WASM_SHA256: &str = "[0-9a-f]+' "$repo_root/build.rs" | grep -oE '[0-9a-f]{64}$')"
if command -v sha256sum >/dev/null 2>&1; then actual="$(sha256sum "$GOOGLESQL_WASM" | cut -d' ' -f1)"
else actual="$(shasum -a 256 "$GOOGLESQL_WASM" | cut -d' ' -f1)"; fi
if [[ "$pinned" != "$actual" ]]; then
  echo "error: $GOOGLESQL_WASM ($actual) is not the wasm build.rs pins ($pinned)" >&2
  exit 1
fi

if [[ $# -gt 0 ]]; then
  "$repo_root/scripts/set-native-guest-lock.sh" "$@"
fi

# Check the checkout is at the ref the lock names before spending minutes generating.
# shellcheck source=scripts/native-guest.lock
want_ref="$(source "$repo_root/scripts/native-guest.lock" && echo "$WASM2RS_REF")"
have_ref="$(git -C "$WASM2RS_DIR" rev-parse HEAD)"
if [[ "$have_ref" != "$want_ref" ]]; then
  echo "error: $WASM2RS_DIR is at $have_ref but the lock pins WASM2RS_REF=$want_ref" >&2
  exit 1
fi

"$repo_root/scripts/gen-native-guest.sh"
digest="$("$repo_root/scripts/native-guest-digest.sh")"
"$repo_root/scripts/set-native-guest-lock.sh" CONTENT_SHA256="$digest"
echo "native-guest.lock updated: CONTENT_SHA256=$digest"

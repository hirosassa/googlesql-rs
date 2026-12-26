#!/usr/bin/env bash
# Tests for scripts/set-native-guest-lock.sh against a scratch copy of the lock.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
tool="$here/set-native-guest-lock.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
lock="$tmp/lock"
sha64="$(printf 'a%.0s' {1..64})"
ref40="$(printf 'b%.0s' {1..40})"

fresh() { cp "$here/native-guest.lock" "$lock"; }
# shellcheck source=/dev/null
get() { (source "$lock" && echo "${!1}"); }
fail() { echo "FAIL: $*" >&2; exit 1; }
expect_eq() { [[ "$1" == "$2" ]] || fail "$3: expected '$2', got '$1'"; }
expect_rejected() {
  if "$tool" --lock "$lock" "$@" 2>/dev/null; then fail "accepted invalid: $*"; fi
}

fresh
"$tool" --lock "$lock" WASM_VERSION=v9.8.7 CONTENT_SHA256="$sha64"
expect_eq "$(get WASM_VERSION)" v9.8.7 "WASM_VERSION"
expect_eq "$(get CONTENT_SHA256)" "$sha64" "CONTENT_SHA256"
expect_eq "$(get RELEASE_TAG)" "native-guest-v9.8.7-$(get WASM2RS_REF | cut -c1-7)-d$(get CALL_DEPTH_LIMIT)" "derived RELEASE_TAG"
expect_eq "$(get TARBALL_URL)" \
  "https://github.com/hirosassa/googlesql-rs/releases/download/$(get RELEASE_TAG)/$(get TARBALL_NAME)" "derived TARBALL_URL"

fresh
"$tool" --lock "$lock" WASM2RS_REF="$ref40" WASM2RS_VERSION=v1.2.3
expect_eq "$(get WASM2RS_REF)" "$ref40" "WASM2RS_REF"
grep -qE "^WASM2RS_REF=$ref40 # v1.2.3\$" "$lock" || fail "WASM2RS_REF version comment not updated"
case "$(get RELEASE_TAG)" in *-bbbbbbb-d*) ;; *) fail "RELEASE_TAG did not follow the new ref: $(get RELEASE_TAG)";; esac

# Idempotent: re-applying the same values leaves the file byte-identical.
cp "$lock" "$tmp/once"
"$tool" --lock "$lock" WASM2RS_REF="$ref40" WASM2RS_VERSION=v1.2.3
cmp -s "$lock" "$tmp/once" || fail "not idempotent"

fresh
expect_rejected WASM_VERSION=not-a-version
expect_rejected CONTENT_SHA256=deadbeef
expect_rejected WASM2RS_REF=abc123
expect_rejected UNKNOWN_KEY=1
echo "ok"

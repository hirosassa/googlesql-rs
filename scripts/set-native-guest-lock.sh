#!/usr/bin/env bash
# Rewrites inputs/outputs in scripts/native-guest.lock and re-derives the fields
# that are functions of the inputs, so they cannot drift apart.
#
# Usage: scripts/set-native-guest-lock.sh [--lock FILE] KEY=VALUE...
#   KEY: WASM_VERSION, WASM2RS_REF, WASM2RS_VERSION (the `# vX` note beside the
#        ref; informational), CALL_DEPTH_LIMIT, CONTENT_SHA256.
# RELEASE_TAG and TARBALL_URL are always recomputed from WASM_VERSION,
# WASM2RS_REF and CALL_DEPTH_LIMIT (`native-guest-<wasm>-<ref7>-d<depth>`).
#
# Uses awk (not `sed -i`) so it behaves identically on GNU/Linux and BSD/macOS.
set -euo pipefail

lock="$(cd "$(dirname "$0")" && pwd)/native-guest.lock"
if [[ "${1:-}" == "--lock" ]]; then
  lock="${2:?--lock needs a file}"
  shift 2
fi
[[ $# -gt 0 ]] || { echo "usage: $0 [--lock FILE] KEY=VALUE..." >&2; exit 2; }

# Replaces `KEY=...` in place, keeping an optional trailing `# note` only when
# $3 is given for WASM2RS_REF; other keys carry no trailing text.
set_key() {
  local key="$1" value="$2" note="${3-}"
  grep -q "^${key}=" "$lock" || { echo "error: ${key} not found in $lock" >&2; exit 1; }
  awk -v k="$key" -v v="$value" -v n="$note" '
    index($0, k "=") == 1 { print k "=" v (n != "" ? " # " n : ""); next }
    { print }
  ' "$lock" >"$lock.tmp"
  mv "$lock.tmp" "$lock"
}

# shellcheck source=/dev/null
current() { (source "$lock" && echo "${!1}"); }

need() { [[ "$2" =~ $3 ]] || { echo "error: invalid $1: '$2'" >&2; exit 1; }; }

wasm2rs_version=""
for kv in "$@"; do
  key="${kv%%=*}"
  value="${kv#*=}"
  case "$key" in
    WASM_VERSION) need "$key" "$value" '^v[0-9][0-9A-Za-z.-]*$'; set_key "$key" "$value" ;;
    WASM2RS_REF) need "$key" "$value" '^[0-9a-f]{40}$'; set_key "$key" "$value" "$wasm2rs_version" ;;
    WASM2RS_VERSION) need "$key" "$value" '^v[0-9][0-9A-Za-z.-]*$'; wasm2rs_version="$value" ;;
    CALL_DEPTH_LIMIT) need "$key" "$value" '^[0-9]+$'; set_key "$key" "$value" ;;
    CONTENT_SHA256) need "$key" "$value" '^[0-9a-f]{64}$'; set_key "$key" "$value" ;;
    *) echo "error: unsupported key '$key'" >&2; exit 1 ;;
  esac
done

# A version note given alone (or before the ref) is applied to the current ref.
if [[ -n "$wasm2rs_version" ]]; then
  set_key WASM2RS_REF "$(current WASM2RS_REF)" "$wasm2rs_version"
fi

tag="native-guest-$(current WASM_VERSION)-$(current WASM2RS_REF | cut -c1-7)-d$(current CALL_DEPTH_LIMIT)"
set_key RELEASE_TAG "$tag"
url="$(current TARBALL_URL)"
set_key TARBALL_URL "${url%%/releases/download/*}/releases/download/${tag}/$(current TARBALL_NAME)"

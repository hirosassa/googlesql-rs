#!/usr/bin/env bash
# Tests for scripts/sync-unchanged.sh: unchanged files must keep their mtime (so
# cargo's mtime fingerprint of the generated guest crate stays valid).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
tool="$here/sync-unchanged.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
src="$tmp/src"; dst="$tmp/dst"

fail() { echo "FAIL: $*" >&2; exit 1; }
# Portable mtime (GNU stat on Linux, BSD stat on macOS), in epoch seconds.
mtime() { stat -c %Y "$1" 2>/dev/null || stat -f %m "$1"; }

mkdir -p "$src/sub" "$dst/sub"
echo same >"$src/a.rs";   echo same >"$dst/a.rs"
echo new  >"$src/b.rs";   echo old  >"$dst/b.rs"
echo add  >"$src/sub/c.rs"
echo orphan >"$dst/sub/orphan.rs"
echo manifest >"$dst/Cargo.toml"
echo generated >"$src/Cargo.toml"
touch -t 200001010000 "$dst/a.rs" "$dst/Cargo.toml"
a_before="$(mtime "$dst/a.rs")"
manifest_before="$(mtime "$dst/Cargo.toml")"

"$tool" "$src" "$dst" Cargo.toml

[[ "$(mtime "$dst/a.rs")" == "$a_before" ]] || fail "unchanged file was touched"
[[ "$(cat "$dst/b.rs")" == new ]] || fail "changed file not updated"
[[ "$(cat "$dst/sub/c.rs")" == add ]] || fail "new file not added"
[[ ! -e "$dst/sub/orphan.rs" ]] || fail "orphan not removed"
[[ "$(cat "$dst/Cargo.toml")" == manifest ]] || fail "excluded file was overwritten"
[[ "$(mtime "$dst/Cargo.toml")" == "$manifest_before" ]] || fail "excluded file was touched"

# Second run is a no-op for every file.
touch -t 200001010000 "$dst/b.rs"; b_before="$(mtime "$dst/b.rs")"
"$tool" "$src" "$dst" Cargo.toml
[[ "$(mtime "$dst/b.rs")" == "$b_before" ]] || fail "second run rewrote an already-synced file"
echo "ok"

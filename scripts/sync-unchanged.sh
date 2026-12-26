#!/usr/bin/env bash
# Usage: sync-unchanged.sh <src-dir> <dst-dir> [excluded-relpath ...]
#
# Makes <dst-dir> match <src-dir> file for file, but only writes files whose
# content differs, so unchanged files keep their mtime. Cargo fingerprints path
# dependencies by mtime; rewriting the identical ~2.6M-LOC generated `guest`
# sources would invalidate its (cached) build artifacts and cost a full ~15GB
# rustc run. Files in <dst-dir> absent from <src-dir> are removed, except the
# excluded relpaths (e.g. the committed Cargo.toml), which are never read from
# <src-dir> nor touched in <dst-dir>.
set -euo pipefail

src="${1:?usage: sync-unchanged.sh <src-dir> <dst-dir> [excluded-relpath ...]}"
dst="${2:?usage: sync-unchanged.sh <src-dir> <dst-dir> [excluded-relpath ...]}"
shift 2
excluded=("$@")

is_excluded() {
  local p
  for p in "${excluded[@]+"${excluded[@]}"}"; do
    [[ "$1" == "$p" ]] && return 0
  done
  return 1
}

mkdir -p "$dst"
(cd "$src" && find . -type f | sed 's|^\./||') | while IFS= read -r rel; do
  is_excluded "$rel" && continue
  if [[ ! -f "$dst/$rel" ]] || ! cmp -s "$src/$rel" "$dst/$rel"; then
    mkdir -p "$(dirname "$dst/$rel")"
    cp "$src/$rel" "$dst/$rel"
  fi
done

(cd "$dst" && find . -type f | sed 's|^\./||') | while IFS= read -r rel; do
  is_excluded "$rel" && continue
  [[ -f "$src/$rel" ]] || rm -f "$dst/$rel"
done
find "$dst" -mindepth 1 -type d -empty -delete

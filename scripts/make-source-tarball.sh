#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
if [[ -z "$version" ]]; then
  echo "could not read version from Cargo.toml" >&2
  exit 1
fi

out="$root/foliokey-$version.tar.gz"
tmp="$(mktemp "$root/../.foliokey-XXXXXX.tar.gz")"
trap 'rm -f "$tmp"' EXIT

tar \
  --exclude='./target' \
  --exclude='./src/cargo-home' \
  --exclude='./src/target' \
  --exclude='./src/foliokey-*' \
  --exclude='./pkg' \
  --exclude='./.git' \
  --exclude='./foliokey-*.tar.gz' \
  --exclude='./foliokey-*.pkg.tar.zst' \
  --exclude='./foliokey-codebase.txt' \
  --transform="s,^\.,foliokey-$version," \
  -czf "$tmp" .

mv "$tmp" "$out"
trap - EXIT
echo "$out"

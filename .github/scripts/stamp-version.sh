#!/usr/bin/env bash
# Writes the released version into the crate, which is where maturin reads it from.
# Cargo.lock records the crate's version too, and --locked refuses a lock that
# disagrees with the manifest, so both move together. Fails unless both changed.
set -euo pipefail

version="$1"
manifest="crates/noprim/Cargo.toml"
lock="Cargo.lock"

perl -0pi -e "s/^version = \"0\.0\.0\"\$/version = \"$version\"/m" "$manifest"
perl -0pi -e "s/(name = \"noprim\"\nversion = )\"0\.0\.0\"/\${1}\"$version\"/" "$lock"

grep -q "^version = \"$version\"\$" "$manifest" || { echo "stamp: $manifest unchanged"; exit 1; }
perl -0ne "exit(!/name = \"noprim\"\nversion = \"\Q$version\E\"/)" "$lock" \
  || { echo "stamp: $lock unchanged"; exit 1; }

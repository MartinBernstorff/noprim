#!/usr/bin/env bash
# Runs documator, and builds it first if this machine does not have the pinned revision.
#
# It has no releases, so it is built from source. Pinned to a rev because an unpinned
# default branch would let a change over there break a build over here with no commit to
# point at. It needs a newer Rust than rust-toolchain.toml pins, so it names its own.
set -euo pipefail

rev=99bbbb81f7b06fc22d72871de32e6db241a1acb1
rust=1.101.0

root="${XDG_CACHE_HOME:-$HOME/.cache}/documator/$rev"
if [ ! -x "$root/bin/documator" ]; then
  echo "building documator ${rev:0:7}, once per revision" >&2
  rustup toolchain install "$rust" --profile minimal --no-self-update >&2
  cargo "+$rust" install --quiet --locked --root "$root" \
    --git https://github.com/MartinBernstorff/martins-monorepo --rev "$rev" documator >&2
fi
exec "$root/bin/documator" "$@"

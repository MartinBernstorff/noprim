#!/usr/bin/env bash
# documator merges a block's stderr into its stdout, and uv writes venv creation and
# build progress there the first time it runs in a tree — every CI run and every fresh
# clone. One discarded run moves that noise outside the capture, so a cold tree renders
# byte-identically to a warm one.
set -euo pipefail

uv run noprim --help >/dev/null 2>&1

# The tables are generated from the Python reference implementation, which the wheel
# no longer ships, so it is imported from source.
packages="$(cd "$(dirname "$0")/../../packages" && pwd)"
export PYTHONPATH="$packages/noprim-types/src:$packages/noprim-core/src:$packages/noprim-io/src:$packages/noprim-cli/src"

exec uv run "$@"

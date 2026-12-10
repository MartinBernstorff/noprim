#!/usr/bin/env bash
# A deliberately wrong candidate, for checking the harness itself: it wraps the
# reference and breaks one thing per channel. Every scenario touching one of these
# must fail with a readable diff:
#   uv run python parity/run.py --candidate parity/broken-candidate.sh
set -uo pipefail

here="$(cd "$(dirname "$(realpath "$0")")" && pwd)"
reference="$here/../.venv/bin/noprim"

out="$(mktemp)"
err="$(mktemp)"
trap 'rm -f "$out" "$err"' EXIT

"$reference" "$@" >"$out" 2>"$err"
code=$?

# stdout: a wording change in one message.
sed 's/return type is annotated/return type annotated/' "$out"
# stderr: the summary loses its pluralisation.
sed 's/ violations$/ violation(s)/' "$err" >&2
# file tree: a split baseline grows a stray file.
if [ -d .noprim ] && [ -n "$(ls -A .noprim 2>/dev/null)" ]; then
  printf 'stray\n' >.noprim/STRAY
fi
# exit code: --quiet swallows failure.
for arg in "$@"; do
  if [ "$arg" = "-q" ] || [ "$arg" = "--quiet" ]; then
    exit 0
  fi
done
exit "$code"

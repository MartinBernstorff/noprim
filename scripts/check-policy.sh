#!/usr/bin/env bash
# Fails if any crate under crates/ does not inherit the workspace lint policy, i.e. its
# Cargo.toml lacks `[lints] workspace = true`. Without it a crate silently builds under
# rustc's and clippy's defaults, and nothing else would notice.
set -euo pipefail
cd "$(dirname "$0")/.."

status=0
found=0
for manifest in crates/*/Cargo.toml; do
  test -f "$manifest" || continue
  found=1
  # `workspace = true` inside the `[lints]` table, ignoring comments and whitespace.
  if ! awk '
    { sub(/#.*/, ""); gsub(/[ \t]/, "") }
    /^\[/ { table = $0; next }
    table == "[lints]" && $0 == "workspace=true" { ok = 1 }
    END { exit ok ? 0 : 1 }
  ' "$manifest"; then
    echo "check-policy: $manifest lacks \`[lints] workspace = true\`" >&2
    status=1
  fi
done

if [ "$found" -eq 0 ]; then
  echo "check-policy: no crates found under crates/" >&2
  exit 1
fi
exit "$status"

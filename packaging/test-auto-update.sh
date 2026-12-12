#!/bin/bash
# Run as an ordinary user in an isolated directory on a read-only macOS job.
# A local 0.0.0 build exercises the real background worker against GitHub.
set -euo pipefail
version=${1:?expected published version}
LU_VERSION=0.0.0 cargo build --locked
for wait in 0 15 45; do
  sleep "$wait"
  sandbox=$(mktemp -d "$HOME/lu-upgrade.XXXXXXXX")
  export XDG_STATE_HOME="$sandbox/state"
  exe="$sandbox/lu-cleaner"
  cp target/debug/lu-cleaner "$exe"
  "$exe" update --status --json | jq -e '.eligible and .mode == "auto" and .version == "0.0.0"'
  if env -u CI "$exe" update --background && "$exe" version --json | jq -e --arg v "$version" '.version == $v and .runtime == "rust"'; then
    "$exe" update --status --json | jq -e '.eligible and .mode == "auto"'
    "$exe" update --rollback
    cmp target/debug/lu-cleaner "$exe"
    "$exe" update --status --json | jq -e '.mode == "prompt"'
    exit 0
  fi
done
echo "::error::Failed to install the published release via the automatic updater."
exit 1

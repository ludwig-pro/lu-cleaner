#!/bin/bash
# Run as an ordinary user in an isolated directory on a read-only macOS job.
# A local 0.0.0 build exercises the real background worker against GitHub.
set -euo pipefail
version=${1:?expected published version}
# Rollback requires the previous binary to have the same architecture and
# signature guarantees as the new one. Use the actual release build target.
rustup target add aarch64-apple-darwin x86_64-apple-darwin
LU_VERSION=0.0.0 make universal
original=bin/lu-cleaner-universal
lipo "$original" -verify_arch arm64 x86_64
for wait in 0 15 45; do
  sleep "$wait"
  sandbox=$(mktemp -d "$HOME/lu-upgrade.XXXXXXXX")
  export XDG_STATE_HOME="$sandbox/state"
  exe="$sandbox/lu-cleaner"
  cp "$original" "$exe"
  "$exe" update --status --json | jq -e '.eligible and .mode == "auto" and .version == "0.0.0"'
  if env -u CI "$exe" update --background && "$exe" version --json | jq -e --arg v "$version" '.version == $v and .runtime == "rust"'; then
    "$exe" update --status --json | jq -e '.eligible and .mode == "auto"'
    "$exe" update --rollback
    cmp "$original" "$exe"
    "$exe" update --status --json | jq -e '.mode == "prompt" and .version == "0.0.0"'
    exit 0
  fi
done
echo "::error::Failed to install the published release via the automatic updater."
exit 1

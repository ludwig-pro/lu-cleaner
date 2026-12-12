#!/bin/bash
# Run as an ordinary user in an isolated directory on a read-only macOS job.
# Exercise the real background worker against GitHub.
set -euo pipefail
version=${1:?expected published version}
# On a release tag, the checked-out formula still pins the previous public
# build. Exercise the updater users actually have, then compare the rollback.
# For manual reruns on main the formula already targets the live release.
prior=$(awk -F '"' '/^  version /{print $2}' Formula/lu-cleaner.rb)
if [[ "${GITHUB_REF_TYPE:-}" == tag && "$prior" != "$version" ]]; then
  [[ "$prior" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
  hash=$(awk -F '"' '/^  sha256 /{print $2}' Formula/lu-cleaner.rb)
  [[ "$hash" =~ ^[a-f0-9]{64}$ ]]
  tmp=$(mktemp -d "$HOME/lu-prior.XXXXXXXX")
  curl -q --proto '=https' --proto-redir '=https' -fsSL --max-time 60 --retry 2 \
    "https://github.com/ludwig-pro/lu-cleaner/releases/download/v$prior/lu-cleaner_macOS_universal.tar.gz" -o "$tmp/release.tar.gz"
  test "$(shasum -a 256 "$tmp/release.tar.gz" | cut -d' ' -f1)" = "$hash"
  original="$tmp/lu-cleaner"
  tar -xOzf "$tmp/release.tar.gz" lu-cleaner > "$original"
  chmod 755 "$original"
else
  prior=0.0.0
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  LU_VERSION="$prior" make universal
  original=bin/lu-cleaner-universal
fi
echo "Checking automatic upgrade from $prior to $version"
lipo "$original" -verify_arch arm64 x86_64
codesign --verify --strict --all-architectures "$original"
for wait in 0 15 45; do
  sleep "$wait"
  sandbox=$(mktemp -d "$HOME/lu-upgrade.XXXXXXXX")
  export XDG_STATE_HOME="$sandbox/state"
  exe="$sandbox/lu-cleaner"
  cp "$original" "$exe"
  "$exe" update --status --json | jq -e --arg v "$prior" '.eligible and .mode == "auto" and .version == $v'
  if env -u CI "$exe" update --background && "$exe" version --json | jq -e --arg v "$version" '.version == $v and .runtime == "rust"'; then
    "$exe" update --status --json | jq -e '.eligible and .mode == "auto"'
    "$exe" update --rollback
    cmp "$original" "$exe"
    "$exe" update --status --json | jq -e --arg v "$prior" '.mode == "prompt" and .version == $v'
    exit 0
  fi
done
echo "::error::Failed to install the published release via the automatic updater."
exit 1

#!/bin/bash
# Test the exact artifact, including the Homebrew receipt, without publishing a tag.
set -euo pipefail
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CLEANUP=1 HOMEBREW_NO_ANALYTICS=1
tap="$(brew --repository)/Library/Taps/ludwig-pro/homebrew-tap"
[[ ! -e $tap ]]
mkdir -p "$tap/Formula"
sed "s|^  url .*|  url \"file://$PWD/dist/lu-cleaner_macOS_universal.tar.gz\"|" dist/lu-cleaner.rb > "$tap/Formula/lu-cleaner.rb"
brew install --formula ludwig-pro/tap/lu-cleaner
brew test ludwig-pro/tap/lu-cleaner
lu-cleaner update --status --json | jq -e '.eligible and .mode == "auto" and .installation == "homebrew"'
pkgutil --expand-full dist/lu-cleaner_macOS_universal.pkg "$RUNNER_TEMP/expanded"
exe=$(find "$RUNNER_TEMP/expanded" -name lu-cleaner -type f | head -1)
"$exe" version --json | jq -e '.runtime == "rust"'

# Exercise the per-user updater against an isolated copy of the package.
# The unsigned state cannot authorize a different backup with the wrong digest.
sandbox=$(mktemp -d "$HOME/lu-test.XXXXXXXX")
export XDG_STATE_HOME="$sandbox/state"
mkdir -p "$sandbox/bin"
cp "$exe" "$sandbox/bin/lu-cleaner"
direct="$sandbox/bin/lu-cleaner"
"$direct" update --status --json | jq -e '.eligible and .mode == "auto" and .installation == "direct"'
"$direct" update --off
backup="$sandbox/bin/.lu-cleaner-backup-ci"
cp "$direct" "$backup"
digest=$(shasum -a 256 "$direct" | cut -d' ' -f1)
record="$XDG_STATE_HOME/lu-cleaner/update/rollback.json"
jq -n --arg path "$direct" --arg backup "$backup" --arg hash "$digest" \
  '{path:$path,backup:$backup,saved:$hash,installed:$hash}' > "$record"
chmod 600 "$record"
echo corrupt >> "$backup"
if "$direct" update --rollback; then exit 1; fi
cp "$exe" "$backup"
"$direct" update --rollback
"$direct" update --status --json | jq -e '.mode == "prompt"'

# Use the release file locally on CI, with exactly the same hash and executable.
mkdir -p "$sandbox/script-home"
sed -e "s|https://github.com/[^']*/lu-cleaner_macOS_universal.tar.gz|file://$PWD/dist/lu-cleaner_macOS_universal.tar.gz|" \
    -e "s/'=https'/'=file'/g" dist/install.sh > "$sandbox/test-installer.sh"
HOME="$sandbox/script-home" sh "$sandbox/test-installer.sh"
cmp "$exe" "$sandbox/script-home/.local/bin/lu-cleaner"
if HOME="$sandbox/script-home" sh "$sandbox/test-installer.sh"; then exit 1; fi

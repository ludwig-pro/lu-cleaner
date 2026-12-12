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

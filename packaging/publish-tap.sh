#!/bin/bash
# GitHub signs the commit when the Contents API uses the Actions installation
# token and no author or committer override. The CLI checks this exact message.
set -euo pipefail
version=${1:?missing version}
file=Formula/lu-cleaner.rb
repo="repos/$GITHUB_REPOSITORY"
digest=$(shasum -a 256 dist/lu-cleaner_macOS_universal.tar.gz | cut -d' ' -f1)
message="brew: lu-cleaner v$version sha256 $digest"
args=()
if git ls-tree -r --name-only origin/main -- "$file" | grep -qxF "$file"; then
  args=(-f "sha=$(git rev-parse "origin/main:$file")")
fi
gh api -X PUT "$repo/contents/$file" -f branch=main -f "message=$message" \
  -f "content=$(base64 < dist/lu-cleaner.rb | tr -d '\n')" ${args[@]+"${args[@]}"} --jq .commit.sha
for wait in 1 3 6 10 20; do
  sleep "$wait"
  if gh api "$repo/commits?sha=main&path=Formula%2Flu-cleaner.rb&per_page=1" | jq -e --arg msg "$message" \
    '.[0] | .committer.login == "github-actions[bot]" and .commit.message == $msg and .commit.verification.verified'; then
    exit 0
  fi
done
echo "::error::Homebrew commit verification failed. Automatic updates will fail closed."
exit 1

#!/bin/bash
# Keep the original tag, file IDs and attestations. Stage every new asset
# before switching the public URLs. Never delete or overwrite a release file.
set -euo pipefail
[[ "$GITHUB_REF_NAME" == 'v0.6.0+build.1' ]]
repo="repos/$GITHUB_REPOSITORY/releases"
snapshot=$(gh api "$repo/latest")
jq -e '.tag_name == "v0.6.0" and .immutable == false and (.assets | length) == 5
  and any(.assets[]; .name == "lu-cleaner_macOS_universal.tar.gz" and
    .digest == "sha256:1efc07af9c7f311da3d71da0c1e873c8347a9ae8e5d2403e4df54d3f80c20571")' <<<"$snapshot"
stage=$(mktemp -d)
for file in dist/*; do
  cp "$file" "$stage/build1-${file##*/}"
done
gh release upload v0.6.0 "$stage"/*
assets=$(gh api "$repo/tags/v0.6.0")
for file in dist/*; do
  digest="sha256:$(shasum -a 256 "$file" | cut -d' ' -f1)"
  jq -e --arg name "${file##*/}" --arg digest "$digest" '
    any(.assets[]; .name == $name) and
    any(.assets[]; .name == ("build1-" + $name) and .digest == $digest)' <<<"$assets"
done
asset_id() {
  jq -er --arg name "$1" '.assets[] | select(.name == $name) | .id' <<<"$assets"
}
for file in dist/*; do
  name=${file##*/}
  old=$(asset_id "$name")
  new=$(asset_id "build1-$name")
  gh api -X PATCH "$repo/assets/$old" -f "name=superseded-$name" -f "label=Superseded build 0 ($name)" --silent
  if ! gh api -X PATCH "$repo/assets/$new" -f "name=$name" --silent; then
    gh api -X PATCH "$repo/assets/$old" -f "name=$name" -f 'label=' --silent
    exit 1
  fi
done

#!/bin/bash
# Called from the project root on a macOS runner after make universal.
set -euo pipefail
version=${1:?expected a version without v}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
archive=lu-cleaner_macOS_universal.tar.gz
pkg=lu-cleaner_macOS_universal.pkg
url="https://github.com/ludwig-pro/lu-cleaner/releases/download/v$version/$archive"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist "$work/root/.local/bin" "$work/files"
cp bin/lu-cleaner-universal "$work/files/lu-cleaner"
cp README.md LICENSE "$work/files/"
sign_args=()
if [[ -n ${APPLE_CERTIFICATES_P12:-} ]]; then
  # The CI keychain lasts for this job only. Require all credentials if signing is enabled.
  : "${APPLE_CERTIFICATE_PASSWORD:?}" "${APPLE_TEAM_ID:?}" "${APPLE_ID:?}" "${APPLE_APP_PASSWORD:?}"
  chain="$work/signing.keychain-db"
  pass=$(openssl rand -hex 32)
  security create-keychain -p "$pass" "$chain"
  security unlock-keychain -p "$pass" "$chain"
  security list-keychains -d user -s "$chain" "$HOME/Library/Keychains/login.keychain-db"
  printf '%s' "$APPLE_CERTIFICATES_P12" | base64 -D > "$work/certs.p12"
  security import "$work/certs.p12" -k "$chain" -P "$APPLE_CERTIFICATE_PASSWORD" -T /usr/bin/codesign -T /usr/bin/productbuild
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$pass" "$chain" >/dev/null
  app=$(security find-identity -v "$chain" | awk -F '"' '/Developer ID Application:/{print $2;exit}')
  installer=$(security find-identity -v "$chain" | awk -F '"' '/Developer ID Installer:/{print $2;exit}')
  [[ "$app" == *"($APPLE_TEAM_ID)" && "$installer" == *"($APPLE_TEAM_ID)" ]]
  codesign --force --timestamp --options runtime --sign "$app" "$work/files/lu-cleaner"
  sign_args=(--sign "$installer" --timestamp)
  ditto -c -k --keepParent "$work/files/lu-cleaner" "$work/cli.zip"
  notarize() {
    xcrun notarytool submit "$1" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
      --password "$APPLE_APP_PASSWORD" --wait --output-format json | jq -e '.status == "Accepted"'
  }
  notarize "$work/cli.zip"
else
  echo "::warning::No Developer ID credentials configured. The package will not be notarized."
fi
codesign --verify --strict --all-architectures "$work/files/lu-cleaner"
lipo "$work/files/lu-cleaner" -verify_arch arm64 x86_64
"$work/files/lu-cleaner" version | grep -F "lu-cleaner $version (Rust"
cp "$work/files/lu-cleaner" "$work/root/.local/bin/"
pkgbuild --root "$work/root" --identifier pro.ludwig.lu-cleaner --version "$version" --install-location / "$work/cli.pkg"
productbuild --distribution packaging/distribution.xml --resources packaging/resources --package-path "$work" \
  ${sign_args[@]+"${sign_args[@]}"} "dist/$pkg"
if [[ -n ${APPLE_CERTIFICATES_P12:-} ]]; then
  notarize "dist/$pkg"
  xcrun stapler staple "dist/$pkg"
  pkgutil --check-signature "dist/$pkg"
fi
pkgutil --expand-full "dist/$pkg" "$work/expanded"
cmp "$work/files/lu-cleaner" "$(find "$work/expanded" -name lu-cleaner -type f | head -1)"
COPYFILE_DISABLE=1 tar -czf "dist/$archive" -C "$work/files" lu-cleaner README.md LICENSE
digest=$(shasum -a 256 "dist/$archive" | cut -d' ' -f1)
for file in install.sh lu-cleaner.rb; do
  sed -e "s|@URL@|$url|g" -e "s|@VERSION@|$version|g" -e "s|@SHA256@|$digest|g" "packaging/$file.in" > "dist/$file"
done
if [[ "${GITHUB_REF_NAME:-}" == "v0.6.0+build.1" ]]; then
  awk '{ print } /^  license / { print "  revision 1" }' dist/lu-cleaner.rb > "$work/revised.rb"
  mv "$work/revised.rb" dist/lu-cleaner.rb
fi
(cd dist && shasum -a 256 "$archive" "$pkg" install.sh lu-cleaner.rb > checksums.txt && shasum -a 256 -c checksums.txt)

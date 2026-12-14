#!/bin/bash
# Builds nuff-pulse.app (Apple silicon and Intel in one binary), signs it
# ad hoc and zips it with the README, CHANGELOG and licence:
#   dist/nuff-pulse-<version>-macos-universal.zip
# Run on a Mac from apps/nuff-pulse, with the Rust targets
# aarch64-apple-darwin and x86_64-apple-darwin installed.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
export MACOSX_DEPLOYMENT_TARGET=11.0
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --locked --release --target "$target"
done

stage=target/macos-bundle
app="$stage/nuff-pulse.app"
rm -rf "$stage"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/nuff-pulse" \
    target/aarch64-apple-darwin/release/nuff-pulse \
    target/x86_64-apple-darwin/release/nuff-pulse
sed "s/@VERSION@/$version/g" macos/Info.plist > "$app/Contents/Info.plist"
cargo run --locked --quiet --example iconset -- "$stage/nuff-pulse.iconset"
iconutil -c icns -o "$app/Contents/Resources/nuff-pulse.icns" "$stage/nuff-pulse.iconset"
rm -rf "$stage/nuff-pulse.iconset"
# Not notarized: an ad-hoc signature only, which Apple silicon requires.
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"

cp README.md CHANGELOG.md LICENCE "$stage/"
mkdir -p dist
zip="dist/nuff-pulse-$version-macos-universal.zip"
rm -f "$zip"
# ditto keeps the bundle's permissions and signature intact.
(cd "$stage" && ditto -c -k --sequesterRsrc . "../../$zip")
shasum -a 256 "$zip" | sed 's#dist/##' > "$zip.sha256"
echo "$zip"

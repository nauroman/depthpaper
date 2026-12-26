#!/bin/bash
# Builds DepthPaper-macOS.pkg into the folder $1. With a second folder, also keeps DepthPaper.app
# there, for the update that packaging/mac/update.sh makes of it. Needs Xcode's command line tools
# and Rust. For a Mac with Apple silicon: ONNX Runtime has no newer version for Intel.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)
target=aarch64-apple-darwin
export MACOSX_DEPLOYMENT_TARGET=14.0
bash "$here/fetch.sh"
sparkle=$repo/.build/sparkle

# Cargo.toml is the one place that holds the version. The build number grows with it.
version=$(sed -nE 's/^version = "([0-9]+\.[0-9]+\.[0-9]+)"$/\1/p' "$repo/Cargo.toml" | head -1)
IFS=. read -r major minor patch <<<"$version"
build=$((major * 10000 + minor * 100 + patch))

# Where installed apps read the list of versions: the newest release, which therefore always needs
# the Mac files. The public half of the update key; the private half signs each update and is the
# SPARKLE_ED_KEY secret of the mac-release environment. See packaging/mac/README.md.
feed_url=https://github.com/nauroman/depthpaper/releases/latest/download/appcast.xml
update_key=$(tr -d '[:space:]' < "$here/update-key.txt")

cargo build --manifest-path "$repo/Cargo.toml" --release --locked --bin depthpaper-engine --target $target
engine=${CARGO_TARGET_DIR:-$repo/target}/$target/release/depthpaper-engine

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/payload/DepthPaper.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources/licenses" "$contents/Frameworks"
cp "$here/Info.plist" "$contents/"
plist=(/usr/libexec/PlistBuddy "$contents/Info.plist")
"${plist[@]}" -c "Set :CFBundleShortVersionString $version" -c "Set :CFBundleVersion $build"
cp -R "$here/en.lproj" "$here/ru.lproj" "$repo/assets/DepthPaper.icns" "$repo/assets/DepthPaperMenuTemplate.svg" "$contents/Resources/"
cp "$engine" "$contents/MacOS/DepthPaper"
strip -S "$contents/MacOS/DepthPaper"
cp "$repo/.build/libonnxruntime.dylib" "$contents/Frameworks/"
cp "$repo/LICENSE" "$contents/Resources/licenses/LICENSE.txt"
cp "$here"/licenses/*.txt "$contents/Resources/licenses/"
for f in Apache-2.0 ONNX-Runtime ONNX-Runtime-third-party YuNet; do cp "$repo/licenses/$f.txt" "$contents/Resources/licenses/"; done
cp "$sparkle/LICENSE" "$contents/Resources/licenses/Sparkle.txt"
# Its XPC services are for sandboxed apps only.
ditto "$sparkle/Sparkle.framework" "$contents/Frameworks/Sparkle.framework"
framework="$contents/Frameworks/Sparkle.framework"
rm -rf "$framework/Versions/B/XPCServices" "$framework/XPCServices"
chmod -R u+w,go-w "$app"

# Release builds sign with Developer ID, which keeps the camera permission across updates, and
# update themselves. Other builds are signed ad hoc and never update. See .github/workflows/mac.yml.
# Updates must carry the update key's signature, checked before the zip is even unpacked, and so
# must the list of versions. Without these keys Sparkle would also take an update signed only by
# any certificate of the team, and an unsigned list.
if [[ -n ${MAC_APP_IDENTITY:-} ]]; then
  if [[ -z $update_key ]]; then echo "packaging/mac/update-key.txt is empty; see packaging/mac/README.md." >&2; exit 1; fi
  "${plist[@]}" -c "Add :SUFeedURL string $feed_url" -c "Add :SUPublicEDKey string $update_key" \
    -c "Add :SUEnableAutomaticChecks bool true" -c "Add :SUAutomaticallyUpdate bool true" \
    -c "Add :SUScheduledCheckInterval integer 86400" \
    -c "Add :SUVerifyUpdateBeforeExtraction bool true" -c "Add :SURequireSignedFeed bool true"
  sign=(codesign --force --options runtime --timestamp --sign "$MAC_APP_IDENTITY")
else
  sign=(codesign --force --sign -)
fi
# From the inside out: each signature seals what is inside it as it is.
"${sign[@]}" "$contents/Frameworks/libonnxruntime.dylib"
"${sign[@]}" "$framework/Versions/B/Autoupdate" "$framework/Versions/B/Updater.app"
"${sign[@]}" "$framework"
"${sign[@]}" --identifier com.nauroman.DepthPaper --entitlements "$here/DepthPaper.entitlements" "$app"
codesign --verify --strict --deep "$app"
if [[ -n ${2:-} ]]; then
  mkdir -p "$2"
  rm -rf "$2/DepthPaper.app"
  ditto "$app" "$2/DepthPaper.app"
fi

installer_signing=()
if [[ -n ${MAC_INSTALLER_IDENTITY:-} ]]; then installer_signing=(--sign "$MAC_INSTALLER_IDENTITY" --timestamp); fi
mkdir "$stage/scripts"
install -m 755 "$here/postinstall" "$stage/scripts/postinstall"
# Always install into /Applications. pkgbuild marks app bundles relocatable by default, and then
# Installer updates any other copy with the same bundle ID that Spotlight finds (an old build in
# Downloads, say) and leaves Applications without DepthPaper.
pkgbuild --analyze --root "$stage/payload" "$stage/component.plist"
plutil -replace 0.BundleIsRelocatable -bool NO "$stage/component.plist"
pkgbuild --root "$stage/payload" --component-plist "$stage/component.plist" --scripts "$stage/scripts" \
  --install-location /Applications --min-os-version 14.0 \
  --identifier com.nauroman.depthpaper.pkg --version "$version" "$stage/DepthPaperApp.pkg"
cp -R "$here/resources" "$stage/resources"
iconutil -c iconset "$repo/assets/DepthPaper.icns" -o "$stage/icon.iconset"
sips -j "$here/installer-background.js" "$stage/icon.iconset/icon_256x256.png" --out "$stage/resources/DepthPaper.png" >/dev/null
sed "s/@VERSION@/$version/" "$here/distribution.xml" > "$stage/distribution.xml"
productbuild --distribution "$stage/distribution.xml" --resources "$stage/resources" \
  --package-path "$stage" ${installer_signing[@]+"${installer_signing[@]}"} "$out/DepthPaper-macOS.pkg"
echo "DepthPaper $version ($build): $out/DepthPaper-macOS.pkg"

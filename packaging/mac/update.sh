#!/bin/bash
# Makes the update that installed copies of DepthPaper download (Sparkle, see src/mac/updater.rs) from
# the Developer ID app that packaging/mac/build.sh kept:
#   $2/DepthPaper-macOS-update.zip  the notarized, stapled app, signed with the update key
#   $2/appcast.xml                 the list of versions naming it, signed with the update key too
# Both go into the GitHub release. Installed apps read the list from releases/latest, so a new
# Mac release reaches them within a day.
#
#   packaging/mac/update.sh <DepthPaper.app> <output folder>
#
# REQUIRE_NEWER=0 (a dry run) only warns when the build number is not above the published one.
# Needs the private half of the update key: SPARKLE_ED_KEY, or on the developer's own Mac the name of
# its account in the keychain, SPARKLE_ACCOUNT. For the notarization it needs what notarize.sh does.
# README.md here tells how the update key is made.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
app=$1
mkdir -p "$2"
out=$(cd "$2" && pwd)
sparkle=$repo/.build/sparkle/bin
if [[ -n ${SPARKLE_ED_KEY:-} ]]; then
  sign_update() { printenv SPARKLE_ED_KEY | "$sparkle/sign_update" --ed-key-file - "$@"; }
else
  : "${SPARKLE_ACCOUNT:?Neither SPARKLE_ED_KEY, the private update key, nor SPARKLE_ACCOUNT is set}"
  sign_update() { "$sparkle/sign_update" --account "$SPARKLE_ACCOUNT" "$@"; }
fi
info() { /usr/libexec/PlistBuddy -c "Print :$1" "$app/Contents/Info.plist"; }
version=$(info CFBundleShortVersionString)
build=$(info CFBundleVersion)
min_os=$(info LSMinimumSystemVersion)
feed_url=$(info SUFeedURL)
releases=https://github.com/nauroman/depthpaper/releases
zip=$out/DepthPaper-macOS-update.zip
appcast=$out/appcast.xml
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Sparkle offers an update only for a higher build number (CFBundleVersion): a lower one would
# never reach anybody, and nothing would say so. The first release with updates has no list yet.
status=$(curl -sSL --retry 3 -o "$work/live.xml" -w '%{http_code}' "$feed_url")
if [[ $status == 200 ]]; then
  live=$(sed -nE 's|.*<sparkle:version>([0-9]+)</sparkle:version>.*|\1|p' "$work/live.xml" | sort -n | tail -1)
  [[ -n $live ]] || { echo "No version found in $feed_url." >&2; exit 1; }
  if (( build <= live )); then
    echo "CFBundleVersion $build is not above the published $live: raise the version in Cargo.toml." >&2
    [[ ${REQUIRE_NEWER:-1} == 0 ]] || exit 1
  fi
elif [[ $status != 404 ]]; then
  echo "Could not read the published list of versions, $feed_url (HTTP $status)." >&2
  exit 1
fi

# The app was notarized inside the package, but its ticket is stapled only to the package. Submit
# the app on its own, so its own ticket can be stapled and the update opens offline too.
ditto -c -k --keepParent "$app" "$work/notarize.zip"
bash "$here/notarize.sh" "$work/notarize.zip" "$app"
rm -f "$zip"
ditto -c -k --norsrc --noextattr --keepParent "$app" "$zip"
mkdir "$work/check"
ditto -x -k "$zip" "$work/check"
codesign --verify --strict --deep "$work/check/DepthPaper.app"
xcrun stapler validate "$work/check/DepthPaper.app"
spctl --assess --type execute --verbose=2 "$work/check/DepthPaper.app"

signature=$(sign_update "$zip") # sparkle:edSignature="…" length="…"
[[ $signature == *'sparkle:edSignature="'* ]] || { echo "Could not sign the update: $signature" >&2; exit 1; }
cat > "$appcast" <<XML
<?xml version="1.0" encoding="utf-8"?>
<!-- The newest version of DepthPaper for Mac, read once a day by the installed apps. Written and
     signed with the update key by packaging/mac/update.sh (the signature is the comment at the
     end): any change needs a new signature, and the apps refuse a list without a valid one. -->
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>DepthPaper</title>
    <link>https://nauroman.github.io/depthpaper/</link>
    <item>
      <title>DepthPaper $version</title>
      <pubDate>$(LC_ALL=C date -u "+%a, %d %b %Y %H:%M:%S +0000")</pubDate>
      <sparkle:version>$build</sparkle:version>
      <sparkle:shortVersionString>$version</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>$min_os</sparkle:minimumSystemVersion>
      <sparkle:fullReleaseNotesLink>$releases/tag/v$version</sparkle:fullReleaseNotesLink>
      <enclosure url="$releases/download/v$version/$(basename "$zip")" type="application/octet-stream" $signature/>
    </item>
  </channel>
</rss>
XML
xmllint --noout "$appcast"
# The public key the app holds (update-key.txt) must be the private key's: otherwise
# every installed app would refuse this update and all later ones.
public_key=$(info SUPublicEDKey)
if [[ -n ${SPARKLE_ED_KEY:-} ]]; then
  cat > "$work/public-key.swift" <<'SWIFT'
import CryptoKit
import Foundation
// Sparkle's exported key is the 32-byte seed; keys of older Sparkle versions are 96 bytes that end
// with the public key.
let text = String(decoding: FileHandle.standardInput.readDataToEndOfFile(), as: UTF8.self)
guard let key = Data(base64Encoded: text.trimmingCharacters(in: .whitespacesAndNewlines)) else { exit(1) }
switch key.count {
case 32: print(try! Curve25519.Signing.PrivateKey(rawRepresentation: key).publicKey.rawRepresentation.base64EncodedString())
case 96: print(key.suffix(32).base64EncodedString())
default: exit(1)
}
SWIFT
  derived=$(printenv SPARKLE_ED_KEY | xcrun swift "$work/public-key.swift") || { echo "SPARKLE_ED_KEY is not a Sparkle key." >&2; exit 1; }
else
  derived=$("$sparkle/generate_keys" --account "$SPARKLE_ACCOUNT" -p)
fi
if [[ $derived != "$public_key" ]]; then
  echo "The private update key belongs to the public key $derived, but the app holds $public_key." >&2
  exit 1
fi
ed_signature=$(sed -nE 's/.*edSignature="([^"]+)".*/\1/p' <<<"$signature")
sign_update --verify "$zip" "$ed_signature"
sign_update --disable-signing-warning "$appcast" >/dev/null
sign_update --verify "$appcast"
grep -q '^<!-- sparkle-signatures:$' "$appcast" || { echo "$appcast is not signed." >&2; exit 1; }
xmllint --noout "$appcast"
echo "Update $version ($build) for public key $public_key: $zip and $appcast"

#!/bin/bash
# Takes an older copy of the installed DepthPaper through a whole update. By itself it must look
# for a newer version, download it, check its signatures, install it while nobody uses the Mac,
# and open again. The list of versions and the update come from this Mac: nothing is published.
#
#   tests/mac-update.sh <folder for the results>
#
# On GitHub's machines all is signed ad hoc and with an update key made for the test. On the
# developer's own Mac, with MAC_APP_IDENTITY and SPARKLE_ACCOUNT as for a release, the update is
# the installed app as it is. There it also needs DEPTHPAPER_UPDATE_TEST=1, because an older copy
# takes the place of the installed app meanwhile; if the test fails, the installed app comes back.
set -euo pipefail
own=
if [[ ${GITHUB_ACTIONS:-} != true || ${RUNNER_ENVIRONMENT:-} != github-hosted ]]; then
  [[ ${DEPTHPAPER_UPDATE_TEST:-} == 1 ]] || { echo 'This replaces the installed DepthPaper; see the comment above.' >&2; exit 1; }
  : "${MAC_APP_IDENTITY:?is not set}" "${SPARKLE_ACCOUNT:?is not set}"
  own=1
fi
mkdir -p "$1"
out=$(cd "$1" && pwd)
repo=$(cd "$(dirname "$0")/.." && pwd)
app=/Applications/DepthPaper.app
support="$HOME/Library/Application Support/DepthPaper"
port=8417
stage=$(mktemp -d)
server=

# The program without its second process, which prepares photos.
programs() {
  local p args
  for p in $(pgrep -u "$(id -u)" -x DepthPaper || true); do
    args=$(ps -o args= -p "$p") || continue
    [[ $args == *' prepare '* ]] || echo "$p"
  done
}
stop() {
  "$app/Contents/MacOS/DepthPaper" stop || true
  for ((i=0; i<75; i++)); do
    [[ -z $(programs) ]] && return
    sleep 0.2
  done
  echo 'DepthPaper is still running' >&2
  return 1
}
info() { /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist" 2>/dev/null; }
finish() {
  status=$?
  trap - ERR
  set +e
  if [[ $status != 0 ]]; then
    echo '--- processes'; ps -axo pid,ppid,etime,command | grep -E '[D]epthPaper|[A]utoupdate'
    echo '--- requests'; cat "$out/requests.txt"
    echo '--- run.log'; tail -n 30 "$HOME/Library/Caches/DepthPaper/run.log"
    echo '--- Sparkle'
    log show --last 20m --style compact --predicate 'sender == "Sparkle" OR process == "Autoupdate" OR subsystem CONTAINS[c] "sparkle"' | tail -n 60
    if [[ -d $stage/installed.app ]]; then
      stop
      rm -rf "$app"
      ditto "$stage/installed.app" "$app"
      [[ -z $own ]] || open "$app"
    fi
  fi
  [[ -z $server ]] || kill "$server"
  rm -rf "$stage"
  exit "$status"
}
trap 'echo "line $LINENO failed: $BASH_COMMAND"' ERR
trap finish EXIT

# The installer has only just opened it.
[[ -n $own ]] || sleep 5
stop
ditto "$app" "$stage/installed.app"
version=$(info "$app" CFBundleShortVersionString)
build=$(info "$app" CFBundleVersion)

bash "$repo/packaging/mac/fetch.sh"
sparkle=$repo/.build/sparkle/bin
if [[ -n $own ]]; then
  public_key=$(tr -d '[:space:]' < "$repo/packaging/mac/update-key.txt")
  sign_update() { "$sparkle/sign_update" --account "$SPARKLE_ACCOUNT" "$@"; }
  sign=(codesign --force --options runtime --timestamp=none --sign "$MAC_APP_IDENTITY")
else
  key=$(openssl rand -base64 32)
  cat > "$stage/public-key.swift" <<'SWIFT'
import CryptoKit
import Foundation
let key = Data(base64Encoded: readLine()!)!
print(try! Curve25519.Signing.PrivateKey(rawRepresentation: key).publicKey.rawRepresentation.base64EncodedString())
SWIFT
  public_key=$(xcrun swift "$stage/public-key.swift" <<<"$key")
  sign_update() { printf '%s' "$key" | "$sparkle/sign_update" --ed-key-file - "$@"; }
  sign=(codesign --force --sign -)
fi

# Gives the app $1 the version $2 with the build number $3 and what packaging/mac/build.sh gives
# to a release, only with the list of versions on this Mac.
release() {
  local set=(/usr/libexec/PlistBuddy "$1/Contents/Info.plist") k
  for k in SUFeedURL SUPublicEDKey SUEnableAutomaticChecks SUAutomaticallyUpdate SUScheduledCheckInterval \
      SUVerifyUpdateBeforeExtraction SURequireSignedFeed; do
    "${set[@]}" -c "Delete :$k" >/dev/null 2>&1 || true
  done
  "${set[@]}" -c "Set :CFBundleShortVersionString $2" -c "Set :CFBundleVersion $3" \
    -c "Add :SUFeedURL string http://127.0.0.1:$port/appcast.xml" -c "Add :SUPublicEDKey string $public_key" \
    -c "Add :SUEnableAutomaticChecks bool true" -c "Add :SUAutomaticallyUpdate bool true" \
    -c "Add :SUScheduledCheckInterval integer 86400" \
    -c "Add :SUVerifyUpdateBeforeExtraction bool true" -c "Add :SURequireSignedFeed bool true" \
    -c "Add :NSAppTransportSecurity dict" -c "Add :NSAppTransportSecurity:NSAllowsArbitraryLoads bool true"
  "${sign[@]}" --identifier com.nauroman.DepthPaper --entitlements "$repo/packaging/mac/DepthPaper.entitlements" "$1"
  codesign --verify --strict --deep "$1"
}

mkdir "$stage/new" "$stage/old" "$stage/feed"
ditto "$app" "$stage/new/DepthPaper.app"
[[ -n $own ]] || release "$stage/new/DepthPaper.app" "$version" "$build"
ditto "$app" "$stage/old/DepthPaper.app"
release "$stage/old/DepthPaper.app" 1.0.0 10000

ditto -c -k --norsrc --noextattr --keepParent "$stage/new/DepthPaper.app" "$stage/feed/DepthPaper.zip"
signature=$(sign_update "$stage/feed/DepthPaper.zip")
cat > "$stage/feed/appcast.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>DepthPaper</title>
    <item>
      <title>DepthPaper $version</title>
      <sparkle:version>$build</sparkle:version>
      <sparkle:shortVersionString>$version</sparkle:shortVersionString>
      <enclosure url="http://127.0.0.1:$port/DepthPaper.zip" type="application/octet-stream" $signature/>
    </item>
  </channel>
</rss>
XML
sign_update --disable-signing-warning "$stage/feed/appcast.xml" >/dev/null
python3 -u -m http.server "$port" --bind 127.0.0.1 --directory "$stage/feed" >> "$out/requests.txt" 2>&1 &
server=$!
# DepthPaper asks within its first second and then not again for a day.
for ((i=0; i<100; i++)); do
  curl -fs -o /dev/null "http://127.0.0.1:$port/appcast.xml" && break
  sleep 0.2
done
curl -fsS -A test -o /dev/null "http://127.0.0.1:$port/DepthPaper.zip"
: > "$out/requests.txt"

if [[ -z $own ]]; then
  # With the answer about the camera given, it starts without a question. It cannot download the
  # networks into a file: preparing a photo would only keep this machine busy.
  rm -rf "$support/models"
  mkdir -p "$support"
  touch "$support/models"
  echo '{"follow": "mouse"}' > "$support/settings.json"
fi
# As if the last look had been long ago.
defaults delete com.nauroman.DepthPaper SULastCheckTime 2>/dev/null || true

rm -rf "$app"
ditto "$stage/old/DepthPaper.app" "$app"
open "$app"
for ((i=0; i<75; i++)); do
  old=$(programs)
  [[ -n $old ]] && break
  sleep 0.2
done
test -n "$old"
echo "version $(info "$app" CFBundleShortVersionString) runs as process $old"

began=$SECONDS
for file in appcast.xml DepthPaper.zip; do
  for ((i=0; i<60; i++)); do
    grep -aq "GET /$file" "$out/requests.txt" && break
    sleep 1
  done
  grep -a "GET /$file" "$out/requests.txt"
done
# Now it is there, and DepthPaper waits until nobody has used the Mac for five minutes.
new=
while ((SECONDS - began < 900)); do
  if [[ $(info "$app" CFBundleShortVersionString || true) == "$version" ]]; then
    new=$(programs)
    [[ -n $new && $new != "$old" ]] && break
  fi
  sleep 5
done
test -n "$new"
test "$new" != "$old"
echo "version $version runs as process $new after $((SECONDS - began)) seconds"
test "$(info "$app" CFBundleVersion)" = "$build"
codesign --verify --strict --deep "$app"
test "$(stat -f %u "$app")" = "$(id -u)"
sleep 5
test "$(programs)" = "$new"
echo 'The update installs itself'

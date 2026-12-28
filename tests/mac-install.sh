#!/bin/bash
# Installs the package $1 twice on a clean Mac and removes it again. Only for the disposable
# machines of GitHub, because it installs and removes software.
set -euo pipefail
# The bash of macOS does not stop at a failed [[ ]]: each one needs its own "|| exit 1".
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || exit 1
app=/Applications/DepthPaper.app
engine=$app/Contents/MacOS/DepthPaper
support="$HOME/Library/Application Support/DepthPaper"
repo=$(cd "$(dirname "$0")/.." && pwd)
stage=$(mktemp -d)
# What was going on when a check fails; the checks themselves say nothing.
report() {
  echo '--- processes'
  ps -axo pid,ppid,etime,command | grep '[D]epthPaper' || echo none
  echo '--- run.log'
  tail -n 40 "$HOME/Library/Caches/DepthPaper/run.log" || true
  echo '--- crashes'
  ls "$HOME/Library/Logs/DiagnosticReports" 2>/dev/null | grep DepthPaper || echo none
}
trap 'echo "line $LINENO failed: $BASH_COMMAND"' ERR
trap 'status=$?; [[ $status == 0 ]] || report; rm -rf "$stage"' EXIT
info() { /usr/libexec/PlistBuddy -c "Print $1" "$app/Contents/Info.plist"; }
running() { pgrep -u "$console_uid" -x DepthPaper || true; }
# Without the second process, which prepares a photo as soon as the networks are here.
programs() {
  local p args
  for p in $(running); do
    args=$(ps -o args= -p "$p") || continue
    [[ $args == *' prepare '* ]] || echo "$p"
  done
}
gone() {
  for ((i=0; i<75; i++)); do
    [[ -z $(running) ]] && return
    sleep 0.2
  done
  echo 'DepthPaper is still running' >&2
  return 1
}

pkgutil --expand "$1" "$stage/expanded"
# A relocatable bundle would update another copy instead of the one in Applications.
test "$(xmllint --xpath 'count(//relocate/bundle)' "$stage/expanded/DepthPaperApp.pkg/PackageInfo")" = 0
if [[ ${MAC_EXPECT_SIGNED:-} == 1 ]]; then
  # Release packages carry a Developer ID Installer signature and a stapled notarization ticket.
  [[ $(pkgutil --check-signature "$1") == *'Developer ID Installer: '*'(B7UFH23G3L)'* ]] || exit 1
  xcrun stapler validate "$1"
  [[ $(spctl --assess --type install -vv "$1" 2>&1) == *'source=Notarized Developer ID'* ]] || exit 1
fi
test ! -e "$app"
console_uid=$(/usr/bin/stat -f '%u' /dev/console)
test "$console_uid" -ne 0

for cycle in 1 2; do
  sudo installer -pkg "$1" -target /
  codesign --verify --strict --deep "$app"
  lipo "$engine" -verify_arch arm64
  version=$(sed -nE 's/^version = "(.*)"$/\1/p' "$repo/Cargo.toml" | head -1)
  test "$(info CFBundleShortVersionString)" = "$version"
  test "$(info CFBundleVersion)" -gt 0
  test -e "$app/Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate"
  test ! -e "$app/Contents/Frameworks/Sparkle.framework/Versions/B/XPCServices"
  for f in LICENSE README Rust-crates ONNX-Runtime Sparkle; do test -s "$app/Contents/Resources/licenses/$f.txt"; done
  # Without the entitlement a hardened app never gets the camera, and macOS does not even ask.
  [[ $(codesign -d --entitlements - --xml "$app" 2>/dev/null) == *com.apple.security.device.camera* ]] || exit 1
  feed=$(info SUFeedURL 2>/dev/null || true)
  if [[ ${MAC_EXPECT_SIGNED:-} == 1 ]]; then
    # The team requirement lets macOS keep the camera permission across updates.
    codesign --verify --strict -R='anchor apple generic and certificate leaf[subject.OU] = "B7UFH23G3L"' "$app"
    [[ $(codesign -dv "$app" 2>&1) == *'(runtime)'* ]] || exit 1
    # Release builds update themselves, only with updates and lists signed by the update key.
    test "$feed" = https://github.com/nauroman/depthpaper/releases/latest/download/appcast.xml
    for key in SUVerifyUpdateBeforeExtraction SURequireSignedFeed SUAutomaticallyUpdate; do
      test "$(info $key)" = true
    done
    test -n "$(info SUPublicEDKey)"
  else
    # Test builds never replace themselves with the published version.
    test -z "$feed"
  fi
  # Sparkle updates without a password only an app that its user can replace: they own all of it.
  # Nobody else may change it.
  test -z "$(find "$app" ! -user "$console_uid" -print -quit)"
  test -z "$(find "$app" ! -type l \( -perm -g+w -o -perm -o+w \) -print -quit)"

  # The package opened it. In the first round it waits for the answer about the camera, and
  # nothing is decided or downloaded before.
  for ((i=0; i<75; i++)); do
    [[ -n $(running) ]] && break
    sleep 0.2
  done
  test -n "$(running)"
  sleep 4
  ps -axo pid,ppid,etime,command | grep '[D]epthPaper' | cut -c 1-160
  test "$(programs | wc -l)" -eq 1
  screencapture -x "$repo/dist/checks/install-$cycle.png" || true
  if [[ $cycle == 1 ]]; then
    test ! -e "$support/models"
    pkill -x DepthPaper
    gone
    mkdir -p "$support"
    echo '{"follow": "mouse"}' > "$support/settings.json"
  else
    # With the answer given it goes to work: it fetches the networks, once only.
    for ((i=0; i<100; i++)); do
      [[ -e "$support/models" ]] && break
      sleep 0.2
    done
    test -e "$support/models"
    test "$("$engine" stop)" = stopped
    gone
    # curl ends together with the program that started it.
    for ((i=0; i<75; i++)); do
      [[ -z $(pgrep -u "$console_uid" -x curl || true) ]] && break
      sleep 0.2
    done
    test -z "$(pgrep -u "$console_uid" -x curl || true)"
  fi
  # Moving it to the Trash is the way to remove it; a running copy must notice.
  open "$app"
  for ((i=0; i<75; i++)); do
    [[ -n $(running) ]] && break
    sleep 0.2
  done
  test -n "$(running)"
  sleep 2
  sudo mv "$app" "$stage/removed-$cycle.app"
  gone
  sudo pkgutil --forget com.nauroman.depthpaper.pkg
done
echo 'Install, removal and reinstall work'

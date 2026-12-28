#!/bin/bash
# Runs the installed DepthPaper.app on a real Mac desktop. Leaves pictures and the log in the
# folder $1. Only for the disposable machines of GitHub: it changes the settings.
#   draw      prepares a photo and draws it for some seconds with a moving viewpoint
#   networks  prepares a photo with the depth network on the graphics chip
# These are two jobs, because the virtual graphics chip of these machines breaks down after about
# seven minutes of work for the network: from then on every picture of every program takes seconds
# or stays black, the desktop itself included. So "draw" uses the network only once instead of 21
# times. The processor cannot do it here: that takes 9 GB of memory, and these machines have 7.
set -euo pipefail
# The bash of macOS does not stop at a failed [[ ]]: each one needs its own "|| exit 1".
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || exit 1
[[ ${2:-} == draw || ${2:-} == networks ]] || exit 1
engine=/Applications/DepthPaper.app/Contents/MacOS/DepthPaper
support="$HOME/Library/Application Support/DepthPaper"
repo=$(cd "$(dirname "$0")/.." && pwd)
photo=$repo/tests/data/astronaut.png
mkdir -p "$1" "$support"
out=$(cd "$1" && pwd)
echo '{"follow": "mouse"}' > "$support/settings.json"
pkill -x DepthPaper || true
sleep 2

# How many different colours the middle of the picture $1 has, seen from afar. A plain surface
# has one: then nothing was drawn, whatever the program says.
colours() {
  local small; small=$(mktemp -d)
  sips -c 400 600 "$1" --out "$small/middle.png" >/dev/null
  sips -z 24 36 -s format bmp "$small/middle.png" --out "$small/middle.bmp" >/dev/null
  python3 -I - "$small/middle.bmp" <<'PY'
import struct, sys
d = open(sys.argv[1], 'rb').read()
start, (w, h), bits = struct.unpack('<I', d[10:14])[0], struct.unpack('<ii', d[18:26]), struct.unpack('<H', d[28:30])[0]
n = bits // 8
row = (w * n + 3) // 4 * 4
print(len({bytes(v // 16 for v in d[start + y * row + x * n:][:min(n, 3)]) for y in range(abs(h)) for x in range(w)}))
PY
}
drawn() {
  local n; n=$(colours "$1")
  echo "$(basename "$1"): $n colours"
  [[ $n -ge $2 ]] || { echo "$1 is empty" >&2; exit 1; }
}

if [[ $2 == networks ]]; then
  # Also tells how much memory it takes at most.
  /usr/bin/time -l "$engine" build --size 1024x768 --debug "$out/scene" "$photo" 2>&1 | tee "$out/build.txt"
  grep -q 'scene ready' "$out/build.txt"
  # It would go on with the processor and say so.
  if grep -qi 'GPU.*failed\|panicked' "$out/build.txt"; then exit 1; fi
  # Shades of grey.
  drawn "$out/scene/depth_front.png" 6
  exit
fi

echo '== size of the screen, and what the desktop tells while the photo is being prepared'
DEPTHPAPER_CLOSE_UPS=0 "$engine" run --demo --photo "$photo" --seconds 16 > "$out/first.txt" 2>&1 &
sleep 12
screencapture -x "$out/preparing.png"
wait $!
cat "$out/first.txt"
size=$(sed -nE 's/^monitor 1: [A-Za-z]+, ([0-9]+x[0-9]+) px.*/\1/p' "$out/first.txt" | head -1)
test -n "$size"

echo "== scene for $size"
time DEPTHPAPER_CLOSE_UPS=0 "$engine" build --apart --size "$size" "$photo" 2>&1 | tee "$out/build.txt"
grep -q 'scene ready' "$out/build.txt"
if grep -qi 'GPU.*failed\|panicked' "$out/build.txt"; then exit 1; fi
"$engine" snapshot --size "$size" --out "$out/views" "$photo" 0,0,600 -120,0,600 120,0,600
for view in "$out"/views/*.png; do drawn "$view" 40; done

echo '== on the desktop'
screencapture -x "$out/before.png"
"$engine" run --demo --photo "$photo" --seconds 24 > "$out/run.txt" 2>&1 &
sleep 9
screencapture -x "$out/desktop-1.png"
sleep 4
screencapture -x "$out/desktop-2.png"
wait $!
cat "$out/run.txt"
if grep -qi 'panicked' "$out/run.txt"; then exit 1; fi
drawn "$out/desktop-1.png" 40
drawn "$out/desktop-2.png" 40
# At least ten pictures a second.
grep -Eq '^monitor 1: frames drawn: [0-9]{3,},' "$out/run.txt"

echo '== pause while other programs are busy: any load is too much here'
DEPTHPAPER_BUSY=0 "$engine" run --photo "$photo" --seconds 40 > "$out/paused.txt" 2>&1 &
shown=$!
sleep 20
screencapture -x "$out/paused.png" || true
perl -e 'alarm 12; exec @ARGV' osascript - > "$out/paused-switch.txt" 2>&1 <<'AS' || echo 'the menu was not opened'
tell application "System Events" to tell process "DepthPaper"
  set icon to menu bar item 1 of last menu bar
  click icon
  delay 1
  set switch to first menu item of menu 1 of icon whose name starts with "Pause While"
  set mark to value of attribute "AXMenuItemMarkChar" of switch
  click switch
  return "the tick before: " & mark
end tell
AS
sleep 3
screencapture -x "$out/paused-off.png" || true
cat "$out/paused-switch.txt"; grep step_back "$support/settings.json" || true
"$engine" stop || true
wait "$shown" || true
cat "$out/paused.txt"
grep -q 'the computer is busy, paused' "$out/paused.txt"

echo '== settings window'
# To look at: macOS decides whether a script may click here, so this part never fails the test.
"$engine" run --demo --photo "$photo" --seconds 45 > "$out/settings.txt" 2>&1 &
shown=$!
sleep 6
# macOS may ask for a permission and wait for the answer, which nobody gives: hence the alarm.
perl -e 'alarm 30; exec @ARGV' osascript - > "$out/settings-values.txt" 2>&1 <<'AS' || echo 'the settings window was not opened'
tell application "System Events" to tell process "DepthPaper"
  set icon to menu bar item 1 of last menu bar
  click icon
  delay 1
  set aboutItem to name of (first menu item of menu 1 of icon whose name starts with "About")
  click (first menu item of menu 1 of icon whose name starts with "Settings")
  delay 2
  set report to "menu: " & aboutItem & linefeed & "window: " & name of window 1 & linefeed & "sliders: " & (value of sliders of window 1 as string)
  -- What an arrow key does.
  perform action "AXIncrement" of slider 2 of window 1
  delay 1
  set report to report & linefeed & "depth one step up: " & value of slider 2 of window 1
  repeat with t in static texts of window 1
    set report to report & linefeed & (value of t as string)
  end repeat
  return report
end tell
AS
screencapture -x "$out/settings.png" || true
cat "$out/settings-values.txt"
"$engine" stop || true
wait "$shown" || true

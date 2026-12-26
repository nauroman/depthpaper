#!/bin/bash
# Runs the installed DepthPaper.app on a real Mac desktop: prepares a photo with the neural
# networks and draws it for some seconds with a moving viewpoint. Leaves pictures and the log in
# the folder $1. Only for the disposable machines of GitHub: it changes the settings.
set -euo pipefail
# The bash of macOS does not stop at a failed [[ ]]: each one needs its own "|| exit 1".
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || exit 1
engine=/Applications/DepthPaper.app/Contents/MacOS/DepthPaper
support="$HOME/Library/Application Support/DepthPaper"
repo=$(cd "$(dirname "$0")/.." && pwd)
photo=$repo/tests/data/astronaut.png
mkdir -p "$1" "$support"
out=$(cd "$1" && pwd)
echo '{"follow": "mouse"}' > "$support/settings.json"
pkill -x DepthPaper || true
# Preparing the photo takes minutes; a sleeping display could show nothing afterwards.
caffeinate -dimsu -w $$ &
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
print(len({bytes(v // 16 for v in d[start + y * row + x * n:][:3]) for y in range(abs(h)) for x in range(w)}))
PY
}
drawn() {
  local n; n=$(colours "$1")
  echo "$(basename "$1"): $n colours"
  [[ $n -ge 40 ]] || { echo "$1 shows no photo" >&2; exit 1; }
}

echo '== size of the screen'
"$engine" run --demo --photo "$photo" --seconds 3 2>&1 | tee "$out/first.txt"
size=$(sed -nE 's/^monitor 1: [A-Za-z]+, ([0-9]+x[0-9]+) px.*/\1/p' "$out/first.txt" | head -1)
test -n "$size"

echo "== neural networks and scene for $size"
time "$engine" build --size "$size" --debug "$out/scene" "$photo" 2>&1 | tee "$out/build.txt"
grep -q 'scene ready' "$out/build.txt"
"$engine" snapshot --size "$size" --out "$out/views" "$photo" 0,0,600 -120,0,600 120,0,600
for view in "$out"/views/*.png; do drawn "$view"; done

echo '== on the desktop'
screencapture -x "$out/before.png" || true
"$engine" run --demo --photo "$photo" --seconds 24 > "$out/run.txt" 2>&1 &
sleep 9
screencapture -x "$out/desktop-1.png" || true
sleep 4
screencapture -x "$out/desktop-2.png" || true
wait $!
cat "$out/run.txt"
# At least ten pictures a second, even on a machine without a real graphics card.
grep -Eq '^monitor 1: frames drawn: [0-9]{3,},' "$out/run.txt"
if grep -qi 'panicked' "$out/run.txt"; then exit 1; fi
drawn "$out/desktop-1.png"
drawn "$out/desktop-2.png"

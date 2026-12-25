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
sleep 2

echo '== size of the screen'
"$engine" run --demo --photo "$photo" --seconds 3 2>&1 | tee "$out/first.txt"
size=$(sed -nE 's/^monitor 1: [A-Za-z]+, ([0-9]+x[0-9]+) px.*/\1/p' "$out/first.txt" | head -1)
test -n "$size"

echo "== neural networks and scene for $size"
time "$engine" build --size "$size" --debug "$out/scene" "$photo" 2>&1 | tee "$out/build.txt"
grep -q 'scene ready' "$out/build.txt"
"$engine" snapshot --size "$size" --out "$out/views" "$photo" 0,0,600 -120,0,600 120,0,600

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

#!/usr/bin/env bash
# Draws a test video behind a headless Sway desktop with LITbg and checks, from screenshots,
# that it plays, pauses, resumes, loops and shuts down cleanly. Needs: sway grim ffmpeg and the
# GStreamer plugins (see .github/workflows/ci.yml). Software decoding only: it proves the
# layer-shell surface and the playback control, not GPU decoding.
#
#   bench/test-linux-wayland.sh [path/to/target/release]
set -euo pipefail
BIN=$(realpath "${1:-target/release}")
WORK=$(mktemp -d)
export XDG_RUNTIME_DIR="$WORK/run" HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home/.config"
mkdir -p "$XDG_RUNTIME_DIR" "$HOME" && chmod 700 "$XDG_RUNTIME_DIR"
cleanup() { kill "${ENGINE:-}" "${SWAY:-}" 2>/dev/null || true; }
trap cleanup EXIT

ffmpeg -loglevel error -y -f lavfi -i testsrc2=size=1280x720:rate=30 -t 6 -pix_fmt yuv420p -c:v libx264 "$WORK/clip.mp4"
mkdir -p "$HOME/.config/sway"
echo "output HEADLESS-1 resolution 1280x720" > "$HOME/.config/sway/config"
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c "$HOME/.config/sway/config" >"$WORK/sway.log" 2>&1 &
SWAY=$!
for i in $(seq 1 50); do ls "$XDG_RUNTIME_DIR"/wayland-* >/dev/null 2>&1 && break; sleep 0.2; done
export WAYLAND_DISPLAY=$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-[0-9] | head -1)")

"$BIN/litbg-engine" >"$WORK/engine.log" 2>&1 &
ENGINE=$!
for i in $(seq 1 50); do "$BIN/litbg" status >/dev/null 2>&1 && break; sleep 0.2; done
"$BIN/litbg" status | grep -q HEADLESS-1
"$BIN/litbg" setwp --file "$WORK/clip.mp4" >/dev/null
sleep 3

differs() { ! cmp -s "$1" "$2"; }
grim "$WORK/a.png"; sleep 1; grim "$WORK/b.png"
differs "$WORK/a.png" "$WORK/b.png" || { echo "FAIL: nothing is moving on screen"; cat "$WORK/engine.log"; exit 1; }
echo "ok: the wallpaper plays"

"$BIN/litbg" pause >/dev/null; sleep 1; grim "$WORK/c.png"; sleep 2; grim "$WORK/d.png"
differs "$WORK/c.png" "$WORK/d.png" && { echo "FAIL: still moving while paused"; exit 1; }
echo "ok: pause freezes it"

"$BIN/litbg" play >/dev/null; sleep 2; grim "$WORK/e.png"
differs "$WORK/d.png" "$WORK/e.png" || { echo "FAIL: did not resume"; exit 1; }
echo "ok: resume works"

sleep 6   # longer than the 6 s clip, so it has looped
grim "$WORK/f.png"; sleep 1; grim "$WORK/g.png"
differs "$WORK/f.png" "$WORK/g.png" || { echo "FAIL: stopped after the first loop"; exit 1; }
echo "ok: it loops"

"$BIN/litbg" quit >/dev/null
wait "$ENGINE" || true
ENGINE=
test ! -e "$XDG_RUNTIME_DIR/litbg.sock" || { echo "FAIL: control socket left behind"; exit 1; }
if grep -qi "panic" "$WORK/engine.log"; then echo "FAIL: panic in the engine log"; cat "$WORK/engine.log"; exit 1; fi
echo "ok: clean shutdown"

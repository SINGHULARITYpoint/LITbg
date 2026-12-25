#!/usr/bin/env bash
# Draws a test video behind a headless Sway desktop with LITbg and checks, from screenshots,
# that it plays, pauses, resumes, loops, changes wallpapers without a flash and shuts down cleanly. Needs: sway grim ffmpeg and the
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

# Changing wallpapers. Two one-colour videos, so any screenshot must be one colour or the other.
for c in red blue; do
  ffmpeg -loglevel error -y -f lavfi -i "color=$c:size=1280x720:rate=30" -t 6 -pix_fmt yuv420p -c:v libx264 "$WORK/$c.mp4"
done
colour() { # what a small square in the middle of the screen shows: red, blue or something else
  grim -t ppm -g "600,300 4x4" "$WORK/dot.ppm"
  read -r r g b < <(tail -c 48 "$WORK/dot.ppm" | od -An -tu1 -N3)
  if [ "$r" -gt 180 ] && [ "$b" -lt 80 ]; then echo red; elif [ "$b" -gt 180 ] && [ "$r" -lt 80 ]; then echo blue; else echo "rgb($r,$g,$b)"; fi
}
"$BIN/litbg" setwp --file "$WORK/red.mp4" >/dev/null; sleep 2
[ "$(colour)" = red ] || { echo "FAIL: expected red, got $(colour)"; exit 1; }
ffmpeg -loglevel error -y -f lavfi -i "color=0x0000ff:size=640x400" -frames:v 1 "$WORK/still.png"
"$BIN/litbg" setwp --file "$WORK/still.png" >/dev/null; sleep 1.5
[ "$(colour)" = blue ] || { echo "FAIL: expected the blue picture, got $(colour)"; cat "$WORK/engine.log"; exit 1; }
"$BIN/litbg" setwp --file "$WORK/red.mp4" >/dev/null; sleep 1.5
[ "$(colour)" = red ] || { echo "FAIL: expected red after the picture, got $(colour)"; exit 1; }
echo "ok: pictures work"
"$BIN/litbg" playlist new Two "$WORK/red.mp4" "$WORK/blue.mp4" --every 10s >/dev/null
"$BIN/litbg" playlist play Two >/dev/null
"$BIN/litbg" status | grep -q "(playlist Two)"
for want in blue red blue red blue red; do
  "$BIN/litbg" next >/dev/null
  for i in $(seq 1 15); do
    c=$(colour)
    case $c in red|blue) ;; *) echo "FAIL: flash of $c while changing to $want"; exit 1 ;; esac
    sleep 0.05
  done
  [ "$c" = "$want" ] || { echo "FAIL: next should show $want, still $c"; cat "$WORK/engine.log"; exit 1; }
done
echo "ok: next changes the wallpaper without a flash"
for i in $(seq 1 9); do "$BIN/litbg" next >/dev/null; done   # faster than a video can start
sleep 1.5
[ "$(colour)" = blue ] || { echo "FAIL: nine quick presses should end on blue, got $(colour)"; exit 1; }
echo "ok: quick presses end on the right wallpaper"
sleep 10
[ "$(colour)" = red ] || { echo "FAIL: the playlist did not change by itself"; exit 1; }
echo "ok: the playlist changes by itself"
echo "not a video" > "$WORK/broken.mp4"
"$BIN/litbg" playlist new Bad "$WORK/broken.mp4" "$WORK/blue.mp4" >/dev/null
"$BIN/litbg" playlist play Bad >/dev/null; sleep 2
[ "$(colour)" = blue ] || { echo "FAIL: a broken video was not skipped, got $(colour)"; exit 1; }
echo "ok: a broken video is skipped"
"$BIN/litbg" playlist stop >/dev/null; sleep 1.5
"$BIN/litbg" setwp --file "$WORK/blue.mp4" >/dev/null; sleep 1; "$BIN/litbg" setup save Blue >/dev/null
"$BIN/litbg" setwp --file "$WORK/red.mp4" >/dev/null
"$BIN/litbg" rule add litbg-rule-test --setup Blue >/dev/null
# A copy of bash: `sleep` can be part of one big program that only works under its own name.
cp "$(command -v bash)" "$WORK/litbg-rule-test"; "$WORK/litbg-rule-test" -c 'sleep 4; true' & sleep 3.5
[ "$(colour)" = blue ] || { echo "FAIL: the app rule did not load its setup, got $(colour)"; exit 1; }
sleep 9
[ "$(colour)" = red ] || { echo "FAIL: the screen did not go back after the app closed, got $(colour)"; exit 1; }
echo "ok: an app rule loads a setup and lets go again"

"$BIN/litbg" quit >/dev/null
wait "$ENGINE" || true
ENGINE=
test ! -e "$XDG_RUNTIME_DIR/litbg.sock" || { echo "FAIL: control socket left behind"; exit 1; }
if grep -qi "panic" "$WORK/engine.log"; then echo "FAIL: panic in the engine log"; cat "$WORK/engine.log"; exit 1; fi
echo "ok: clean shutdown"

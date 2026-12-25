#!/usr/bin/env bash
# The viewer's interface, run headless (tools/gui-test.sh: a private GNOME
# Shell, preferences in a folder of their own, nothing in the user's home
# folders) and checked by what it writes and logs:
#   screenshots of the view, and of the whole window when the preference says
#   so; a recording; the Open, Preferences and Help windows, the command
#   palette, a look; the scene browser's pictures; the object list's
#   tree opened on a part; game mode floating in deep water; the gravity gun
#   sending a crate off; the scene held still gathering samples; the wheel's
#   eased step; a saved view gone back to, and the views flown through; orbit;
#   looking from an axis;
#   once around; a path-traced view moving in direct light; copy and paste; the lens
#   focused on a point; unsaved edits kept as the window closes and recovered;
#   a flame's seed dragged with the pointer (a draft, then the flame in full);
#   a scene opened in a large view (its first frame coarse); a moving view's
#   bounces; the scene browser, the command palette and the looks worked by
#   keys, typing and clicks, saving over no file that was not asked about.
# Exit 1 when a check fails.
#   tools/gui-check.sh
set -uo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fails=0
pass() { echo "ok   $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
# preferences in their own folder: tools/gui-test.sh keeps a RAY_TEST_CONFIG
# folder's own config.json
prefs() {
  mkdir -p "$1/ray"
  printf '{ "videos": "%s/videos", "screenshots": "%s/shots", "quick_save": "%s/quicksave.json"%s }\n' "$1" "$1" "$1" "${2:-}" > "$1/ray/config.json"
}
run() {
  local name=$1 scene=$2 frames=$3
  shift 3
  env "$@" tools/gui-test.sh "$scene" "$tmp/$name.png" "$frames" > "$tmp/$name.log" 2>&1
  if grep -q "panicked" "$tmp/$name.log"; then
    fail "$name: the viewer panicked ($(grep -m1 panicked "$tmp/$name.log"))"
    return 1
  fi
}
size() { python3 -c "from PIL import Image; import sys; print('%dx%d' % Image.open(sys.argv[1]).size)" "$1"; }

# screenshots: the view alone, then the whole window
# (the view rendered whole first: a few samples, so it is quick)
prefs "$tmp/view" ', "screenshot_samples": 8'
run shot-view saves/cornell.json 90 RAY_TEST_CONFIG="$tmp/view" RAY_TEST_SCREENSHOT=20
f=$(ls "$tmp"/view/shots/*.png 2>/dev/null | head -1)
if [ -n "$f" ] && [ "$(size "$f" | cut -dx -f1)" -lt 1500 ]; then pass "screenshot of the view ($(size "$f"))"; else fail "screenshot of the view: ${f:-none}"; fi
prefs "$tmp/window" ', "screenshot_interface": true'
# (long enough for the viewer to ask again: a headless compositor drops a
# frame, and the request with it, now and then)
run shot-window saves/cornell.json 45 RAY_TEST_CONFIG="$tmp/window" RAY_TEST_SCREENSHOT=20
f=$(ls "$tmp"/window/shots/*.png 2>/dev/null | head -1)
if [ -n "$f" ] && [ "$(size "$f" | cut -dx -f1)" -ge 1500 ]; then pass "screenshot of the window ($(size "$f"))"; else fail "screenshot of the window: ${f:-none}"; fi

# a recording: F10 at frames 10 and 50
prefs "$tmp/rec"
run record saves/showcase.json 70 RAY_TEST_CONFIG="$tmp/rec" RAY_TEST_RECORD=10,50 RAY_TEST_TIMEOUT=120
sleep 2
f=$(ls "$tmp"/rec/videos/*.mp4 2>/dev/null | head -1)
if [ -n "$f" ] && [ "$(stat -c %s "$f")" -gt 5000 ] && ! ls "$tmp"/rec/videos/*.log > /dev/null 2>&1; then pass "a recording ($(stat -c %s "$f") bytes)"; else fail "a recording: ${f:-none}"; fi

# windows: Open, Preferences, the help; the tree opened on a part
for w in "open RAY_TEST_OPEN=1" "prefs RAY_TEST_PREFS=1" "help RAY_TEST_HELP=controls" "tree RAY_TEST_SELECT=6/1" "filter RAY_TEST_FILTER=glass" "palette RAY_TEST_PALETTE=save" "look RAY_TEST_LOOK=5"; do
  set -- $w
  prefs "$tmp/$1"
  if run "window-$1" saves/showcase.json 12 RAY_TEST_CONFIG="$tmp/$1" "$2" && [ -s "$tmp/window-$1.png" ]; then pass "the $1 window"; else fail "the $1 window"; fi
done

# the Open window draws its scenes' pictures, keeps them in the cache, and
# writes nothing beside the scenes
mkdir -p "$tmp/scenes"
printf '{ "objects": [{ "type": "sphere", "position": [0, 1, 0] }] }\n' > "$tmp/scenes/one.json"
printf '{ "objects": [{ "type": "box", "position": [0, 1, 0] }] }\n' > "$tmp/scenes/two.json"
prefs "$tmp/thumbs"
run thumbs "$tmp/scenes/one.json" 400 RAY_TEST_CONFIG="$tmp/thumbs" RAY_TEST_OPEN=1 RAY_TEST_TIMEOUT=120
n=$(ls "$tmp"/thumbs/thumbs/*.png 2>/dev/null | wc -l)
if [ "$n" = 2 ] && [ "$(ls "$tmp/scenes" | wc -l)" = 2 ]; then pass "the Open window draws the scenes' pictures ($n kept)"; else fail "the Open window's pictures: $n kept, $(ls "$tmp/scenes" | wc -l) files beside the scenes"; fi

# a look changes the picture (Noir: no colour in the view), the scene's own is what it was
noir=$(python3 -c "
from PIL import Image
im = Image.open('$tmp/window-look.png').convert('RGB')
w, h = im.size
v = im.crop((int(w*.35), int(h*.35), int(w*.65), int(h*.6)))
b = v.tobytes()
print(sum(max(b[i:i+3])-min(b[i:i+3]) > 24 for i in range(0, len(b), 3)) * 100 // (v.width * v.height))")
if [ "${noir:-99}" -le 3 ]; then pass "the Noir look takes the colour out ($noir% coloured)"; else fail "the Noir look: ${noir:-?}% of the view still coloured"; fi

# game mode in deep water: it floats with three quarters of it under
printf '{ "camera": { "position": [0, 1.0, 0], "look_at": [0, 1.0, -5] }, "objects": [{ "type": "water", "waves": 0.2 }] }\n' > "$tmp/sea.json"
prefs "$tmp/sea"
run float "$tmp/sea.json" 160 RAY_TEST_CONFIG="$tmp/sea" RAY_TEST_GAME=1 RAY_TEST_TIMEOUT=120
wet=$(grep -o "in water [0-9.]*" "$tmp/float.log" | tail -1 | grep -o "[0-9.]*$")
if [ -n "$wet" ] && python3 -c "import sys; sys.exit(0 if abs(float('$wet') - 0.75) < 0.06 else 1)"; then pass "floats in deep water (in water $wet)"; else fail "floats in deep water (in water ${wet:-?})"; fi

# the gravity gun: held on a crate and let go, it sends the crate off
printf '{ "camera": { "position": [0, 1.656, 5], "look_at": [0, 0.4, 0] }, "objects": [{ "type": "plane", "locked": true }, { "type": "box", "size": [0.8, 0.8, 0.8], "position": [0, 0.4, 0] }] }\n' > "$tmp/crate.json"
prefs "$tmp/gun"
run gun "$tmp/crate.json" 90 RAY_TEST_CONFIG="$tmp/gun" RAY_TEST_GAME=1 RAY_TEST_HOLD=lmb:20-50 RAY_TEST_TIMEOUT=120
if grep -q "bodies 1" "$tmp/gun.log"; then pass "the gravity gun sends a crate off"; else fail "the gravity gun: no body set moving"; fi

# held still: the showcase, whose fountain starts the image anew every step,
# gathers samples (Z at frame 30), and without it stays at one
prefs "$tmp/still"
run still saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/still" RAY_TEST_PAUSE=30 RAY_TEST_TIMEOUT=120
held=$(grep -o "samples [0-9]*" "$tmp/still.log" | tail -1 | grep -o "[0-9]*$")
prefs "$tmp/going"
run going saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/going" RAY_TEST_TIMEOUT=120
going=$(grep -o "samples [0-9]*" "$tmp/going.log" | tail -1 | grep -o "[0-9]*$")
if [ "${held:-0}" -ge 10 ] && [ "${going:-99}" -le 2 ]; then pass "held still, the showcase gathers samples ($held; $going with its fountain running)"; else fail "held still: ${held:-?} samples, ${going:-?} with the fountain running"; fi

# a scene that moves by itself (the showcase's fountain: an emitter's copies
# in flight, which are no edit and no falling body) is drawn as a moving view
# is: its passes are moving ones, and in a large window at fewer pixels than
# the view has; with the preference off they are of the view whole. And an
# emitter with nothing in flight leaves the view still: it gathers samples
# before a copy comes, moves while it flies, and gathers again after
prefs "$tmp/jet"
run jet saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/jet" RAY_PASS_LOG=1 RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
prefs "$tmp/jet-whole" ', "smooth_scene_motion": false'
run jet-whole saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/jet-whole" RAY_PASS_LOG=1 RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
printf '{ "environment": { "preset": "golden" }, "objects": [ { "type": "plane" }, { "type": "emitter", "position": [0, 0.5, 0], "rate": 1, "lifespan": 0.5, "grow": 0.1, "fade": 0.2, "speed": 3, "spread": 5, "physics": false, "max": 4, "emit": { "type": "sphere", "radius": 0.12 } } ] }\n' > "$tmp/slow-jet.json"
prefs "$tmp/slow-jet"
run slow-jet "$tmp/slow-jet.json" 240 RAY_TEST_CONFIG="$tmp/slow-jet" RAY_PASS_LOG=1 RAY_TEST_TIMEOUT=120
if said=$(python3 - "$tmp/jet.log" "$tmp/jet-whole.log" "$tmp/slow-jet.log" <<'PY'
import re, sys
def passes(path):
    rows = []
    for line in open(path):
        m = re.search(r"^pass: job \d+ (\d+)x(\d+) (.*?) \d+ bounces, samples (\d+) ", line)
        if m:
            rows.append((int(m[1]) * int(m[2]), "moving" in m[3], int(m[4])))
    return rows
# (after the first passes: a scene's first picture is a moving view's anyway)
jet, whole, slow = passes(sys.argv[1])[30:], passes(sys.argv[2])[30:], passes(sys.argv[3])
view = max((r[0] for r in whole), default=0)
moving = [r for r in jet if r[1]]
ok = len(jet) > 30 and len(moving) >= 0.9 * len(jet) and max(r[0] for r in moving) < view
ok = ok and len(whole) > 3 and not any(r[1] for r in whole) and all(r[0] == view for r in whole)
# the slow jet: still (many samples), moving, still again
kinds, at = [], 0
for i in range(1, len(slow) + 1):
    if i == len(slow) or slow[i][1] != slow[at][1]:
        kinds.append((slow[at][1], i - at, max(r[2] for r in slow[at:i])))
        at = i
# (the first run is the scene's first picture, a moving one)
runs = [k for k in kinds[1:] if k[0] or k[2] >= 20]
shape = [k[0] for k in runs[:3]] == [False, True, False] and runs[1][1] >= 5
print(f"{len(moving)} of {len(jet)} passes moving ones, of {max((r[0] for r in moving), default=0)} pixels at most of the view's {view}; whole with the preference off ({len(whole)} passes); a jet with nothing in flight: {', '.join(('moving ' if k[0] else 'still, samples to ') + str(k[1] if k[0] else k[2]) for k in runs[:3])}")
sys.exit(0 if ok and shape else 1)
PY
); then pass "a scene that moves by itself is drawn as a moving view ($said)"; else fail "a scene that moves by itself: $said"; fi

# the wheel: a notch toward the point in the middle of the view is eased (a
# part of the step after one frame, all of it a second later), and with the
# preference off it is taken at once; both come as far
prefs "$tmp/wheel"
run wheel saves/fractals.json 90 RAY_TEST_CONFIG="$tmp/wheel" RAY_TEST_WHEEL=1
prefs "$tmp/jump" ', "smooth_wheel": false'
run jump saves/fractals.json 90 RAY_TEST_CONFIG="$tmp/jump" RAY_TEST_WHEEL=1
moved() { grep -o "at frame $2 the camera has moved [0-9.]*" "$tmp/$1.log" | grep -o "[0-9.]*$"; }
if python3 -c "
import sys
first, eased, at_once, jumped = (float(v) for v in sys.argv[1:5])
sys.exit(0 if 0.1 * eased < first < 0.6 * eased and abs(eased - jumped) < 1e-3 * jumped and abs(at_once - jumped) < 1e-3 * jumped and jumped > 0.1 else 1)" "$(moved wheel 21)" "$(moved wheel 80)" "$(moved jump 21)" "$(moved jump 80)" 2> /dev/null; then pass "the wheel's step is eased ($(moved wheel 21) m after a frame, $(moved wheel 80) m in the end), or at once with the preference off"; else fail "the wheel: eased $(moved wheel 21) then $(moved wheel 80), at once $(moved jump 21) then $(moved jump 80)"; fi

# saved views: the view saved (Ctrl+Shift+1), the camera moved and turned,
# then back to it (Ctrl+1): gliding there (part way after ten frames), and
# there in the end
prefs "$tmp/views"
run views saves/glass.json 110 RAY_TEST_CONFIG="$tmp/views" RAY_TEST_VIEWS=1
if grep -q "at frame 100 the camera is 0.0000 m and 0.00 degrees from view 1 of 1" "$tmp/views.log" && grep "at frame 40 " "$tmp/views.log" | grep -qv "is 0.0000 m"; then pass "a saved view: the camera glides back to it"; else fail "a saved view: $(grep 'test: views' "$tmp/views.log" | cut -c1-110 | tr '\n' ' ')"; fi

# and in game mode: the walker turns the way the view looks, and stays where
# it has walked to (it is not carried off to the view's place)
prefs "$tmp/walkview"
run walkview "$tmp/crate.json" 110 RAY_TEST_CONFIG="$tmp/walkview" RAY_TEST_GAME=1 RAY_TEST_VIEWS=1 RAY_TEST_HOLD=w:21-29 RAY_TEST_TIMEOUT=120
at=$(grep "at frame 100 " "$tmp/walkview.log" | grep -o "is [0-9.]* m and [0-9.]* degrees" | head -1)
if python3 -c "
import sys
m, d = float(sys.argv[2]), float(sys.argv[5])
sys.exit(0 if m > 0.3 and d < 0.05 else 1)" $at 2> /dev/null; then pass "a saved view in game mode: the walker looks its way and stays ($at from it)"; else fail "a saved view in game mode: ${at:-nothing logged}"; fi

# orbit: the view turned 70 degrees about the point in its middle keeps
# that point in the middle
prefs "$tmp/orbit"
run orbit saves/showcase.json 50 RAY_TEST_CONFIG="$tmp/orbit" RAY_TEST_ORBIT=70
off=$(grep -o "the pivot is [0-9.]* points" "$tmp/orbit.log" | grep -o "[0-9.]*" | head -1)
if [ -n "$off" ] && grep -q "looks 70.0 degrees round" "$tmp/orbit.log" && python3 -c "import sys; sys.exit(0 if float('$off') < 1.0 else 1)"; then pass "orbit: the view turns about the point in its middle ($off points off after 70 degrees)"; else fail "orbit: $(grep 'test: orbit' "$tmp/orbit.log" | cut -c1-120)"; fi

# copy and paste: the selected object's JSON pasted back is a copy beside
# it, selected; a shape that is none is refused, and the scene stays
prefs "$tmp/paste"
run paste saves/showcase.json 30 RAY_TEST_CONFIG="$tmp/paste" RAY_TEST_SELECT=2 RAY_TEST_PASTE=selection
if grep -q "test: paste: pasted bulb copy.*17 objects, selected Node { top: 16" "$tmp/paste.log"; then pass "copy and paste: a copy of the selection, selected"; else fail "copy and paste: $(grep 'test: paste' "$tmp/paste.log" | cut -c1-120)"; fi
prefs "$tmp/nopaste"
run nopaste saves/showcase.json 30 RAY_TEST_CONFIG="$tmp/nopaste" RAY_TEST_PASTE='{"type": "no such shape"}'
if grep -q "test: paste: not pasted: .*; 16 objects" "$tmp/nopaste.log"; then pass "pasting what is no shape is refused"; else fail "pasting what is no shape: $(grep 'test: paste' "$tmp/nopaste.log" | cut -c1-120)"; fi

# a rotate ring dragged with Ctrl: about its axis in steps of 15 degrees (the
# same drag with Shift leaves it in between)
printf '{ "camera": { "position": [0, 1.656, 5], "look_at": [0, 0.4, 0] }, "objects": [{ "type": "plane", "locked": true }, { "type": "box", "size": [0.8, 0.8, 0.8], "position": [0, 0.4, 0], "gravity": false }] }\n' > "$tmp/turn-box.json"
prefs "$tmp/ring"
run ring "$tmp/turn-box.json" 70 RAY_TEST_CONFIG="$tmp/ring" RAY_TEST_SELECT=1 RAY_TEST_DRAG=rotate,1,160,260,2
prefs "$tmp/ring-free"
run ring-free "$tmp/turn-box.json" 70 RAY_TEST_CONFIG="$tmp/ring-free" RAY_TEST_SELECT=1 RAY_TEST_DRAG=rotate,1,160,260,1
turned() { grep "test: drag frame 55" "$tmp/$1.log" | grep -o '"rotation":\[[^]]*' | cut -d, -f2; }
if python3 -c "
import sys
step, free = float(sys.argv[1]), float(sys.argv[2])
sys.exit(0 if abs(step) >= 15 and abs(step / 15 - round(step / 15)) < 1e-6 and abs(free / 15 - round(free / 15)) > 0.05 and abs(step - free) <= 7.5 else 1)" "$(turned ring)" "$(turned ring-free)" 2> /dev/null; then pass "a ring dragged with Ctrl turns in steps of 15 degrees ($(turned ring); with Shift $(turned ring-free))"; else fail "a ring with Ctrl: $(turned ring) degrees, with Shift $(turned ring-free)"; fi

# Ctrl + arrows nudge the selection: two presses right, three away and one
# up are 20 cm in x, 30 cm away (-z from here) and 10 cm up; with Shift, a
# centimetre a press
prefs "$tmp/nudge"
run nudge "$tmp/turn-box.json" 30 RAY_TEST_CONFIG="$tmp/nudge" RAY_TEST_SELECT=1 RAY_TEST_NUDGE=2,3,1
prefs "$tmp/nudge-fine"
run nudge-fine "$tmp/turn-box.json" 30 RAY_TEST_CONFIG="$tmp/nudge-fine" RAY_TEST_SELECT=1 RAY_TEST_NUDGE=-1,0,-2,1
if grep -q "test: nudge: the object is at \[0.2, 0.5, -0.3\], unsaved edits true" "$tmp/nudge.log" && grep -q "test: nudge: the object is at \[-0.01, 0.38, 0.0\], unsaved edits true" "$tmp/nudge-fine.log"; then pass "Ctrl + arrows nudge the selection (10 cm; with Shift 1 cm)"; else fail "nudging: $(grep 'test: nudge' "$tmp/nudge.log" "$tmp/nudge-fine.log" | cut -c1-140 | tr '\n' ' ')"; fi

# Frame (Period) with nothing selected fits everything but the ground: from
# 30 m off, two objects 4 m apart on a plane without end are framed from
# about 6 m; with one selected, that one from nearer
printf '{ "camera": { "position": [9, 6, 30], "look_at": [0, 1, 0] }, "objects": [{ "type": "plane", "locked": true }, { "type": "sphere", "radius": 0.5, "position": [-2, 0.5, 0] }, { "type": "box", "size": [1, 1, 1], "position": [2, 0.5, 0] }] }\n' > "$tmp/frame.json"
prefs "$tmp/frame-all"
run frame-all "$tmp/frame.json" 30 RAY_TEST_CONFIG="$tmp/frame-all" RAY_TEST_FRAME=1
prefs "$tmp/frame-one"
run frame-one "$tmp/frame.json" 30 RAY_TEST_CONFIG="$tmp/frame-one" RAY_TEST_FRAME=1 RAY_TEST_SELECT=1
far() { grep -o "test: frame: the camera is at .*, [0-9.]* m from the origin" "$tmp/$1.log" | grep -o "[0-9.]* m from" | grep -o "[0-9.]*"; }
if python3 -c "
import sys
everything, one = float(sys.argv[1]), float(sys.argv[2])
sys.exit(0 if 4.5 < everything < 8 and 1.5 < one < 3.5 else 1)" "$(far frame-all)" "$(far frame-one)" 2> /dev/null; then pass "Frame fits everything with nothing selected ($(far frame-all) m off; the selected one alone from $(far frame-one) m)"; else fail "Frame: everything from $(far frame-all) m, the selection from $(far frame-one) m"; fi

# the axes in the view's corner: a click on an end looks from that side, the
# camera gone round the point in the middle of the view, as far from it
prefs "$tmp/axes"
run axes saves/glass.json 90 RAY_TEST_CONFIG="$tmp/axes" RAY_TEST_LOOK_FROM=+x
prefs "$tmp/axes-top"
run axes-top saves/glass.json 90 RAY_TEST_CONFIG="$tmp/axes-top" RAY_TEST_LOOK_FROM=+y
if python3 -c "
import re, sys
def toward(path):
    m = re.search(r'toward \(([-0-9.]+), ([-0-9.]+), ([-0-9.]+)\); yaw ([-0-9.]+), pitch ([-0-9.]+) degrees; gliding false', open(path).read())
    return [float(x) for x in m.groups()] if m else [9] * 5
x, top = toward(sys.argv[1]), toward(sys.argv[2])
ok = abs(x[0] - 1) < 0.01 and abs(x[1]) < 0.01 and abs(x[2]) < 0.01 and abs(x[3] - 90) < 0.1 and abs(x[4]) < 0.1 and abs(top[1] - 1) < 0.01 and abs(top[4] + 88.8) < 0.1
sys.exit(0 if ok else 1)" "$tmp/axes.log" "$tmp/axes-top.log"; then pass "the axes: looking from +x and from above"; else fail "the axes: $(grep 'test: look' "$tmp/axes.log" "$tmp/axes-top.log" | cut -c1-150 | tr '\n' ' ')"; fi

# and with the scene held still (Z): the camera is not held, so a glide goes
# on (it kept the scene's time, and stood still with it)
prefs "$tmp/axes-held"
run axes-held saves/glass.json 90 RAY_TEST_CONFIG="$tmp/axes-held" RAY_TEST_PAUSE=10 RAY_TEST_LOOK_FROM=+x
if grep -q "test: look from +x: .*yaw 90.0, pitch 0.0 degrees; gliding false" "$tmp/axes-held.log"; then pass "a glide goes on while the scene is held still"; else fail "a glide with the scene held still: $(grep 'test: look' "$tmp/axes-held.log" | cut -c1-150)"; fi

# once around (View > Go once around): a second into its eight the camera is
# an eighth of the way round the point in the middle of the view, as far
# from it as it was
printf '{ "camera": { "position": [0, 1, 5], "look_at": [0, 1, 0] }, "objects": [{ "type": "plane", "locked": true }, { "type": "sphere", "radius": 0.5, "position": [0, 1, 0] }] }\n' > "$tmp/turn.json"
prefs "$tmp/around"
run around "$tmp/turn.json" 90 RAY_TEST_CONFIG="$tmp/around" RAY_TEST_AROUND=1
if python3 -c "
import re, sys
m = re.search(r'test: around: ([0-9.]+) m from the point \(it was ([0-9.]+)\), ([0-9.]+) degrees round, gliding true', open(sys.argv[1]).read())
sys.exit(0 if m and abs(float(m.group(1)) - float(m.group(2))) < 1e-3 and 35 < min(float(m.group(3)), 360 - float(m.group(3))) < 55 else 1)" "$tmp/around.log"; then pass "once around: $(grep -o 'test: around: .*' "$tmp/around.log" | cut -c15-90)"; else fail "once around: $(grep 'test: around' "$tmp/around.log" | cut -c1-140)"; fi

# flying through the saved views (View > Views > Fly through them): from
# somewhere else through view 1 to view 2, at the first half way and at the
# second in the end, looking its way
prefs "$tmp/tour"
run tour "$tmp/turn.json" 130 RAY_TEST_CONFIG="$tmp/tour" RAY_TEST_TOUR=1
if python3 -c "
import re, sys
t = open(sys.argv[1]).read()
half = re.search(r'at frame 60 the camera is ([0-9.]+) and ([0-9.]+) m from the views', t)
end = re.search(r'at frame 110 the camera is ([0-9.]+) and ([0-9.]+) m from the views, ([0-9.]+) degrees from the last one.s way, gliding false', t)
sys.exit(0 if half and end and float(half.group(1)) < 0.2 and float(half.group(2)) > 1 and float(end.group(2)) < 1e-3 and float(end.group(3)) < 0.01 else 1)" "$tmp/tour.log"; then pass "flying through the views: through the first to the second"; else fail "flying through the views: $(grep 'test: tour' "$tmp/tour.log" | cut -c1-150 | tr '\n' ' ')"; fi

# a path-traced view in motion is drawn with direct light, and path traced
# again when it stops; with the setting off it is path traced throughout
prefs "$tmp/ptmove"
run ptmove saves/cornell.json 100 RAY_TEST_CONFIG="$tmp/ptmove" RAY_PASS_LOG=1 RAY_TEST_HOLD=e:40-60
python3 -c "
import json, sys
v = json.load(open('saves/cornell.json')); v['render']['motion_direct'] = False
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/cornell-pt.json"
prefs "$tmp/ptmove-off"
run ptmove-off "$tmp/cornell-pt.json" 100 RAY_TEST_CONFIG="$tmp/ptmove-off" RAY_PASS_LOG=1 RAY_TEST_HOLD=e:40-60
moving() { grep "^pass:" "$tmp/$1.log" | grep -c "$2, moving,"; }
still() { grep "^pass:" "$tmp/$1.log" | grep -v "moving," | grep -c "$2"; }
if [ "$(moving ptmove 'Direct (Whitted)')" -gt 5 ] && [ "$(moving ptmove 'Path traced (GI)')" -eq 0 ] && [ "$(still ptmove 'Path traced (GI)')" -gt 5 ] && [ "$(still ptmove 'Direct (Whitted)')" -eq 0 ] && [ "$(moving ptmove-off 'Path traced (GI)')" -gt 5 ] && [ "$(moving ptmove-off 'Direct (Whitted)')" -eq 0 ]; then pass "a path-traced view moves in direct light ($(moving ptmove 'Direct (Whitted)') frames) and is path traced when still; with the setting off, path traced moving too"; else fail "a path-traced view in motion: direct $(moving ptmove 'Direct (Whitted)') / path traced $(moving ptmove 'Path traced (GI)') moving, $(still ptmove 'Path traced (GI)') path traced still; setting off: $(moving ptmove-off 'Path traced (GI)') path traced moving"; fi

# and a path-traced scene that keeps changing by itself (the showcase's
# fountain: no edit, no falling body, but the image starts anew with every
# drop): direct light while it runs, path traced once it is held still (Z)
python3 -c "
import json, sys
v = json.load(open('saves/showcase.json')); v.setdefault('render', {})['mode'] = 'path_trace'
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/fountain.json"
prefs "$tmp/fountain"
run fountain "$tmp/fountain.json" 130 RAY_TEST_CONFIG="$tmp/fountain" RAY_PASS_LOG=1 RAY_TEST_PAUSE=70 RAY_TEST_TIMEOUT=120
if [ "$(moving fountain 'Direct (Whitted)')" -gt 20 ] && [ "$(moving fountain 'Path traced (GI)')" -eq 0 ] && [ "$(still fountain 'Path traced (GI)')" -gt 20 ] && grep "^pass:" "$tmp/fountain.log" | tail -1 | grep -q "Path traced (GI) [0-9]* bounces, samples [0-9][0-9]"; then pass "a path-traced scene with a fountain running is drawn in direct light ($(moving fountain 'Direct (Whitted)') passes), and path traced held still ($(grep '^pass:' "$tmp/fountain.log" | tail -1 | grep -o 'samples [0-9]*'))"; else fail "a path-traced fountain: $(still fountain 'Direct (Whitted)') direct and $(still fountain 'Path traced (GI)') path traced passes; the last: $(grep '^pass:' "$tmp/fountain.log" | tail -1 | cut -c1-90)"; fi

# and a sea with its waves moving (the island): a moving view too, at fewer
# pixels than the view in a large window; path traced, it is drawn in direct
# light while the waves move and path traced once it is held still
prefs "$tmp/sea"
run sea saves/island.json 150 RAY_TEST_CONFIG="$tmp/sea" RAY_PASS_LOG=1 RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
python3 -c "
import json, sys
v = json.load(open('saves/island.json')); v.setdefault('render', {})['mode'] = 'path_trace'
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/sea-pt.json"
prefs "$tmp/sea-pt"
run sea-pt "$tmp/sea-pt.json" 130 RAY_TEST_CONFIG="$tmp/sea-pt" RAY_PASS_LOG=1 RAY_TEST_PAUSE=70 RAY_TEST_TIMEOUT=120
sea=$(grep "^pass:" "$tmp/sea.log" | tail -n +31 | awk '{ n++; if ($0 ~ /, moving,/) { m++; split($4, wh, "x"); if (wh[1] * wh[2] > most) most = wh[1] * wh[2] } } END { print n + 0, m + 0, most + 0 }')
set -- $sea
if [ "$1" -gt 30 ] && [ "$2" -ge $(($1 * 9 / 10)) ] && [ "$3" -gt 0 ] && [ "$3" -lt 2407812 ] && [ "$(moving sea-pt 'Direct (Whitted)')" -gt 20 ] && [ "$(moving sea-pt 'Path traced (GI)')" -eq 0 ] && [ "$(still sea-pt 'Path traced (GI)')" -gt 20 ] && grep "^pass:" "$tmp/sea-pt.log" | tail -1 | grep -q "Path traced (GI) [0-9]* bounces, samples [0-9][0-9]"; then pass "a sea with its waves moving is drawn as a moving view ($2 of $1 passes moving ones, of $3 pixels at most of the view's 2407812), in direct light where it is path traced ($(moving sea-pt 'Direct (Whitted)') passes), and path traced held still ($(grep '^pass:' "$tmp/sea-pt.log" | tail -1 | grep -o 'samples [0-9]*'))"; else fail "a sea with its waves moving: $2 of $1 passes moving ones, of $3 pixels at most; path traced: $(moving sea-pt 'Direct (Whitted)') moving direct, $(moving sea-pt 'Path traced (GI)') moving path traced, $(still sea-pt 'Path traced (GI)') still path traced passes"; fi

# the floor under a scene that moves by itself: the bonsai, whose lake's
# waves move, in a large window is not drawn at under a third of the view's
# resolution each way for long (its frames are given more beats instead);
# and with a key held the view is the frame rate's again, a frame every beat
prefs "$tmp/floor"
run floor saves/bonsai.json 300 RAY_TEST_CONFIG="$tmp/floor" RAY_PASS_LOG=1 RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
prefs "$tmp/floor-held"
run floor-held saves/bonsai.json 300 RAY_TEST_CONFIG="$tmp/floor-held" RAY_PASS_LOG=1 RAY_TEST_HOLD=e:60-300 RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
if said=$(python3 - "$tmp/floor.log" "$tmp/floor-held.log" <<'PY'
import re, sys
def passes(path):
    t, rows = 0.0, []
    for line in open(path):
        m = re.search(r"^pass: job \d+ (\d+)x(\d+) (.*?) \d+ bounces, .*the pass ([\d.]+) ms, ([\d.]+) ms after the last", line)
        if m:
            t += float(m[4]) + float(m[5])
            rows.append((t / 1000.0, int(m[1]) * int(m[2]), "moving" in m[3], float(m[4]) + float(m[5])))
    return rows
# (after the first seconds: the floor takes over once the frame rate's
# fraction has stayed under it for half a second)
alone = [r for r in passes(sys.argv[1]) if r[0] >= 2.5 and r[2]]
held = [r for r in passes(sys.argv[2]) if r[0] >= 2.5 and r[2]]
view = 2407812
least = min((r[1] for r in alone), default=0)
cycle = sorted(r[3] for r in held)[len(held) // 2] if held else 0.0
ok = len(alone) >= 5 and least >= 0.34 * 0.34 * view and len(held) >= 30 and 0 < cycle < 25.0
print(f"{len(alone)} frames of the bonsai with nothing held, of {least} pixels at the least ({(least / view) ** 0.5:.2f} of the view each way); a key held, a frame every {cycle:.1f} ms")
sys.exit(0 if ok else 1)
PY
); then pass "a scene that moves by itself is not drawn too coarse for it ($said)"; else fail "the floor under a scene that moves by itself: $said"; fi

# the renderer's rest and a scene that moves by itself: frames on the beat
# take none, whatever share of the time a still view is allowed (at a half,
# a rest after each of the showcase's 11 ms frames would cost every other
# beat); frames drawn whole one after the other, with "fast while moving"
# off, rest between them as a still view's passes do
prefs "$tmp/rest-beat" ', "still_share": 0.5'
run rest-beat saves/showcase.json 240 RAY_TEST_CONFIG="$tmp/rest-beat" RAY_PASS_LOG=1 RAY_TEST_TIMEOUT=120
python3 -c "
import json, sys
v = json.load(open('saves/showcase.json')); v.setdefault('render', {})['fast_motion'] = False
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/whole-frames.json"
prefs "$tmp/rest-whole"
run rest-whole "$tmp/whole-frames.json" 150 RAY_TEST_CONFIG="$tmp/rest-whole" RAY_PASS_LOG=1 RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
if said=$(python3 - "$tmp/rest-beat.log" "$tmp/rest-whole.log" <<'PY'
import re, sys
def passes(path):
    rows = []
    for line in open(path):
        m = re.search(r"^pass: job \d+ (\d+)x(\d+) (.*?) \d+ bounces, .*the pass ([\d.]+) ms, ([\d.]+) ms after the last", line)
        if m and "moving" in m[3]:
            rows.append((float(m[4]), float(m[5])))
    return rows[30:]
med = lambda v: sorted(v)[len(v) // 2] if v else 0.0
beat, whole = passes(sys.argv[1]), passes(sys.argv[2])
cycle = med([p + g for p, g in beat])
gap, took = med([g for p, g in whole]), med([p for p, g in whole])
# (on the beat: the display's 16.7 ms, not the 20 to 23 of a frame and its rest)
ok = len(beat) > 60 and 0 < cycle < 18.0 and len(whole) > 10 and took > 25.0 and gap >= took * 0.05
print(f"on the beat a frame every {cycle:.1f} ms with the still share at a half; whole frames of {took:.0f} ms have {gap:.1f} ms between them")
sys.exit(0 if ok else 1)
PY
); then pass "a scene moving by itself rests only between whole frames ($said)"; else fail "the rest of a scene moving by itself: $said"; fi

# the lens focused on a point of the view (Render > Camera > focus on, and a
# click): the distance to it along the way the camera looks, autofocus off;
# on the sky nothing changes
printf '{ "camera": { "position": [0, 1, 5], "look_at": [0, 1, 0] }, "render": { "aperture": 0.02 }, "objects": [{ "type": "plane", "locked": true }, { "type": "sphere", "radius": 0.5, "position": [0, 1, 0] }] }\n' > "$tmp/lens.json"
prefs "$tmp/lens"
run lens "$tmp/lens.json" 30 RAY_TEST_CONFIG="$tmp/lens" RAY_TEST_FOCUS=0.5,0.5
prefs "$tmp/lens-sky"
run lens-sky "$tmp/lens.json" 30 RAY_TEST_CONFIG="$tmp/lens-sky" RAY_TEST_FOCUS=0.5,0.02
at=$(grep -o "test: focus: [0-9.]* m" "$tmp/lens.log" | grep -o "[0-9.]*" | head -1)
if [ -n "$at" ] && python3 -c "import sys; sys.exit(0 if abs(float('$at') - 4.5) < 0.02 else 1)" && grep -q "test: focus: 0.0000 m .*the setting 0.0000, picking false" "$tmp/lens-sky.log"; then pass "the lens focuses on a point clicked ($at m), and stays as it was on the sky"; else fail "focus on a point: $(grep 'test: focus' "$tmp/lens.log" "$tmp/lens-sky.log" | cut -c1-140 | tr '\n' ' ')"; fi

# unsaved edits are kept: an object pasted and the window closed without
# saving; the next time the scene is opened they are offered, and Recover
# puts the scene back with them, unsaved, the scene's file the one edited
# and as it was on disk; after a save nothing is offered any more
prefs "$tmp/keep"
cp saves/glass.json "$tmp/kept-scene.json"
before=$(md5sum < "$tmp/kept-scene.json")
run keep1 "$tmp/kept-scene.json" 30 RAY_TEST_CONFIG="$tmp/keep" RAY_TEST_PASTE='{"type": "sphere", "name": "kept ball", "position": [0, 3, 0]}'
n=$(grep -o "pasted .*; [0-9]* objects" "$tmp/keep1.log" | grep -o "[0-9]* objects" | grep -o "[0-9]*" | head -1)
run keep2 "$tmp/kept-scene.json" 20 RAY_TEST_CONFIG="$tmp/keep" RAY_TEST_RECOVER=1
if [ -n "$n" ] && ls "$tmp/keep/ray/recover/"kept-scene-*.kept.json > /dev/null 2>&1 && grep -q "test: recover: $((n - 1)) objects, edits were kept" "$tmp/keep2.log" && grep -q "test: recover: recovered: $n objects, unsaved edits true, the file edited is $tmp/kept-scene.json" "$tmp/keep2.log" && [ "$before" = "$(md5sum < "$tmp/kept-scene.json")" ]; then pass "unsaved edits are kept as the window closes, and recovered ($n objects)"; else fail "unsaved edits kept: $(grep 'test: recover' "$tmp/keep2.log" | cut -c1-150 | tr '\n' ' ')"; fi
# (and while the scene is open: once the edits have gone long enough without)
prefs "$tmp/keeptimer"
run keep5 "$tmp/kept-scene.json" 60 RAY_TEST_CONFIG="$tmp/keeptimer" RAY_TEST_KEEP_EVERY=0.3 RAY_TEST_PASTE='{"type": "sphere", "position": [0, 3, 0]}'
if grep -q "test: recover: edits kept [0-9.]* s after the last time" "$tmp/keep5.log" && ls "$tmp/keeptimer/ray/recover/"kept-scene-*.json > /dev/null 2>&1; then pass "unsaved edits are kept while the scene is open"; else fail "unsaved edits were not kept while the scene was open"; fi
# recovered, then what was kept discarded, and the window closed: the edits
# were the document's and are kept again, not lost with the copy
prefs "$tmp/keep-discard"
cp saves/glass.json "$tmp/kept-two.json"
run kd1 "$tmp/kept-two.json" 30 RAY_TEST_CONFIG="$tmp/keep-discard" RAY_TEST_PASTE='{"type": "sphere", "position": [0, 3, 0]}'
run kd2 "$tmp/kept-two.json" 30 RAY_TEST_CONFIG="$tmp/keep-discard" RAY_TEST_RECOVER=discard
run kd3 "$tmp/kept-two.json" 20 RAY_TEST_CONFIG="$tmp/keep-discard" RAY_TEST_RECOVER=1
if grep -q "test: recover: recovered: $n objects, unsaved edits true" "$tmp/kd2.log" && grep -q "test: recover: recovered: $n objects, unsaved edits true" "$tmp/kd3.log"; then pass "recovered edits outlast their copy being discarded"; else fail "recovered then discarded: $(grep 'test: recover' "$tmp/kd2.log" "$tmp/kd3.log" | cut -c1-140 | tr '\n' ' ')"; fi
# another scene opened over unsaved edits (as the control socket's open
# does, asking no one): they are kept, and offered when the scene is opened
# again
prefs "$tmp/keep-open"
cp saves/glass.json "$tmp/kept-three.json"
run ko1 "$tmp/kept-three.json" 40 RAY_TEST_CONFIG="$tmp/keep-open" RAY_TEST_PASTE='{"type": "sphere", "position": [0, 3, 0]}' RAY_TEST_OPEN_AT="26:$PWD/saves/cornell.json"
run ko2 "$tmp/kept-three.json" 20 RAY_TEST_CONFIG="$tmp/keep-open" RAY_TEST_RECOVER=1
if grep -q "test: open: opened .*cornell.json" "$tmp/ko1.log" && grep -q "test: recover: recovered: $n objects, unsaved edits true" "$tmp/ko2.log"; then pass "another scene opened over unsaved edits keeps them"; else fail "opened over unsaved edits: $(grep 'test: open' "$tmp/ko1.log" | cut -c1-100) $(grep 'test: recover' "$tmp/ko2.log" | cut -c1-140 | tr '\n' ' ')"; fi
# (the second run closed with the recovered edits unsaved: kept again; a
# run that saves leaves nothing to offer)
run keep3 "$tmp/kept-scene.json" 30 RAY_TEST_CONFIG="$tmp/keep" RAY_TEST_SAVE=10
run keep4 "$tmp/kept-scene.json" 20 RAY_TEST_CONFIG="$tmp/keep" RAY_TEST_RECOVER=1
if grep -q "test: recover: .* objects, nothing was kept" "$tmp/keep4.log" && [ -z "$(ls "$tmp/keep/ray/recover/" 2> /dev/null)" ]; then pass "a saved scene has nothing kept"; else fail "after a save: $(grep 'test: recover' "$tmp/keep4.log" | cut -c1-120 | tr '\n' ' ') left: $(ls "$tmp/keep/ray/recover/" 2> /dev/null | tr '\n' ' ')"; fi

# another scene opened in a large view: its first frame is drawn with
# 600,000 pixels at most (not at the size the scene before moved at, nor
# whole), and the view whole follows
prefs "$tmp/first"
run first-frame saves/cornell.json 130 RAY_TEST_CONFIG="$tmp/first" RAY_PASS_LOG=1 RAY_TEST_OPEN_AT=60:saves/glass.json RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
px=$(awk '/test: open: opened/ { o = 1 } o && /^pass:/ && /moving/ { split($4, a, "x"); print a[1] * a[2]; exit }' "$tmp/first-frame.log")
whole=$(awk '/test: open: opened/ { o = 1 } o && /^pass:/ && !/moving/ { split($4, a, "x"); w = a[1] * a[2] } END { print w + 0 }' "$tmp/first-frame.log")
if [ -n "$px" ] && [ "$px" -le 600000 ] && [ "$px" -ge 150000 ] && [ "$whole" -ge 1500000 ]; then pass "a scene opened in a large view: its first frame has $px pixels, the view whole $whole"; else fail "a scene opened: its first frame has ${px:-no} pixels (the view whole $whole): $(grep -m1 'test: open' "$tmp/first-frame.log")"; fi

# a moving view's bounces: a scene set to 8 (cornell) is traced with 4 while
# a key is held and with all 8 once it is still; with motion_bounces 0, with
# all 8 while it moves too (what each pass was traced with: the pass log)
bounces() { awk -v want="$2" '/^pass:/ && (want == "moving") == ($0 ~ /moving/) { match($0, /[0-9]+ bounces/); c[substr($0, RSTART, RLENGTH)]++ } END { for (b in c) printf "%s%s", (n++ ? " " : ""), b; }' "$1"; }
prefs "$tmp/bounces"
run bounces saves/cornell.json 130 RAY_TEST_CONFIG="$tmp/bounces" RAY_PASS_LOG=1 RAY_TEST_HOLD=d:20-60
python3 -c "
import json
v = json.load(open('saves/cornell.json')); v['render']['motion_bounces'] = 0
json.dump(v, open('$tmp/all-bounces.json', 'w'))"
prefs "$tmp/bounces-all"
run bounces-all "$tmp/all-bounces.json" 130 RAY_TEST_CONFIG="$tmp/bounces-all" RAY_PASS_LOG=1 RAY_TEST_HOLD=d:20-60
if [ "$(bounces "$tmp/bounces.log" moving)" = "4 bounces" ] && [ "$(bounces "$tmp/bounces.log" still)" = "8 bounces" ] && [ "$(bounces "$tmp/bounces-all.log" moving)" = "8 bounces" ]; then pass "a moving view is traced with 4 of the 8 bounces set, a still one with all (and a moving one too with motion_bounces 0)"; else fail "a moving view's bounces: moving '$(bounces "$tmp/bounces.log" moving)', still '$(bounces "$tmp/bounces.log" still)', with motion_bounces 0 '$(bounces "$tmp/bounces-all.log" moving)'"; fi

# a fractal flame's seed dragged with the pointer (its own events, as egui
# sees a drag): a quick draft of the flame while the button is down, the
# flame in full once it is let go, the seed where the drag left it
printf '{ "objects": [{ "type": "flame", "name": "flame", "preset": "random", "seed": 3, "points": 2, "resolution": 64, "position": [0, 2, 0] }] }\n' > "$tmp/one-flame.json"
prefs "$tmp/slide"
run slide "$tmp/one-flame.json" 90 RAY_TEST_CONFIG="$tmp/slide" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60
if grep -q "test: slide frame 28: seed = 3, flame drafts 0, the pointer at work false" "$tmp/slide.log" && grep -q "test: slide frame 55: seed = 8, flame drafts 1, the pointer at work true" "$tmp/slide.log" && grep -q "test: slide frame 75: seed = 8, flame drafts 0, the pointer at work false" "$tmp/slide.log"; then pass "a flame's seed dragged: a draft while the button is down, in full when let go"; else fail "a flame's seed dragged: $(grep 'test: slide' "$tmp/slide.log" | tr '\n' ';')"; fi
# (and the flames scene's own, a tenth of a second to draw in full: the
# window does not stand still for it when the drag is let go, the flame is
# drawn in full on a thread while its draft shows)
prefs "$tmp/slide-go"
run slide-go saves/flames.json 100 RAY_TEST_CONFIG="$tmp/slide-go" RAY_TEST_SELECT=1 RAY_TEST_SLIDE=seed,60 RAY_PACE=52-80
longest=$(grep "test: pace frames" "$tmp/slide-go.log" | sed -E 's/.*between them [0-9.]+ \/ [0-9.]+ \/ [0-9.]+ \/ ([0-9.]+) ms.*/\1/')
if grep -q "test: slide frame 55: .*flame drafts 1, the pointer at work true" "$tmp/slide-go.log" && grep -q "test: slide frame 75: .*flame drafts 0, the pointer at work false" "$tmp/slide-go.log" && [ -n "$longest" ] && awk -v v="$longest" 'BEGIN { exit !(v < 70) }'; then pass "a flame let go is drawn in full without the window standing still (its longest frame around the release: $longest ms)"; else fail "a flame let go: the longest frame around the release ${longest:-?} ms; $(grep 'test: slide' "$tmp/slide-go.log" | tr '\n' ';')"; fi
# (and in a scene that changes with every frame, an emitter running beside
# the flame: the flame let go still comes in full; the scene compiled anew
# each frame meanwhile kept it a draft for good in a first version)
printf '{ "objects": [{ "type": "flame", "name": "flame", "preset": "random", "seed": 3, "points": 2, "resolution": 64, "position": [0, 2, 0] }, { "type": "plane" }, { "type": "emitter", "position": [2, 0.5, 0], "rate": 6, "lifespan": 1, "physics": false, "max": 20, "emit": { "type": "sphere", "radius": 0.08 } }] }\n' > "$tmp/flame-jet.json"
prefs "$tmp/slide-jet"
run slide-jet "$tmp/flame-jet.json" 90 RAY_TEST_CONFIG="$tmp/slide-jet" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60
if grep -q "test: slide frame 55: seed = 8, flame drafts 1, the pointer at work true" "$tmp/slide-jet.log" && grep -q "test: slide frame 75: seed = 8, flame drafts 0, the pointer at work false" "$tmp/slide-jet.log"; then pass "a flame let go beside a running emitter comes in full too"; else fail "a flame let go beside a running emitter: $(grep 'test: slide' "$tmp/slide-jet.log" | tr '\n' ';')"; fi
# (and the button pressed again within the time the flame takes, on the
# view this time, and held: the flame comes in full all the same. What the
# thread had drawn was taken up only with the pointer idle in a first
# version, and the draft stayed until the button came up)
prefs "$tmp/slide-hold"
run slide-hold saves/flames.json 115 RAY_TEST_CONFIG="$tmp/slide-hold" RAY_TEST_SELECT=1 RAY_TEST_SLIDE=seed,60 RAY_TEST_HOLD=lmb:62-110
if grep -q "test: slide frame 55: .*flame drafts 1, the pointer at work true" "$tmp/slide-hold.log" && grep -q "test: slide frame 75: .*flame drafts 0, the pointer at work true" "$tmp/slide-hold.log"; then pass "a flame let go comes in full with the button held on the view meanwhile"; else fail "a flame let go, the button then held on the view: $(grep 'test: slide' "$tmp/slide-hold.log" | tr '\n' ';')"; fi
# (and a flame that takes over a second, dragged again straight after it is
# let go, while it is being drawn in full: the window does not wait for that
# flame, which is given up there and then, and the flame as the second drag
# left it is there in full a flame's time later. Drawn on the threads the
# drafts are drawn on, the second drag stood still for a second and a half;
# played out instead of given up (it then says so after 1.4 s, not 0.1), it
# kept the one wanted waiting: in full at frames 245 and 257, for 181 to 185)
printf '{ "objects": [{ "type": "flame", "name": "flame", "preset": "random", "seed": 3, "points": 300, "resolution": 160, "position": [0, 2, 0] }, { "type": "plane" }] }\n' > "$tmp/flame-big.json"
prefs "$tmp/slide-again"
run slide-again "$tmp/flame-big.json" 240 RAY_TEST_CONFIG="$tmp/slide-again" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60,again RAY_PACE=61-100
longest=$(grep "test: pace frames" "$tmp/slide-again.log" | sed -E 's/.*between them [0-9.]+ \/ [0-9.]+ \/ [0-9.]+ \/ ([0-9.]+) ms.*/\1/')
full=$(grep "test: flame drafts 1 -> 0 at frame" "$tmp/slide-again.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
# (the last one given up: the one begun as the first drag was let go. The
# viewer starts with this flame as a draft too, and the first drag gives up
# the flame as it was at the start, over a second in)
gone=$(grep "test: a flame being drawn in full given up after" "$tmp/slide-again.log" | tail -1 | sed -E 's/.*after ([0-9]+) ms.*/\1/')
if grep -q "test: slide frame 55: seed = 8, flame drafts 1, the pointer at work true" "$tmp/slide-again.log" && grep -q "test: slide frame 75: seed = 10, flame drafts 1, the pointer at work true" "$tmp/slide-again.log" && [ -n "$longest" ] && awk -v v="$longest" 'BEGIN { exit !(v < 400) }' && [ -n "$gone" ] && [ "$gone" -lt 700 ] && [ -n "$full" ]; then pass "a flame dragged again while it is being drawn in full: the window does not wait for it (its longest frame: $longest ms), it is given up $gone ms in, and the flame as it was left is in full at frame $full"; else fail "a flame dragged again while it is being drawn in full: the longest frame ${longest:-?} ms, given up ${gone:-never} ms in, in full at frame ${full:-never}; $(grep 'test: slide' "$tmp/slide-again.log" | tr '\n' ';')"; fi
# (and a scene of flames opened over another: its flames show as quick
# drafts first and are drawn in full on the thread, the window going on
# meanwhile. Drawn in full as it was opened, the flames scene's five kept
# the window standing for 591 ms)
prefs "$tmp/open-flames"
run open-flames saves/cornell.json 110 RAY_TEST_CONFIG="$tmp/open-flames" RAY_TEST_OPEN_AT=30:saves/flames.json RAY_PACE=25-60
longest=$(grep "test: pace frames" "$tmp/open-flames.log" | sed -E 's/.*between them [0-9.]+ \/ [0-9.]+ \/ [0-9.]+ \/ ([0-9.]+) ms.*/\1/')
full=$(grep "test: flame drafts 5 -> 0 at frame" "$tmp/open-flames.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
if grep -q "test: open: opened saves/flames.json (flame drafts 5)" "$tmp/open-flames.log" && [ -n "$longest" ] && awk -v v="$longest" 'BEGIN { exit !(v < 300) }' && [ -n "$full" ] && [ "$full" -lt 95 ]; then pass "a scene of flames opens with drafts, the window going on (its longest frame: $longest ms), and is in full at frame $full"; else fail "a scene of flames opened: the longest frame ${longest:-?} ms, in full at frame ${full:-never}; $(grep 'test: open\|test: flame drafts' "$tmp/open-flames.log" | tr '\n' ';')"; fi
# (and with a flame among them that cannot be drawn, listed before the
# others and after them: the same. Told of the one that failed at once, the
# window drew the others itself, beside the thread at them: 972 ms)
for where in first last; do
  python3 - "$tmp/flames-broken-$where.json" $where <<'PY'
import json, sys
v = json.load(open("saves/flames.json"))
bad = {"type": "flame", "name": "broken", "preset": "no such preset", "position": [0, 9, 0]}
v["objects"].insert(0 if sys.argv[2] == "first" else len(v["objects"]), bad)
json.dump(v, open(sys.argv[1], "w"))
PY
  run open-broken-$where saves/cornell.json 110 RAY_TEST_CONFIG="$tmp/open-flames" RAY_TEST_OPEN_AT="30:$tmp/flames-broken-$where.json" RAY_PACE=25-60
  longest=$(grep "test: pace frames" "$tmp/open-broken-$where.log" | sed -E 's/.*between them [0-9.]+ \/ [0-9.]+ \/ [0-9.]+ \/ ([0-9.]+) ms.*/\1/')
  full=$(grep "test: flame drafts 5 -> 0 at frame" "$tmp/open-broken-$where.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
  if grep -q "test: open: opened .*flames-broken-$where.json (flame drafts 5)" "$tmp/open-broken-$where.log" && [ -n "$longest" ] && awk -v v="$longest" 'BEGIN { exit !(v < 300) }' && [ -n "$full" ] && [ "$full" -lt 95 ]; then pass "and with a flame that cannot be drawn listed $where (the longest frame: $longest ms, the others in full at frame $full)"; else fail "a scene of flames opened, one that cannot be drawn listed $where: the longest frame ${longest:-?} ms, in full at frame ${full:-never}; $(grep 'test: open\|test: flame drafts' "$tmp/open-broken-$where.log" | tr '\n' ';')"; fi
done
# (and the viewer started with a flame that takes longer than the window:
# the window opens with its draft and the flame comes when it is done. It
# was waited for, the window up and empty: 0.9 s for this one)
run start-flame "$tmp/flame-big.json" 150 RAY_TEST_CONFIG="$tmp/slide-again" RAY_TEST_DRAFTS=1
first=$(grep "ray: first frame shown" "$tmp/start-flame.log" | sed -E 's/.*shown ([0-9]+) ms.*/\1/')
draft=$(grep "test: flame drafts 0 -> 1 at frame" "$tmp/start-flame.log" | sed -E 's/.*, ([0-9]+) ms after start/\1/')
whole=$(grep "test: flame drafts 1 -> 0 at frame" "$tmp/start-flame.log" | sed -E 's/.*, ([0-9]+) ms after start/\1/')
if [ -n "$first" ] && [ -n "$draft" ] && [ -n "$whole" ] && [ "$first" -lt "$whole" ] && [ $((whole - first)) -gt 200 ]; then pass "the viewer starts with a draft of a flame that takes longer than its window (the first frame $first ms after start, the flame in full at $whole)"; else fail "the viewer started with a large flame: the first frame ${first:-?} ms after start, a draft at ${draft:-never}, in full at ${whole:-never}"; fi
# (and a flame that comes with nothing dragged, pasted: a draft too, drawn
# in full aside. The window drew it itself and stood still: 1.8 s for this
# one)
run paste-flame saves/cornell.json 160 RAY_TEST_CONFIG="$tmp/slide-again" RAY_TEST_DRAFTS=1 RAY_PACE=15-60 RAY_TEST_PASTE='{"type": "flame", "preset": "seahorse", "points": 300, "resolution": 160, "position": [0, 1, 0]}'
longest=$(grep "test: pace frames" "$tmp/paste-flame.log" | sed -E 's/.*between them [0-9.]+ \/ [0-9.]+ \/ [0-9.]+ \/ ([0-9.]+) ms.*/\1/')
full=$(grep "test: flame drafts 1 -> 0 at frame" "$tmp/paste-flame.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
if grep -q "test: paste: pasted flame" "$tmp/paste-flame.log" && grep -q "test: flame drafts 0 -> 1 at frame" "$tmp/paste-flame.log" && [ -n "$longest" ] && awk -v v="$longest" 'BEGIN { exit !(v < 300) }' && [ -n "$full" ]; then pass "a flame pasted shows as a draft, the window going on (its longest frame: $longest ms), and is in full at frame $full"; else fail "a flame pasted: the longest frame ${longest:-?} ms, in full at frame ${full:-never}; $(grep 'test: paste\|test: flame drafts' "$tmp/paste-flame.log" | tr '\n' ';')"; fi
# (and with the preference off, in full at every step)
prefs "$tmp/slide-full" ', "draft_flames": false'
run slide-full "$tmp/one-flame.json" 90 RAY_TEST_CONFIG="$tmp/slide-full" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60
if grep -q "test: slide frame 55: seed = 8, flame drafts 0, the pointer at work true" "$tmp/slide-full.log"; then pass "with draft flames off, the dragged flame is in full at every step"; else fail "draft flames off: $(grep 'test: slide' "$tmp/slide-full.log" | tr '\n' ';')"; fi

# an emitter asked for 120 small solid copies a second, four times what the
# inspector's rate goes to: the window keeps its rate. (Two were born in one
# step, in the same place and so in one another, and flew on as one, every
# point of each touching the other: at a hundred copies a frame took half a
# second, and 30 frames 17 s. A solid copy now waits for the last to leave
# the nozzle, and a frame's physics takes 10 ms at most)
printf '{ "objects": [{ "type": "plane" }, { "type": "emitter", "rate": 120, "lifespan": 0, "physics": true, "max": 1200, "position": [0, 1, 0], "speed": 4, "spread": 40, "emit": { "type": "sphere", "radius": 0.03 } }] }\n' > "$tmp/emit-solid.json"
prefs "$tmp/emit-solid"
run emit-solid "$tmp/emit-solid.json" 300 RAY_TEST_CONFIG="$tmp/emit-solid" RAY_PACE=20-290 RAY_TEST_TIMEOUT=60
longest=$(grep "test: pace frames" "$tmp/emit-solid.log" | sed -E 's/.*between them [0-9.]+ \/ [0-9.]+ \/ [0-9.]+ \/ ([0-9.]+) ms.*/\1/')
moving=$(grep -E "^test: frame [0-9]+ at" "$tmp/emit-solid.log" | tail -1 | sed -E 's/.*bodies ([0-9]+).*/\1/')
if [ -n "$longest" ] && awk -v v="$longest" 'BEGIN { exit !(v < 100) }' && [ -n "$moving" ] && [ "$moving" -gt 150 ]; then pass "120 solid copies a second from an emitter: the window keeps its rate (its longest frame: $longest ms, $moving copies in motion at the end)"; else fail "120 solid copies a second from an emitter: the longest frame ${longest:-none: it did not get through 300 frames in a minute} ms, ${moving:-?} copies in motion"; fi

# game mode entered beside the sunbeams scene's Menger sponge, nothing held:
# the walker drops onto the sponge and stands, and the view stands still and
# gathers samples at full size. (Pushed out of the fractal's estimated
# surface by a few nanometres more or less at every step, its eye never
# held still: every frame a moving one, at a fifth of the view, for good)
python3 - "$tmp/sunbeams-sponge.json" <<'PY'
import json, sys
v = json.load(open("saves/sunbeams.json"))
v["camera"] = {"position": [-0.47953152402492094, 3.965069025767366, -9.466911602448818], "yaw": 37.087, "pitch": 11.036, "fov": 70, "speed": 3}
json.dump(v, open(sys.argv[1], "w"))
PY
prefs "$tmp/stand"
run stand "$tmp/sunbeams-sponge.json" 300 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_GAME=1 RAY_TEST_TIMEOUT=120
gathered=$(grep -E "^test: frame 300 at" "$tmp/stand.log" | sed -E 's/.*samples ([0-9]+).*/\1/')
if [ -n "$gathered" ] && [ "$gathered" -ge 2 ]; then pass "game mode, standing on a fractal with nothing held: the view stands still ($gathered samples gathered by frame 300)"; else fail "game mode, standing on a fractal: ${gathered:-no} samples at frame 300 (1: the view never stood still)"; fi
# (and on a fractal whose distance is rougher, a kalibox, where it trembled
# by eight thousandths of its height: after a walk and two seconds of
# shrinking, with nothing held again, it rests. A step too small to move it
# was not enough there: 504 moving passes of 504)
printf '{ "camera": { "position": [0.05, 2.5, 0.03], "yaw": 37, "pitch": -40, "fov": 70 }, "objects": [{ "type": "kalibox" }, { "type": "plane", "offset": -3.0 }] }\n' > "$tmp/kalibox.json"
run stand2 "$tmp/kalibox.json" 500 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_GAME=1 RAY_TEST_HOLD=w:30-50,f:120-240 RAY_TEST_TIMEOUT=120
gathered=$(grep -E "^test: frame 500 at" "$tmp/stand2.log" | sed -E 's/.*samples ([0-9]+).*/\1/')
if [ -n "$gathered" ] && [ "$gathered" -ge 2 ]; then pass "and on a kalibox, after a walk and shrinking: at rest ($gathered samples gathered by frame 500)"; else fail "game mode on a kalibox after a walk and shrinking: ${gathered:-no} samples at frame 500 (1: the view never stood still)"; fi

# an object shown alone can be picked up and carried like any other: it is
# the object picked, not the one that has its place in the whole scene (it
# could not be picked up at all, or another object was)
printf '{ "camera": { "position": [0, 1, 4], "look_at": [0, 0.5, 0], "fov": 50 }, "objects": [{ "type": "plane", "name": "ground" }, { "type": "box", "name": "crate", "size": [0.5, 0.5, 0.5], "position": [2.5, 0.25, 0] }, { "type": "sphere", "name": "ball", "radius": 0.5, "position": [0, 0.5, 0] }] }\n' > "$tmp/carry.json"
run carry "$tmp/carry.json" 60 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_SELECT=2 RAY_TEST_CARRY=1
run carry-alone "$tmp/carry.json" 60 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_SELECT=2 RAY_TEST_ISOLATE=12 RAY_TEST_CARRY=1
want="test: carry: object 2 was picked, the body in hand is object 2's"
if grep -q "$want" "$tmp/carry.log" && grep -q "$want" "$tmp/carry-alone.log"; then pass "an object is picked up and carried, shown alone too"; else fail "carrying an object: among the others '$(grep 'test: carry' "$tmp/carry.log" | head -1)', shown alone '$(grep 'test: carry' "$tmp/carry-alone.log" | head -1)'"; fi

# a scene file dropped on the window is opened (handed to the window by the
# test: whether a desktop hands dropped files over is the desktop's)
run dropfile saves/cornell.json 50 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_DROPFILE="20:$PWD/saves/glass.json"
if grep -q "dropped on the window: the scene is .*saves/glass.json" "$tmp/dropfile.log"; then pass "a scene file dropped on the window is opened"; else fail "a file dropped on the window: $(grep 'dropped on the window' "$tmp/dropfile.log" | cut -c1-200)"; fi

# an option of the headless render given without --out opens no viewer: it is
# refused. (`ray scene.json --drop 1` opened a window on the desktop. Run
# here in an empty environment, which has no display to reach whatever the
# program does)
said=$(env -i PATH="$PATH" HOME="$HOME" timeout 20 "${RAY_BIN:-./target/release/ray}" saves/cornell.json --drop 1 2>&1)
code=$?
if [ $code = 1 ] && echo "$said" | grep -q -- "--drop is an option of the headless render and needs --out"; then pass "a headless option without --out is refused, and opens no viewer"; else fail "ray scene.json --drop 1 without --out: exit $code, said: $(echo "$said" | tail -1 | cut -c1-160)"; fi

# the interface worked by keys, typing and clicks (RAY_TEST_INPUT):
# input NAME SCENE FRAMES STEPS, then said NAME STEP WHAT: after that step
# things stood so
input() { run "in-$1" "$2" "$3" RAY_TEST_INPUT="$4" ${5:+RAY_TEST_CONFIG="$5"}; }
said() { if grep -F "test: after $2:" "$tmp/in-$1.log" | tail -1 | grep -qE "$3"; then pass "$4"; else fail "$4: $(grep -F "test: after $2:" "$tmp/in-$1.log" | tail -1 | cut -c1-260)"; fi; }
input start - 80 "20:ArrowRight;40:Escape"
said start ArrowRight "scene showcase.json.*browser in saves" "with no scene named the scene browser opens"
said start Escape "browser closed" "Esc closes it over the first scene"
input search saves/cornell.json 180 "20:Ctrl+O;35:Enter;50:=zzzz;70:Enter;85:Ctrl+A;95:=chess;115:Enter"
if [ "$(grep -F "test: after Enter:" "$tmp/in-search.log" | head -2 | grep -c "scene cornell.json.*browser in saves")" = 2 ]; then pass "Enter in a search not typed, or that finds nothing, opens nothing"; else fail "Enter in an empty search: $(grep -F 'after Enter' "$tmp/in-search.log" | head -2 | cut -c1-200)"; fi
said search Enter "scene glass.json.*browser closed" "words typed in the browser find a scene, and Enter opens it"
input arrows saves/cornell.json 120 "20:Ctrl+O;40:ArrowDown;60:@bonsai.json;80:@@clouds.json"
said arrows ArrowDown "scene cornell.json.*browser in saves on '[^']*.json'" "the browser takes the arrow keys"
if grep -F "after ArrowDown" "$tmp/in-arrows.log" | grep -q "on 'cornell.json'"; then fail "the arrow down picked no other scene"; else pass "the arrow down picks another scene"; fi
said arrows @bonsai.json "scene cornell.json.*on 'bonsai.json'" "a click picks a scene"
said arrows @@clouds.json "scene clouds.json.*browser closed" "a double click opens it"
# `ray` typed in a folder without scenes: those of the checkout it was built
# in, or where that is gone a new one (it ended with "No such file")
mkdir -p "$tmp/elsewhere"
printf '#!/usr/bin/env bash\ncd "%s" && exec "%s" "$@"\n' "$tmp/elsewhere" "$(realpath "${RAY_BIN:-./target/release/ray}")" > "$tmp/ray-elsewhere"
chmod +x "$tmp/ray-elsewhere"
RAY_BIN="$tmp/ray-elsewhere" input elsewhere - 45 "20:ArrowRight"
said elsewhere ArrowRight "scene (showcase.json.*browser in saves|untitled.json, 1 objects)" "ray typed in another folder opens"
# undo: a step is one thing done and is called what it did; the looks are
# steps too, and undone to what the file has nothing is unsaved
input undo saves/cornell.json 190 "20:Ctrl+K;35:=add box;50:Enter;75:@Noir;95:Ctrl+Z;115:Ctrl+Z;135:Ctrl+Shift+Z;155:PageDown;170:PageUp"
if [ "$(grep -oE "test: (undone|redone): .*" "$tmp/in-undo.log" | tr '\n' ';')" = "test: undone: the noir look;test: undone: add box;test: redone: add box;" ]; then pass "undo and redo say what they took back"; else fail "undo and redo say what they took back: $(grep -E 'test: (undone|redone)' "$tmp/in-undo.log" | tr '\n' ';')"; fi
said undo Ctrl+Z "9 objects.*look Scene's own.*unsaved false" "undone to what the file has, nothing is unsaved"
# a slider's drag with the handles: one step, whatever it passed through
run in-drag saves/cornell.json 120 RAY_TEST_SELECT=7 RAY_TEST_DRAG=move,1,0,-120 RAY_TEST_INPUT="80:Ctrl+Z;100:Ctrl+Z"
if [ "$(grep -c "test: undone: move " "$tmp/in-drag.log")" = 1 ]; then pass "a handle's drag is one undo step"; else fail "a handle's drag is one undo step: $(grep 'test: undone' "$tmp/in-drag.log" | tr '\n' ';')"; fi
# a look put on and never saved: after Recover the scene's own is under it
prefs "$tmp/look-kept"
printf '{ "objects": [{ "type": "sphere" }, { "type": "plane", "offset": -1 }], "render": { "exposure": 1.3, "warmth": 0.1 } }\n' > "$tmp/look-kept.json"
input lookkept "$tmp/look-kept.json" 80 "20:Ctrl+K;35:=add box;50:Enter;65:@Noir" "$tmp/look-kept"
run in-lookback "$tmp/look-kept.json" 100 RAY_TEST_CONFIG="$tmp/look-kept" RAY_TEST_RECOVER=1 RAY_TEST_INPUT="30:F4;50:@Scene's own;70:Ctrl+S"
said lookback F4 "3 objects.*look Noir.*unsaved true" "a look not saved is recovered with the edits"
if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); r=d["render"]; sys.exit(len(d["objects"])!=3 or abs(r["exposure"]-1.3)>1e-3 or abs(r["warmth"]-.1)>1e-3 or r["saturation"]!=1)' "$tmp/look-kept.json"; then pass "and the scene's own picture is still under it"; else fail "and the scene's own picture is still under it: $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("render"))' "$tmp/look-kept.json" | cut -c1-200)"; fi
# the panels keep their width whatever is selected (an emitter, a part with a
# material of its own, the environment), so the view keeps its size
input widths saves/night.json 140 "20:Escape;35:PageDown;50:PageDown;65:PageDown;80:PageDown;95:PageDown;110:PageDown"
run in-width-part saves/vehicles.json 45 RAY_TEST_SELECT=1/2 RAY_TEST_INPUT="20:ArrowUp"
views=$(grep -ho "view [0-9]*x[0-9]*" "$tmp/in-widths.log" "$tmp/in-width-part.log" | sort | uniq -c)
if [ "$(echo "$views" | wc -l)" = 1 ] && [ "$(echo "$views" | awk '{print $1}')" -ge 7 ]; then pass "the view keeps its size whatever is selected"; else fail "the view keeps its size whatever is selected: $(echo $views)"; fi
# the object list by keys, from its end: the last but one is deleted
input next saves/cornell.json 100 "20:PageUp;35:PageUp;50:Delete;70:Ctrl+Z"
if grep -q "test: undone: delete glass ball" "$tmp/in-next.log"; then pass "Page Up and Page Down go through the object list"; else fail "Page Up and Page Down go through the object list: $(grep -E 'test: (undone|after Delete)' "$tmp/in-next.log" | cut -c1-160 | tr '\n' ' ')"; fi
# and by name in the palette
input byname saves/cornell.json 120 "20:Ctrl+K;35:=select glass;50:Enter;70:Delete;90:Ctrl+Z"
if grep -q "test: undone: delete glass ball" "$tmp/in-byname.log"; then pass "an object is selected by its name in the palette"; else fail "an object is selected by its name in the palette: $(grep -E 'test: (undone|after Delete)' "$tmp/in-byname.log" | cut -c1-160 | tr '\n' ' ')"; fi
# a new scene: from the scene browser; a shape a click away; its first save
# asks for a name (in a folder of its own: where the click missed, Ctrl+S
# would save the scene that is open)
mkdir -p "$tmp/fresh"
printf '{ "objects": [{ "type": "sphere" }, { "type": "box" }, { "type": "cone" }] }\n' > "$tmp/fresh/mine.json"
(cd "$tmp/fresh" && md5sum ./*.json) > "$tmp/fresh.md5"
input new "$tmp/fresh/mine.json" 260 "20:Ctrl+O;40:@New scene;65:@sphere;90:Ctrl+S;115:Escape;135:Ctrl+N;155:Ctrl+N;180:Ctrl+K;195:=recover unsaved;215:Enter"
said new "@New scene" "scene untitled.json, 1 objects.*browser closed.*unsaved false" "a new scene is begun from the scene browser"
said new @sphere "2 objects.*unsaved true" "with the first shapes a click away"
said new Ctrl+S "browser in fresh on 'untitled.json'" "its first save asks for a name"
if grep -F "test: after Ctrl+N:" "$tmp/in-new.log" | head -1 | grep -q "2 objects" && grep -F "test: after Ctrl+N:" "$tmp/in-new.log" | tail -1 | grep -q "1 objects"; then pass "New scene asks twice over unsaved edits"; else fail "New scene asks twice over unsaved edits: $(grep -F 'after Ctrl+N' "$tmp/in-new.log" | cut -c1-120 | tr '\n' ' ')"; fi
said new Enter "scene untitled.json, 2 objects.*unsaved true" "and a new scene left without a name can be recovered"
if (cd "$tmp/fresh" && md5sum --quiet -c "$tmp/fresh.md5" && [ "$(ls)" = mine.json ]) >/dev/null 2>&1; then pass "and no file is written for it unasked"; else fail "and no file is written for it unasked: $(ls "$tmp/fresh" | tr '\n' ' ')"; fi
input esc saves/cornell.json 130 "20:Ctrl+O;40:@bonsai.json;60:Ctrl+K;80:Escape;100:Escape"
said esc Ctrl+K "browser in saves.*palette ''" "the palette opens over the browser"
if grep -F "after Escape" "$tmp/in-esc.log" | head -1 | grep -q "browser in saves.*palette closed"; then pass "Esc in the palette leaves the browser open"; else fail "Esc in the palette over the browser: $(grep -F 'after Escape' "$tmp/in-esc.log" | head -1 | cut -c1-220)"; fi
said esc Escape "browser closed" "the next Esc closes the browser"
# saving over another file: only the one asked about, and never by a search
mkdir -p "$tmp/over"
for f in mine other third; do printf '{ "description": "%s", "objects": [{ "type": "sphere" }] }\n' $f > "$tmp/over/$f.json"; done
(cd "$tmp/over" && md5sum ./*.json) > "$tmp/over.md5"
input over "$tmp/over/mine.json" 220 "20:Ctrl+Shift+S;40:Ctrl+A;50:=other.json;65:Enter;85:@search;100:=third;120:Enter;140:@name;155:Ctrl+A;165:=third.json;185:@go;205:Escape"
said over Ctrl+Shift+S "browser in over on 'mine.json'" "Ctrl+Shift+S opens Save as on the scene's own name"
said over =third "on 'other.json' for 'third', asks about other.json" "a search in Save as leaves the name to replace alone"
said over @go "scene mine.json.*on 'third.json'.*asks about third.json" "another name is asked about anew"
if (cd "$tmp/over" && md5sum --quiet -c "$tmp/over.md5") >/dev/null 2>&1; then pass "nothing was written over in passing"; else fail "Save as wrote over a file not agreed to: $(cd "$tmp/over" && md5sum -c "$tmp/over.md5" 2>&1 | grep -v OK | head -3)"; fi
input fresh "$tmp/over/mine.json" 180 "20:Ctrl+Shift+S;40:Ctrl+A;50:=new;70:@search;85:=other;105:Enter;125:@go"
said fresh Enter "scene mine.json.*browser in over on 'new' for 'other'" "Enter in the search of Save as saves nothing"
said fresh @go "scene new.json.*browser closed" "Save writes the name typed"
if (cd "$tmp/over" && md5sum --quiet -c "$tmp/over.md5" && [ -f new.json ]) >/dev/null 2>&1; then pass "and that file alone"; else fail "Save as after a search: $(ls "$tmp/over" | tr '\n' ' ')"; fi
input palette saves/cornell.json 200 "20:Ctrl+K;35:=add torus;50:Escape;65:Ctrl+K;80:=add box;95:Enter;115:Ctrl+K;130:=normals;145:@Render mode: Normals;165:Ctrl+K;180:ArrowDown"
said palette "=add torus" "9 objects.*palette 'add torus' at 0" "typing goes to the palette"
said palette Escape "9 objects.*palette closed" "Esc closes it and does nothing"
said palette Enter "10 objects.*palette closed" "Enter does the entry that is lit"
said palette "@Render mode: Normals" "mode Normals.*palette closed" "a click does the entry clicked"
said palette ArrowDown "palette '' at 1" "the arrows go through the entries"
# a look saved into the file, and the way back from it in another run
prefs "$tmp/looks"
printf '{ "objects": [{ "type": "sphere" }, { "type": "plane", "offset": -1 }], "render": { "exposure": 1.3, "warmth": 0.1 } }\n' > "$tmp/looked.json"
input looks "$tmp/looked.json" 130 "20:@Vivid;40:@Scene's own;60:@Golden;80:Ctrl+S;100:@Noir" "$tmp/looks"
said looks @Vivid "look Vivid" "a click puts a look on"
said looks "@Scene's own" "look Scene's own" "and the first takes it off"
said looks @Noir "look Noir.*unsaved false" "a look over one that was saved"
input again "$tmp/looked.json" 110 "20:Ctrl+K;40:Escape;50:@Scene's own;70:Ctrl+S" "$tmp/looks"
said again Escape "look Golden" "a look saved is known when the scene is opened again"
if python3 -c 'import json,sys; r=json.load(open(sys.argv[1]))["render"]; sys.exit(abs(r["exposure"]-1.3)>1e-3 or abs(r["warmth"]-.1)>1e-3)' "$tmp/looked.json"; then pass "and the scene's own picture comes back under it"; else fail "the scene's own after a saved look: $(python3 -c 'import json,sys; r=json.load(open(sys.argv[1]))["render"]; print(r["exposure"], r["warmth"])' "$tmp/looked.json")"; fi

if [ $fails -gt 0 ]; then
  echo "gui-check: $fails failed"
  exit 1
fi
echo "gui-check: all passed"

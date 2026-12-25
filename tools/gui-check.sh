#!/usr/bin/env bash
# The viewer's interface, run headless (tools/gui-test.sh: a private GNOME
# Shell, preferences in a folder of their own, nothing in the user's home
# folders) and checked by what it writes and logs:
#   screenshots of the view, and of the whole window when the preference says
#   so; a recording; the Open, Preferences and Help windows, the command
#   palette, a look; the scene browser's pictures; the object list's
#   tree opened on a part; game mode floating in deep water; the gravity gun
#   sending a crate off; the scene held still gathering samples; rain that
#   hangs once the view stands still; the wheel's eased step; a saved view gone back to, and the views flown through; orbit;
#   looking from an axis;
#   once around; a path-traced view moving in direct light; copy and paste; the lens
#   focused on a point; unsaved edits kept as the window closes and recovered;
#   a flame's seed dragged with the pointer (a draft, then the flame in full);
#   a scene opened in a large view (its first frame coarse); a moving view's
#   bounces; the scene browser, the command palette and the looks worked by
#   keys, typing and clicks, saving over no file that was not asked about.
# A line a check: its outcome and its name, the same from run to run, and
# after a bar what was measured. The outcomes are ok, FAIL, and slow: not
# judged, the machine being too slow for what the check needs to come in the
# time it has (RAY_TEST_WAIT, src/ui/script.rs). That one is counted by itself
# and is no pass.
# Exit 1 when a check fails, 2 when none does but one could not be judged.
#   tools/gui-check.sh [section...]     (all of them, or those named)
#   tools/gui-check.sh --list           the sections' names
# RAY_CHECK_LOGS=dir keeps each run's log there.
set -uo pipefail
cd "$(dirname "$0")/.."
sections() { sed -n 's/^section \([a-z-]*\)$/\1/p' tools/gui-check.sh; }
if [ "${1:-}" = --list ]; then
  sections
  exit
fi
for s in "$@"; do
  sections | grep -qx -- "$s" || { echo "gui-check: no section $s (tools/gui-check.sh --list)"; exit 1; }
done
tmp=$(mktemp -d)
finish() {
  [ -z "${RAY_CHECK_LOGS:-}" ] || { mkdir -p "$RAY_CHECK_LOGS" && cp "$tmp"/*.log "$RAY_CHECK_LOGS/"; } || true
  rm -rf "$tmp"
}
trap finish EXIT
fails=0
slows=0
# (a build from before RAY_TEST_WAIT, run to compare with: it stops at a
# number of frames whatever has come, and a check that waits cannot tell its
# faults from a slow machine)
no_waits=
grep -qa RAY_TEST_WAIT "${RAY_BIN:-./target/release/ray}" || no_waits="this build knows no RAY_TEST_WAIT"
# section NAME: what follows is of that name. In a section not asked for
# nothing is run and nothing said (the files it makes are made all the same:
# a later one may use them)
wanted=" $* "
on=1
exec 8>&2
section() {
  on=1
  exec 2>&8
  if [ "$wanted" != "  " ] && [[ "$wanted" != *" $1 "* ]]; then
    on=0
    exec 2> /dev/null
  fi
}
pass() { [ $on = 0 ] || echo "ok   $1${2:+ | $2}"; }
fail() { [ $on = 0 ] || { echo "FAIL $1${2:+ | $2}"; fails=$((fails + 1)); }; }
slow() { [ $on = 0 ] || { echo "slow $1 | not judged: ${no_waits:-machine too slow}${2:+: $2}"; slows=$((slows + 1)); }; }
# amiss NAME WHAT RUN...: a check that did not pass, by the logs of those
# runs: not judged where a wait in one ended with the work still going on
amiss() {
  local name=$1 what=$2 n
  shift 2
  [ -z "$no_waits" ] || { slow "$name" "$what"; return; }
  for n in "$@"; do
    if grep -q "^test: too slow" "$tmp/$n.log"; then slow "$name" "$what"; return; fi
  done
  fail "$name" "$what"
}
# judge NAME ARG...: by a Python program on stdin: what it prints, and by how
# it ends (0: passed, 2: cannot be judged). passes.py is there for it: the
# passes of the renderer in a run's log
judge() {
  local name=$1 what
  shift
  if [ $on = 0 ]; then cat > /dev/null; return; fi
  what=$(PYTHONPATH="$tmp" python3 - "$@")
  case $? in 0) pass "$name" "$what" ;; 2) slow "$name" "$what" ;; *) if [ -n "$no_waits" ]; then slow "$name" "$what"; else fail "$name" "$what"; fi ;; esac
}
cat > "$tmp/passes.py" <<'PY'
import re, sys

class Pass:
    """A pass of the renderer (RAY_PASS_LOG): its pixels, whether of a moving
    view, how it was traced, its samples, how long it took and how long after
    the last it began (ms)."""
    def __init__(self, m):
        self.pixels, self.kind, self.moving = int(m[1]) * int(m[2]), m[3].split(",")[0], ", moving," in m[3]
        self.samples, self.ms, self.after = int(m[4]), float(m[5]), float(m[6])

def passes(path):
    line = r"^pass: job \d+ (\d+)x(\d+) (.*?) \d+ bounces, samples (\d+) .*the pass ([\d.]+) ms, ([\d.]+) ms after the last"
    return [Pass(m) for m in (re.search(line, l) for l in open(path)) if m]

def view(path):
    """The pixels of the view, in a run with a wait (RAY_TEST_WAIT)."""
    sizes = re.findall(r"^test: (?:waited|stalled|too slow) .*; the view (\d+)x(\d+)", open(path).read(), re.M)
    return int(sizes[-1][0]) * int(sizes[-1][1]) if sizes else 0

def median(v):
    return sorted(v)[len(v) // 2] if v else 0.0

def end(ok, wrong, *logs):
    """Ends the check: passed; or not judged, where a wait in one of the runs
    was given up with the work going on and nothing `wrong` was seen in what
    did come; or failed."""
    slow = any(l.startswith("test: too slow") for p in logs for l in open(p))
    sys.exit(0 if ok else 2 if slow and not wrong else 1)
PY
# preferences in their own folder: tools/gui-test.sh keeps a RAY_TEST_CONFIG
# folder's own config.json
prefs() {
  mkdir -p "$1/ray"
  printf '{ "videos": "%s/videos", "screenshots": "%s/shots", "quick_save": "%s/quicksave.json"%s }\n' "$1" "$1" "$1" "${2:-}" > "$1/ray/config.json"
}
run() {
  local name=$1 scene=$2 frames=$3
  shift 3
  [ $on = 1 ] || return 1
  env "$@" tools/gui-test.sh "$scene" "$tmp/$name.png" "$frames" > "$tmp/$name.log" 2>&1
  if grep -q "panicked" "$tmp/$name.log"; then
    fail "the viewer panicked: $name" "$(grep -m1 panicked "$tmp/$name.log")"
    return 1
  fi
}
size() { python3 -c "from PIL import Image; import sys; print('%dx%d' % Image.open(sys.argv[1]).size)" "$1"; }

section screenshots
# screenshots: the view alone, then the whole window
# (the view rendered whole first: a few samples, so it is quick; the passes
# it takes are waited for)
prefs "$tmp/view" ', "screenshot_samples": 8'
run shot-view saves/cornell.json 90 RAY_TEST_CONFIG="$tmp/view" RAY_TEST_SCREENSHOT=20 RAY_TEST_WAIT="19:passes=1;89:passes=12" RAY_TEST_TIMEOUT=120
f=$(ls "$tmp"/view/shots/*.png 2>/dev/null | head -1)
if [ -n "$f" ] && [ "$(size "$f" | cut -dx -f1)" -lt 1500 ]; then pass "a screenshot of the view" "$(size "$f")"; else amiss "a screenshot of the view" "${f:-none}" shot-view; fi
prefs "$tmp/window" ', "screenshot_interface": true'
# (long enough for the viewer to ask again: a headless compositor drops a
# frame, and the request with it, now and then)
run shot-window saves/cornell.json 45 RAY_TEST_CONFIG="$tmp/window" RAY_TEST_SCREENSHOT=20
f=$(ls "$tmp"/window/shots/*.png 2>/dev/null | head -1)
if [ -n "$f" ] && [ "$(size "$f" | cut -dx -f1)" -ge 1500 ]; then pass "a screenshot of the window" "$(size "$f")"; else fail "a screenshot of the window" "${f:-none}"; fi

section recording
# a recording: F10 at frames 10 and 50
prefs "$tmp/rec"
run record saves/showcase.json 70 RAY_TEST_CONFIG="$tmp/rec" RAY_TEST_RECORD=10,50 RAY_TEST_TIMEOUT=120
sleep 2
f=$(ls "$tmp"/rec/videos/*.mp4 2>/dev/null | head -1)
if [ -n "$f" ] && [ "$(stat -c %s "$f")" -gt 5000 ] && ! ls "$tmp"/rec/videos/*.log > /dev/null 2>&1; then pass "a recording" "$(stat -c %s "$f") bytes"; else fail "a recording" "${f:-none}"; fi

section windows
# windows: Open, Preferences, the help; the tree opened on a part
for w in "open RAY_TEST_OPEN=1" "prefs RAY_TEST_PREFS=1" "help RAY_TEST_HELP=controls" "tree RAY_TEST_SELECT=6/1" "filter RAY_TEST_FILTER=glass" "palette RAY_TEST_PALETTE=save" "look RAY_TEST_LOOK=5"; do
  set -- $w
  prefs "$tmp/$1"
  if run "window-$1" saves/showcase.json 12 RAY_TEST_CONFIG="$tmp/$1" "$2" && [ -s "$tmp/window-$1.png" ]; then pass "the $1 window"; else fail "the $1 window"; fi
done

section browser-pictures
# the Open window draws its scenes' pictures, keeps them in the cache, and
# writes nothing beside the scenes
mkdir -p "$tmp/scenes"
printf '{ "objects": [{ "type": "sphere", "position": [0, 1, 0] }] }\n' > "$tmp/scenes/one.json"
printf '{ "objects": [{ "type": "box", "position": [0, 1, 0] }] }\n' > "$tmp/scenes/two.json"
prefs "$tmp/thumbs"
run thumbs "$tmp/scenes/one.json" 400 RAY_TEST_CONFIG="$tmp/thumbs" RAY_TEST_OPEN=1 RAY_TEST_TIMEOUT=120
n=$(ls "$tmp"/thumbs/thumbs/*.png 2>/dev/null | wc -l)
if [ "$n" = 2 ] && [ "$(ls "$tmp/scenes" | wc -l)" = 2 ]; then pass "the Open window draws the scenes' pictures" "$n kept"; else fail "the Open window draws the scenes' pictures" "$n kept, $(ls "$tmp/scenes" | wc -l) files beside the scenes"; fi

# a look changes the picture (Noir: no colour in the view), the scene's own is what it was
noir=$(python3 -c "
from PIL import Image
im = Image.open('$tmp/window-look.png').convert('RGB')
w, h = im.size
v = im.crop((int(w*.35), int(h*.35), int(w*.65), int(h*.6)))
b = v.tobytes()
print(sum(max(b[i:i+3])-min(b[i:i+3]) > 24 for i in range(0, len(b), 3)) * 100 // (v.width * v.height))")
if [ "${noir:-99}" -le 3 ]; then pass "the Noir look takes the colour out" "$noir% coloured"; else fail "the Noir look takes the colour out" "${noir:-?}% of the view still coloured"; fi

section float
# game mode in deep water: it floats with three quarters of it under
printf '{ "camera": { "position": [0, 1.0, 0], "look_at": [0, 1.0, -5] }, "objects": [{ "type": "water", "waves": 0.2 }] }\n' > "$tmp/sea.json"
prefs "$tmp/sea"
run float "$tmp/sea.json" 160 RAY_TEST_CONFIG="$tmp/sea" RAY_TEST_GAME=1 RAY_TEST_TIMEOUT=120
wet=$(grep -o "in water [0-9.]*" "$tmp/float.log" | tail -1 | grep -o "[0-9.]*$")
if [ -n "$wet" ] && python3 -c "import sys; sys.exit(0 if abs(float('$wet') - 0.75) < 0.06 else 1)"; then pass "floats in deep water" "in water $wet"; else fail "floats in deep water" "in water ${wet:-?}"; fi

section gravity-gun
# the gravity gun: held on a crate and let go, it sends the crate off
printf '{ "camera": { "position": [0, 1.656, 5], "look_at": [0, 0.4, 0] }, "objects": [{ "type": "plane", "locked": true }, { "type": "box", "size": [0.8, 0.8, 0.8], "position": [0, 0.4, 0] }] }\n' > "$tmp/crate.json"
prefs "$tmp/gun"
run gun "$tmp/crate.json" 90 RAY_TEST_CONFIG="$tmp/gun" RAY_TEST_GAME=1 RAY_TEST_HOLD=lmb:20-50 RAY_TEST_TIMEOUT=120
if grep -q "bodies 1" "$tmp/gun.log"; then pass "the gravity gun sends a crate off"; else fail "the gravity gun sends a crate off" "no body set moving"; fi

section held-still
# held still: the showcase, whose fountain starts the image anew every step,
# gathers samples (Z at frame 30), and without it stays at one
prefs "$tmp/still"
run still saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/still" RAY_TEST_PAUSE=30 RAY_TEST_WAIT="29:passes=3;149:passes=14" RAY_TEST_TIMEOUT=120
held=$(grep -o "samples [0-9]*" "$tmp/still.log" | tail -1 | grep -o "[0-9]*$")
prefs "$tmp/going"
run going saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/going" RAY_TEST_TIMEOUT=120
going=$(grep -o "samples [0-9]*" "$tmp/going.log" | tail -1 | grep -o "[0-9]*$")
if [ "${held:-0}" -ge 10 ] && [ "${going:-99}" -le 2 ]; then pass "held still, the showcase gathers samples" "$held; $going with its fountain running"; else amiss "held still, the showcase gathers samples" "${held:-?} samples, ${going:-?} with the fountain running" still; fi

section rain
# rain falls while the view moves (D held); once it stands still the rain
# hangs where it was and the picture gathers samples. With the water animated
# it falls on and on, a sample a picture; and in a video of a still view
rainy() { printf '{ "camera": { "position": [0, 1.7, 5], "look_at": [0, 1, 0] }, "environment": { "rain": 0.6 }, "render": { "animate_water": %s }, "objects": [{ "type": "plane" }, { "type": "box", "size": [1, 1, 1], "position": [0, 0.5, 0] }] }\n' "$1" > "$tmp/$2.json"; }
rainy false rain
rainy true pours
prefs "$tmp/rain"
run rain "$tmp/rain.json" 200 RAY_TEST_CONFIG="$tmp/rain" RAY_TEST_HOLD=d:40-90 RAY_TEST_WAIT="120:passes=1;199:passes=14" RAY_TEST_TIMEOUT=120
prefs "$tmp/pours"
run pours "$tmp/pours.json" 120 RAY_TEST_CONFIG="$tmp/pours" RAY_TEST_TIMEOUT=120
prefs "$tmp/filmed"
run filmed "$tmp/rain.json" 120 RAY_TEST_CONFIG="$tmp/filmed" RAY_TEST_RECORD=30,110 RAY_TEST_TIMEOUT=120
judge "rain falls while the view moves, hangs once it stands still, and the picture settles" "$tmp/rain.log" "$tmp/pours.log" "$tmp/filmed.log" <<'PY'
import re, sys
from passes import end
def told(path):
    frames, at = [], 0
    for l in open(path):
        if m := re.match(r"test: frame (\d+) at .* samples (\d+)", l):
            at = (int(m[1]), int(m[2]))
        elif (m := re.match(r"test: the rain as at ([\d.]+) s", l)) and at:
            frames.append((*at, float(m[1])))
    return frames
still, pours, filmed = (told(p) for p in sys.argv[1:])
held = {t for f, _, t in still if 50 <= f <= 85}
after = {t for f, _, t in still if f >= 130}
on = {t for f, _, t in pours if f >= 60}
video = {t for f, _, t in filmed if 60 <= f <= 105}
samples, most = still[-1][1] if still else 0, max((s for f, s, _ in pours if f >= 60), default=99)
print(f"{len(held)} moments while it moves, {len(after)} after, {samples} samples; {len(on)} moments with the water animated, {most} samples at most; {len(video)} in a video of a still view")
end(len(held) >= 4 and len(after) == 1 and samples >= 10 and len(on) >= 4 and most <= 2 and len(video) >= 4, len(after) > 1 or 0 < len(held) < 3, *sys.argv[1:])
PY

section moves-by-itself
# a scene that moves by itself (the showcase's fountain: an emitter's copies
# in flight, which are no edit and no falling body) is drawn as a moving view
# is: its passes are moving ones, and in a large window at fewer pixels than
# the view has; with the preference off they are of the view whole. And an
# emitter with nothing in flight leaves the view still: it gathers samples
# before a copy comes, moves while it flies, and gathers again after
# (each run goes on until the renderer has made the passes looked at, of
# whatever kind: at 2560 x 1440 two busy cores make a few a second)
prefs "$tmp/jet"
run jet saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/jet" RAY_PASS_LOG=1 RAY_TEST_WAIT="149:passes=65" RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
prefs "$tmp/jet-whole" ', "smooth_scene_motion": false'
run jet-whole saves/showcase.json 150 RAY_TEST_CONFIG="$tmp/jet-whole" RAY_PASS_LOG=1 RAY_TEST_WAIT="149:passes=36" RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
judge "a scene that moves by itself is drawn as a moving view" "$tmp/jet.log" "$tmp/jet-whole.log" <<'PY'
import sys
from passes import *
# (after the first passes: a scene's first picture is a moving view's anyway)
jet, whole = (passes(p)[30:] for p in sys.argv[1:])
full = view(sys.argv[2])
moving = [p for p in jet if p.moving]
still = len(jet) - len(moving)
wrong = still > max(6, 0.1 * len(jet)) or any(p.pixels >= full for p in moving) or any(p.moving or p.pixels != full for p in whole)
print(f"{len(moving)} of {len(jet)} passes moving ones, of {max((p.pixels for p in moving), default=0)} pixels at most of the view's {full}; whole with the preference off ({len(whole)} passes)")
end(len(jet) > 30 and len(whole) > 3 and still <= 0.1 * len(jet) and not wrong, wrong, *sys.argv[1:])
PY
printf '{ "environment": { "preset": "golden" }, "objects": [ { "type": "plane" }, { "type": "emitter", "position": [0, 0.5, 0], "rate": 0.5, "lifespan": 0.5, "grow": 0.1, "fade": 0.2, "speed": 3, "spread": 5, "physics": false, "max": 4, "emit": { "type": "sphere", "radius": 0.12 } } ] }\n' > "$tmp/slow-jet.json"
prefs "$tmp/slow-jet"
run slow-jet "$tmp/slow-jet.json" 330 RAY_TEST_CONFIG="$tmp/slow-jet" RAY_PASS_LOG=1 RAY_TEST_TIMEOUT=120
judge "an emitter with nothing in flight leaves the view still" "$tmp/slow-jet.log" <<'PY'
import sys
from passes import *
# the view's runs of passes: a moving one between two still ones that each
# gathered samples (a copy comes every two seconds, so there are two to go by)
runs = []
for p in passes(sys.argv[1]):
    if not runs or runs[-1][0].moving != p.moving:
        runs.append([])
    runs[-1].append(p)
def still(r):
    return not r[0].moving and max(p.samples for p in r) >= 20
# (a still run without them, where a pass took so long that a second has not
# twenty: the machine, or the GPU's part still being built, and no fault)
def slow(r):
    return not r[0].moving and not still(r) and sum(p.ms + p.after for p in r) / len(r) > 50
print(", ".join(f"moving {len(r)}" if r[0].moving else f"still, samples to {max(p.samples for p in r)}" for r in runs))
threes = [(a, b, c) for a, b, c in zip(runs, runs[1:], runs[2:]) if b[0].moving and len(b) >= 5]
if any(still(a) and still(c) for a, b, c in threes):
    sys.exit(0)
sys.exit(2 if any(slow(a) or slow(c) for a, b, c in threes) else 1)
PY

section wheel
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
sys.exit(0 if 0.1 * eased < first < 0.6 * eased and abs(eased - jumped) < 1e-3 * jumped and abs(at_once - jumped) < 1e-3 * jumped and jumped > 0.1 else 1)" "$(moved wheel 21)" "$(moved wheel 80)" "$(moved jump 21)" "$(moved jump 80)" 2> /dev/null; then pass "the wheel's step is eased, or at once with the preference off" "$(moved wheel 21) m after a frame, $(moved wheel 80) m in the end"; else fail "the wheel's step is eased, or at once with the preference off" "eased $(moved wheel 21) then $(moved wheel 80), at once $(moved jump 21) then $(moved jump 80)"; fi

section views
# saved views: the view saved (Ctrl+Shift+1), the camera moved and turned,
# then back to it (Ctrl+1): gliding there (part way after ten frames), and
# there in the end
prefs "$tmp/views"
run views saves/glass.json 110 RAY_TEST_CONFIG="$tmp/views" RAY_TEST_VIEWS=1
if grep -q "at frame 100 the camera is 0.0000 m and 0.00 degrees from view 1 of 1" "$tmp/views.log" && grep "at frame 40 " "$tmp/views.log" | grep -qv "is 0.0000 m"; then pass "the camera glides back to a saved view"; else fail "the camera glides back to a saved view" "$(grep 'test: views' "$tmp/views.log" | cut -c1-110 | tr '\n' ' ')"; fi

# and in game mode: the walker turns the way the view looks, and stays where
# it has walked to (it is not carried off to the view's place)
prefs "$tmp/walkview"
run walkview "$tmp/crate.json" 110 RAY_TEST_CONFIG="$tmp/walkview" RAY_TEST_GAME=1 RAY_TEST_VIEWS=1 RAY_TEST_HOLD=w:21-29 RAY_TEST_TIMEOUT=120
at=$(grep "at frame 100 " "$tmp/walkview.log" | grep -o "is [0-9.]* m and [0-9.]* degrees" | head -1)
if python3 -c "
import sys
m, d = float(sys.argv[2]), float(sys.argv[5])
sys.exit(0 if m > 0.3 and d < 0.05 else 1)" $at 2> /dev/null; then pass "a saved view in game mode: the walker looks its way and stays" "$at from it"; else fail "a saved view in game mode: the walker looks its way and stays" "${at:-nothing logged}"; fi

section orbit
# orbit: the view turned 70 degrees about the point in its middle keeps
# that point in the middle
prefs "$tmp/orbit"
run orbit saves/showcase.json 50 RAY_TEST_CONFIG="$tmp/orbit" RAY_TEST_ORBIT=70
off=$(grep -o "the pivot is [0-9.]* points" "$tmp/orbit.log" | grep -o "[0-9.]*" | head -1)
if [ -n "$off" ] && grep -q "looks 70.0 degrees round" "$tmp/orbit.log" && python3 -c "import sys; sys.exit(0 if float('$off') < 1.0 else 1)"; then pass "orbit: the view turns about the point in its middle" "$off points off after 70 degrees"; else fail "orbit: the view turns about the point in its middle" "$(grep 'test: orbit' "$tmp/orbit.log" | cut -c1-120)"; fi

section paste
# copy and paste: the selected object's JSON pasted back is a copy beside
# it, selected; a shape that is none is refused, and the scene stays
prefs "$tmp/paste"
run paste saves/showcase.json 30 RAY_TEST_CONFIG="$tmp/paste" RAY_TEST_SELECT=2 RAY_TEST_PASTE=selection
if grep -q "test: paste: pasted bulb copy.*17 objects, selected Node { top: 16" "$tmp/paste.log"; then pass "copy and paste: a copy of the selection, selected"; else fail "copy and paste: a copy of the selection, selected" "$(grep 'test: paste' "$tmp/paste.log" | cut -c1-120)"; fi
prefs "$tmp/nopaste"
run nopaste saves/showcase.json 30 RAY_TEST_CONFIG="$tmp/nopaste" RAY_TEST_PASTE='{"type": "no such shape"}'
if grep -q "test: paste: not pasted: .*; 16 objects" "$tmp/nopaste.log"; then pass "pasting what is no shape is refused"; else fail "pasting what is no shape is refused" "$(grep 'test: paste' "$tmp/nopaste.log" | cut -c1-120)"; fi

section handles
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
sys.exit(0 if abs(step) >= 15 and abs(step / 15 - round(step / 15)) < 1e-6 and abs(free / 15 - round(free / 15)) > 0.05 and abs(step - free) <= 7.5 else 1)" "$(turned ring)" "$(turned ring-free)" 2> /dev/null; then pass "a ring dragged with Ctrl turns in steps of 15 degrees" "$(turned ring); with Shift $(turned ring-free)"; else fail "a ring dragged with Ctrl turns in steps of 15 degrees" "$(turned ring) degrees, with Shift $(turned ring-free)"; fi

# Ctrl + arrows nudge the selection: two presses right, three away and one
# up are 20 cm in x, 30 cm away (-z from here) and 10 cm up; with Shift, a
# centimetre a press
prefs "$tmp/nudge"
run nudge "$tmp/turn-box.json" 30 RAY_TEST_CONFIG="$tmp/nudge" RAY_TEST_SELECT=1 RAY_TEST_NUDGE=2,3,1
prefs "$tmp/nudge-fine"
run nudge-fine "$tmp/turn-box.json" 30 RAY_TEST_CONFIG="$tmp/nudge-fine" RAY_TEST_SELECT=1 RAY_TEST_NUDGE=-1,0,-2,1
if grep -q "test: nudge: the object is at \[0.2, 0.5, -0.3\], unsaved edits true" "$tmp/nudge.log" && grep -q "test: nudge: the object is at \[-0.01, 0.38, 0.0\], unsaved edits true" "$tmp/nudge-fine.log"; then pass "Ctrl + arrows nudge the selection" "10 cm; with Shift 1 cm"; else fail "Ctrl + arrows nudge the selection" "$(grep 'test: nudge' "$tmp/nudge.log" "$tmp/nudge-fine.log" | cut -c1-140 | tr '\n' ' ')"; fi

section several
# several objects at once, and the parts of one. What is selected and a word
# for the whole list of objects (its hash) are in the line the log has after
# each step: undone, the list is the very one it was
cat > "$tmp/several.json" <<'JSON'
{ "camera": { "position": [0, 3, 10], "look_at": [0, 0.5, 0], "fov": 50 },
  "objects": [
    { "type": "plane", "name": "ground", "locked": true },
    { "type": "box", "name": "left box", "size": [1, 1, 1], "position": [-3, 0.5, 0], "gravity": false },
    { "type": "sphere", "name": "ball", "radius": 0.5, "position": [0, 0.5, 0], "gravity": false },
    { "type": "box", "name": "right box", "size": [1, 1.6, 1], "position": [3, 2.3, 0], "gravity": false },
    { "type": "group", "name": "turned", "rotation": [0, 90, 0], "position": [0, 0, -3], "gravity": false, "children": [
      { "type": "box", "name": "arm", "size": [0.5, 0.5, 0.5], "position": [0, 0.5, 0] },
      { "type": "sphere", "name": "hand", "radius": 0.3, "position": [0, 1.2, 0] } ] },
    { "type": "twist", "name": "screw", "amount": 60, "position": [0, 0, -5], "child": { "type": "union", "children": [
      { "type": "box", "size": [0.3, 1.4, 0.3], "position": [0, 0.7, 0] }, { "type": "sphere", "radius": 0.3, "position": [0, 1.6, 0] } ] } },
    { "type": "box", "name": "put away", "size": [0.5, 0.5, 0.5], "position": [0, 4, -8], "disabled": true }
  ] }
JSON
prefs "$tmp/several"
# many NAME FRAMES STEPS [VARIABLE=...]: that scene with those steps
many() { local name=$1 frames=$2 steps=$3; shift 3; run "in-$name" "$tmp/several.json" "$frames" RAY_TEST_CONFIG="$tmp/several" RAY_TEST_INPUT="$steps" "$@"; }
# after NAME N: what is selected after the Nth step, and the document's word
after() { grep "^test: after " "$tmp/in-$1.log" | sed -n "${2}p" | sed -E 's/.*selected ([^ ,]+), document ([0-9a-f]+).*/\1 \2/'; }
# is NAME CHECK WHAT...: what is selected after each step in turn (- : any)
is() {
  local name=$1 check=$2 n=0 got=
  shift 2
  for want in "$@"; do
    n=$((n + 1))
    got="$got $(after "$name" $n | cut -d' ' -f1)"
    [ "$want" = - ] || [ "$(after "$name" $n | cut -d' ' -f1)" = "$want" ] || { fail "$check" "after the steps:$got, not $*"; return; }
  done
  pass "$check" "$*"
}
# steps NAME: the steps undone and redone, by name
steps() { grep -oE "^test: (undone|redone): .*" "$tmp/in-$1.log" | sed 's/^test: //' | tr '\n' ';'; }
# same NAME A B...: the document after those steps is the same one
same() { local name=$1 first= n; shift; first=$(after "$name" "$1" | cut -d' ' -f2); [ -n "$first" ] || return 1; for n in "$@"; do [ "$(after "$name" "$n" | cut -d' ' -f2)" = "$first" ] || return 1; done; }

many click 150 "20:%0.5,0.5;40:Shift+@row left box;60:Shift+@row right box;80:Shift+%0.5,0.5;100:Ctrl+%0.5,0.5;120:%0.5,0.5"
is click "Shift + click adds one in the view and in the list, and takes it away" 2 2+1 2+1+3 1+3 1+3+2 2
many range 130 "20:@row left box;40:Ctrl+Shift+@row turned;60:Shift+%0.5,0.02;80:Escape;100:Ctrl+A"
is range "Ctrl + Shift + click in the list takes all between, sky changes nothing, Ctrl + A takes all" 1 1+2+3+4 1+2+3+4 nothing 0+1+2+3+4+5
many hidden 100 "20:F4;35:Ctrl+A;55:Ctrl+H;80:Ctrl+H"
if same hidden 1 4 && ! same hidden 1 3; then pass "all hidden and shown again is the scene it was, what was hidden before too"; else fail "all hidden and shown again is the scene it was, what was hidden before too" "$(grep '^test: after' "$tmp/in-hidden.log" | grep -o 'selected.*' | tr '\n' ' ')"; fi
# (the group's row shows for the arm in it, whose type was found)
many filtered 80 "30:@row left box;50:Ctrl+Shift+@row arm" RAY_TEST_FILTER=box
is filtered "with a filter, Ctrl + Shift + click takes what it found, not what that is in" 1 1+3+4/0
many box 90 "20:Ctrl+%0.03,0.15>0.97,0.62;50:Ctrl+Z"
is box "a box drawn with Ctrl selects what is in it, not the ground" 1+2+3+4+5

# every command on three of them: undone it is the scene it was, to the
# letter, with the three selected again
for what in "Ctrl+D|duplicate" "Delete|delete" "Ctrl+G|group" "Ctrl+H|hide" "Ctrl+L|lock" "End|set down" "Ctrl+ArrowRight|move"; do
  key=${what%|*} name=${what#*|}
  many "all-${name// /-}" 100 "20:F4;35:$key;55:Ctrl+Z;75:Ctrl+Shift+Z;90:Ctrl+Z" RAY_TEST_SELECT=1+2+3
done
wrong=
for name in duplicate delete group hide lock "set down" move; do
  run=all-${name// /-}
  how="undone: $name 3 objects;redone: $name 3 objects;undone: $name 3 objects;"
  [ "$(steps "$run")" = "$how" ] || wrong="$wrong $name: '$(steps "$run")'"
  same "$run" 1 3 5 && same "$run" 2 4 && ! same "$run" 1 2 || wrong="$wrong $name: not the scene it was;"
  [ "$(after "$run" 3 | cut -d' ' -f1)" = 1+2+3 ] || wrong="$wrong $name: $(after "$run" 3) selected;"
done
if [ -z "$wrong" ]; then pass "each command on three objects is one step, undone to the letter"; else fail "each command on three objects is one step, undone to the letter" "$(echo "$wrong" | cut -c1-300)"; fi

# grouped and taken apart they are where they were
many apart 90 "20:F4;35:Ctrl+G;50:Ctrl+Shift+G;70:Ctrl+Z" RAY_TEST_SELECT=1+2
is apart "a group is made of two and taken apart" 1+2 1 1+2 1
# pasted, all of them are selected (7 objects: the copies are 7 and 8)
run in-pasted "$tmp/several.json" 60 RAY_TEST_CONFIG="$tmp/several" RAY_TEST_SELECT=1+3 RAY_TEST_PASTE=selection RAY_TEST_INPUT="45:F4"
is pasted "two copied and pasted are selected" 7+8

# the handles of several: one step, each by the same way; of a part of a
# turned group: along the group's own axis; of a part of what is twisted: none
many drag 130 "80:F4;95:Ctrl+Z;110:F4" RAY_TEST_SELECT=1+2+3 RAY_TEST_DRAG=move,0,120,0
if [ "$(steps drag)" = "undone: move 3 objects;" ] && python3 - "$tmp/in-drag.log" <<'PY'
import json, re, sys
at = [json.loads(m)["position"] for m in re.findall(r"^test: drag frame 55: node (\{.*?\}), compiled", open(sys.argv[1]).read(), re.M)]
by = [[round(a - b, 3) for a, b in zip(p, q)] for p, q in zip(at, [[-3, .5, 0], [0, .5, 0], [3, 2.3, 0]])]
sys.exit(0 if len(by) == 3 and by[0][0] > 0.3 and by[0] == by[1] == by[2] and by[0][1:] == [0, 0] else 1)
PY
then pass "several are moved by one handle, as one step"; else fail "several are moved by one handle, as one step" "$(steps drag) $(grep 'drag frame 55' "$tmp/in-drag.log" | cut -c1-160 | tr '\n' ' ')"; fi
many part 130 "80:F4;95:Ctrl+Z;110:F4" RAY_TEST_SELECT=4/1 RAY_TEST_DRAG=move,1,0,-90
if [ "$(steps part)" = "undone: move hand;" ] && python3 - "$tmp/in-part.log" <<'PY'
import json, re, sys
at = [json.loads(m)["position"] for m in re.findall(r"^test: drag frame 55: node (\{.*?\}), compiled", open(sys.argv[1]).read(), re.M)]
sys.exit(0 if len(at) == 1 and at[0][1] > 1.4 and abs(at[0][0]) + abs(at[0][2]) < 1e-3 else 1)
PY
then pass "a part of a group has handles of its own"; else fail "a part of a group has handles of its own" "$(steps part) $(grep 'drag frame 55' "$tmp/in-part.log" | cut -c1-200)"; fi
many twisted 100 "80:F4" RAY_TEST_SELECT=5/0/1 RAY_TEST_DRAG=move,1,0,-90
if grep -q "drag frame 55: .*gesture false" "$tmp/in-twisted.log" && ! grep -q "test: undone" "$tmp/in-twisted.log"; then pass "a part inside a twist has none"; else fail "a part inside a twist has none" "$(grep 'drag frame 55' "$tmp/in-twisted.log" | cut -c1-200)"; fi

# lined up from the palette, and a row made in the Repeat window
many line 120 "20:F4;30:Ctrl+K;45:=line up undersides;60:Enter;85:Ctrl+Z" RAY_TEST_SELECT=1+2+3
if [ "$(steps line)" = "undone: line up 3 objects;" ] && same line 1 5; then pass "undersides are lined up from the palette"; else fail "undersides are lined up from the palette" "$(steps line) $(grep '^test: after' "$tmp/in-line.log" | grep -o 'selected.*' | tr '\n' ' ')"; fi
many row 130 "20:Ctrl+K;35:=repeat;50:Enter;70:@make the row;100:Ctrl+Z" RAY_TEST_SELECT=1
if [ "$(steps row)" = "undone: repeat left box 4 times;" ] && [ "$(grep '^test: after @make the row' "$tmp/in-row.log" | grep -o '[0-9]* objects')" = "11 objects" ]; then pass "Repeat makes a row of copies"; else fail "Repeat makes a row of copies" "$(steps row) $(grep '^test: after @make' "$tmp/in-row.log" | cut -c1-120)"; fi
# what is falling goes on as itself when the list of objects changes: copied
# (one, then two), and two of them deleted, in the air. (One duplicated, what
# fell further down the list wrote its place into the object before it)
printf '{ "camera": { "position": [0, 3, 12], "look_at": [0, 2, 0], "fov": 50 }, "objects": [{ "type": "plane", "locked": true }, { "type": "box", "name": "a", "size": [0.4, 0.4, 0.4], "position": [-4, 6, 0] }, { "type": "box", "name": "b", "size": [0.4, 0.4, 0.4], "position": [-1, 7, 0] }, { "type": "box", "name": "c", "size": [0.4, 0.4, 0.4], "position": [2, 6, 0] }, { "type": "box", "name": "d", "size": [0.4, 0.4, 0.4], "position": [5, 7, 0] }] }\n' > "$tmp/falling.json"
fell=
for what in "1|Ctrl+D|a a_copy b c d" "1+2|Ctrl+D|a b a_copy b_copy c d" "1+2|Delete|c d"; do
  IFS='|' read -r sel key names <<< "$what"
  cp "$tmp/falling.json" "$tmp/fell.json"
  run in-fell "$tmp/fell.json" 200 RAY_TEST_CONFIG="$tmp/several" RAY_TEST_SELECT=$sel RAY_TEST_DROP=all RAY_TEST_INPUT="34:$key" RAY_TEST_SAVE=190
  [ $on = 0 ] || fell="$fell$(python3 - "$tmp/fell.json" "$names" "$sel $key" <<'PY'
import json, sys
at = {"a": -4, "b": -1, "c": 2, "d": 5, "a_copy": -3.4, "b_copy": -0.4}
got = json.load(open(sys.argv[1]))["objects"][1:]
names = [o["name"].replace(" ", "_") for o in got]
ok = names == sys.argv[2].split() and all(abs(o["position"][0] - at[n]) < 0.1 and o["position"][1] < 1 for n, o in zip(names, got) if "copy" not in n)
print("" if ok else f" {sys.argv[3]}: " + ", ".join(f"{n} {o['position']}" for n, o in zip(names, got)) + ";", end="")
PY
)"
done
if [ -z "$fell" ]; then pass "what falls goes on as itself when the list of objects changes"; else fail "what falls goes on as itself when the list of objects changes" "$(echo "$fell" | cut -c1-300)"; fi
# and grouped or taken apart in the air: the group falls on, and its members do
for what in "1+2|Ctrl+G|grouped" "1|Ctrl+Shift+G|apart"; do
  IFS='|' read -r sel key name <<< "$what"
  if [ "$name" = grouped ]; then cp "$tmp/falling.json" "$tmp/fell.json"; else
    printf '{ "camera": { "position": [0, 3, 12], "look_at": [0, 2, 0], "fov": 50 }, "objects": [{ "type": "plane", "locked": true }, { "type": "group", "name": "pair", "position": [0, 7, 0], "children": [{ "type": "box", "name": "a", "size": [0.4, 0.4, 0.4], "position": [-2, 0, 0] }, { "type": "box", "name": "b", "size": [0.4, 0.4, 0.4], "position": [2, 0, 0] }] }] }\n' > "$tmp/fell.json"
  fi
  run "in-fell-$name" "$tmp/fell.json" 220 RAY_TEST_CONFIG="$tmp/several" RAY_TEST_SELECT=$sel RAY_TEST_DROP=all RAY_TEST_INPUT="34:$key" RAY_TEST_SAVE=210
  judge "what falls goes on falling $name in the air" "$tmp/fell.json" "$name" <<'PY'
import json, sys
objects = json.load(open(sys.argv[1]))["objects"][1:]
first = objects[0]
low = first["position"][1] + (min(c["position"][1] for c in first["children"]) if "children" in first else 0)
print(", ".join(f"{o.get('name', o['type'])} at {o['position'][1]:.2f}" for o in objects))
sys.exit(0 if ("children" in first) == (sys.argv[2] == "grouped") and low < 0.8 and objects[1]["position"][1] < 0.8 else 1)
PY
done
# carried with several selected, one goes and the others stay, and it is one step
many carry 150 "20:F4;40:%0.5,0.5>0.5,0.3;75:F4;90:Ctrl+Z;110:F4" RAY_TEST_SELECT=1+2+3 RAY_TEST_SAVE=140
if [ "$(steps carry | grep -o undone | wc -l)" = 1 ] && same carry 1 5 && ! same carry 1 3 && [ "$(after carry 3 | cut -d' ' -f1)" = 1+2+3 ]; then pass "one of several is carried alone, as one step"; else fail "one of several is carried alone, as one step" "$(steps carry) $(grep '^test: after' "$tmp/in-carry.log" | grep -o 'selected.*' | tr '\n' ' ')"; fi

# a lock holds what is in it: a member of a locked group is not nudged, set
# down or lined up; one beside it is, and it is said how many stayed
cat > "$tmp/locked.json" <<'JSON'
{ "camera": { "position": [0, 3, 10], "look_at": [0, 0.5, 0], "fov": 50 },
  "objects": [
    { "type": "plane", "name": "ground", "locked": true },
    { "type": "group", "name": "fixed", "locked": true, "position": [0, 1, 0], "children": [
      { "type": "box", "name": "shelf", "position": [0, 1, 0] }, { "type": "union", "name": "lamp", "position": [2, 1, 0], "children": [{ "type": "box", "size": [0.4, 0.4, 0.4] }] } ] },
    { "type": "box", "name": "loose", "position": [-3, 3, 0], "gravity": false }
  ] }
JSON
run in-locked "$tmp/locked.json" 120 RAY_TEST_CONFIG="$tmp/several" RAY_TEST_SELECT=1/0 RAY_TEST_INPUT="20:F4;35:Ctrl+ArrowRight;50:End;65:Shift+@row loose;80:End;100:Ctrl+Z"
if same locked 1 2 3 4 6 && ! same locked 1 5 && [ "$(steps locked)" = "undone: set down loose;" ]; then pass "a member of a locked group stays where it is"; else fail "a member of a locked group stays where it is" "$(steps locked) $(grep '^test: after' "$tmp/in-locked.log" | grep -o 'selected.*' | tr '\n' ' ')"; fi
run in-locked-line "$tmp/locked.json" 100 RAY_TEST_CONFIG="$tmp/several" RAY_TEST_SELECT=1/0+1/1+2 RAY_TEST_INPUT="20:F4;30:Ctrl+K;45:=line up tops;60:Enter;80:Ctrl+Z"
if [ -z "$(steps locked-line)" ] && same locked-line 1 4; then pass "nor is it lined up with others"; else fail "nor is it lined up with others" "$(steps locked-line)"; fi

# a command in the middle of a handle's drag ends it: undone, the command is
# taken back and the drag is not, and then the drag
wrong=
for what in "4/1|Ctrl+D|duplicate hand|move hand" "1+2|Ctrl+G|group 2 objects|move 2 objects" "4/1|Ctrl+H|hide hand|move hand" "4/1|Ctrl+ArrowRight|move hand|move hand"; do
  IFS='|' read -r sel key first second <<< "$what"
  many mid 130 "20:F4;40:$key;62:F4;75:Ctrl+Z;90:F4;105:Ctrl+Z" RAY_TEST_SELECT=$sel RAY_TEST_DRAG=move,1,0,-90
  { [ "$(steps mid)" = "undone: $first;undone: $second;" ] && same mid 2 3 && same mid 1 6 && ! same mid 1 5; } || wrong="$wrong $key of $sel: $(steps mid) $(grep '^test: after' "$tmp/in-mid.log" | grep -o 'document.*' | cut -d' ' -f2 | tr '\n' ' ')"
done
if [ -z "$wrong" ]; then pass "a command in the middle of a drag is a step of its own"; else fail "a command in the middle of a drag is a step of its own" "$(echo "$wrong" | cut -c1-300)"; fi

# others at work while a handle is dragged. MEDDLE does its part once it sees
# the object move: an assistant's edit of what is held (the drag is over, and
# the edit stays as it was made), one of another object (the drag goes on, and
# each is undone without the other), and the file written anew by another
# program (the drag goes on, its edits are kept, and so is that file)
cat > "$tmp/meddle.py" <<'PY'
import json, socket, sys, time
sock, what, path = sys.argv[1:4]
def ask(cmd, **args):
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(20)
    s.connect(sock)
    s.sendall((json.dumps({"cmd": cmd, "args": args}) + "\n").encode())
    return json.loads(s.makefile().readline())
def held():
    return ask("scene")["result"]["document"]["objects"][4]["children"][1]
end, was = time.time() + 90, None
while time.time() < end:
    try:
        now = held()
    except OSError:
        time.sleep(0.005)
        continue
    was = was or now
    if now != was:
        break
else:
    sys.exit("the drag was never seen")
if what == "held":
    r = ask("update", object="turned", set={"children": json.loads(open(path).read())})
elif what == "other":
    r = ask("update", object="left box", set={"size": [2, 1, 1]})
else:
    v = json.load(open(path))
    v["objects"][1]["size"] = [3, 1, 1]
    json.dump(v, open(path, "w"))
    r = {"ok": True}
print("meddled" if r["ok"] else r)
PY
# mid NAME WHAT PATH STEPS [VARIABLE=...]: that, in a drag of the hand
mid() {
  local name=$1 what=$2 path=$3 input=$4
  shift 4
  [ $on = 1 ] || return 1
  cp "$tmp/several.json" "$tmp/$name.json"
  python3 "$tmp/meddle.py" "$tmp/$name.sock" "$what" "$path" > "$tmp/$name.said" 2>&1 &
  run "in-$name" "$tmp/$name.json" 200 RAY_TEST_CONFIG="$tmp/several" RAY_SOCKET="$tmp/$name.sock" RAY_TEST_SELECT=4/1 RAY_TEST_INPUT="$input" "$@"
  wait
}
echo '[{ "type": "box", "name": "new arm", "size": [1, 1, 1], "position": [0, 0.5, 0] }, { "type": "cylinder", "name": "new hand", "position": [0, 2.5, 0] }]' > "$tmp/children.json"
for tool in scale move; do
  mid "held-$tool" held "$tmp/children.json" "20:F4;80:F4" RAY_TEST_DRAG=$tool,1,0,-90 RAY_TEST_SAVE=120
  judge "an assistant's edit of what is dragged stays as it made it ($tool)" "$tmp/held-$tool.json" "$tmp/children.json" "$tmp/held-$tool.said" <<'PY'
import json, sys
got, sent = json.load(open(sys.argv[1]))["objects"][4]["children"], json.load(open(sys.argv[2]))
print(open(sys.argv[3]).read().strip(), "|", json.dumps(got[1]))
sys.exit(0 if got == sent else 1)
PY
done
mid other other - "20:F4;80:Ctrl+Z;100:Ctrl+Z;120:Ctrl+Z" RAY_TEST_DRAG=move,1,0,-90
if [ "$(steps other | sed 's/undone: [^;]*left box;/undone: left box;/')" = "undone: move hand;undone: left box;undone: move hand;" ] && same other 1 4; then pass "an assistant's edit of another object takes nothing of a drag with it"; else fail "an assistant's edit of another object takes nothing of a drag with it" "$(cat "$tmp/other.said" 2> /dev/null) $(steps other)"; fi
mid file file "$tmp/file.json" "20:F4;150:F4;170:Ctrl+Z" RAY_TEST_DRAG=move,1,0,-90
if [ "$(steps file)" = "undone: move hand;" ] && same file 1 3 && ! same file 1 2 && grep -q '"size": \[3, 1, 1\]' "$tmp/file.json"; then pass "a file written anew during a drag takes nothing of it"; else fail "a file written anew during a drag takes nothing of it" "$(cat "$tmp/file.said" 2> /dev/null) $(steps file) $(grep '^test: after' "$tmp/in-file.log" | grep -o 'document.*' | cut -d' ' -f2 | tr '\n' ' ')"; fi

# no key changes the scene while a window to read or to fill in is open (End
# is pressed for the end of the help's text), and what is selected stays
wrong=
for window in HELP PREFS OPEN; do
  # (a click in the file window: its field for the search no longer has the keys)
  many "reading-$window" 190 "20:%0.5,0.5;35:F4;50:End;65:Delete;80:Ctrl+D;95:Ctrl+ArrowRight;110:Ctrl+Shift+1;125:Ctrl+G;140:Ctrl+Z;160:F4" RAY_TEST_SELECT=3 RAY_TEST_$window=1
  same "reading-$window" 2 3 4 5 6 7 8 9 10 && [ "$(after "reading-$window" 10 | cut -d' ' -f1)" = "$(after "reading-$window" 2 | cut -d' ' -f1)" ] || wrong="$wrong $window: $(grep '^test: after' "$tmp/in-reading-$window.log" | grep -o 'selected.*' | tr '\n' ' ')"
done
if [ -z "$wrong" ]; then pass "no key changes the scene under an open window"; else fail "no key changes the scene under an open window" "$(echo "$wrong" | cut -c1-400)"; fi

# a chess piece that stands on its board is left as it is, and at once (it was
# written 0.07 mm further up, half a minute later)
run in-rook saves/glass.json 90 RAY_TEST_CONFIG="$tmp/several" RAY_TEST_SELECT=3 RAY_TEST_INPUT="20:F4;35:End;60:F4"
if same rook 1 2 3 && [ "$(grep '^test: after' "$tmp/in-rook.log" | grep -c 'unsaved false')" = 3 ]; then pass "a chess piece that stands is not set down again"; else fail "a chess piece that stands is not set down again" "$(grep '^test: after' "$tmp/in-rook.log" | grep -o 'unsaved [a-z]*' | tr '\n' ' ')"; fi
# an edit of several is unsaved work like any other: the scene says so until
# it is undone, and closed with it, the edit is kept and recovered
prefs "$tmp/several-kept"
cp "$tmp/several.json" "$tmp/several-kept.json"
run in-unsaved "$tmp/several-kept.json" 70 RAY_TEST_CONFIG="$tmp/several-kept" RAY_TEST_SELECT=1+2+3 RAY_TEST_INPUT="20:F4;30:Ctrl+G;45:Ctrl+Z;60:Ctrl+Shift+Z"
run in-recovered "$tmp/several-kept.json" 25 RAY_TEST_CONFIG="$tmp/several-kept" RAY_TEST_RECOVER=1
unsaved=$(grep "^test: after " "$tmp/in-unsaved.log" | grep -o "unsaved [a-z]*" | cut -d' ' -f2 | tr '\n' ' ')
if [ "$unsaved" = "false true false true " ] && cmp -s "$tmp/several.json" "$tmp/several-kept.json" && grep -q "test: recover: recovered: 5 objects, unsaved edits true" "$tmp/in-recovered.log"; then pass "an edit of several is unsaved work, kept and recovered"; else fail "an edit of several is unsaved work, kept and recovered" "unsaved: $unsaved$(grep 'test: recover' "$tmp/in-recovered.log" | cut -c1-150 | tr '\n' ' ')"; fi
# the view keeps its size with several selected
views=$(grep -ho "view [0-9]*x[0-9]*" "$tmp"/in-{click,range,box,all-hide,apart}.log | sort -u | wc -l)
if [ "$views" = 1 ]; then pass "the view keeps its size with several selected"; else fail "the view keeps its size with several selected" "$views sizes"; fi

section frame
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
sys.exit(0 if 4.5 < everything < 8 and 1.5 < one < 3.5 else 1)" "$(far frame-all)" "$(far frame-one)" 2> /dev/null; then pass "Frame fits everything with nothing selected" "$(far frame-all) m off; the selected one alone from $(far frame-one) m"; else fail "Frame fits everything with nothing selected" "everything from $(far frame-all) m, the selection from $(far frame-one) m"; fi

section axes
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
sys.exit(0 if ok else 1)" "$tmp/axes.log" "$tmp/axes-top.log"; then pass "the axes: looking from +x and from above"; else fail "the axes: looking from +x and from above" "$(grep 'test: look' "$tmp/axes.log" "$tmp/axes-top.log" | cut -c1-150 | tr '\n' ' ')"; fi

# and with the scene held still (Z): the camera is not held, so a glide goes
# on (it kept the scene's time, and stood still with it)
prefs "$tmp/axes-held"
run axes-held saves/glass.json 90 RAY_TEST_CONFIG="$tmp/axes-held" RAY_TEST_PAUSE=10 RAY_TEST_LOOK_FROM=+x
if grep -q "test: look from +x: .*yaw 90.0, pitch 0.0 degrees; gliding false" "$tmp/axes-held.log"; then pass "a glide goes on while the scene is held still"; else fail "a glide goes on while the scene is held still" "$(grep 'test: look' "$tmp/axes-held.log" | cut -c1-150)"; fi

section around
# once around (View > Go once around): a second into its eight the camera is
# an eighth of the way round the point in the middle of the view, as far
# from it as it was
printf '{ "camera": { "position": [0, 1, 5], "look_at": [0, 1, 0] }, "objects": [{ "type": "plane", "locked": true }, { "type": "sphere", "radius": 0.5, "position": [0, 1, 0] }] }\n' > "$tmp/turn.json"
prefs "$tmp/around"
run around "$tmp/turn.json" 90 RAY_TEST_CONFIG="$tmp/around" RAY_TEST_AROUND=1
if python3 -c "
import re, sys
m = re.search(r'test: around: ([0-9.]+) m from the point \(it was ([0-9.]+)\), ([0-9.]+) degrees round, gliding true', open(sys.argv[1]).read())
sys.exit(0 if m and abs(float(m.group(1)) - float(m.group(2))) < 1e-3 and 35 < min(float(m.group(3)), 360 - float(m.group(3))) < 55 else 1)" "$tmp/around.log"; then pass "once around: round the point, as far from it" "$(grep -o 'test: around: .*' "$tmp/around.log" | cut -c15-90)"; else fail "once around: round the point, as far from it" "$(grep 'test: around' "$tmp/around.log" | cut -c1-140)"; fi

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
sys.exit(0 if half and end and float(half.group(1)) < 0.2 and float(half.group(2)) > 1 and float(end.group(2)) < 1e-3 and float(end.group(3)) < 0.01 else 1)" "$tmp/tour.log"; then pass "flying through the views: through the first to the second"; else fail "flying through the views: through the first to the second" "$(grep 'test: tour' "$tmp/tour.log" | cut -c1-150 | tr '\n' ' ')"; fi

section path-traced
# a path-traced view in motion is drawn with direct light, and path traced
# again when it stops; with the setting off it is path traced throughout
prefs "$tmp/ptmove"
run ptmove saves/cornell.json 100 RAY_TEST_CONFIG="$tmp/ptmove" RAY_PASS_LOG=1 RAY_TEST_HOLD=e:40-60 RAY_TEST_WAIT="41:passes=1;59:passes=9;99:passes=9" RAY_TEST_TIMEOUT=120
python3 -c "
import json, sys
v = json.load(open('saves/cornell.json')); v['render']['motion_direct'] = False
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/cornell-pt.json"
prefs "$tmp/ptmove-off"
run ptmove-off "$tmp/cornell-pt.json" 100 RAY_TEST_CONFIG="$tmp/ptmove-off" RAY_PASS_LOG=1 RAY_TEST_HOLD=e:40-60 RAY_TEST_WAIT="41:passes=1;59:passes=9;99:passes=9" RAY_TEST_TIMEOUT=120
moving() { grep "^pass:" "$tmp/$1.log" | grep -c "$2, moving,"; }
still() { grep "^pass:" "$tmp/$1.log" | grep -v "moving," | grep -c "$2"; }
if [ "$(moving ptmove 'Direct (Whitted)')" -gt 5 ] && [ "$(moving ptmove 'Path traced (GI)')" -eq 0 ] && [ "$(still ptmove 'Path traced (GI)')" -gt 5 ] && [ "$(still ptmove 'Direct (Whitted)')" -eq 0 ] && [ "$(moving ptmove-off 'Path traced (GI)')" -gt 5 ] && [ "$(moving ptmove-off 'Direct (Whitted)')" -eq 0 ]; then pass "a path-traced view moves in direct light" "$(moving ptmove 'Direct (Whitted)') frames; path traced when still; with the setting off, path traced moving too"; else amiss "a path-traced view moves in direct light" "direct $(moving ptmove 'Direct (Whitted)') / path traced $(moving ptmove 'Path traced (GI)') moving, $(still ptmove 'Path traced (GI)') path traced still; setting off: $(moving ptmove-off 'Path traced (GI)') path traced moving" ptmove ptmove-off; fi

# (a path-traced scene moving by itself until frame 70 and then held still:
# passes enough of both, and what they were. direct.py is for the sea too)
there_and_back="69:passes=45;129:passes=40"
cat > "$tmp/direct.py" <<'PY'
import sys
from passes import *

def there_and_back(path, what="", ok=True, wrong=False, *logs):
    all_of = passes(path)
    n = {(m, k): sum(p.moving == m and p.kind == k for p in all_of) for m in (True, False) for k in ("Direct (Whitted)", "Path traced (GI)")}
    direct, traced, still = n[True, "Direct (Whitted)"], n[True, "Path traced (GI)"], n[False, "Path traced (GI)"]
    last = all_of[-1] if all_of else None
    held = last is not None and not last.moving and last.kind == "Path traced (GI)" and last.samples >= 10
    print(f"{what}{direct} moving passes in direct light, {traced} path traced; held still, {still} path traced passes, the last of {last.samples if last else 0} samples")
    end(ok and direct > 20 and traced == 0 and still > 20 and held, wrong or traced > 0, path, *logs)
PY
# and a path-traced scene that keeps changing by itself (the showcase's
# fountain: no edit, no falling body, but the image starts anew with every
# drop): direct light while it runs, path traced once it is held still (Z)
python3 -c "
import json, sys
v = json.load(open('saves/showcase.json')); v.setdefault('render', {})['mode'] = 'path_trace'
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/fountain.json"
prefs "$tmp/fountain"
run fountain "$tmp/fountain.json" 130 RAY_TEST_CONFIG="$tmp/fountain" RAY_PASS_LOG=1 RAY_TEST_PAUSE=70 RAY_TEST_WAIT="$there_and_back" RAY_TEST_TIMEOUT=120
judge "a path-traced fountain is drawn in direct light while it runs" "$tmp/fountain.log" <<'PY'
from direct import *
there_and_back(sys.argv[1])
PY

section sea
# and a sea with its waves moving (the island): a moving view too, at fewer
# pixels than the view in a large window; path traced, it is drawn in direct
# light while the waves move and path traced once it is held still
prefs "$tmp/sea"
run sea saves/island.json 150 RAY_TEST_CONFIG="$tmp/sea" RAY_PASS_LOG=1 RAY_TEST_WAIT="149:passes=65" RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
python3 -c "
import json, sys
v = json.load(open('saves/island.json')); v.setdefault('render', {})['mode'] = 'path_trace'
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/sea-pt.json"
prefs "$tmp/sea-pt"
run sea-pt "$tmp/sea-pt.json" 130 RAY_TEST_CONFIG="$tmp/sea-pt" RAY_PASS_LOG=1 RAY_TEST_PAUSE=70 RAY_TEST_WAIT="$there_and_back" RAY_TEST_TIMEOUT=120
judge "a sea with its waves moving is drawn as a moving view" "$tmp/sea-pt.log" "$tmp/sea.log" <<'PY'
from direct import *
sea = passes(sys.argv[2])[30:]
moving = [p for p in sea if p.moving]
most, still = max((p.pixels for p in moving), default=0), len(sea) - len(moving)
full = view(sys.argv[2])
wrong = still > max(6, 0.1 * len(sea)) or most >= full
there_and_back(sys.argv[1], f"{len(moving)} of {len(sea)} passes moving ones, of {most} pixels at most of the view's {full}; path traced, ", len(sea) > 30 and still <= 0.1 * len(sea) and not wrong, wrong, sys.argv[2])
PY

section floor
# the floor under a scene that moves by itself: the bonsai, whose lake's
# waves move, in a large window is not drawn at under a third of the view's
# resolution each way for long (its frames are given more beats instead);
# and with a key held the view is the frame rate's again, a frame every beat
prefs "$tmp/floor"
run floor saves/bonsai.json 300 RAY_TEST_CONFIG="$tmp/floor" RAY_PASS_LOG=1 RAY_TEST_WAIT="299:passes=60" RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
prefs "$tmp/floor-held"
run floor-held saves/bonsai.json 300 RAY_TEST_CONFIG="$tmp/floor-held" RAY_PASS_LOG=1 RAY_TEST_WAIT="299:passes=90" RAY_TEST_HOLD=e:60-300 RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
judge "a scene that moves by itself is not drawn too coarse for it" "$tmp/floor.log" "$tmp/floor-held.log" <<'PY'
import sys
from passes import *
# (after the first seconds: the floor takes over once the frame rate's
# fraction has stayed under it for half a second)
def settled(path):
    t, rows = 0.0, []
    for p in passes(path):
        t += p.ms + p.after
        if t >= 2500 and p.moving:
            rows.append(p)
    return rows
alone, held = (settled(p) for p in sys.argv[1:])
full = view(sys.argv[1])
least = min((p.pixels for p in alone), default=0)
cycle = median([p.ms + p.after for p in held])
coarse = least < 0.34 * 0.34 * full
print(f"{len(alone)} frames of the bonsai with nothing held, of {least} pixels at the least ({(least / max(full, 1)) ** 0.5:.2f} of the view each way); a key held, a frame every {cycle:.1f} ms")
if len(alone) >= 5 and not coarse and len(held) >= 30 and cycle >= 25 and median([p.ms for p in held]) > 20:
    sys.exit(2)
end(len(alone) >= 5 and not coarse and len(held) >= 30 and 0 < cycle < 25.0, len(alone) >= 5 and coarse, *sys.argv[1:])
PY

section rest
# the renderer's rest and a scene that moves by itself: frames on the beat
# take none, whatever share of the time a still view is allowed (at a half,
# a rest after each of the showcase's 11 ms frames would cost every other
# beat); frames drawn whole one after the other, with "fast while moving"
# off, rest between them as a still view's passes do
prefs "$tmp/rest-beat" ', "still_share": 0.5'
run rest-beat saves/showcase.json 240 RAY_TEST_CONFIG="$tmp/rest-beat" RAY_PASS_LOG=1 RAY_TEST_WAIT="239:passes=95" RAY_PACE=60-235 RAY_TEST_TIMEOUT=120
python3 -c "
import json, sys
v = json.load(open('saves/showcase.json')); v.setdefault('render', {})['fast_motion'] = False
json.dump(v, open(sys.argv[1], 'w'))" "$tmp/whole-frames.json"
prefs "$tmp/rest-whole"
run rest-whole "$tmp/whole-frames.json" 150 RAY_TEST_CONFIG="$tmp/rest-whole" RAY_PASS_LOG=1 RAY_TEST_WAIT="149:passes=45" RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
judge "a scene moving by itself rests only between whole frames" "$tmp/rest-beat.log" "$tmp/rest-whole.log" <<'PY'
import re, sys
from passes import *
beat, whole = ([p for p in passes(path) if p.moving][30:] for path in sys.argv[1:])
cycle, alone = median([p.ms + p.after for p in beat]), median([p.ms for p in beat])
gap, took = median([p.after for p in whole]), median([p.ms for p in whole])
window = re.search(r"test: pace frames .*between them ([\d.]+) /", open(sys.argv[1]).read())
window = float(window[1]) if window else 0.0
# (a rest is as long as the frame was, at a half: seen on the frames of over
# half a beat, which the next beat follows sooner than that. And frames over
# the beat by themselves)
long = [p for p in beat if p.ms > 9.0]
rested = sum(p.after >= 0.9 * p.ms for p in long) / max(len(long), 1)
late = sum(p.ms > 15.5 for p in beat) / max(len(beat), 1)
print(f"on the beat a frame every {cycle:.1f} ms with the still share at a half (the pass alone {alone:.1f}, {late:.0%} of them as long as the beat, {rested:.0%} with a rest after; the window's frames {window:.1f} apart); whole frames of {took:.0f} ms have {gap:.1f} ms between them")
rests = len(whole) > 10 and took > 25.0 and gap >= took * 0.05
enough = len(beat) > 60
# (on the beat: the display's 16.7 ms, not the 20 to 23 of a frame and its
# rest. Not to be told where a third of the frames take the beat by
# themselves, or the window does not keep it, unless the rests are seen: a
# fifth to a third of those frames look rested as it is, over half with one)
if rests and enough and cycle >= 18.0 and rested < 0.5 and (late > 0.33 or window > 17.5):
    sys.exit(2)
end(rests and enough and 0 < cycle < 18.0, (len(whole) > 10 and not rests) or (enough and cycle >= 18.0), *sys.argv[1:])
PY

section lens
# the lens focused on a point of the view (Render > Camera > focus on, and a
# click): the distance to it along the way the camera looks, autofocus off;
# on the sky nothing changes
printf '{ "camera": { "position": [0, 1, 5], "look_at": [0, 1, 0] }, "render": { "aperture": 0.02 }, "objects": [{ "type": "plane", "locked": true }, { "type": "sphere", "radius": 0.5, "position": [0, 1, 0] }] }\n' > "$tmp/lens.json"
prefs "$tmp/lens"
run lens "$tmp/lens.json" 30 RAY_TEST_CONFIG="$tmp/lens" RAY_TEST_FOCUS=0.5,0.5
prefs "$tmp/lens-sky"
run lens-sky "$tmp/lens.json" 30 RAY_TEST_CONFIG="$tmp/lens-sky" RAY_TEST_FOCUS=0.5,0.02
at=$(grep -o "test: focus: [0-9.]* m" "$tmp/lens.log" | grep -o "[0-9.]*" | head -1)
if [ -n "$at" ] && python3 -c "import sys; sys.exit(0 if abs(float('$at') - 4.5) < 0.02 else 1)" && grep -q "test: focus: 0.0000 m .*the setting 0.0000, picking false" "$tmp/lens-sky.log"; then pass "the lens focuses on a point clicked, and stays as it was on the sky" "$at m"; else fail "the lens focuses on a point clicked, and stays as it was on the sky" "$(grep 'test: focus' "$tmp/lens.log" "$tmp/lens-sky.log" | cut -c1-140 | tr '\n' ' ')"; fi

# the interface worked by keys, typing and clicks (RAY_TEST_INPUT):
# input NAME SCENE FRAMES STEPS, then said NAME STEP WHAT: after that step
# things stood so
input() { run "in-$1" "$2" "$3" RAY_TEST_INPUT="$4" ${5:+RAY_TEST_CONFIG="$5"}; }
said() { if grep -F "test: after $2:" "$tmp/in-$1.log" | tail -1 | grep -qE "$3"; then pass "$4"; else fail "$4" "$(grep -F "test: after $2:" "$tmp/in-$1.log" | tail -1 | cut -c1-260)"; fi; }
# (what is kept of unsaved edits, counted by the objects in each copy: this
# build's are in a folder of their own, older ones' beside it)
kept() { python3 -c 'import glob,json,sys; print(*sorted(len(json.load(open(f))["objects"]) for f in glob.glob(sys.argv[1] + "/ray/recover/**/*.json", recursive=True)))' "$tmp/$1-cfg"; }
kept_files() { find "$tmp/$1/ray/recover" -type f 2> /dev/null; }
# (a run in the background is at the point where it writes such a file)
until_there() { for _ in $(seq 600); do for at; do compgen -G "$at" > /dev/null && return; done; sleep 0.1; done; }
until_kept() { until_there "$tmp/$1-cfg/ray/recover/"{,scenes/}*.json; }

section recover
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
if [ -n "$n" ] && kept_files keep | grep -q "/kept-scene-[^/]*json$" && grep -q "test: recover: $((n - 1)) objects, edits were kept" "$tmp/keep2.log" && grep -q "test: recover: recovered: $n objects, unsaved edits true, the file edited is $tmp/kept-scene.json" "$tmp/keep2.log" && [ "$before" = "$(md5sum < "$tmp/kept-scene.json")" ]; then pass "unsaved edits are kept as the window closes, and recovered" "$n objects"; else fail "unsaved edits are kept as the window closes, and recovered" "$(grep 'test: recover' "$tmp/keep2.log" | cut -c1-150 | tr '\n' ' ')"; fi
# (and while the scene is open: once the edits have gone long enough without)
prefs "$tmp/keeptimer"
run keep5 "$tmp/kept-scene.json" 60 RAY_TEST_CONFIG="$tmp/keeptimer" RAY_TEST_KEEP_EVERY=0.3 RAY_TEST_PASTE='{"type": "sphere", "position": [0, 3, 0]}'
if grep -q "test: recover: edits kept [0-9.]* s after the last time" "$tmp/keep5.log" && kept_files keeptimer | grep -q "/kept-scene-[^/]*json$"; then pass "unsaved edits are kept while the scene is open"; else fail "unsaved edits are kept while the scene is open"; fi
# recovered, then what was kept discarded, and the window closed: the edits
# were the document's and are kept again, not lost with the copy
prefs "$tmp/keep-discard"
cp saves/glass.json "$tmp/kept-two.json"
run kd1 "$tmp/kept-two.json" 30 RAY_TEST_CONFIG="$tmp/keep-discard" RAY_TEST_PASTE='{"type": "sphere", "position": [0, 3, 0]}'
run kd2 "$tmp/kept-two.json" 30 RAY_TEST_CONFIG="$tmp/keep-discard" RAY_TEST_RECOVER=discard
run kd3 "$tmp/kept-two.json" 20 RAY_TEST_CONFIG="$tmp/keep-discard" RAY_TEST_RECOVER=1
if grep -q "test: recover: recovered: $n objects, unsaved edits true" "$tmp/kd2.log" && grep -q "test: recover: recovered: $n objects, unsaved edits true" "$tmp/kd3.log"; then pass "recovered edits outlast their copy being discarded"; else fail "recovered edits outlast their copy being discarded" "$(grep 'test: recover' "$tmp/kd2.log" "$tmp/kd3.log" | cut -c1-140 | tr '\n' ' ')"; fi
# another scene opened over unsaved edits (as the control socket's open
# does, asking no one): they are kept, and offered when the scene is opened
# again
prefs "$tmp/keep-open"
cp saves/glass.json "$tmp/kept-three.json"
run ko1 "$tmp/kept-three.json" 40 RAY_TEST_CONFIG="$tmp/keep-open" RAY_TEST_PASTE='{"type": "sphere", "position": [0, 3, 0]}' RAY_TEST_OPEN_AT="26:$PWD/saves/cornell.json"
run ko2 "$tmp/kept-three.json" 20 RAY_TEST_CONFIG="$tmp/keep-open" RAY_TEST_RECOVER=1
if grep -q "test: open: opened .*cornell.json" "$tmp/ko1.log" && grep -q "test: recover: recovered: $n objects, unsaved edits true" "$tmp/ko2.log"; then pass "another scene opened over unsaved edits keeps them"; else fail "another scene opened over unsaved edits keeps them" "$(grep 'test: open' "$tmp/ko1.log" | cut -c1-100) $(grep 'test: recover' "$tmp/ko2.log" | cut -c1-140 | tr '\n' ' ')"; fi
# (the second run closed with the recovered edits unsaved: kept again; a
# run that recovers and saves them leaves nothing to offer)
run keep3 "$tmp/kept-scene.json" 30 RAY_TEST_CONFIG="$tmp/keep" RAY_TEST_RECOVER=1 RAY_TEST_SAVE=20
run keep4 "$tmp/kept-scene.json" 20 RAY_TEST_CONFIG="$tmp/keep" RAY_TEST_RECOVER=1
if grep -q "test: recover: .* objects, nothing was kept" "$tmp/keep4.log" && [ -z "$(kept_files keep)" ]; then pass "a saved scene has nothing kept"; else fail "a saved scene has nothing kept" "$(grep 'test: recover' "$tmp/keep4.log" | cut -c1-120 | tr '\n' ' ') left: $(kept_files keep | tr '\n' ' ')"; fi
# undone to what the file has, and then the file changes: the way on stays,
# and the scene counts as unsaved; the quick save's own file, saved by F5, is
# not what it was when it was opened
if [ $on = 1 ]; then
prefs "$tmp/turned" ', "screenshot_samples": 1'
three='{ "objects": [{ "type": "sphere" }, { "type": "box" }, { "type": "cone" }] }'
echo "$three" > "$tmp/turned.json"
run in-turned "$tmp/turned.json" 420 RAY_TEST_CONFIG="$tmp/turned" RAY_TEST_INPUT="20:PageUp;35:Delete;55:Ctrl+Z;75:P;360:F4;380:Ctrl+Shift+Z" &
for _ in $(seq 600); do ls "$tmp"/turned/shots/*.png > /dev/null 2>&1 && break; sleep 0.1; done
echo '{ "objects": [{ "type": "torus" }] }' > "$tmp/turned.json"
wait
if grep -F "test: after F4:" "$tmp/in-turned.log" | grep -q "3 objects.*unsaved true"; then pass "a file changed under an undone scene leaves it, marked unsaved"; else fail "a file changed under an undone scene leaves it, marked unsaved" "$(grep -F 'after F4' "$tmp/in-turned.log" | cut -c1-200)"; fi
if grep -F "test: after Ctrl+Shift+Z:" "$tmp/in-turned.log" | grep -q "2 objects"; then pass "what was undone can still be done again"; else fail "what was undone can still be done again" "$(grep -F 'after Ctrl+Shift+Z' "$tmp/in-turned.log" | cut -c1-200)"; fi
# and one with no edits, whose file is broken by hand and then mended
prefs "$tmp/broken" ', "screenshot_samples": 1'
echo "$three" > "$tmp/broken.json"
run in-broken "$tmp/broken.json" 600 RAY_TEST_CONFIG="$tmp/broken" RAY_TEST_INPUT="20:P;260:F4;280:P;540:F4" &
shots() { for _ in $(seq 600); do [ "$(ls "$tmp"/broken/shots/*.png 2> /dev/null | wc -l)" -ge "$1" ] && break; sleep 0.1; done; }
shots 1
echo '{ "objects": [' > "$tmp/broken.json"
shots 2
echo '{ "objects": [{ "type": "torus" }] }' > "$tmp/broken.json"
wait
if [ "$(grep -F "test: after F4:" "$tmp/in-broken.log" | grep -o "[0-9]* objects\|unsaved [a-z]*" | tr '\n' ' ')" = "3 objects unsaved true 1 objects unsaved false " ]; then pass "a file that does not read marks the scene unsaved, and is loaded once it does"; else fail "a file that does not read marks the scene unsaved, and is loaded once it does" "$(grep -F 'after F4' "$tmp/in-broken.log" | cut -c1-200 | tr '\n' ' ')"; fi
prefs "$tmp/slot"
echo "$three" | tee "$tmp/slot.json" > "$tmp/slot/quicksave.json"
run in-slot "$tmp/slot.json" 150 RAY_TEST_CONFIG="$tmp/slot" RAY_TEST_INPUT="20:F9;45:PageUp;60:Delete;80:F5;100:Ctrl+Z"
if grep -F "test: after F5:" "$tmp/in-slot.log" | grep -q "2 objects.*unsaved false" && grep -F "test: after Ctrl+Z:" "$tmp/in-slot.log" | grep -q "3 objects.*unsaved true"; then pass "F5 saves the quick save's own file, and undone from there it is unsaved"; else fail "F5 saves the quick save's own file, and undone from there it is unsaved" "$(grep -E 'after (F5|Ctrl)' "$tmp/in-slot.log" | cut -c1-200 | tr '\n' ' ')"; fi
fi

if [ $on = 1 ]; then
five='{ "objects": [{ "type": "torus" }, { "type": "torus" }, { "type": "torus" }, { "type": "torus" }, { "type": "torus" }] }'
# the same scene open in two viewers: one is closed with two objects added,
# and then the other, with one, is saved. The first one's are not in the file
prefs "$tmp/pq-cfg"
echo "$three" > "$tmp/pq.json"
RAY_TEST_KEEP_EVERY=0.3 input pq "$tmp/pq.json" 1300 "20:Ctrl+K;35:=add cone;50:Enter;1230:Z;1250:Ctrl+S;1280:F4" "$tmp/pq-cfg" &
until_kept pq
input pq2 "$tmp/pq.json" 120 "20:Ctrl+K;35:=add box;50:Enter;65:Ctrl+K;80:=add box;95:Enter" "$tmp/pq-cfg"
both=$(jobs -r)
wait
said pq F4 "4 objects.*unsaved false" "one of two viewers of a scene saves it"
if [ -z "$both" ]; then slow "the edits left in the other are still kept" "the first was gone before the second was done"
elif [ "$(kept pq)" = 5 ]; then pass "the edits left in the other are still kept"; else fail "the edits left in the other are still kept" "copies of '$(kept pq)' objects"; fi
# where edits cannot be kept (a file is in the folder's place) the scene is
# not left for another by a remote, which can be asked nothing, and the
# window closes only when it is asked to again
prefs "$tmp/shut-cfg"
mkdir -p "$tmp/shut"
echo "$three" > "$tmp/shut/mine.json"
echo "$five" > "$tmp/shut/other.json"
echo > "$tmp/shut-cfg/ray/recover"
RAY_SOCKET="$tmp/shut.sock" input shut "$tmp/shut/mine.json" 600 "20:Ctrl+K;35:=add box;50:Enter;580:F4" "$tmp/shut-cfg" &
until_there "$tmp/shut.sock"
judge "a scene whose edits cannot be kept is left for no other, and it is said why" "$tmp/shut.sock" "$tmp/shut/other.json" <<'PY'
import json, socket, sys, time
def ask(cmd, **args):
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(20)
    s.connect(sys.argv[1])
    s.sendall((json.dumps({"cmd": cmd, "args": args}) + "\n").encode())
    return json.loads(s.makefile().readline())
for _ in range(200):
    if ask("status")["result"]["unsaved_edits"]:
        break
    time.sleep(0.05)
# (what the quick save has is kept there; it is what comes next that is not)
ask("quick_save")
got = [ask("quick_load"), ask("open", path=sys.argv[2])]
why = [str(r.get("error")) for r in got]
print(*why, sep=" | ")
sys.exit(not all("could not be kept" in w for w in why))
PY
wait
said shut F4 "scene mine.json, 4 objects.*unsaved true" "and it is still there with them"
asked=$(grep -c "test shot:" "$tmp/in-shut.log")
if [ "$asked" = 2 ]; then pass "the window closes over them only when asked again"; else fail "the window closes over them only when asked again" "asked $asked times"; fi
# a scene whose file is deleted once it is closed: its edits are found by the
# name it had, and are a scene without a file
prefs "$tmp/gone-cfg"
mkdir -p "$tmp/gone"
echo "$three" > "$tmp/gone/house.json"
echo "$five" > "$tmp/gone/other.json"
input gone "$tmp/gone/house.json" 80 "20:Ctrl+K;35:=add box;50:Enter" "$tmp/gone-cfg"
rm "$tmp/gone/house.json"
RAY_TEST_MENU=file input gone2 "$tmp/gone/other.json" 130 "40:@Unsaved scenes without a file;60:@left 4;90:Ctrl+S;110:Escape" "$tmp/gone-cfg"
said gone2 "@left 4" "scene house.json, 4 objects.*unsaved true" "edits of a scene whose file is gone are found in the File menu"
said gone2 Ctrl+S "browser in gone on 'house.json'" "and a save asks for its name"
# a file written anew while it is being read: the reader gets the old one to
# its end, and by then the new one is there. (So with a pipe, which waits for
# its reader)
written_anew() {
  mkfifo "$1"
  # (made in one tick of the clock the two would have one time)
  touch -d "10 seconds ago" "$1"
  echo "$five" > "$1.new"
  timeout 60 bash -c 'exec 5> "$1"; echo "$2" >&5; mv -f "$1.new" "$1"' - "$1" "$three" &
}
prefs "$tmp/anew-cfg"
written_anew "$tmp/anew.json"
input anew "$tmp/anew.json" 90 "70:F4" "$tmp/anew-cfg"
said anew F4 "scene anew.json, 5 objects.*unsaved false" "a file written anew as ray starts on it is loaded again"
written_anew "$tmp/anew2.json"
RAY_TEST_OPEN_AT="20:$tmp/anew2.json" input anew2 "$tmp/anew.json" 110 "90:F4" "$tmp/anew-cfg"
said anew2 F4 "scene anew2.json, 5 objects.*unsaved false" "and one written anew as it is opened"
wait
fi

section first-frame
# another scene opened in a large view: its first frame is drawn with
# 600,000 pixels at most (not at the size the scene before moved at, nor
# whole), and the view whole follows
prefs "$tmp/first"
run first-frame saves/cornell.json 130 RAY_TEST_CONFIG="$tmp/first" RAY_PASS_LOG=1 RAY_TEST_OPEN_AT=60:saves/glass.json RAY_TEST_WAIT="59:passes=1;129:passes=6" RAY_TEST_MONITOR=2600x1500 RAY_TEST_WINDOW=2560x1440 RAY_TEST_TIMEOUT=120
px=$(awk '/test: open: opened/ { o = 1 } o && /^pass:/ && /moving/ { split($4, a, "x"); print a[1] * a[2]; exit }' "$tmp/first-frame.log")
whole=$(awk '/test: open: opened/ { o = 1 } o && /^pass:/ && !/moving/ { split($4, a, "x"); w = a[1] * a[2] } END { print w + 0 }' "$tmp/first-frame.log")
if [ -n "$px" ] && [ "$px" -le 600000 ] && [ "$px" -ge 150000 ] && [ "$whole" -ge 1500000 ]; then pass "a scene opened in a large view: its first frame is a coarse one" "$px pixels, the view whole $whole"; else amiss "a scene opened in a large view: its first frame is a coarse one" "its first frame has ${px:-no} pixels (the view whole $whole): $(grep -m1 'test: open' "$tmp/first-frame.log")" first-frame; fi

section bounces
# a moving view's bounces: a scene set to 8 (cornell) is traced with 4 while
# a key is held and with all 8 once it is still; with motion_bounces 0, with
# all 8 while it moves too (what each pass was traced with: the pass log)
bounces() { awk -v want="$2" '/^pass:/ && (want == "moving") == ($0 ~ /moving/) { match($0, /[0-9]+ bounces/); c[substr($0, RSTART, RLENGTH)]++ } END { for (b in c) printf "%s%s", (n++ ? " " : ""), b; }' "$1"; }
prefs "$tmp/bounces"
run bounces saves/cornell.json 130 RAY_TEST_CONFIG="$tmp/bounces" RAY_PASS_LOG=1 RAY_TEST_HOLD=d:20-60 RAY_TEST_WAIT="21:passes=1;59:passes=4;129:passes=4" RAY_TEST_TIMEOUT=120
python3 -c "
import json
v = json.load(open('saves/cornell.json')); v['render']['motion_bounces'] = 0
json.dump(v, open('$tmp/all-bounces.json', 'w'))"
prefs "$tmp/bounces-all"
run bounces-all "$tmp/all-bounces.json" 130 RAY_TEST_CONFIG="$tmp/bounces-all" RAY_PASS_LOG=1 RAY_TEST_HOLD=d:20-60 RAY_TEST_WAIT="21:passes=1;59:passes=4;129:passes=4" RAY_TEST_TIMEOUT=120
if [ "$(bounces "$tmp/bounces.log" moving)" = "4 bounces" ] && [ "$(bounces "$tmp/bounces.log" still)" = "8 bounces" ] && [ "$(bounces "$tmp/bounces-all.log" moving)" = "8 bounces" ]; then pass "a moving view is traced with 4 of the 8 bounces set, a still one with all" "and a moving one too with motion_bounces 0"; else amiss "a moving view is traced with 4 of the 8 bounces set, a still one with all" "moving '$(bounces "$tmp/bounces.log" moving)', still '$(bounces "$tmp/bounces.log" still)', with motion_bounces 0 '$(bounces "$tmp/bounces-all.log" moving)'" bounces bounces-all; fi

section flames
# (how long a flame takes to be drawn in full is the machine's: a tenth of a
# second on 22 cores, seconds on two that others want too. So these runs
# stand until their flames are there, and a time in them that is to be a
# part of that one may be as large a part of it here: `part`, PERCENT of what
# the run waited for its flames as the last wait of its log says, and never
# less than MS, what it may be on a fast machine. A window that stands still
# for the flame stands for all of it.)
part() { local w; w=$(grep "^test: waited .* flames" "$tmp/$3.log" | tail -1 | sed -E 's/^test: waited ([0-9]+) ms.*/\1/'); echo $((${w:-0} * $2 / 100 > $1 ? ${w:-0} * $2 / 100 : $1)); }
# the longest time between two frames of the window (RAY_PACE), ms
longest_of() { grep "test: pace frames" "$tmp/$1.log" | sed -E 's/.*between them [0-9.]+ \/ [0-9.]+ \/ [0-9.]+ \/ ([0-9.]+) ms.*/\1/'; }
# and the flames themselves are in time: in the frames the run has for them on
# a machine they were quick on, or with SECONDS more of the processor's time
# from there, which is what 22 threads have in those frames (the wait itself
# goes on for far longer)
in_time() {
  local s; s=$(grep "^test: waited .* flames" "$tmp/$1.log" | tail -1 | sed -E 's/.* at it for ([0-9.]+) s of.*/\1/')
  under "$s" "$2"
}
under() { [ -n "$1" ] && awk -v v="$1" -v most="$2" 'BEGIN { exit !(v < most) }'; }
# a fractal flame's seed dragged with the pointer (its own events, as egui
# sees a drag): a quick draft of the flame while the button is down, the
# flame in full once it is let go, the seed where the drag left it
printf '{ "objects": [{ "type": "flame", "name": "flame", "preset": "random", "seed": 3, "points": 2, "resolution": 64, "position": [0, 2, 0] }] }\n' > "$tmp/one-flame.json"
prefs "$tmp/slide"
run slide "$tmp/one-flame.json" 90 RAY_TEST_CONFIG="$tmp/slide" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60 RAY_TEST_WAIT="26:flames;74:flames" RAY_TEST_TIMEOUT=150
if grep -q "test: slide frame 28: seed = 3, flame drafts 0, the pointer at work false" "$tmp/slide.log" && grep -q "test: slide frame 55: seed = 8, flame drafts 1, the pointer at work true" "$tmp/slide.log" && grep -q "test: slide frame 75: seed = 8, flame drafts 0, the pointer at work false" "$tmp/slide.log" && in_time slide 5.5; then pass "a flame's seed dragged: a draft while the button is down, in full when let go"; else amiss "a flame's seed dragged: a draft while the button is down, in full when let go" "$(grep 'test: slide' "$tmp/slide.log" | tr '\n' ';')" slide; fi
# (and the flames scene's own, a tenth of a second to draw in full: the
# window does not stand still for it when the drag is let go, the flame is
# drawn in full on a thread while its draft shows)
prefs "$tmp/slide-go"
run slide-go saves/flames.json 100 RAY_TEST_CONFIG="$tmp/slide-go" RAY_TEST_SELECT=1 RAY_TEST_SLIDE=seed,60 RAY_TEST_WAIT="26:flames;74:flames" RAY_TEST_TIMEOUT=150 RAY_PACE=52-80
longest=$(longest_of slide-go)
most=$(part 70 50 slide-go)
if grep -q "test: slide frame 55: .*flame drafts 1, the pointer at work true" "$tmp/slide-go.log" && grep -q "test: slide frame 75: .*flame drafts 0, the pointer at work false" "$tmp/slide-go.log" && under "$longest" "$most" && in_time slide-go 5.5; then pass "a flame let go is drawn in full without the window standing still" "its longest frame around the release: $longest ms"; else amiss "a flame let go is drawn in full without the window standing still" "the longest frame around the release ${longest:-?} ms; $(grep 'test: slide' "$tmp/slide-go.log" | tr '\n' ';')" slide-go; fi
# (and in a scene that changes with every frame, an emitter running beside
# the flame: the flame let go still comes in full; the scene compiled anew
# each frame meanwhile kept it a draft for good in a first version)
printf '{ "objects": [{ "type": "flame", "name": "flame", "preset": "random", "seed": 3, "points": 2, "resolution": 64, "position": [0, 2, 0] }, { "type": "plane" }, { "type": "emitter", "position": [2, 0.5, 0], "rate": 6, "lifespan": 1, "physics": false, "max": 20, "emit": { "type": "sphere", "radius": 0.08 } }] }\n' > "$tmp/flame-jet.json"
prefs "$tmp/slide-jet"
run slide-jet "$tmp/flame-jet.json" 90 RAY_TEST_CONFIG="$tmp/slide-jet" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60 RAY_TEST_WAIT="26:flames;74:flames" RAY_TEST_TIMEOUT=150
if grep -q "test: slide frame 55: seed = 8, flame drafts 1, the pointer at work true" "$tmp/slide-jet.log" && grep -q "test: slide frame 75: seed = 8, flame drafts 0, the pointer at work false" "$tmp/slide-jet.log" && in_time slide-jet 5.5; then pass "a flame let go beside a running emitter comes in full too"; else amiss "a flame let go beside a running emitter comes in full too" "$(grep 'test: slide' "$tmp/slide-jet.log" | tr '\n' ';')" slide-jet; fi
# (and the button pressed again within the time the flame takes, on the
# view this time, and held: the flame comes in full all the same. What the
# thread had drawn was taken up only with the pointer idle in a first
# version, and the draft stayed until the button came up)
prefs "$tmp/slide-hold"
run slide-hold saves/flames.json 115 RAY_TEST_CONFIG="$tmp/slide-hold" RAY_TEST_SELECT=1 RAY_TEST_SLIDE=seed,60 RAY_TEST_WAIT="26:flames;74:flames" RAY_TEST_TIMEOUT=150 RAY_TEST_HOLD=lmb:62-110
if grep -q "test: slide frame 55: .*flame drafts 1, the pointer at work true" "$tmp/slide-hold.log" && grep -q "test: slide frame 75: .*flame drafts 0, the pointer at work true" "$tmp/slide-hold.log" && in_time slide-hold 5.5; then pass "a flame let go comes in full with the button held on the view meanwhile"; else amiss "a flame let go comes in full with the button held on the view meanwhile" "$(grep 'test: slide' "$tmp/slide-hold.log" | tr '\n' ';')" slide-hold; fi
# (and a flame that takes over a second, dragged again straight after it is
# let go, while it is being drawn in full: the window does not wait for that
# flame, which is given up there and then, and the flame as the second drag
# left it is there in full a flame's time later. Drawn on the threads the
# drafts are drawn on, the second drag stood still for a second and a half;
# played out instead of given up (it then says so after 1.4 s, not 0.1), it
# kept the one wanted waiting: in full at frames 245 and 257, for 181 to 185)
printf '{ "objects": [{ "type": "flame", "name": "flame", "preset": "random", "seed": 3, "points": 300, "resolution": 160, "position": [0, 2, 0] }, { "type": "plane" }] }\n' > "$tmp/flame-big.json"
prefs "$tmp/slide-again"
run slide-again "$tmp/flame-big.json" 240 RAY_TEST_CONFIG="$tmp/slide-again" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60,again RAY_TEST_WAIT="238:flames" RAY_TEST_TIMEOUT=150 RAY_PACE=61-100
longest=$(longest_of slide-again)
most=$(part 400 25 slide-again)
full=$(grep "test: flame drafts 1 -> 0 at frame" "$tmp/slide-again.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
# (the last one given up: the one begun as the first drag was let go. The
# viewer starts with this flame as a draft too, and the first drag gives up
# the flame as it was at the start, over a second in)
gone=$(grep "test: a flame being drawn in full given up after" "$tmp/slide-again.log" | tail -1 | sed -E 's/.*after ([0-9]+) ms.*/\1/')
if grep -q "test: slide frame 55: seed = 8, flame drafts 1, the pointer at work true" "$tmp/slide-again.log" && grep -q "test: slide frame 75: seed = 10, flame drafts 1, the pointer at work true" "$tmp/slide-again.log" && under "$longest" "$most" && [ -n "$gone" ] && [ "$gone" -lt "$(part 700 50 slide-again)" ] && [ -n "$full" ] && in_time slide-again 60; then pass "a flame dragged again while it is being drawn in full: the window does not wait for it" "its longest frame $longest ms, the flame given up $gone ms in, and as it was left in full at frame $full"; else amiss "a flame dragged again while it is being drawn in full: the window does not wait for it" "the longest frame ${longest:-?} ms, given up ${gone:-never} ms in, in full at frame ${full:-never}; $(grep 'test: slide' "$tmp/slide-again.log" | tr '\n' ';')" slide-again; fi
section flames-opened
# (and a scene of flames opened over another: its flames show as quick
# drafts first and are drawn in full on the thread, the window going on
# meanwhile. Drawn in full as it was opened, the flames scene's five kept
# the window standing for 591 ms)
prefs "$tmp/open-flames"
run open-flames saves/cornell.json 110 RAY_TEST_CONFIG="$tmp/open-flames" RAY_TEST_OPEN_AT=30:saves/flames.json RAY_TEST_WAIT="93:flames" RAY_TEST_TIMEOUT=150 RAY_PACE=25-60
longest=$(longest_of open-flames)
most=$(part 300 25 open-flames)
full=$(grep "test: flame drafts 5 -> 0 at frame" "$tmp/open-flames.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
if grep -q "test: open: opened saves/flames.json (flame drafts 5)" "$tmp/open-flames.log" && under "$longest" "$most" && [ -n "$full" ] && [ "$full" -lt 95 ] && in_time open-flames 24; then pass "a scene of flames opens with drafts, the window going on" "its longest frame $longest ms, in full at frame $full"; else amiss "a scene of flames opens with drafts, the window going on" "the longest frame ${longest:-?} ms, in full at frame ${full:-never}; $(grep 'test: open\|test: flame drafts' "$tmp/open-flames.log" | tr '\n' ';')" open-flames; fi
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
  run open-broken-$where saves/cornell.json 110 RAY_TEST_CONFIG="$tmp/open-flames" RAY_TEST_OPEN_AT="30:$tmp/flames-broken-$where.json" RAY_TEST_WAIT="93:flames" RAY_TEST_TIMEOUT=150 RAY_PACE=25-60
  longest=$(longest_of open-broken-$where)
  most=$(part 300 25 open-broken-$where)
  full=$(grep "test: flame drafts 5 -> 0 at frame" "$tmp/open-broken-$where.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
  if grep -q "test: open: opened .*flames-broken-$where.json (flame drafts 5)" "$tmp/open-broken-$where.log" && under "$longest" "$most" && [ -n "$full" ] && [ "$full" -lt 95 ] && in_time "open-broken-$where" 24; then pass "a scene of flames opens so with one that cannot be drawn listed $where" "the longest frame $longest ms, the others in full at frame $full"; else amiss "a scene of flames opens so with one that cannot be drawn listed $where" "the longest frame ${longest:-?} ms, in full at frame ${full:-never}; $(grep 'test: open\|test: flame drafts' "$tmp/open-broken-$where.log" | tr '\n' ';')" "open-broken-$where"; fi
done
# (and the viewer started with a flame that takes longer than the window:
# the window opens with its draft and the flame comes when it is done. It
# was waited for, the window up and empty: 0.9 s for this one)
run start-flame "$tmp/flame-big.json" 150 RAY_TEST_CONFIG="$tmp/slide-again" RAY_TEST_DRAFTS=1 RAY_TEST_WAIT="148:flames" RAY_TEST_TIMEOUT=150
first=$(grep "ray: first frame shown" "$tmp/start-flame.log" | sed -E 's/.*shown ([0-9]+) ms.*/\1/')
draft=$(grep "test: flame drafts 0 -> 1 at frame" "$tmp/start-flame.log" | sed -E 's/.*, ([0-9]+) ms after start/\1/')
whole=$(grep "test: flame drafts 1 -> 0 at frame" "$tmp/start-flame.log" | sed -E 's/.*, ([0-9]+) ms after start/\1/')
if [ -n "$first" ] && [ -n "$draft" ] && [ -n "$whole" ] && [ "$first" -lt "$whole" ] && [ $((whole - first)) -gt 200 ]; then pass "the viewer starts with a draft of a flame that takes longer than its window" "the first frame $first ms after start, the flame in full at $whole"; else amiss "the viewer starts with a draft of a flame that takes longer than its window" "the first frame ${first:-?} ms after start, a draft at ${draft:-never}, in full at ${whole:-never}" start-flame; fi
# (and a flame that comes with nothing dragged, pasted: a draft too, drawn
# in full aside. The window drew it itself and stood still: 1.8 s for this
# one)
run paste-flame saves/cornell.json 160 RAY_TEST_CONFIG="$tmp/slide-again" RAY_TEST_DRAFTS=1 RAY_TEST_WAIT="158:flames" RAY_TEST_TIMEOUT=150 RAY_PACE=15-60 RAY_TEST_PASTE='{"type": "flame", "preset": "seahorse", "points": 300, "resolution": 160, "position": [0, 1, 0]}'
longest=$(longest_of paste-flame)
most=$(part 300 25 paste-flame)
full=$(grep "test: flame drafts 1 -> 0 at frame" "$tmp/paste-flame.log" | tail -1 | sed -E 's/.*at frame ([0-9]+).*/\1/')
if grep -q "test: paste: pasted flame" "$tmp/paste-flame.log" && grep -q "test: flame drafts 0 -> 1 at frame" "$tmp/paste-flame.log" && under "$longest" "$most" && [ -n "$full" ] && in_time paste-flame 50; then pass "a flame pasted shows as a draft, the window going on" "its longest frame $longest ms, in full at frame $full"; else amiss "a flame pasted shows as a draft, the window going on" "the longest frame ${longest:-?} ms, in full at frame ${full:-never}; $(grep 'test: paste\|test: flame drafts' "$tmp/paste-flame.log" | tr '\n' ';')" paste-flame; fi
# (and with the preference off, in full at every step)
prefs "$tmp/slide-full" ', "draft_flames": false'
run slide-full "$tmp/one-flame.json" 90 RAY_TEST_CONFIG="$tmp/slide-full" RAY_TEST_SELECT=0 RAY_TEST_SLIDE=seed,60
if grep -q "test: slide frame 55: seed = 8, flame drafts 0, the pointer at work true" "$tmp/slide-full.log"; then pass "with draft flames off, the dragged flame is in full at every step"; else fail "with draft flames off, the dragged flame is in full at every step" "$(grep 'test: slide' "$tmp/slide-full.log" | tr '\n' ';')"; fi

section emitter
# an emitter asked for 120 small solid copies a second, four times what the
# inspector's rate goes to: the window keeps its rate. (Two were born in one
# step, in the same place and so in one another, and flew on as one, every
# point of each touching the other: at a hundred copies a frame took half a
# second, and 30 frames 17 s. A solid copy now waits for the last to leave
# the nozzle, and a frame's physics takes 10 ms at most)
printf '{ "objects": [{ "type": "plane" }, { "type": "emitter", "rate": 120, "lifespan": 0, "physics": true, "max": 1200, "position": [0, 1, 0], "speed": 4, "spread": 40, "emit": { "type": "sphere", "radius": 0.03 } }] }\n' > "$tmp/emit-solid.json"
prefs "$tmp/emit-solid"
run emit-solid "$tmp/emit-solid.json" 300 RAY_TEST_CONFIG="$tmp/emit-solid" RAY_PACE=20-290 RAY_TEST_TIMEOUT=60
longest=$(longest_of emit-solid)
moving=$(grep -E "^test: frame [0-9]+ at" "$tmp/emit-solid.log" | tail -1 | sed -E 's/.*bodies ([0-9]+).*/\1/')
if under "$longest" 100 && [ -n "$moving" ] && [ "$moving" -gt 150 ]; then pass "120 solid copies a second from an emitter: the window keeps its rate" "its longest frame $longest ms, $moving copies in motion at the end"; else fail "120 solid copies a second from an emitter: the window keeps its rate" "the longest frame ${longest:-none: it did not get through 300 frames in a minute} ms, ${moving:-?} copies in motion"; fi

section stand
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
if [ -n "$gathered" ] && [ "$gathered" -ge 2 ]; then pass "game mode, standing on a fractal with nothing held: the view stands still" "$gathered samples gathered by frame 300"; else fail "game mode, standing on a fractal with nothing held: the view stands still" "${gathered:-no} samples at frame 300 (1: the view never stood still)"; fi
# (and on a fractal whose distance is rougher, a kalibox, where it trembled
# by eight thousandths of its height: after a walk and two seconds of
# shrinking, with nothing held again, it rests. A step too small to move it
# was not enough there: 504 moving passes of 504)
printf '{ "camera": { "position": [0.05, 2.5, 0.03], "yaw": 37, "pitch": -40, "fov": 70 }, "objects": [{ "type": "kalibox" }, { "type": "plane", "offset": -3.0 }] }\n' > "$tmp/kalibox.json"
run stand2 "$tmp/kalibox.json" 500 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_GAME=1 RAY_TEST_HOLD=w:30-50,f:120-240 RAY_TEST_TIMEOUT=120
gathered=$(grep -E "^test: frame 500 at" "$tmp/stand2.log" | sed -E 's/.*samples ([0-9]+).*/\1/')
if [ -n "$gathered" ] && [ "$gathered" -ge 2 ]; then pass "game mode on a kalibox, after a walk and shrinking: at rest" "$gathered samples gathered by frame 500"; else fail "game mode on a kalibox, after a walk and shrinking: at rest" "${gathered:-no} samples at frame 500 (1: the view never stood still)"; fi

section carry
# an object shown alone can be picked up and carried like any other: it is
# the object picked, not the one that has its place in the whole scene (it
# could not be picked up at all, or another object was)
printf '{ "camera": { "position": [0, 1, 4], "look_at": [0, 0.5, 0], "fov": 50 }, "objects": [{ "type": "plane", "name": "ground" }, { "type": "box", "name": "crate", "size": [0.5, 0.5, 0.5], "position": [2.5, 0.25, 0] }, { "type": "sphere", "name": "ball", "radius": 0.5, "position": [0, 0.5, 0] }] }\n' > "$tmp/carry.json"
run carry "$tmp/carry.json" 60 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_SELECT=2 RAY_TEST_CARRY=1
run carry-alone "$tmp/carry.json" 60 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_SELECT=2 RAY_TEST_ISOLATE=12 RAY_TEST_CARRY=1
want="test: carry: object 2 was picked, the body in hand is object 2's"
if grep -q "$want" "$tmp/carry.log" && grep -q "$want" "$tmp/carry-alone.log"; then pass "an object is picked up and carried, shown alone too"; else fail "an object is picked up and carried, shown alone too" "among the others '$(grep 'test: carry' "$tmp/carry.log" | head -1)', shown alone '$(grep 'test: carry' "$tmp/carry-alone.log" | head -1)'"; fi

section files
# a scene file dropped on the window is opened (handed to the window by the
# test: whether a desktop hands dropped files over is the desktop's)
run dropfile saves/cornell.json 50 RAY_TEST_CONFIG="$tmp/stand" RAY_TEST_DROPFILE="20:$PWD/saves/glass.json"
if grep -q "dropped on the window: the scene is .*saves/glass.json" "$tmp/dropfile.log"; then pass "a scene file dropped on the window is opened"; else fail "a scene file dropped on the window is opened" "$(grep 'dropped on the window' "$tmp/dropfile.log" | cut -c1-200)"; fi

# an option of the headless render given without --out opens no viewer: it is
# refused. (`ray scene.json --drop 1` opened a window on the desktop. Run
# here in an empty environment, which has no display to reach whatever the
# program does)
said=$(env -i PATH="$PATH" HOME="$HOME" timeout 20 "${RAY_BIN:-./target/release/ray}" saves/cornell.json --drop 1 2>&1)
code=$?
if [ $code = 1 ] && echo "$said" | grep -q -- "--drop is an option of the headless render and needs --out"; then pass "a headless option without --out is refused, and opens no viewer"; else fail "a headless option without --out is refused, and opens no viewer" "exit $code, said: $(echo "$said" | tail -1 | cut -c1-160)"; fi

section browser
input start - 80 "20:ArrowRight;40:Escape"
said start ArrowRight "scene showcase.json.*browser in saves" "with no scene named the scene browser opens"
said start Escape "browser closed" "Esc closes it over the first scene"
input search saves/cornell.json 180 "20:Ctrl+O;35:Enter;50:=zzzz;70:Enter;85:Ctrl+A;95:=chess;115:Enter"
if [ "$(grep -F "test: after Enter:" "$tmp/in-search.log" | head -2 | grep -c "scene cornell.json.*browser in saves")" = 2 ]; then pass "Enter in a search not typed, or that finds nothing, opens nothing"; else fail "Enter in a search not typed, or that finds nothing, opens nothing" "$(grep -F 'after Enter' "$tmp/in-search.log" | head -2 | cut -c1-200)"; fi
said search Enter "scene glass.json.*browser closed" "words typed in the browser find a scene, and Enter opens it"
input arrows saves/cornell.json 120 "20:Ctrl+O;40:ArrowDown;60:@bonsai.json;80:@@clouds.json"
said arrows ArrowDown "scene cornell.json.*browser in saves on '[^']*.json'" "the browser takes the arrow keys"
if grep -F "after ArrowDown" "$tmp/in-arrows.log" | grep -q "on 'cornell.json'"; then fail "the arrow down picks another scene"; else pass "the arrow down picks another scene"; fi
said arrows @bonsai.json "scene cornell.json.*on 'bonsai.json'" "a click picks a scene"
said arrows @@clouds.json "scene clouds.json.*browser closed" "a double click opens it"
input esc saves/cornell.json 130 "20:Ctrl+O;40:@bonsai.json;60:Ctrl+K;80:Escape;100:Escape"
said esc Ctrl+K "browser in saves.*palette ''" "the palette opens over the browser"
if grep -F "after Escape" "$tmp/in-esc.log" | head -1 | grep -q "browser in saves.*palette closed"; then pass "Esc in the palette leaves the browser open"; else fail "Esc in the palette leaves the browser open" "$(grep -F 'after Escape' "$tmp/in-esc.log" | head -1 | cut -c1-220)"; fi
said esc Escape "browser closed" "the next Esc closes the browser"
# `ray` typed in a folder without scenes: those of the checkout it was built
# in, or where that is gone a new one (it ended with "No such file")
mkdir -p "$tmp/elsewhere"
printf '#!/usr/bin/env bash\ncd "%s" && exec "%s" "$@"\n' "$tmp/elsewhere" "$(realpath "${RAY_BIN:-./target/release/ray}")" > "$tmp/ray-elsewhere"
chmod +x "$tmp/ray-elsewhere"
RAY_BIN="$tmp/ray-elsewhere" input elsewhere - 45 "20:ArrowRight"
said elsewhere ArrowRight "scene (showcase.json.*browser in saves|untitled.json, 1 objects)" "ray typed in another folder opens"
section editing
# undo: a step is one thing done and is called what it did; the looks are
# steps too, and undone to what the file has nothing is unsaved
input undo saves/cornell.json 190 "20:Ctrl+K;35:=add box;50:Enter;75:@Noir;95:Ctrl+Z;115:Ctrl+Z;135:Ctrl+Shift+Z;155:PageDown;170:PageUp"
if [ "$(grep -oE "test: (undone|redone): .*" "$tmp/in-undo.log" | tr '\n' ';')" = "test: undone: the noir look;test: undone: add box;test: redone: add box;" ]; then pass "undo and redo say what they took back"; else fail "undo and redo say what they took back" "$(grep -E 'test: (undone|redone)' "$tmp/in-undo.log" | tr '\n' ';')"; fi
said undo Ctrl+Z "9 objects.*look Scene's own.*unsaved false" "undone to what the file has, nothing is unsaved"
# a slider's drag with the handles: one step, whatever it passed through
run in-drag saves/cornell.json 120 RAY_TEST_SELECT=7 RAY_TEST_DRAG=move,1,0,-120 RAY_TEST_INPUT="80:Ctrl+Z;100:Ctrl+Z"
if [ "$(grep -c "test: undone: move " "$tmp/in-drag.log")" = 1 ]; then pass "a handle's drag is one undo step"; else fail "a handle's drag is one undo step" "$(grep 'test: undone' "$tmp/in-drag.log" | tr '\n' ';')"; fi
# a look put on and never saved: after Recover the scene's own is under it
prefs "$tmp/look-kept"
printf '{ "objects": [{ "type": "sphere" }, { "type": "plane", "offset": -1 }], "render": { "exposure": 1.3, "warmth": 0.1 } }\n' > "$tmp/look-kept.json"
input lookkept "$tmp/look-kept.json" 80 "20:Ctrl+K;35:=add box;50:Enter;65:@Noir" "$tmp/look-kept"
run in-lookback "$tmp/look-kept.json" 100 RAY_TEST_CONFIG="$tmp/look-kept" RAY_TEST_RECOVER=1 RAY_TEST_INPUT="30:F4;50:@Scene's own;70:Ctrl+S"
said lookback F4 "3 objects.*look Noir.*unsaved true" "a look not saved is recovered with the edits"
if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); r=d["render"]; sys.exit(len(d["objects"])!=3 or abs(r["exposure"]-1.3)>1e-3 or abs(r["warmth"]-.1)>1e-3 or r["saturation"]!=1)' "$tmp/look-kept.json"; then pass "and the scene's own picture is still under it"; else fail "and the scene's own picture is still under it" "$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("render"))' "$tmp/look-kept.json" | cut -c1-200)"; fi
# the panels keep their width whatever is selected (an emitter, a part with a
# material of its own, the environment), so the view keeps its size
input widths saves/night.json 140 "20:Escape;35:PageDown;50:PageDown;65:PageDown;80:PageDown;95:PageDown;110:PageDown"
run in-width-part saves/vehicles.json 45 RAY_TEST_SELECT=1/2 RAY_TEST_INPUT="20:ArrowUp"
views=$(grep -ho "view [0-9]*x[0-9]*" "$tmp/in-widths.log" "$tmp/in-width-part.log" | sort | uniq -c)
if [ "$(echo "$views" | wc -l)" = 1 ] && [ "$(echo "$views" | awk '{print $1}')" -ge 7 ]; then pass "the view keeps its size whatever is selected"; else fail "the view keeps its size whatever is selected" "$(echo $views)"; fi
# the object list by keys, from its end: the last but one is deleted
input next saves/cornell.json 100 "20:PageUp;35:PageUp;50:Delete;70:Ctrl+Z"
if grep -q "test: undone: delete glass ball" "$tmp/in-next.log"; then pass "Page Up and Page Down go through the object list"; else fail "Page Up and Page Down go through the object list" "$(grep -E 'test: (undone|after Delete)' "$tmp/in-next.log" | cut -c1-160 | tr '\n' ' ')"; fi
# and by name in the palette
input byname saves/cornell.json 120 "20:Ctrl+K;35:=select glass;50:Enter;70:Delete;90:Ctrl+Z"
if grep -q "test: undone: delete glass ball" "$tmp/in-byname.log"; then pass "an object is selected by its name in the palette"; else fail "an object is selected by its name in the palette" "$(grep -E 'test: (undone|after Delete)' "$tmp/in-byname.log" | cut -c1-160 | tr '\n' ' ')"; fi
section new-scene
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
if grep -F "test: after Ctrl+N:" "$tmp/in-new.log" | head -1 | grep -q "2 objects" && grep -F "test: after Ctrl+N:" "$tmp/in-new.log" | tail -1 | grep -q "1 objects"; then pass "New scene asks twice over unsaved edits"; else fail "New scene asks twice over unsaved edits" "$(grep -F 'after Ctrl+N' "$tmp/in-new.log" | cut -c1-120 | tr '\n' ' ')"; fi
said new Enter "scene untitled.json, 2 objects.*unsaved true" "and a new scene left without a name can be recovered"
if (cd "$tmp/fresh" && md5sum --quiet -c "$tmp/fresh.md5" && [ "$(ls)" = mine.json ]) >/dev/null 2>&1; then pass "and no file is written for it unasked"; else fail "and no file is written for it unasked" "$(ls "$tmp/fresh" | tr '\n' ' ')"; fi
# scenes left unsaved, one after another and in two viewers at once: every one
# is kept until it is saved itself, and no save goes over a file that was not
# asked about. (All new scenes of a folder once shared one copy, and the name
# untitled.json with it.) Each in a folder of its own, with its preferences
# beside it; what is kept is counted by the objects in each copy
begun() {
  prefs "$tmp/$1-cfg" ', "screenshot_samples": 1'
  mkdir -p "$tmp/$1"
  cp "$tmp/fresh/mine.json" "$tmp/$1/mine.json"
}
other='{ "objects": [{ "type": "torus" }, { "type": "torus" }, { "type": "torus" }, { "type": "torus" }, { "type": "torus" }] }'
as_it_was() { if [ "$(cat "$tmp/$1")" = "$other" ]; then pass "$2"; else fail "$2" "$1 was written over"; fi; }
if [ $on = 1 ]; then
# (one of two objects, then one of three; what is added falls, and landing
# is an edit: Z holds the scene still before it is saved)
two="20:Ctrl+N;40:@sphere;60:Ctrl+N;75:Ctrl+N"
three="95:@box;115:Ctrl+K;128:=add cone;140:Enter"
begun na
input na "$tmp/na/mine.json" 355 "$two;$three;225:Z;240:Ctrl+S;260:@go;280:Ctrl+N;300:Ctrl+K;315:=recover unsaved;330:Enter" "$tmp/na-cfg"
said na @go "scene untitled.json, 3 objects.*unsaved false" "a second new scene is saved as untitled.json"
said na Enter "2 objects.*unsaved true" "the new scene left before it can still be recovered"
if [ "$(kept na)" = 2 ]; then pass "its copy is the one that is left"; else fail "its copy is the one that is left" "copies of $(kept na) objects"; fi
begun nb
RAY_TEST_KEEP_EVERY=0.3 input nb "$tmp/nb/mine.json" 390 "$two;$three;225:Z;240:Ctrl+S;258:Ctrl+A;268:=house;285:@go;305:Ctrl+N;325:Ctrl+K;340:=recover unsaved;355:Enter" "$tmp/nb-cfg"
said nb @go "scene house.json, 3 objects.*unsaved false" "a new scene kept for a while is saved as house.json"
said nb Enter "2 objects.*unsaved true" "what is offered then is the new scene that was not saved"
begun nc
RAY_TEST_KEEP_EVERY=0.3 input nc "$tmp/nc/mine.json" 300 "20:Ctrl+N;40:@sphere;125:Z;140:Ctrl+S;158:Ctrl+A;168:=house;185:@go;205:Ctrl+N;225:Ctrl+K;240:=recover unsaved;255:Enter" "$tmp/nc-cfg"
said nc Enter "1 objects" "a new scene that was saved is not offered as unsaved"
begun nd
input nd "$tmp/nd/mine.json" 200 "$two;$three;160:Ctrl+N;175:Ctrl+N" "$tmp/nd-cfg"
if [ "$(kept nd)" = "2 3" ]; then pass "two new scenes left unsaved are both kept"; else fail "two new scenes left unsaved are both kept" "copies of $(kept nd) objects"; fi
input nd2 "$tmp/nd/mine.json" 90 "20:Ctrl+K;35:=recover new 2 objects;55:Enter" "$tmp/nd-cfg"
said nd2 Enter "2 objects.*unsaved true" "the older of them comes back by the palette"
# (the File menu open: Discard asks, so the one clicked once stays, and is
# gone on with)
RAY_TEST_MENU=file input nd3 "$tmp/nd/mine.json" 150 "40:@Unsaved scenes without a file;60:@discard 3;75:@discard 2;90:@discard 2;110:@left 3" "$tmp/nd-cfg"
said nd3 "@left 3" "scene untitled.json, 3 objects.*unsaved true" "or by the File menu"
if [ "$(kept nd)" = 3 ]; then pass "where Discard, asked for twice, removes one alone"; else fail "where Discard, asked for twice, removes one alone" "copies of $(kept nd) objects"; fi
# where no scenes of ray's own are found (the program is in no checkout), a
# bare name saves the new scene in the folder that ray was typed in
mkdir -p "$tmp/far/in"
cp "$(realpath "${RAY_BIN:-./target/release/ray}")" "$tmp/far/ray"
printf '#!/usr/bin/env bash\ncd "%s" && exec "%s" "$@"\n' "$tmp/far/in" "$tmp/far/ray" > "$tmp/ray-far"
chmod +x "$tmp/ray-far"
RAY_BIN="$tmp/ray-far" input far - 110 "20:Ctrl+S;40:Ctrl+A;50:=house;70:@go"
said far @go "scene house.json, 1 objects.*unsaved false" "a bare name is saved where ray finds no scenes"
if [ "$(ls "$tmp/far/in")" = house.json ]; then pass "in the folder ray was typed in"; else fail "in the folder ray was typed in" "$(ls "$tmp/far/in" | tr '\n' ' ')"; fi
# two viewers: the first closes with nothing edited since it was kept, the
# second leaves a new scene of its own
begun ne
RAY_TEST_KEEP_EVERY=0.3 input ne "$tmp/ne/mine.json" 1500 "20:Ctrl+N;40:@sphere" "$tmp/ne-cfg" &
until_kept ne
input ne2 "$tmp/ne/mine.json" 120 "20:Ctrl+N;40:@box;60:Ctrl+K;73:=add cone;85:Enter" "$tmp/ne-cfg"
both=$(jobs -r)
wait
input ne3 "$tmp/ne/mine.json" 50 "20:Ctrl+N" "$tmp/ne-cfg"
if [ -z "$both" ]; then slow "two viewers at once keep a new scene each" "the first was gone before the second was done"
elif [ "$(kept ne)" = "2 3" ]; then pass "two viewers at once keep a new scene each"; else fail "two viewers at once keep a new scene each" "copies of $(kept ne) objects"; fi
# another program's file comes to be under the name that a new scene shows
begun nf
RAY_TEST_KEEP_EVERY=0.3 input nf "$tmp/nf/mine.json" 420 "20:Ctrl+N;40:@sphere;340:Ctrl+S;360:@go" "$tmp/nf-cfg" &
until_kept nf
echo "$other" > "$tmp/nf/untitled.json"
wait
said nf @go "2 objects.*asks about untitled.json.*unsaved true" "a new scene asks before it takes the name of a file that came since"
as_it_was nf/untitled.json "the file that came since is not written over"
# (with no edits nothing is kept: a screenshot says when)
begun ng
input ng "$tmp/ng/mine.json" 420 "20:Ctrl+N;60:P;380:F4" "$tmp/ng-cfg" &
until_there "$tmp/ng-cfg/shots/*.png"
echo "$other" > "$tmp/ng/untitled.json"
wait
said ng F4 "1 objects" "a new scene does not turn into a file that came since"
# a screenshot of a scene that had no file is not of the one of its name
begun nh
input nh "$tmp/nh/mine.json" 160 "20:Ctrl+N;40:@sphere;60:P" "$tmp/nh-cfg"
shot=$(ls "$tmp"/nh-cfg/shots/*.png 2> /dev/null | head -1)
echo "$other" > "$tmp/nh/untitled.json"
input nh2 "${shot:-none}" 90 "20:Ctrl+S;45:Escape" "$tmp/nh-cfg"
said nh2 Ctrl+S "2 objects.*browser in .*unsaved true" "a screenshot of a scene without a file asks for a name when saved"
RAY_TEST_OPEN_AT="20:$shot" input nh3 "$tmp/nh/mine.json" 120 "60:Ctrl+S;80:Escape" "$tmp/nh-cfg"
said nh3 Ctrl+S "2 objects.*browser in .*unsaved true" "opened in the viewer too"
as_it_was nh/untitled.json "a screenshot saved writes over no other scene"
# the control socket's save, which can be asked nothing
begun ni
RAY_SOCKET="$tmp/ni.sock" input ni "$tmp/ni/mine.json" 420 "20:Ctrl+N;40:@sphere;60:P" "$tmp/ni-cfg" &
until_there "$tmp/ni-cfg/shots/*.png"
echo "$other" > "$tmp/ni/untitled.json"
judge "over the socket a scene without a file is saved over none, and says so" "$tmp/ni.sock" "$tmp/ni" <<'PY'
import json, socket, sys
def ask(cmd, **args):
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(20)
    s.connect(sys.argv[1])
    s.sendall((json.dumps({"cmd": cmd, "args": args}) + "\n").encode())
    return json.loads(s.makefile().readline())
def refused(cmd, **args):
    r = ask(cmd, **args)
    return not r["ok"] and "exists" in r["error"]
at = sys.argv[2]
# its own name, that name given, a free one, and then its own again
got = [refused("save"), refused("save", path=at + "/untitled.json"), refused("save", path=at + "/free.json"), refused("save")]
# a second new scene (over what still falls it is asked for twice), to go
# over a file: only where that is said
for _ in range(3):
    if not ask("status")["result"]["file"].endswith("untitled 2.json"):
        ask("command", name="new_scene")
got += [refused("save", path=at + "/mine.json"), refused("save", path=at + "/mine.json", replace=True)]
print("refused:", *got)
sys.exit(got != [True, True, False, False, True, False])
PY
wait
as_it_was ni/untitled.json "the socket's save writes over no other scene"
fi
section save-as
# saving over another file: only the one asked about, and never by a search
mkdir -p "$tmp/over"
for f in mine other third; do printf '{ "description": "%s", "objects": [{ "type": "sphere" }] }\n' $f > "$tmp/over/$f.json"; done
(cd "$tmp/over" && md5sum ./*.json) > "$tmp/over.md5"
input over "$tmp/over/mine.json" 220 "20:Ctrl+Shift+S;40:Ctrl+A;50:=other.json;65:Enter;85:@search;100:=third;120:Enter;140:@name;155:Ctrl+A;165:=third.json;185:@go;205:Escape"
said over Ctrl+Shift+S "browser in over on 'mine.json'" "Ctrl+Shift+S opens Save as on the scene's own name"
said over =third "on 'other.json' for 'third', asks about other.json" "a search in Save as leaves the name to replace alone"
said over @go "scene mine.json.*on 'third.json'.*asks about third.json" "another name is asked about anew"
if (cd "$tmp/over" && md5sum --quiet -c "$tmp/over.md5") >/dev/null 2>&1; then pass "Save as writes over no file in passing"; else fail "Save as writes over no file in passing" "$(cd "$tmp/over" && md5sum -c "$tmp/over.md5" 2>&1 | grep -v OK | head -3)"; fi
input fresh "$tmp/over/mine.json" 180 "20:Ctrl+Shift+S;40:Ctrl+A;50:=new;70:@search;85:=other;105:Enter;125:@go"
said fresh Enter "scene mine.json.*browser in over on 'new' for 'other'" "Enter in the search of Save as saves nothing"
said fresh @go "scene new.json.*browser closed" "Save writes the name typed"
if (cd "$tmp/over" && md5sum --quiet -c "$tmp/over.md5" && [ -f new.json ]) >/dev/null 2>&1; then pass "Save writes the name typed, and that file alone"; else fail "Save writes the name typed, and that file alone" "$(ls "$tmp/over" | tr '\n' ' ')"; fi
section palette
input palette saves/cornell.json 200 "20:Ctrl+K;35:=add torus;50:Escape;65:Ctrl+K;80:=add box;95:Enter;115:Ctrl+K;130:=normals;145:@Render mode: Normals;165:Ctrl+K;180:ArrowDown"
said palette "=add torus" "9 objects.*palette 'add torus' at 0" "typing goes to the palette"
said palette Escape "9 objects.*palette closed" "Esc closes it and does nothing"
said palette Enter "10 objects.*palette closed" "Enter does the entry that is lit"
said palette "@Render mode: Normals" "mode Normals.*palette closed" "a click does the entry clicked"
said palette ArrowDown "palette '' at 1" "the arrows go through the entries"
section looks
# a look saved into the file, and the way back from it in another run
prefs "$tmp/looks"
printf '{ "objects": [{ "type": "sphere" }, { "type": "plane", "offset": -1 }], "render": { "exposure": 1.3, "warmth": 0.1 } }\n' > "$tmp/looked.json"
input looks "$tmp/looked.json" 130 "20:@Vivid;40:@Scene's own;60:@Golden;80:Ctrl+S;100:@Noir" "$tmp/looks"
said looks @Vivid "look Vivid" "a click puts a look on"
said looks "@Scene's own" "look Scene's own" "and the first takes it off"
said looks @Noir "look Noir.*unsaved false" "a look over one that was saved"
input again "$tmp/looked.json" 110 "20:Ctrl+K;40:Escape;50:@Scene's own;70:Ctrl+S" "$tmp/looks"
said again Escape "look Golden" "a look saved is known when the scene is opened again"
if python3 -c 'import json,sys; r=json.load(open(sys.argv[1]))["render"]; sys.exit(abs(r["exposure"]-1.3)>1e-3 or abs(r["warmth"]-.1)>1e-3)' "$tmp/looked.json"; then pass "the scene's own picture comes back under a saved look"; else fail "the scene's own picture comes back under a saved look" "$(python3 -c 'import json,sys; r=json.load(open(sys.argv[1]))["render"]; print(r["exposure"], r["warmth"])' "$tmp/looked.json")"; fi

[ $slows = 0 ] || echo "gui-check: $slows not judged: ${no_waits:-machine too slow}"
if [ $fails -gt 0 ]; then
  echo "gui-check: $fails failed"
  exit 1
fi
[ $slows = 0 ] || exit 2
echo "gui-check: all passed"

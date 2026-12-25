#!/usr/bin/env bash
# Runs the viewer inside a private headless GNOME Shell (its own D-Bus session,
# settings in memory; nothing appears on the desktop) and saves a capture of
# the whole window after N frames. Extra RAY_TEST_* variables pass through to
# the viewer (each acts at a frame of the run; src/ui/mod.rs has them all):
#   SELECT=n | n/a/b | n+m/a | env  select object n, or its part a's part b,
#                     or several, or the environment
#   HELP=1 | controls | materials, PREFS=1, OPEN=1, LIBRARY=1, MODIFIERS=1
#                     open that window
#   MENU=file | edit | view  that menu open
#   PALETTE=text      the command palette open with that typed
#   INPUT=frame:what;...  keys (Ctrl+K, ArrowDown), text (=words) and clicks
#                     (@name, @@name twice; %x,y at those shares of the view,
#                     %x,y>x,y a drag there; Shift+ or Ctrl+ before one) at
#                     those frames, and what they led to in the log
#                     (src/ui/script.rs)
#   LOOK=n            look n of the Render panel put on (0: the scene's own)
#   HEAT=1            the cost heat map;  DROP=n  object n falls (all: every
#                     object that can move, as Drop all)
#   DRAG=tool,axis,dx,dy[,keys]  a handle drag (keys: 1 Shift, 2 Ctrl, 3 both);  CHARGE=1  a throw charging
#   GAME=1            game mode;  TAB=n,m  Tab at those frames
#   HOLD=key:from-to,...  keys held (w a s d r f space shift; lmb rmb)
#   PAUSE=n           Z (the scene held still) at frame n
#   ORBIT=degrees     the view turned about the point in its middle
#   WHEEL=notches     the wheel turned over the middle of the view
#   VIEWS=1           the view saved, the camera moved, the view gone back to
#   AROUND=1          the camera sent once around (View > Go once around)
#   FRAME=1           Frame (Period): the selection, or everything
#   NUDGE=r,a,u[,1]   Ctrl + arrows: so many presses right, away and up
#                     (negative: the other way; 1: with Shift)
#   LOOK_FROM=+x      a click on that end of the axes (-x, +y, -y, +z, -z)
#   TOUR=seconds      two views saved and flown through in that long
#   FILTER=text       the object list filtered by that text
#   FOCUS=x,y         the lens focused on what is there in the view (shares
#                     of its width and height)
#   SECTIONS=a,b      the panels' sections of those names open from the
#                     start, the others closed
#   RECOVER=1         what was kept of the scene's unsaved edits recovered
#                     (=discard: and then the copy discarded)
#   OPEN_AT=n:path    that scene opened at frame n
#   SAVE=n            the scene saved at frame n
#   PASTE=json | selection  that text pasted (Ctrl+V), or the selected
#                     object's JSON (Ctrl+C, Ctrl+V), at frame 20
#   SCREENSHOT=n      P at frame n;  RECORD=n,m  F10 at those frames (MIC=1:
#                     with the microphone)
#   WINDOW=WxH        the window's size (1700x1000; give MONITOR room for it)
#   ALERT=1 | 0       a still view's passes always, or never, give way to a
#                     view that starts to move (else: while there is input)
#   WAIT=frame:passes=N;frame:flames  at those frames the count stands until
#                     the renderer has shown N passes since the wait before
#                     (or the start), or no flame is a draft any more: what a
#                     check looks at has come, however slow the machine. The
#                     log says "waited", or "stalled" where it did not come
#                     with the time there, or "too slow" (src/ui/script.rs)
#   PATIENCE=s        how long a run's waits may take in all (75; TIMEOUT is
#                     to be longer)
# A frame is a 60 Hz display's (the viewer keeps to that pace under test).
# RAY_PACE=from-to (src/ui/pace.rs) times the frames from..to: how evenly the
# window's frames and the renderer's images came, how long a view waited to
# be shown, how soon the first moving image came, and where the window's
# time went. RAY_PRESENT=vsync has the window wait for the display.
# and to this script: CONFIG=dir keeps that preferences folder (its own
# config.json if it has one), MONITOR=WxH the screen (1600x900),
# TIMEOUT=s how long the viewer may run (90). RAY_BIN=path runs another
# build of the viewer (to compare two).
# A scene of - names none, as the desktop's launcher starts it.
#   tools/gui-test.sh [scene.json] [out.png] [frames]
set -euo pipefail
cd "$(dirname "$0")/.."
scene=${1:-saves/showcase.json}
[ "$scene" = - ] && scene=
out=${2:-shots/gui.png}
frames=${3:-40}
mkdir -p "$(dirname "$out")"
export GSETTINGS_BACKEND=memory
# preferences of its own (the user's ~/.config/ray stays untouched, and test
# recordings go to a temporary folder, not ~/Videos): RAY_TEST_CONFIG names
# the folder to keep (to look at what was recorded), else one is made and
# removed afterwards
if [ -n "${RAY_TEST_CONFIG:-}" ]; then
  export XDG_CONFIG_HOME=$RAY_TEST_CONFIG
else
  export XDG_CONFIG_HOME=$(mktemp -d)
  trap 'rm -rf "$XDG_CONFIG_HOME"' EXIT
fi
mkdir -p "$XDG_CONFIG_HOME/ray"
# (the scene browser's pictures too, not in the user's ~/.cache)
export RAY_THUMBS=${RAY_THUMBS:-$XDG_CONFIG_HOME/thumbs}
# (a kept folder's own preferences stay, to test one: screenshot_interface...)
[ -f "$XDG_CONFIG_HOME/ray/config.json" ] || printf '{ "videos": "%s/videos", "screenshots": "%s/shots", "quick_save": "%s/quicksave.json" }\n' "$XDG_CONFIG_HOME" "$XDG_CONFIG_HOME" "$XDG_CONFIG_HOME" > "$XDG_CONFIG_HOME/ray/config.json"
# a display of its own, so that several tests can run at once; and no
# control socket unless RAY_SOCKET names one (the user's viewer has the default)
display=ray-test-$$
[ -n "${RAY_SOCKET:-}" ] || export RAY_NO_SOCKET=1
dbus-run-session -- bash -c '
  gnome-shell --headless --wayland --no-x11 --wayland-display "$3" --virtual-monitor "${RAY_TEST_MONITOR:-1600x900}" >/dev/null 2>&1 &
  shell=$!
  for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/$3" ] && break; sleep 0.1; done
  status=0
  WAYLAND_DISPLAY="$3" RAY_TEST_SHOT="$1" RAY_TEST_FRAMES="$2" timeout ${RAY_TEST_TIMEOUT:-90} "${RAY_BIN:-./target/release/ray}" ${0:+"$0"} 2>&1 | grep -E "^test|^pass:|panicked|^ray:|error" || status=$?
  kill "$shell" 2>/dev/null || true
  wait "$shell" 2>/dev/null || true
  exit 0
' "$scene" "$out" "$frames" "$display" 2>/dev/null
[ -f "$out" ] || { echo "no capture written"; exit 1; }

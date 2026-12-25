#!/usr/bin/env bash
# Drives a viewer through the MCP server (`ray mcp`), as an assistant would,
# and checks every answer: a private headless GNOME Shell and viewer on a
# socket of their own, with preferences of their own (the quick save slot,
# screenshots and videos in a temporary folder: the user's are never
# touched), a copy of a saved scene opened, then edits, undo, a refused edit,
# commands by name, the quick save, a screenshot, screenshots reopened as their moment, saving (and failing to), get_out,
# game mode walking on held keys, a steady recording (its frames as many
# as the scene's clock moved on: 30 a second, at the preferences' size), and
# render_video (a size of its own, ending by itself after its seconds),
# raycast's precision from far off, and a screenshot while things fall (of
# the view whole, though a moving view is drawn at fewer pixels). Then a
# second viewer in which the pointer counts as at work on something all the
# time (RAY_TEST_DRAFT), on a scene with a fractal flame: a change of the
# flame shows as a quick draft, and a screenshot and a video are of the
# flame in full. And water, whose ducks take the scene round three sets of
# shape structures: the GPU's kernels are built once for each, not at every
# change.
# A line a check: ok, FAIL, or slow (not judged: the machine too slow for what
# it needs to come in the time it has; counted by itself, and no pass), its
# request's number, its name, and after a bar what was measured.
# Exit 1 when an answer is wrong, 2 when none is but one could not be judged.
#   tools/mcp-check.sh
# RAY_BIN=path drives another build; RAY_CHECK_LOGS=dir keeps the viewers'
# logs, the requests and the answers there.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
finish() {
  [ -z "${RAY_CHECK_LOGS:-}" ] || { mkdir -p "$RAY_CHECK_LOGS" && cp "$tmp"/*.log "$tmp"/*.jsonl "$RAY_CHECK_LOGS/" 2> /dev/null; } || true
  rm -rf "$tmp"
}
trap finish EXIT
mkdir -p "$tmp/ray"
printf '{ "videos": "%s/videos", "screenshots": "%s/shots", "quick_save": "%s/quicksave.json" }\n' "$tmp" "$tmp" "$tmp" > "$tmp/ray/config.json"
cp saves/playground.json "$tmp/first.json"
cp saves/cornell.json "$tmp/second.json"
cp saves/water.json "$tmp/water.json"
cp saves/showcase.json "$tmp/showcase.json"
cp saves/flames.json "$tmp/flames.json"
printf '{ "objects": [{ "type": "plane", "name": "ground" }, { "type": "box", "name": "crate", "size": [0.5, 0.5, 0.5], "position": [1, 2, 0] }, { "type": "sphere", "name": "ball", "radius": 0.3, "position": [-1, 0.3, 0] }] }\n' > "$tmp/iso.json"
printf '{ "environment": { "rain": 0.6 }, "objects": [{ "type": "plane" }, { "type": "box", "size": [1, 1, 1], "position": [0, 0.5, -3], "locked": true }] }\n' > "$tmp/rain.json"
printf '{ "objects": [{ "type": "box", "name": "floor", "size": [6, 0.1, 5], "position": [0, -0.05, 0], "locked": true }, { "type": "box", "name": "back wall", "size": [6, 2.7, 0.1], "position": [0, 1.35, -2.55], "locked": true }, { "type": "box", "name": "ceiling", "size": [6, 0.1, 5], "position": [0, 2.75, 0], "locked": true }, { "type": "union", "name": "bridge", "position": [1.6, 0, 1], "children": [{ "type": "box", "name": "deck", "size": [2, 0.4, 1], "position": [0, 0.2, 0] }, { "type": "box", "name": "near rail", "size": [2, 0.8, 0.1], "position": [0, 0.4, 0.5] }, { "type": "box", "name": "far rail", "size": [2, 0.8, 0.1], "position": [0, 0.4, -0.5] }] }] }\n' > "$tmp/build.json"
printf '{ "objects": [{ "type": "plane" }, { "type": "emitter", "rate": 120, "lifespan": 0, "physics": true, "max": 1200, "position": [0, 1, 0], "speed": 4, "spread": 40, "emit": { "type": "sphere", "radius": 0.03 } }] }\n' > "$tmp/emit-solid.json"
printf '{ "objects": [{ "type": "flame", "name": "flame", "preset": "seahorse", "points": 2, "resolution": 64, "position": [0, 2, 0] }] }\n' > "$tmp/flame.json"
# (its viewers play nothing aloud)
export RAY_NO_SOUND=1
export XDG_CONFIG_HOME=$tmp GSETTINGS_BACKEND=memory RAY_SOCKET=$tmp/viewer.sock TMPDIR_CHECK=$tmp
python3 - "$tmp" <<'PY'
import json, sys
t = sys.argv[1]
reqs = [
    ("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "check", "version": "1"}}),
    ("tools/list", {}),
    ("viewer_status", {}),
    ("open_scene", {"path": f"{t}/second.json"}),
    ("list_objects", {}),
    ("add_object", {"node": {"type": "sphere", "radius": 0.2, "position": [0, 1.2, 0], "name": "check ball"}}),
    ("list_objects", {}),
    ("update_object", {"object": "check ball", "set": {"radius": 0.3}}),
    ("undo", {}),
    ("undo", {}),
    ("list_objects", {}),
    ("add_object", {"node": {"type": "no such shape"}}),
    ("run_command", {"name": "headlight"}),
    ("run_command", {"name": "fly"}),
    ("run_command", {"name": "duplicate"}),
    ("quick_save", {}),
    ("quick_load", {}),
    ("screenshot", {"width": 200, "samples": 2, "timeout": 20}),
    ("raycast", {"x": 0, "z": 0}),
    ("save_scene", {"path": "/proc/not/here.json"}),
    ("save_scene", {"path": f"{t}/saved.json"}),
    ("run_command", {"name": "game_mode"}),
    ("viewer_status", {}),
    ("hold_keys", {"keys": ["w"], "seconds": 1.0}),
    ("screenshot", {"width": 64, "samples": 100000, "timeout": 1.5}),
    ("viewer_status", {}),
    ("set_preferences", {"set": {"video_steady": True, "video_size": [320, 180], "video_steady_samples": 2, "screenshot_samples": 4, "screenshot_size": [640, 360]}}),
    ("run_command", {"name": "record_video"}),
    ("glide_camera", {"turn_degrees": 30, "seconds": 1.0}),
    ("until", {"recorded": 3, "within": 4}),
    ("run_command", {"name": "record_video"}),
    ("screenshot", {"width": 64, "samples": 100000, "timeout": 2}),
    ("set_preferences", {"set": {"no_such_preference": 1}}),
    ("glide_camera", {"turn_degrees": 5, "seconds": 10.0}),
    ("glide_camera", {"turn_degrees": 5, "seconds": 1.0, "queue": True}),
    ("render_video", {"width": 256, "height": 144, "samples": 4, "seconds": 0.5}),
    ("render_video", {}),
    # (a second session, once the video is whole: a steady frame stops at its
    # samples, so no screenshot waits)
    ("--", {}),
    ("viewer_status", {}),
    ("render_video", {"stop": True}),
    # (a fractal's hit from 900 m up lands where one from 2 m up does: the
    # march stops within a pixel's footprint as seen from the ray's start)
    ("add_object", {"node": {"type": "mandelbulb", "power": 8, "iterations": 10, "scale": 1, "position": [0, 40, 0], "name": "check bulb"}}),
    ("raycast", {"x": 0.11, "z": 0.07}),
    ("raycast", {"origin": [0.11, 42, 0.07], "direction": [0, -1, 0]}),
    # (screenshots carry the moment: one with the free camera, one in game
    # mode; a third session opens them, their names known by then)
    ("run_command", {"name": "game_mode"}),
    ("set_camera", {"position": [0.123456789012, 1.5, 3.25], "yaw_degrees": 12.5, "pitch_degrees": -7.25}),
    ("run_command", {"name": "screenshot"}),
    ("get_scene", {}),
    ("run_command", {"name": "game_mode"}),
    ("run_command", {"name": "screenshot"}),
    ("--", {}),
    ("open_scene", {"path": f"{t}/first.json"}),
    ("open_scene", {"path": "@SHOT1@"}),
    ("get_scene", {}),
    ("open_scene", {"path": "@SHOT2@"}),
    # (get out: the walker, put inside the check bulb, comes into game mode
    # as small as it gets, stuck; out it goes, as tall. Then the camera,
    # inside it out of game mode)
    ("set_camera", {"position": [0, 40, 0]}),
    ("viewer_status", {}),
    ("run_command", {"name": "get_out"}),
    ("run_command", {"name": "get_out"}),
    ("run_command", {"name": "game_mode"}),
    ("set_camera", {"position": [0, 40, 0]}),
    ("raycast", {"origin": [0, 40, 0], "direction": [1, 0, 0]}),
    ("run_command", {"name": "get_out"}),
    ("get_scene", {}),
    ("run_command", {"name": "get_out"}),
    # (a screenshot while things fall: the view drawn whole for it, though a
    # moving view is drawn at fewer pixels, here far fewer: a frame rate no
    # frame of this size holds)
    # (a scene just opened: its first moving frames say what a frame takes,
    # so the moving view's size is asked for until it is the smaller one:
    # after a set 0.6 s it was a race with those frames)
    ("open_scene", {"path": f"{t}/first.json"}),
    ("set_render_settings", {"set": {"motion_fps": 240}}),
    ("drop_all", {}),
    ("until", {"moving": "smaller", "within": 20}),
    ("viewer_status", {}),
    ("screenshot", {"width": 128, "samples": 4, "timeout": 5}),
    ("set_render_settings", {"set": {"motion_fps": "display"}}),
    # (the scene held still, and let go on)
    ("run_command", {"name": "pause"}),
    ("run_command", {"name": "pause"}),
    # (a view saved under a name, the camera moved away, the view gone back to)
    ("set_camera", {"position": [1.25, 2.5, 6.125], "yaw_degrees": 20, "pitch_degrees": -15, "save_view": "check view"}),
    ("set_camera", {"position": [9, 9, 9], "yaw_degrees": 100}),
    ("set_camera", {"view": "check view"}),
    ("set_camera", {"view": "no such view"}),
    ("get_scene", {}),
    # (round a point: half way round in 0.4 s; then once around, by its command)
    ("set_camera", {"position": [0, 2, 6], "look_at": [0, 2, 0]}),
    ("glide_camera", {"orbit_degrees": 180, "around": [0, 2, 0], "seconds": 0.4, "even": True}),
    ("viewer_status", {}),
    ("set_camera", {}),
    ("run_command", {"name": "go once around"}),
    ("glide_camera", {"orbit_degrees": 90, "seconds": 0.2}),
    # (through the saved views: a second one saved, then all of them, then one that is not there)
    ("set_camera", {"position": [3, 1.5, -2], "yaw_degrees": 200, "pitch_degrees": -5, "save_view": "far side"}),
    ("glide_camera", {"through_views": True, "seconds": 0.5}),
    ("glide_camera", {"through_views": ["check view", 9]}),
    # (a turntable recorded: it starts with as many frames as its turn has, and is stopped)
    ("run_command", {"name": "record once around"}),
    ("render_video", {"stop": True}),
    # (waiting: for the recording's file, for a glide to end, for a time, and for what is not there to wait for)
    ("wait", {"for": "recording", "timeout": 20}),
    ("set_camera", {"position": [0, 2, 6], "look_at": [0, 2, 0]}),
    ("glide_camera", {"orbit_degrees": 180, "around": [0, 2, 0], "seconds": 0.4, "even": True}),
    ("wait", {}),
    ("set_camera", {}),
    ("glide_camera", {"turn_degrees": 5, "seconds": 30}),
    ("wait", {"timeout": 0.3}),
    ("wait", {"seconds": 0.2}),
    ("wait", {"for": "the paint to dry"}),
    # (a flame added with nothing dragged in the window: a quick draft for
    # the moment it takes to draw, then in full by itself)
    ("add_object", {"node": {"type": "flame", "name": "check flame", "preset": "seahorse", "points": 2, "resolution": 64, "position": [0, 2, 0]}}),
    ("wait", {"seconds": 1}),
    # (the second viewer, the pointer at work all the time: a change of its
    # flame is a draft; a screenshot and a video are of the flame in full)
    ("--viewer", {}),
    ("viewer_status", {}),
    ("update_object", {"object": "flame", "set": {"gamma": 2.5}}),
    ("viewer_status", {}),
    ("screenshot", {"width": 160, "samples": 2, "timeout": 30}),
    ("viewer_status", {}),
    ("update_object", {"object": "flame", "set": {"gamma": 3.0}}),
    ("viewer_status", {}),
    ("render_video", {"seconds": 0.2, "width": 160, "height": 90, "samples": 1}),
    ("viewer_status", {}),
    ("wait", {"for": "recording", "timeout": 30}),
    ("viewer_status", {}),
    # (drafts over, with no screenshot or video: the flame is drawn in full
    # by itself, as when a drag is let go; here the preference turned off.
    # And with it off, no drafts)
    ("update_object", {"object": "flame", "set": {"gamma": 3.5}}),
    ("viewer_status", {}),
    ("set_preferences", {"set": {"draft_flames": False}}),
    ("viewer_status", {}),
    ("update_object", {"object": "flame", "set": {"gamma": 4.0}}),
    ("viewer_status", {}),
    # (a moving frame's bounces: four at most, unless the setting says none)
    ("set_render_settings", {"set": {"bounces": 8}}),
    ("viewer_status", {}),
    ("set_render_settings", {"set": {"motion_bounces": 0}}),
    ("viewer_status", {}),
    # (water: a duck comes every 1.25 s, growing in, flying and landing,
    # each another shape structure. The first seconds see every set there
    # is; after them no kernel is begun, where two were at every change)
    ("open_scene", {"path": f"{t}/water.json"}),
    ("wait", {"seconds": 6}),
    ("wait", {"seconds": 4}),
    # (a scene whose emitter never rests, the showcase's fountain: a
    # screenshot is of the picture as it is, at once, and of the view whole;
    # it used to wait out its time for samples that never came)
    ("open_scene", {"path": f"{t}/showcase.json"}),
    ("wait", {"seconds": 1}),
    ("screenshot", {"width": 160, "samples": 16, "timeout": 12}),
    ("viewer_status", {}),
    # (a scene of flames opened, drafts allowed again: they show as quick
    # drafts first, a picture at once, and are there in full soon after by
    # themselves, the pointer at work or not (it has changed nothing in this
    # scene); opened again once another scene has had them forgotten, a
    # screenshot asked for straight away is of the flames in full)
    ("set_preferences", {"set": {"draft_flames": True}}),
    ("open_scene", {"path": f"{t}/flames.json"}),
    ("viewer_status", {}),
    ("until", {"flames": "in full", "within": 66}),
    ("open_scene", {"path": f"{t}/water.json"}),
    ("open_scene", {"path": f"{t}/flames.json"}),
    ("screenshot", {"width": 160, "samples": 4, "timeout": 12}),
    ("viewer_status", {}),
    # (an emitter of 120 small solid copies a second: with hundreds in
    # motion the physics, which has 10 ms of each frame of the window, lets
    # time go and says how much. A video rendered a frame at a time takes
    # every step all the same: the viewer says so on its log if one did not)
    ("open_scene", {"path": f"{t}/emit-solid.json"}),
    ("wait", {"seconds": 6}),
    ("render_video", {"seconds": 0.3, "width": 160, "height": 90, "samples": 1}),
    ("wait", {"for": "recording", "timeout": 60}),
    ("viewer_status", {}),
    # (the selection: its outline switched off and on, not shown in game
    # mode, and deselect, which a second time has nothing to do)
    ("open_scene", {"path": f"{t}/flame.json"}),
    ("select_object", {"object": "flame"}),
    ("viewer_status", {}),
    ("run_command", {"name": "selection_outline"}),
    ("run_command", {"name": "selection_outline"}),
    ("run_command", {"name": "game_mode"}),
    ("run_command", {"name": "game_mode"}),
    ("run_command", {"name": "deselect"}),
    ("run_command", {"name": "deselect"}),
    # (an object shown alone: only the view. The scene has no edit and no
    # undo step for it, the physics goes on with everything, what was
    # out of the picture too, and the file saved is the whole scene)
    ("open_scene", {"path": f"{t}/iso.json"}),
    ("select_object", {"object": "ball"}),
    ("run_command", {"name": "isolate_selection"}),
    ("run_command", {"name": "undo"}),
    ("run_command", {"name": "drop_all"}),
    ("wait", {"seconds": 1.5}),
    ("get_scene", {}),
    ("save_scene", {"path": f"{t}/iso-saved.json"}),
    ("run_command", {"name": "isolate_selection"}),
    # (building: looked at from elsewhere, and checked, nothing of the
    # user's changes, not even what the view has gathered; what is placed
    # stands on the surface, not on a box round it; several changes are one
    # step to undo)
    ("open_scene", {"path": f"{t}/build.json"}),
    ("set_camera", {"position": [1.1, 1.7, 2.3], "look_at": [0, 1, 0], "fov_degrees": 61}),
    ("select_object", {"object": "bridge"}),
    ("screenshot", {"width": 64, "samples": 4, "timeout": 30}),
    ("wait", {"seconds": 1}),
    ("get_scene", {}),
    ("screenshot", {"views": ["front", "right", "top", "corner"], "width": 400, "samples": 1}),
    ("screenshot", {"position": [0, 1.5, 2], "look_at": [0, 0.5, 0], "width": 200, "samples": 1, "light": True}),
    ("screenshot", {"object": "bridge", "views": ["top"], "alone": True, "width": 200, "samples": 1}),
    ("check_scene", {}),
    ("get_scene", {}),
    ("run_command", {"name": "undo"}),
    ("add_objects", {"nodes": [
        {"type": "box", "name": "table", "size": [1.2, 0.7, 0.8], "position": [-1, 0, 0], "place": {"on": "floor"}, "material": "oak"},
        {"type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1, "place": {"on": "table"}},
        {"type": "box", "name": "cart", "size": [0.8, 0.3, 0.6], "position": [1.6, 3, 1], "place": {"on": "bridge"}},
        {"type": "box", "name": "chest", "size": [0.9, 0.8, 0.4], "position": [-1, 0, -1], "place": {"on": "floor", "against": "back wall"}}]}),
    ("list_objects", {}),
    ("undo", {}),
    ("list_objects", {}),
    ("undo", {"redo": True}),
    ("update_object", {"updates": [{"object": "table", "move": [0.2, 0, 0]}, {"object": "cup", "place": {"on": "table"}}, {"object": "bridge/near rail", "set": {"size": [2, 0.9, 0.1]}}]}),
    ("get_scene", {"object": "bridge/near rail"}),
    ("undo", {}),
    ("list_objects", {}),
    ("update_object", {"object": "cart", "move": [0, 0.03, 0]}),
    ("update_object", {"object": "chest", "move": [0, -0.02, 0]}),
    ("check_scene", {}),
    ("list_objects", {}),
    ("add_object", {"node": {"type": "union", "name": "lamp", "children": [{"type": "cube", "name": "foot"}]}}),
    ("set_material", {"name": "planks", "definition": {"color": [0.5, 0.3, 0.2], "texture": "planks"}}),
    ("add_object", {"node": {"type": "cylinder", "name": "post", "lenght": 2, "position": [-2.5, 0.5, 2]}}),
    ("list_objects", {}),
    ("describe_scene_format", {}),
    ("describe_scene_format", {"about": ["torus", "materials"]}),
    # (what the tools' texts say of a new scene: over unsaved edits it asks
    # first, and it goes over no file that is there unless told to)
    ("run_command", {"name": "new_scene"}),
    ("run_command", {"name": "new_scene"}),
    ("save_scene", {"path": f"{t}/build.json"}),
    ("save_scene", {"path": f"{t}/build.json", "replace": True}),
    # the page's example as it is written, in a new scene as it is made; then
    # a shelf by its name, a table under what stands on it, a part looked at,
    # and a place that is none
    ("add_objects", {"nodes": json.loads(open("src/ui/format.rs").read().split('EXAMPLE: &str = r#"')[1].split('"#')[0])}),
    ("check_scene", {}),
    ("add_objects", {"nodes": [
        {"type": "union", "name": "bookcase", "position": [1.5, 0, -0.5], "children": [
            {"type": "box", "name": "middle", "size": [0.8, 0.02, 0.3], "position": [0, 0.6, 0]}, {"type": "box", "name": "top", "size": [0.8, 0.02, 0.3], "position": [0, 1.19, 0]},
            {"type": "box", "size": [0.02, 1.2, 0.3], "position": [0.39, 0.6, 0]}, {"type": "box", "size": [0.02, 1.2, 0.3], "position": [-0.39, 0.6, 0]}]},
        {"type": "cylinder", "name": "vase", "radius": 0.05, "height": 0.25, "place": {"on": "bookcase"}},
        {"type": "box", "name": "book", "size": [0.03, 0.2, 0.15], "place": {"on": "bookcase/middle"}},
        {"type": "sphere", "name": "apple", "radius": 0.04, "position": [0.1, 0, -0.4], "place": {"on": "table"}}]}),
    ("list_objects", {}),
    ("update_object", {"object": "table", "place": {"on": True}}),
    ("update_object", {"object": "table", "move": [0, 0.03, 0]}),
    ("undo", {}),
    ("update_object", {"object": "apple #7", "move": [0.05, 0, 0]}),
    ("list_objects", {}),
    ("update_object", {"object": "lamp", "move": [1e300, 0, 0]}),
    ("screenshot", {"object": "lamp/foot", "views": ["front"], "width": 200, "samples": 1}),
    # what a session that built a lake stumbled over: nothing to deselect, a
    # picture of a shape, one field of what a mirror mirrors
    ("run_command", {"name": "deselect"}),
    ("run_command", {"name": "deselect"}),
    ("screenshot", {"width": 256, "height": 144, "samples": 1}),
    ("update_object", {"object": "table/1", "set": {"child": {"size": [0.06, 0.71, 0.06]}}}),
    ("get_scene", {"object": "table/1"}),
    # heights at many places in one call: of what is highest there, and of the
    # floor under it
    ("raycast", {"points": [[0, -0.5], [5, 5], [1.7, -0.5]]}),
    ("raycast", {"points": [[0, -0.5], [5, 5], [1.7, -0.5]], "object": "floor"}),
    ("raycast", {"points": [[0, -0.5], [5]]}),
    # (rain, which in game mode never stops: it hangs while a screenshot
    # gathers the samples asked for, and falls on after)
    ("open_scene", {"path": f"{t}/rain.json"}),
    ("run_command", {"name": "game_mode"}),
    ("wait", {"seconds": 0.5}),
    ("screenshot", {"width": 160, "samples": 6, "timeout": 60}),
    ("wait", {"seconds": 0.3}),
    ("viewer_status", {}),
    # an object shown alone, and changed meanwhile: the view shows the change
    ("run_command", {"name": "game_mode"}),
    ("open_scene", {"path": f"{t}/iso.json"}),
    ("select_object", {"object": "ball"}),
    ("set_camera", {"position": [-1, 0.3, 1.2], "look_at": [-1, 0.3, 0], "fov_degrees": 40}),
    ("run_command", {"name": "isolate_selection"}),
    ("screenshot", {"width": 64, "samples": 2, "timeout": 30}),
    ("update_object", {"object": "ball", "set": {"material": {"color": [1, 0, 0], "emission": [2, 0, 0]}}}),
    ("viewer_status", {}),
    ("screenshot", {"width": 64, "samples": 2, "timeout": 30}),
    ("run_command", {"name": "isolate_selection"}),
]
out, sessions = open(f"{t}/requests.jsonl", "w"), 1
def start():
    print(json.dumps({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": reqs[0][1]}), file=out)
    print(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}), file=out)
start()
for i, (name, args) in enumerate(reqs[1:], 1):
    if name == "--":
        sessions += 1
        out = open(f"{t}/requests{sessions}.jsonl", "w")
        start()
    elif name == "--viewer":
        out = open(f"{t}/requests-flame.jsonl", "w")
        start()
    elif name == "until":
        print(json.dumps({"id": i, "until": args}), file=out)
    elif name == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "id": i, "method": "tools/list", "params": {}}), file=out)
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": i, "method": "tools/call", "params": {"name": name, "arguments": args}}), file=out)
PY
# A session's requests handed to `ray mcp`, each once the one before it is
# answered. One is not the server's but this program's: "until" asks for the
# viewer's status again and again until
#   "recorded": n     a steady recording has gone on for "within" seconds and
#                     has n frames; without them, for so many seconds in which
#                     the viewer had the cores it asked for (where it had half
#                     of them, twice as many by the clock)
#   "moving": ...     things fall and the moving view is drawn at fewer pixels
#                     (well under the view's), after 0.6 seconds at the least
#                     and "within" so many in which the viewer had the cores
#                     it asked for; what has come to rest is dropped again
#   "flames": ...     no flame shows as a draft, "within" so many seconds of
#                     the processor's time spent on drawing them
# and answers with that status, and with how it went: come; late (there was
# the time, and it did not come: a fault); or slow (MOST seconds by the clock
# were not enough for the machine to give it that time: not to be judged).
# (The recording was held open by a screenshot asked for with more samples
# than there would be and a timeout of four seconds; but one is answered at
# once while a steady recording goes on, so it lasted twenty to sixty
# milliseconds, and whether three frames were in it was a race. The flames
# were given three seconds by the clock, which two busy cores need ten for.)
cat > "$tmp/drive.py" <<'PY'
import glob, json, os, subprocess, sys, time
MOST = 100
ray, viewer, requests, answers = sys.argv[1:]
server = subprocess.Popen([ray, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)

def ask(d):
    server.stdin.write(json.dumps(d) + "\n")
    server.stdin.flush()
    while "id" in d:
        line = server.stdout.readline()
        if not line:
            sys.exit("ray mcp ended")
        if json.loads(line).get("id") == d["id"]:
            return json.loads(line)

def threads(of=""):
    """The seconds the viewer's threads of that name had a core, and stood
    ready for one while others had it."""
    ran = ready = 0
    for t in glob.glob(f"/proc/{viewer}/task/*"):
        try:
            if open(f"{t}/comm").read().startswith(of):
                a, b = open(f"{t}/schedstat").read().split()[:2]
                ran, ready = ran + int(a) * 1e-9, ready + int(b) * 1e-9
        except (OSError, ValueError):
            pass
    return ran, ready

def until(i, what):
    flames, falling = "flames" in what, "moving" in what
    name = "flame-aside" if flames else ""
    began = last = worked = time.time()
    (ran0, ready), had = threads(name), 0.0
    ran = ran0
    while True:
        answer = ask({"jsonrpc": "2.0", "id": i, "method": "tools/call", "params": {"name": "viewer_status", "arguments": {}}})
        try:
            status = json.loads(answer["result"]["content"][0]["text"])
        except (KeyError, IndexError, ValueError):
            status = {}
        steady = (status.get("recording") or {}).get("steady") or {}
        if falling:
            (a, b), (w, h) = status.get("moving_size") or (0, 0), status.get("render_size") or (0, 0)
            falls = (status.get("falling_objects") or 0) > 0
            come = falls and 0 < a * b < w * h * 0.8 and time.time() - began >= 0.6
            if not falls:
                ask({"jsonrpc": "2.0", "id": i, "method": "tools/call", "params": {"name": "drop_all", "arguments": {}}})
        else:
            come = status.get("flame_drafts") == 0 if flames else steady.get("frames", 0) >= what["recorded"]
        now, (a, b) = time.time(), threads(name)
        if a > ran or b > ready:
            worked = now
        # (its own threads wait for one another too: what it could have had
        # is the cores there are for it, at most)
        asked = min(a - ran + b - ready, len(os.sched_getaffinity(0)) * (now - last))
        had += (now - last) * (min((a - ran) / asked, 1.0) if asked > 0 else 1.0)
        last, ran, ready = now, a, b
        spent = ran - ran0 if flames else had
        # (a recording goes on for those seconds by the clock whatever has
        # come: the more frames, the more there is to check)
        if come and (flames or falling or now - began >= what["within"]):
            how = "come"
        elif spent > what["within"] or now - worked > 5:
            how = "late"
        elif now - began > MOST:
            how = "come" if come else "slow"
        else:
            time.sleep(0.05 if falling else 0.25)
            continue
        answer["until"] = {"how": how, "said": f"{how} after {now - began:.1f} s, {spent:.1f} s of {'the flames threads at work' if flames else 'them with the cores it asked for'}"}
        return answer

with open(answers, "a") as out:
    for line in open(requests):
        d = json.loads(line)
        a = until(d["id"], d["until"]) if "until" in d else ask(d)
        if a:
            print(json.dumps(a), file=out, flush=True)
server.stdin.close()
server.wait()
PY
export RAY=${RAY_BIN:-./target/release/ray}
display=ray-mcp-$$
dbus-run-session -- bash -c '
  gnome-shell --headless --wayland --no-x11 --wayland-display "$1" --virtual-monitor 1600x900 >/dev/null 2>&1 &
  shell=$!
  for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/$1" ] && break; sleep 0.1; done
  WAYLAND_DISPLAY="$1" "$RAY" "$2/first.json" > "$2/viewer.log" 2>&1 &
  app=$!
  for _ in $(seq 120); do [ -S "$RAY_SOCKET" ] && break; sleep 0.5; done
  drive() { timeout 300 python3 "$2/drive.py" "$RAY" $app "$2/$3" "$2/answers.jsonl" 2>> "$2/mcp.err" || true; }
  drive "$1" "$2" requests.jsonl
  # (the second recording whole: two videos, no log left)
  for _ in $(seq 120); do [ "$(ls "$2"/videos/*.mp4 2>/dev/null | wc -l)" -ge 2 ] && ! ls "$2"/videos/*.log >/dev/null 2>&1 && break; sleep 0.5; done
  drive "$1" "$2" requests2.jsonl
  # (the screenshots just taken, oldest first, opened by the third)
  s1=$(ls -tr "$2"/shots/*.png 2>/dev/null | sed -n 1p); s2=$(ls -tr "$2"/shots/*.png 2>/dev/null | sed -n 2p)
  sed -e "s#@SHOT1@#$s1#" -e "s#@SHOT2@#$s2#" "$2/requests3.jsonl" > "$2/requests3b.jsonl"
  drive "$1" "$2" requests3b.jsonl
  kill $app 2>/dev/null; wait $app 2>/dev/null || true
  # the second viewer: the pointer at work on something all the time
  rm -f "$RAY_SOCKET"
  RAY_TEST_DRAFT=1 WAYLAND_DISPLAY="$1" "$RAY" "$2/flame.json" > "$2/viewer2.log" 2>&1 &
  app=$!
  for _ in $(seq 120); do [ -S "$RAY_SOCKET" ] && break; sleep 0.5; done
  drive "$1" "$2" requests-flame.jsonl
  kill $app 2>/dev/null; wait $app 2>/dev/null || true
  kill $shell 2>/dev/null; wait $shell 2>/dev/null || true
' _ "$display" "$tmp" >/dev/null 2>&1 || true
python3 - "$tmp" <<'PY'
import base64, json, math, os, sys
t = sys.argv[1]
ans = {}
for line in open(f"{t}/answers.jsonl"):
    d = json.loads(line)
    ans[d.get("id")] = d
fails, slows, names = [], [], set()
def check(i, name, ok, detail="", slow=False):
    """A line a check: ok, FAIL, or slow (not judged: the machine was too slow
    for what it needs to have come), its request's number, its name, the same
    from run to run, and what was measured."""
    if name in names:
        sys.exit(f"mcp-check: two checks are called '{name}'")
    names.add(name)
    if slow and not ok:
        detail = "not judged: machine too slow" + (f": {detail}" if detail else "")
        slows.append(i)
    elif not ok:
        fails.append(i)
    print(f"{'ok  ' if ok else 'slow' if slow else 'FAIL'} {i:2} {name}{' | ' if detail else ''}{detail}".replace("\n", " "))
def how(i):
    """How an "until" went (drive.py): in a word, and said whole."""
    u = ans.get(i, {}).get("until") or {}
    return u.get("how"), u.get("said")
def text(i):
    r = ans.get(i, {}).get("result", {})
    c = r.get("content", [{}])
    return next((x.get("text", "") for x in c if x.get("type") == "text"), "")
def err(i):
    return ans.get(i, {}).get("result", {}).get("isError") is True
def data(i):
    try:
        return json.loads(text(i))
    except Exception:
        return None
check(0, "initialize", "protocolVersion" in ans.get(0, {}).get("result", {}))
tools = [x["name"] for x in ans.get(1, {}).get("result", {}).get("tools", [])]
check(1, "tools/list has every tool", all(n in tools for n in ["run_command", "quick_save", "add_objects", "screenshot", "save_scene", "render_video"]))
check(2, "a viewer is running", (data(2) or {}).get("running") is True)
check(3, "open_scene opens the copy", (data(3) or {}).get("file", "").endswith("second.json"))
n0 = len(data(4) or [])
check(4, "list_objects", n0 > 3, f"{n0} of them")
check(5, "add_object", not err(5) and (data(5) or {}).get("index") == n0)
check(6, "the object is there", len(data(6) or []) == n0 + 1 and "check ball" in text(6))
check(7, "update_object", not err(7))
check(8, "undo the update", not err(8))
check(9, "undo the add", not err(9))
check(10, "back to the objects there were", len(data(10) or []) == n0)
check(11, "a bad node is refused, with the reason", err(11) and "no such shape" in text(11))
check(12, "run_command headlight", not err(12) and (data(12) or {}).get("file") is not None)
check(13, "run_command of no such command says so", err(13) and "no command" in text(13))
check(14, "run_command that cannot run now says why", err(14) and "cannot run now" in text(14))
check(15, "quick_save into the private slot", not err(15) and os.path.exists(f"{t}/quicksave.json"))
check(16, "quick_load", not err(16))
img = next((x for x in ans.get(17, {}).get("result", {}).get("content", []) if x.get("type") == "image"), None)
check(17, "screenshot is a PNG", img is not None and base64.b64decode(img["data"])[:4] == b"\x89PNG")
check(18, "raycast hits the floor", not err(18) and "point" in text(18))
check(19, "saving where it cannot says so", err(19) and "save failed" in text(19))
check(20, "save_scene writes the file", not err(20) and os.path.exists(f"{t}/saved.json"))
check(21, "run_command game_mode", not err(21))
check(22, "game mode is on", (data(22) or {}).get("game") is not None)
check(23, "hold_keys", not err(23))
f0 = ((data(22) or {}).get("game") or {}).get("feet") or [0, 0, 0]
f1 = ((data(25) or {}).get("game") or {}).get("feet") or [0, 0, 0]
moved = sum((a - b) ** 2 for a, b in zip(f0, f1)) ** 0.5
check(25, "holding w walks", moved > 0.5, f"{moved:.2f} m")
check(26, "set_preferences", not err(26) and (data(26) or {}).get("video_steady") is True)
steady = ((data(27) or {}).get("recording") or {}).get("steady")
check(27, "a steady recording starts, at most 90% busy", steady is not None and abs((steady.get("max_load") or 0) - 0.9) < 1e-3)
check(28, "glide_camera", not err(28))
import subprocess
def probe(path):
    """A video's width, height and frames (zeros: none there)."""
    if not path or not os.path.exists(path):
        return 0, 0, 0
    out = subprocess.run(["ffprobe", "-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=width,height,nb_read_frames", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.strip()
    return tuple(int(x or 0) for x in (out.split(",") + ["", "", ""])[:3])
w, h, frames = probe(((data(27) or {}).get("recording") or {}).get("file"))
c0, c1 = (data(27) or {}).get("clock", 0), (data(30) or {}).get("clock", 0)
moved = round((c1 - c0) * 30)
check(30, "the steady video has a frame for each 1/30 s the scene moved", frames >= 3 and abs(frames - moved) <= 1, f"{frames} frames, {moved} steps; {how(29)[1]}", how(29)[0] == "slow")
check(30, "the steady video is of the preferences' size, whatever the window's", (w, h) == (320, 180), f"{w} x {h}")
check(32, "an unknown preference is refused", err(32) and "no_such_preference" in text(32))
check(34, "a queued glide starts as the one before ends", ((data(34) or {}).get("starts_in") or 0) > 5)
film = data(35) or {}
check(35, "render_video starts, at its own size, at most 90% busy", not err(35) and film.get("size") == [256, 144] and film.get("frames") == 15 and abs((film.get("max_load") or 0) - 0.9) < 1e-3)
check(36, "a second recording is refused while one runs", err(36) and "already recording" in text(36))
st = data(38) or {}
check(38, "render_video ends by itself, its file whole", st.get("recording") is None and st.get("last_video") == film.get("file") and st.get("recording_error") is None)
w, h, frames = probe(film.get("file"))
check(38, "render_video's video: 256 x 144, 15 frames", (w, h, frames) == (256, 144, 15), f"{w} x {h}, {frames}")
check(39, "stopping when not recording says so", err(39) and "not recording" in text(39))
p1, p2 = (data(41) or {}).get("point"), (data(42) or {}).get("point")
off = sum((a - b) ** 2 for a, b in zip(p1, p2)) ** 0.5 if p1 and p2 else 1.0
check(41, "raycast from 900 m onto a fractal lands where one from 2 m does", not err(40) and "check bulb" in text(41) and "check bulb" in text(42) and off < 2e-4, f"{off * 1000:.3f} mm apart")
import glob, struct, zlib
def still(path):
    """A screenshot's iTXt chunks (keyword: text) and whether they all come
    before the pixels."""
    d, i, out, seen = open(path, "rb").read(), 8, {}, []
    while i < len(d):
        n, kind = struct.unpack(">I4s", d[i:i + 8])
        seen.append(kind)
        if kind == b"iTXt":
            key, rest = d[i + 8:i + 8 + n].split(b"\0", 1)
            body = rest[2:].split(b"\0", 2)[2]
            out[key.decode()] = (zlib.decompress(body) if rest[0] else body).decode()
        i += 12 + n
    last = max((k for k, c in enumerate(seen) if c == b"iTXt"), default=len(seen))
    return out, b"IDAT" in seen and last < seen.index(b"IDAT")
shots = sorted(glob.glob(f"{t}/shots/*.png"), key=os.path.getmtime)
def size_of(path):
    """A PNG's width and height (its IHDR)."""
    try:
        return struct.unpack(">II", open(path, "rb").read()[16:24])
    except Exception:
        return None
def near(a, b, by=1e-12):
    """Two positions alike but for the last bit (the MCP server reads the
    viewer's answers with serde_json, whose floats can come back an ulp off),
    or to within `by`."""
    return bool(a) and bool(b) and len(a) == len(b) and all(abs(x - y) <= by for x, y in zip(a, b))
check(43, "out of game mode", not err(43) and (data(43) or {}).get("game") is None)
c46 = (data(46) or {}).get("camera") or {}
s1, ahead = still(shots[0]) if shots else ({}, False)
scene1 = json.loads(s1.get("ray-scene", "{}"))
p1 = (scene1.get("camera") or {}).get("position")
f45 = (data(45) or {}).get("file") or ""
check(45, "run_command screenshot renders whole and answers with the file", bool(shots) and os.path.exists(f45) and os.path.samefile(f45, shots[0]) and size_of(f45) == (640, 360), f"{os.path.basename(f45)}, {size_of(f45)}")
check(45, "a screenshot carries the scene, the camera exactly, ahead of the pixels", ahead and near(p1, c46.get("position")) and near(p1, [0.123456789012, 1.5, 3.25]))
st = data(51) or {}
c52 = (data(52) or {}).get("camera") or {}
check(51, "open_scene with a screenshot: its scene file, edited since (the check bulb), the camera exactly", not err(51) and st.get("file", "").endswith("saved.json") and st.get("unsaved_edits") is True and "check bulb" in text(52) and near(c52.get("position"), p1))
s2, _ = still(shots[1]) if len(shots) > 1 else ({}, False)
g = (json.loads(s2.get("ray-still", "{}")) or {}).get("game") or {}
g53 = (data(53) or {}).get("game") or {}
check(53, "a game-mode screenshot opens with the walker as it stood", g.get("height") and g53.get("height_m") == g.get("height") and near(g53.get("feet"), g.get("feet")), f"{g.get('height')} m tall")
g55, s56 = (data(55) or {}).get("game") or {}, data(56) or {}
g56 = s56.get("game") or {}
moved = math.dist(g56.get("feet") or [0, 0, 0], g55.get("feet") or [0, 0, 0]) if g55 and g56 else 0
check(55, "into game mode inside the check bulb: stuck", g55.get("height_m") == 1e-8 and math.dist(g55.get("feet") or [9, 9, 9], [0, 40, 0]) < 1e-6, f"{g55.get('height_m')} m tall")
check(56, "get_out: the walker out of the bulb, as tall", 0.1 < moved < 2 and g56.get("height_m") == 1e-8 and s56.get("said", "").startswith("got out: the walker moved"), f"{moved:.3f} m, {s56.get('said')}")
check(57, "get_out again: room already", "room around it already" in (data(57) or {}).get("said", ""))
r60, s61 = data(60) or {}, data(61) or {}
p62 = ((data(62) or {}).get("camera") or {}).get("position") or [0, 40, 0]
check(60, "the camera inside the bulb (a ray from it hits at once)", (data(58) or {}).get("game") is None and r60.get("hit") and r60.get("distance", 1) < 1e-3)
check(61, "get_out: the camera out of the bulb", s61.get("said", "").startswith("got out: the camera moved") and 0.3 < math.dist(p62, [0, 40, 0]) < 3, f"{math.dist(p62, [0, 40, 0]):.3f} m, {s61.get('said')}")
check(63, "get_out again, of the camera: room already", "room around it already" in (data(63) or {}).get("said", ""))
import re
s68 = data(68) or {}
whole, moving = s68.get("render_size") or [0, 0], s68.get("moving_size") or [0, 0]
check(65, "set_render_settings takes a frame rate for the moving view", not err(65) and (data(65) or {}).get("motion_fps") == 240)
check(68, "things fall, and the moving view is drawn at fewer pixels", (s68.get("falling_objects") or 0) > 0 and 0 < moving[0] * moving[1] < whole[0] * whole[1] * 0.8, f"{s68.get('falling_objects')} of them; {moving[0]} x {moving[1]} of {whole[0]} x {whole[1]}; {how(67)[1]}", how(67)[0] == "slow")
check(67, "a moment while things fall", not err(67) and how(67)[0] in ("come", "slow"), how(67)[1], how(67)[0] == "slow")
# (the views sent to the renderer between the scene's opening and now: one a
# frame while things fall. After the screenshots taken earlier while the view
# moved, the next was once due seconds later, and the view stood still)
drawn = (s68.get("jobs") or 0) - ((data(64) or {}).get("jobs") or 0)
check(66, "while things fall the view is drawn anew, frame after frame", not err(66) and drawn >= 15, f"{drawn} views; {how(67)[1]}", how(67)[0] == "slow")
for i in (69,):
    m = re.search(r"drawn at (\d+)x(\d+)", text(i))
    drawn = [int(m.group(1)), int(m.group(2))] if m else None
    check(i, "a screenshot while things fall is of the view whole", not err(i) and drawn == whole and whole[0] > 0, f"{text(i)}")
check(70, "set_render_settings takes \"display\" back", not err(70) and (data(70) or {}).get("motion_fps") == "display")
check(71, "run_command pause holds the scene still", not err(71) and (data(71) or {}).get("paused") is True)
check(72, "run_command pause again lets it go on", not err(72) and (data(72) or {}).get("paused") is False)
c73, c75 = data(73) or {}, data(75) or {}
check(73, "set_camera save_view keeps the camera as a view of the scene's", not err(73) and c73.get("saved_view") == 1 and c73.get("views") == ["check view"], f"{c73.get('views')}")
check(75, "set_camera view goes back to it", not err(75) and near(c75.get("position"), [1.25, 2.5, 6.125]) and abs(c75.get("yaw_degrees", 0) - 20) < 1e-3 and abs(c75.get("pitch_degrees", 0) + 15) < 1e-3)
check(76, "a view that is not there is said so, with the ones that are", err(76) and "check view" in text(76))
g79, c81 = data(79) or {}, data(81) or {}
check(79, "glide_camera orbit_degrees says where it ends", not err(79) and near(g79.get("position"), [0, 2, -6], 1e-3) and near(g79.get("around"), [0, 2, 0]), f"{g79.get('position')}")
# (wherever it has got to by now: on the circle about the point, at its
# height, looking at the point)
import math
p81 = c81.get("position") or [0, 0, 0]
off = math.hypot(p81[0], p81[2])
to_point = math.degrees(math.atan2(p81[0], p81[2]))
turned = (c81.get("yaw_degrees", 999) - to_point + 180) % 360 - 180
check(81, "the camera goes round the point, as far from it and looking at it", not err(81) and abs(off - 6) < 0.01 and abs(p81[1] - 2) < 1e-6 and abs(turned) < 0.1 and abs(c81.get("pitch_degrees", 9)) < 0.1, f"{off:.3f} m off, {turned:+.2f} degrees from looking at it")
check(82, "the once-around command starts a glide", not err(82) and (data(82) or {}).get("gliding") is True)
check(83, "an orbit about what is in the middle of the view", not err(83) and len((data(83) or {}).get("around") or []) == 3)
g85 = data(85) or {}
check(85, "glide_camera through_views goes through the saved views to the last", not err(85) and g85.get("through") == 2 and near(g85.get("position"), [3, 1.5, -2]) and abs(g85.get("yaw_degrees", 0) % 360 - 200) < 1e-3, f"{g85.get('through')} of them, to {g85.get('position')}")
check(86, "a view that is not there is said so", err(86) and "no view '9'" in text(86))
r87 = ((data(87) or {}).get("recording") or {}).get("steady") or {}
check(87, "record once around starts a steady recording of the whole turn, the camera going round", not err(87) and r87.get("of_frames") == 8 * (r87.get("fps") or 0) and abs((r87.get("max_load") or 0) - 0.9) < 1e-3 and (data(87) or {}).get("gliding") is True, f"{r87.get('of_frames')} frames at {r87.get('fps')} a second")
check(88, "record once around stops when told", not err(88) and "finishing" in (data(88) or {}))
w89, w92, c93, w95, w96 = data(89) or {}, data(92) or {}, data(93) or {}, data(95) or {}, data(96) or {}
check(89, "wait for a recording: answered once its file is whole", not err(89) and w89.get("timed_out") is False and w89.get("recording") is None and bool(w89.get("last_video")), f"{w89.get('waited')} s")
check(92, "wait: answered when the glide is over", not err(92) and w92.get("timed_out") is False and w92.get("gliding") is False and 0.2 < (w92.get("waited") or 0) < 3, f"{w92.get('waited')} s")
check(93, "the camera is where the glide said it would end", not err(93) and near(c93.get("position"), [0, 2, -6], 1e-6) and abs(abs(c93.get("yaw_degrees", 0)) - 180) < 1e-3, f"{c93.get('position')}")
check(95, "a wait past its timeout says the glide is still going", not err(95) and w95.get("timed_out") is True and w95.get("gliding") is True and 0.25 < (w95.get("waited") or 0) < 1.5, f"{w95.get('waited')} s")
check(96, "wait some seconds", not err(96) and w96.get("timed_out") is False and 0.15 < (w96.get("waited") or 0) < 1.0, f"{w96.get('waited')} s")
check(97, "a wait for something else is refused", err(97) and "glide" in text(97))
drafts = lambda i: (data(i) or {}).get("flame_drafts")
check(98, "a flame added over the MCP", not err(98))
check(99, "with nothing dragged in the window, it is in full a moment later by itself", not err(99) and drafts(99) == 0)
check(101, "the second viewer (the pointer at work all the time) opens its flame in full", (data(101) or {}).get("file", "").endswith("flame.json") and drafts(101) == 0)
check(102, "its flame changed", not err(102))
check(103, "shows as a quick draft", drafts(103) == 1)
img = next((x for x in ans.get(104, {}).get("result", {}).get("content", []) if x.get("type") == "image"), None)
check(104, "a screenshot of it", img is not None and base64.b64decode(img["data"])[:4] == b"\x89PNG")
check(105, "is of the flame in full (drawn so before it, and left so)", drafts(105) == 0)
check(106, "changed again", not err(106))
check(107, "a draft again", drafts(107) == 1)
check(108, "a video of it begun", not err(108))
check(109, "the flame is in full before the video's first frame", drafts(109) == 0)
w110 = data(110) or {}
check(110, "the video is whole", not err(110) and w110.get("timed_out") is False and bool(w110.get("last_video")))
check(111, "and the flame still in full after it", drafts(111) == 0)
check(113, "changed once more: a draft", not err(112) and drafts(113) == 1)
check(114, "the preference turned off", not err(114) and (data(114) or {}).get("draft_flames") is False)
check(115, "drafts over: the flame is drawn in full by itself", drafts(115) == 0)
check(117, "and a change of it is in full at once", not err(116) and drafts(117) == 0)
check(119, "with 8 bounces set, a moving frame is traced with 4", not err(118) and (data(118) or {}).get("bounces") == 8 and (data(119) or {}).get("moving_bounces") == 4)
check(121, "and with all 8 when motion_bounces is 0", not err(120) and (data(120) or {}).get("motion_bounces") == 0 and (data(121) or {}).get("moving_bounces") == 8)
w123, w124 = data(123) or {}, data(124) or {}
b123, b124 = w123.get("shader_builds"), w124.get("shader_builds")
check(122, "water opened", not err(122))
check(123, "water's ducks coming, the GPU's kernels are begun for each set of shape structures", not err(123) and (b123 or 0) >= 4, f"{b123} in the first 6 s, {w123.get('falling_objects')} things moving")
check(124, "no kernel is begun again for a set the scene comes back to", not err(124) and b123 is not None and 0 <= (b124 or 0) - b123 <= 2 and (w124.get("falling_objects") or 0) > (w123.get("falling_objects") or 0), f"{(b124 or 0) - (b123 or 0)} more in the next 4 s, {w124.get('falling_objects')} things moving")
s128 = data(128) or {}
view = s128.get("render_size") or [0, 0]
m127 = re.search(r"the view drawn at (\d+)x(\d+)\), (\d+) samples", text(127))
check(125, "the showcase opened, its fountain running", not err(125) and (data(125) or {}).get("file", "").endswith("showcase.json"))
check(127, "a screenshot of a scene whose emitter never rests comes at once, of the view whole", not err(127) and m127 is not None and [int(m127[1]), int(m127[2])] == view and view[0] > 0 and int(m127[3]) <= 2 and "timeout" not in text(127), f"{text(127)}")
check(128, "which is otherwise a moving view, the scene said to move by itself", 0 < (s128.get("moving_size") or [0, 0])[0] * (s128.get("moving_size") or [0, 0])[1] <= view[0] * view[1] and s128.get("scene_moving") is True and isinstance(s128.get("floor_beats"), int) and (data(124) or {}).get("scene_moving") is True and (data(121) or {}).get("scene_moving") is False, f"{s128.get('moving_size')} of {view}: fewer pixels where the frame rate takes them; floor_beats {s128.get('floor_beats')}")
check(130, "the flames scene opened, drafts allowed", not err(129) and not err(130) and (data(130) or {}).get("file", "").endswith("flames.json"))
check(131, "the flames scene's flames are quick drafts at first", (drafts(131) or 0) > 0, f"{drafts(131)} of them")
check(132, "and in full by themselves soon after", not err(132) and drafts(132) == 0, f"{drafts(132)} drafts left; {how(132)[1]}", how(132)[0] == "slow")
check(134, "opened again after another scene", not err(133) and not err(134))
check(136, "a screenshot asked for straight away is of the flames in full", not err(135) and drafts(136) == 0, f"{drafts(136)} drafts after it; {text(135)}")
s138 = data(138) or {}
log2 = open(f"{t}/viewer2.log", errors="replace").read()
check(138, "an emitter of 120 solid copies a second: hundreds in motion, and how far the physics is behind is said", not err(137) and not err(138) and (s138.get("falling_objects") or 0) > 100 and (s138.get("physics_behind") or 0) > 0, f"{s138.get('falling_objects')} in motion after 6 s, the window's physics {s138.get('physics_behind')} s behind")
check(140, "a video of it rendered a frame at a time", not err(139) and not err(140) and (data(140) or {}).get("timed_out") is False)
check(141, "took its physics whole (nothing let go in a frame rendered whole)", not err(141) and "let" not in "".join(l for l in log2.splitlines() if "the physics let" in l))
sel = lambda i: (((data(i) or {}).get("selected") or "").split(" ")[0] or None, (data(i) or {}).get("selection_outline"))
check(144, "an object selected is outlined in the view", not err(143) and sel(144) == ("flame", True), f"{sel(144)}")
check(145, "the outline switched off: the selection stays", not err(145) and sel(145) == ("flame", False), f"{sel(145)}")
check(146, "the outline switched on again", not err(146) and sel(146) == ("flame", True), f"{sel(146)}")
check(147, "game mode shows no outline", not err(147) and sel(147) == ("flame", False) and (data(147) or {}).get("game") is not None, f"{sel(147)}")
check(148, "back from game mode the outline shows again", not err(148) and sel(148) == ("flame", True) and (data(148) or {}).get("game") is None, f"{sel(148)}")
check(149, "deselect: nothing selected", not err(149) and sel(149)[0] is None, f"{sel(149)}")
check(150, "and with nothing selected it has nothing to do", not err(150) and sel(150)[0] is None, f"{text(150)[:120]}")
s153 = data(153) or {}
check(153, "an object shown alone: no edit, the objects all there", not err(151) and not err(152) and not err(153) and (s153.get("isolated") or "").startswith("ball") and s153.get("unsaved_edits") is False and s153.get("objects") == 3, f"{s153.get('isolated')}; {s153.get('objects')} objects")
check(154, "no undo step for showing an object alone", err(154) and "undo" in text(154).lower())
o157 = ((data(157) or {}).get("document") or {}).get("objects") or []
y157 = (o157[1].get("position") or [0, 9, 0])[1] if len(o157) == 3 else 9
check(157, "the physics goes on with what is out of the picture", not err(155) and not err(157) and len(o157) == 3 and y157 < 1.0 and not any(o.get("disabled") for o in o157), f"the crate fell to y = {y157}")
try:
    saved = json.load(open(f"{t}/iso-saved.json")).get("objects") or []
except Exception:
    saved = []
check(158, "with an object shown alone the file saved has the whole scene, none switched off", not err(158) and len(saved) == 3 and not any(o.get("disabled") for o in saved), f"{len(saved)} objects")
check(159, "everything shows again", not err(159) and (data(159) or {}).get("isolated") is None)
check(191, "a new scene asked for over unsaved edits says so, and to ask again", not err(191) and "again" in ((data(191) or {}).get("said") or "") and (data(191) or {}).get("file", "").endswith("build.json"), f"{(data(191) or {}).get('said')}")
check(192, "asked again it is there", not err(192) and not (data(192) or {}).get("file", "").endswith("build.json"), f"{(data(192) or {}).get('file')}")
check(193, "it is saved over no file that exists, and the answer says how to all the same", err(193) and "replace: true" in text(193), text(193))
check(194, "which then does", not err(194) and (data(194) or {}).get("saved", "").endswith("build.json"), text(194)[:120])
# building. The scene, the camera, the selection, the undo steps and the
# samples the view has gathered, before and after four looks from elsewhere
g165, g170 = data(165) or {}, data(170) or {}
s165, s170 = g165.get("status") or {}, g170.get("status") or {}
same = [k for k in ("unsaved_edits", "selected", "isolated", "jobs", "shader_builds", "objects", "render_size", "falling_objects") if s165.get(k) != s170.get(k)]
def size(i):
    """The width and height of an answer's picture (a PNG's header has them)."""
    c = ans.get(i, {}).get("result", {}).get("content", [])
    d = base64.b64decode(next((x.get("data", "") for x in c if x.get("type") == "image"), ""))
    return (int.from_bytes(d[16:20], "big"), int.from_bytes(d[20:24], "big"))
pictures = [size(i) for i in (166, 167, 168)]
check(166, "a sheet of four sides, one from a place given, one object alone: pictures of the sizes asked for", [err(i) for i in (166, 167, 168)] == [False] * 3 and pictures == [(400, 250), (200, 125), (200, 125)], f"{pictures}")
check(166, "each side's directions and scale are said, and what is left out of its way", all(w in text(166) for w in ("front (from +z: +x right, +y up; 1 m = ", "top (from above", "without ceiling")), text(166)[:400])
check(170, "looking and checking change nothing: scene, camera, selection, settings, jobs", not err(170) and g165.get("document") == g170.get("document") and g165.get("camera") == g170.get("camera") and g165.get("settings") == g170.get("settings") and not same and s165.get("unsaved_edits") is False and (s170.get("samples") or 0) >= (s165.get("samples") or 1), f"differ: {same}; samples {s165.get('samples')} then {s170.get('samples')}")
check(171, "nor is there a step to undo for it", err(171) and "undo" in text(171).lower())
at = lambda i: {o["name"].split("  ")[0]: o.get("position") for o in (data(i) or [])}
p173, p175, p180 = at(173), at(175), at(180)
stands = {"table": [-1, 0.35, 0], "cup": [-1, 0.75, 0], "cart": [1.6, 0.55, 1], "chest": [-1, 0.4, -2.3]}
check(173, "placed: on the floor, on the table before it in the call, on the bridge's deck between its rails, against the wall", not err(172) and all(near(p173.get(k), v, 2e-3) for k, v in stands.items()), f"{ {k: p173.get(k) for k in stands} }")
check(172, "a library material named by a node comes into the scene, and nothing is wrong with what was placed", (data(172) or {}).get("from_library") == ["oak"] and "problems" not in (data(172) or {}), text(172)[:300])
check(175, "all of them are one step to undo", not err(174) and len(p175) == 4 and (data(174) or {}).get("step") == "add 4 objects", f"{(data(174) or {}).get('step')}: {len(p175)} objects left")
check(178, "three changes in one call, one of a part by its path", not err(177) and ((data(178) or {}).get("object") or {}).get("size") == [2, 0.9, 0.1] and len((data(177) or {}).get("updated") or []) == 3, text(177)[:300])
check(180, "which are one step too", not err(179) and p180 == p173, f"{(data(179) or {}).get('step')}")
gap, sunk = "\n".join((data(181) or {}).get("problems") or []), "\n".join((data(182) or {}).get("problems") or [])
check(181, "an edit's answer says what floats, and the move that sets it down", "cart floats 3.0 cm above bridge: move [0, -0.03, 0]" in gap, gap)
check(182, "and what has sunk in, and how far out it is to go", "chest is 2.0 cm deep in floor: move [0, 0.02, 0]" in sunk, sunk)
found = "\n".join((data(183) or {}).get("problems") or [])
check(183, "the check finds both, and no fault with the rest", "cart floats" in found and "chest is" in found and len([l for l in (data(183) or {}).get("problems") or [] if " floats " in l or " deep in " in l]) == 2, found)
check(185, "a shape that does not exist is refused with where it is and the nearest that does", err(185) and "lamp/foot: no shape 'cube' (did you mean 'box'?)" in text(185), text(185))
check(186, "a pattern that does not exist is refused where the material is made", err(186) and "did you mean 'wood'" in text(186), text(186))
check(187, "a field nothing reads is said to be passed over", not err(187) and "cylinder has no field 'lenght'" in text(187), text(187)[:300])
check(188, "what was refused changed nothing", not err(188) and len(at(188)) == 9 and "lamp" not in at(188), f"{len(at(188))} objects")
check(189, "the scene format is a page, short enough to be shown whole", not err(189) and 3000 < len(text(189)) < 10000 and "EXAMPLE" in text(189), f"{len(text(189))} characters")
check(190, "and more by name", not err(190) and "thickness" in ((data(190) or {}).get("torus") or {}).get("fields", {}) and "roughness" in ((data(190) or {}).get("materials") or {}), text(190)[:120])
p198, p203 = at(198), at(203)
check(195, "the page's example in a new scene: placed, and nothing wrong with it", not err(195) and (data(195) or {}).get("placed", {}).get("table") == [0, 0, -0.5] and "problems" not in (data(195) or {}) and "placed_about" not in (data(195) or {}), text(195)[:300])
check(196, "nor does the check find a fault in it", not err(196) and not any(w in l for l in (data(196) or {}).get("problems", ["?"]) for w in (" floats ", " deep in ", " hidden ", "?")), text(196)[:300])
check(197, "with no position on top of a bookcase, by the shelf's name on that", not err(197) and near(p198.get("vase"), [1.5, 1.325, -0.5], 2e-3) and near(p198.get("book"), [1.5, 0.71, -0.5], 2e-3), f"vase {p198.get('vase')}, book {p198.get('book')}")
check(199, "a table is not lifted onto what stands on it", not err(199) and (data(199) or {}).get("position") == [0, 0, -0.5], text(199)[:300])
check(200, "moved up with things on it, the answer says that all of it floats", "table (with " in text(200) and "floats 3.0 cm above floor: move [0, -0.03, 0]" in text(200), text(200)[:300])
check(202, "one of two with the same name, by its index", not err(202) and (data(202) or {}).get("name") == "apple #7" and [o.get("position")[0] for o in (data(203) or []) if o["name"].startswith("apple")] == [-0.2, 0.15], text(202)[:300])
check(204, "a move out of the world is refused", err(204) and "km away" in text(204), text(204)[:200])
check(205, "a screenshot of a part frames the part, and says so", not err(205) and "Framed: lamp/foot" in text(205) and size(205) == (200, 125), text(205)[:300])
check(206, "what each of several added objects touches", ((data(172) or {}).get("touches") or {}).get("cup") == "table", text(172)[:300])
check(207, "with nothing selected a deselect does nothing, and is no fault", not err(206) and not err(207) and (data(207) or {"selected": "?"}).get("selected") is None, text(207)[:200])
check(207, "a scene without a file says so, one that is saved does not", (data(192) or {}).get("unnamed") is True and "unnamed" not in (data(207) or {"unnamed": 1}))
check(208, "a screenshot of a height given has that shape, from the user's camera", not err(208) and size(208) == (256, 144) and "the user's camera" in text(208), f"{size(208)} {text(208)[:200]}")
child = (((data(210) or {}).get("object") or data(210) or {}).get("child")) or {}
check(210, "one field of what a mirror mirrors is changed, the rest of it stays", not err(209) and child.get("size") == [0.06, 0.71, 0.06] and child.get("type") == "box" and child.get("position") == [0.55, 0.355, 0.3], f"{text(209)[:150]} {text(210)[:200]}")
h211, h212 = data(211) or {}, data(212) or {}
check(211, "a raycast at many places gives the height and the name of each", not err(211) and near(h211.get("heights"), [0.75, 0, 1.2], 1e-3) and h211.get("objects") == ["table", "floor", "bookcase"], text(211)[:200])
check(212, "or of one object, whatever stands over it", not err(212) and near(h212.get("heights"), [0, 0, 0], 1e-3) and h212.get("object") == "floor", text(212)[:200])
check(213, "a place that is none is refused", err(213) and "[x, z]" in text(213), text(213)[:200])
m217, s219 = re.search(r"(\d+) samples", text(217)), data(219) or {}
got = int(m217[1]) if m217 else 0
check(217, "a screenshot in game mode in the rain has the samples asked for", not err(217) and got >= 6, text(217), got >= 2)
check(219, "and the rain falls on after it", not err(219) and s219.get("scene_moving") is True and s219.get("samples") == 1, f"{s219.get('samples')} samples")
def middle(i):
    """The colour in the middle of an answer's picture (PNG, 8 bits, RGB or RGBA)."""
    c = ans.get(i, {}).get("result", {}).get("content", [])
    d = base64.b64decode(next((x.get("data", "") for x in c if x.get("type") == "image"), ""))
    if len(d) < 33:
        return None
    w, h, n = int.from_bytes(d[16:20], "big"), int.from_bytes(d[20:24], "big"), {2: 3, 6: 4}[d[25]]
    raw, at = b"", 8
    while at < len(d):
        k = int.from_bytes(d[at:at + 4], "big")
        raw += d[at + 8:at + 8 + k] if d[at + 4:at + 8] == b"IDAT" else b""
        at += k + 12
    raw, row = zlib.decompress(raw), bytearray(w * n)
    for y in range(h // 2 + 1):
        kind, line, up = raw[y * (w * n + 1)], bytearray(raw[y * (w * n + 1) + 1:(y + 1) * (w * n + 1)]), row
        for x in range(w * n):
            a, b, c = line[x - n] if x >= n else 0, up[x], up[x - n] if x >= n else 0
            p = a + b - c
            line[x] = (line[x] + [0, a, b, (a + b) // 2, min((a, b, c), key=lambda v: abs(p - v))][kind]) % 256
        row = line
    return tuple(row[w // 2 * n:w // 2 * n + 3])
m225, m228, s227 = middle(225), middle(228), data(227) or {}
red = lambda c: c is not None and c[0] > 150 and c[1] < 80 and c[2] < 80
check(228, "an object shown alone and changed meanwhile: the view shows the change, still of it alone", not err(226) and m225 is not None and not red(m225) and red(m228) and (s227.get("isolated") or "").startswith("ball"), f"{m225} then {m228}, {s227.get('isolated')} alone")
check(229, "and everything shows again", not err(229) and (data(229) or {}).get("isolated") is None)
v77 = ((data(77) or {}).get("document") or {}).get("views") or []
check(77, "the view is in the scene's document", len(v77) == 1 and v77[0].get("name") == "check view" and near(v77[0].get("position"), [1.25, 2.5, 6.125]))
if slows:
    print(f"mcp-check: {len(slows)} not judged: machine too slow")
if fails:
    print(f"mcp-check: {len(fails)} failed")
    sys.exit(1)
if slows:
    sys.exit(2)
print("mcp-check: all passed")
PY

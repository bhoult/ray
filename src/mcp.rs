//! `ray mcp`: an MCP server (Model Context Protocol, over stdin / stdout)
//! that lets an AI assistant work in the running viewer: read the scene,
//! add, change and remove objects, set the lights, sky and render settings,
//! move the camera, cast rays, drop things with the physics, and look at the
//! result. Each tool call becomes one command on the viewer's control
//! socket (ui/remote.rs, carried out by ui/control.rs).
//!
//! Stdout carries only the protocol (one JSON-RPC message per line); notes
//! go to stderr.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The viewer's control socket: RAY_SOCKET, else in the runtime directory.
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RAY_SOCKET").filter(|p| !p.is_empty()) {
        return p.into();
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d).join("ray-viewer.sock"),
        None => std::env::temp_dir().join(format!("ray-viewer-{}.sock", std::env::var("USER").unwrap_or_default())),
    }
}

/// (always before the assistant, where most of the rest is only fetched
/// when it is looked for; Claude Code cuts it at 2,048 characters, or 4,096)
const INSTRUCTIONS: &str = "Tools for the ray viewer, a real-time ray tracer of mesh-free scenes (distance shapes, NURBS, fractals, terrain, water) with physics. The user watches the same window.\n\
Start: viewer_status (launch_viewer if none runs), then run_command new_scene for an empty one (over unsaved edits it asks, in `said`: call it again at once, they are kept; while the status says `unnamed` the file it shows is not there: save_scene with a path makes one); describe_scene_format once before building: a page with the conventions, every shape, the materials and an example.\n\
Build: metres, y up, front is +z. Name everything. One add_objects call takes many nodes, a thing of several parts being one \"union\" of \"children\". Do not work out heights: give a node \"place\": {\"on\": \"table\"}, {\"on\": true} (what is below), {\"against\": \"back wall\", \"gap\": 0.05}. Library materials go by name.\n\
Read the answers: they say what an object touches and what floats or has sunk in, with the move that puts it right.\n\
Look: screenshot with views, object or position is a picture from anywhere, or a sheet of several, that leaves the user's camera alone (set_camera moves it: once, at the end, for a good view of the result); with no arguments it is what the user sees. check_scene finds what a picture hides: small gaps, hidden, dark or burnt-out objects. Look and check once the main things stand, and again at the end.\n\
Correct: update_object with updates: [...] changes many objects at once by set, move, turn or place, and parts by path (\"lamp/shade\"). Every call that changes something is one undo step; a wrong name is refused with the nearest right one, and nothing is changed.";

/// run_command's description: every command of the editor's menus and keys,
/// by name (from the same table, so the two never disagree).
fn commands_text() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        let names: Vec<String> = crate::ui::actions::ACTIONS.iter().filter(|a| !crate::ui::actions::HANDS_ONLY.contains(&a.act)).map(crate::ui::actions::command_name).collect();
        format!(
            "Run one of the editor's commands, as its menu entry or key does (toggles toggle): {}. Returns the viewer's status, with what the command said on screen (`said`) when it said something (screenshot answers once its picture, rendered whole first, is written: `file`); a command that cannot run now (undo with nothing to undo) says why.",
            names.join(", ")
        )
    })
}

/// The tools: name, description, input schema, and the viewer command.
fn tools() -> Vec<(&'static str, &'static str, Value, &'static str)> {
    let object = json!({"description": "The object: its index in the scene's object list, or its name.", "oneOf": [{"type": "integer"}, {"type": "string"}]});
    let part = json!({"description": "An object's index or name; or a part of it by its path: \"cart/left wheel\", \"cart/3\".", "oneOf": [{"type": "integer"}, {"type": "string"}]});
    let place = json!({"type": "object", "description": "{\"on\": object or true (what is below)} or {\"under\": ...}, and/or {\"against\": object, \"side\": left / right / front / back of it (default: the nearest), \"gap\": metres}. A shelf by its part's name: {\"on\": \"bookcase/middle shelf\"}."});
    let vec3 = json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3});
    let set = |what: &str| json!({"type": "object", "description": format!("Fields to set on {what}; an object merges into an object (a material, or a \"child\" with a type, replaces it), null removes a field.")});
    vec![
        (
            "viewer_status",
            "Whether a viewer is running, and how it is: its scene file, unsaved_edits, kept_edits (unsaved edits an earlier run kept: run_command 'recover unsaved edits' puts them back), object count, error, samples gathered, render_ms (gpu_ms, cpu_ms), falling_objects and moving, scene_moving (it moves by itself, an emitter, water or falling rain: run_command pause holds it still), floor_beats (above 0: such a scene is drawn that many beats a frame), jobs (views rendered so far: it goes up while anything changes), selected (its name; a list where the user has selected several), selection_outline (whether its outline shows), isolated (what the view shows alone, a list of several: run_command isolate_selection), flame_drafts (fractal flames still showing as quick drafts), shader_builds, physics_behind (seconds the physics is behind the clock), gliding, recording and last_video, game (the walker, in game mode).",
            json!({"type": "object", "properties": {}}),
            "status",
        ),
        (
            "launch_viewer",
            "Start the viewer (a window on the user's desktop) when none is running, optionally with a scene file (default saves/showcase.json). Waits until it takes commands.",
            json!({"type": "object", "properties": {"scene": {"type": "string", "description": "Path of a scene .json, e.g. saves/water.json"}}}),
            "launch",
        ),
        (
            "describe_scene_format",
            "How scenes are written: read it once, before building. A page (about 8,000 characters): conventions, placing, a worked example, every shape with its fields and defaults, materials, environment. `about` gives more on some things.",
            json!({"type": "object", "properties": {"about": {"type": "array", "items": {"type": "string"}, "description": "Shapes by name (every field, an example), \"materials\", \"textures\", \"environment\", \"objects\", \"fractals\", or \"all\" (very long)."}}}),
            "describe",
        ),
        ("list_materials", "The scene's named materials and the material library's definitions (to copy into a node, or to name with set_material).", json!({"type": "object", "properties": {}}), "materials"),
        (
            "get_scene",
            "The whole scene document (JSON), the camera and the render settings; or, with `object`, one object's node as it is written (or a part's: \"cart/left wheel\").",
            json!({"type": "object", "properties": {"object": part}}),
            "scene",
        ),
        ("list_objects", "The scene's objects: index, name, type, position, rotation, scale, material and world bounds.", json!({"type": "object", "properties": {}}), "objects"),
        (
            "add_object",
            "Add an object (a scene node as JSON, e.g. {\"type\":\"box\",\"size\":[1,0.5,2],\"position\":[0,1,0],\"material\":\"oak\"}). A \"union\" node with \"children\" makes a compound object. \"place\" in the node puts it: {\"on\": object or true}, {\"under\": object}, {\"against\": object, \"side\": \"left\" / \"right\" / \"front\" / \"back\", \"gap\": metres}. drop: let it fall and settle with the physics. Returns its index, where it is, what it touches and what is wrong with that. It is then the selected object, outlined for the user (run_command deselect).",
            json!({"type": "object", "properties": {"node": {"type": "object"}, "drop": {"type": "boolean"}}, "required": ["node"]}),
            "add",
        ),
        (
            "update_object",
            "Change an object: set (fields), move, turn, place; or many at once with updates, as one undo step. It stays where it is put (no physics) unless drop is true. Returns where it is now, what it touches and what is wrong with that.",
            json!({"type": "object", "properties": {
                "object": part, "set": set("the object"), "remove": {"type": "array", "items": {"type": "string"}, "description": "Fields to take out."},
                "move": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": "Metres from where it is."},
                "turn": {"type": "number", "description": "Degrees about the upright axis from how it stands (anticlockwise from above)."},
                "place": place, "drop": {"type": "boolean"},
                "updates": {"type": "array", "items": {"type": "object"}, "description": "Several: [{\"object\": ..., \"set\" / \"move\" / \"turn\" / \"place\" / \"remove\": ...}, ...], in place of all the above."}
            }}),
            "update",
        ),
        (
            "add_objects",
            "Add many objects at once (a list of scene nodes, each as add_object takes it, \"place\" too: on one before it in the list if need be). One undo step; one wrong node refuses them all, saying which and why. Returns the first new index, where the placed ones went, what each touches, and what floats or has sunk in. The selection stays as it was.",
            json!({"type": "object", "properties": {"nodes": {"type": "array", "items": {"type": "object"}}}, "required": ["nodes"]}),
            "add_many",
        ),
        ("delete_object", "Remove an object.", json!({"type": "object", "properties": {"object": object}, "required": ["object"]}), "delete"),
        (
            "select_object",
            "Select an object in the viewer (it is outlined and shows its handles), optionally with the handle tool: move, rotate or scale.",
            json!({"type": "object", "properties": {"object": object, "tool": {"type": "string", "enum": ["move", "rotate", "scale"]}}, "required": ["object"]}),
            "select",
        ),
        (
            "set_material",
            "Add or replace a named scene material (objects use it with \"material\": \"name\"), or several with materials. The library's need no adding: a node that names one brings it in.",
            json!({"type": "object", "properties": {"name": {"type": "string"}, "definition": {"type": "object", "description": "Material fields: color, roughness, metallic, transmission, ior, emission, texture... (see describe_scene_format)."}, "materials": {"type": "object", "description": "Several: {name: definition}."}}}),
            "material",
        ),
        (
            "set_environment",
            "Change the scene's environment: preset, time_of_day, sun_azimuth / sun_elevation, sun_level, ambient_level, sky (day, stars, off), clouds, rain (0 none to 1 a downpour; it wets the ground, greys the sky, and is heard), wetness (0 dry to 1 with puddles: a street after rain), fog_density, haze_density / haze_top / haze_color (air the light shows in, in shafts through gaps: per metre, 0 none; thick for small things), gravity (m/s²: 9.81 Earth, 3.71 Mars, 1.62 Moon, 0 none)...",
            json!({"type": "object", "properties": {"set": set("the environment")}, "required": ["set"]}),
            "environment",
        ),
        (
            "set_render_settings",
            "Change the viewer's render settings (an empty set returns them all): mode (direct, path_trace, normals, albedo, depth, steps, cost), device (both, gpu, cpu), scale (resolution), spp, max_samples, bounces, exposure (1), saturation, contrast (1), warmth (-1..1), highlight_hue (0..1: bright light keeps its colour), bloom, bloom_strength, bloom_threshold, shadows, ao, ao_radius (metres: 0.2 suits a room), fog, fog_strength, haze_strength, haze_detail, haze_contrast (times the environment's), denoise (the grain is filtered out of a still view, a screenshot or a steady video while it has few samples; on unless the scene says otherwise), headlight (a light at the camera), aperture (depth of field, a share of the distance: 0.01 a portrait lens, 0.03 a miniature; seen once the still view has gathered) and focus (metres; 0: the middle of the view), animate_water. While the view moves: motion_fps (\"display\", a number or \"off\"), motion_bounces, motion_direct (a path-traced view drawn with direct light), motion_gather (frames gathered into a sharp picture).",
            json!({"type": "object", "properties": {"set": set("the settings")}, "required": ["set"]}),
            "settings",
        ),
        (
            "set_preferences",
            "Change the viewer's own preferences (saved as they change; an empty set returns them all): videos and screenshots folders, microphone, video_fps, video_quality, video_steady (a whole frame at a time), video_steady_samples, video_size, screenshot_interface, screenshot_samples (0: until converged), screenshot_size ([0,0]: the view's), look_speed, invert_look, smooth_wheel, show_axes, show_outline (round what is selected), whole_descriptions, keep_edits (unsaved edits kept once a minute), draft_flames (a changing flame shows as a quick draft), smooth_scene_motion (a scene that moves by itself keeps the frame rate at fewer pixels), sound, volume and ambience (0..1), video_sound, ui_scale...",
            json!({"type": "object", "properties": {"set": set("the preferences")}}),
            "preferences",
        ),
        (
            "set_camera",
            "Move the viewer's camera: position and look_at (points), or yaw / pitch in degrees (yaw 0 looks along -z), and the vertical field of view. Or to one of the scene's saved views (`view`: its number from 1, or its name), with the rest applied over it. `save_view` keeps the camera as it then is among the scene's views (a name, or true for the next number): they are in the scene file once it is saved, Ctrl+1 to 9 in the viewer goes to them, and a headless render takes one with --view. Setting anything ends a glide under way. With no arguments it returns the camera as it is; the answer lists the saved views.",
            json!({"type": "object", "properties": {"position": vec3, "look_at": vec3, "yaw_degrees": {"type": "number"}, "pitch_degrees": {"type": "number"}, "fov_degrees": {"type": "number"}, "view": {"description": "A saved view to go to: its number (from 1) or its name.", "oneOf": [{"type": "integer"}, {"type": "string"}]}, "save_view": {"description": "Keep the camera as a saved view: a name, or true.", "oneOf": [{"type": "boolean"}, {"type": "string"}]}}}),
            "camera",
        ),
        (
            "raycast",
            "Cast a ray into the scene: with x and z, straight down from high above (the ground's height there); or from origin along direction. Returns the hit point, normal, distance and object. With points, many places in one call: the `heights` there, and the object or objects they are of.",
            json!({"type": "object", "properties": {"x": {"type": "number"}, "z": {"type": "number"}, "origin": vec3, "direction": vec3,
                "points": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}, "description": "[[x, z], ...], 200 at most."},
                "object": {"description": "Only the height of this one, whatever is over it: \"ground\", under a roof or a tree.", "oneOf": [{"type": "integer"}, {"type": "string"}]}}}),
            "raycast",
        ),
        (
            "screenshot",
            "A picture. With no views, object or position: the view as the user sees it, once it shows the latest changes and has gathered `samples` (or `timeout` seconds pass; run_command pause holds a moving scene still). With any of them: the scene from elsewhere, drawn aside, the user's camera left as it is; a sheet of front, right, top and corner unless views says which. What stands in the way of a side (a ceiling from above, a near wall) is left out and named; the text gives each picture's directions and scale.",
            json!({"type": "object", "properties": {
                "views": {"type": "array", "items": {"type": "string"}, "description": "front, back, left, right, top, below, corner (from +x +y +z), camera (the user's), or a saved view's name; several make one sheet."},
                "object": part,
                "objects": {"type": "array", "items": {"oneOf": [{"type": "integer"}, {"type": "string"}]}, "description": "Frame these (default: everything but the ground)."},
                "alone": {"type": "boolean", "description": "Only the object(s), nothing else."},
                "hide": {"type": "array", "items": {"oneOf": [{"type": "integer"}, {"type": "string"}]}, "description": "Leave these out."},
                "position": vec3, "look_at": vec3, "fov_degrees": {"type": "number", "description": "With position (default 50)."},
                "light": {"type": "boolean", "description": "With a light at the camera, for dark places."},
                "width": {"type": "integer", "description": "Pixels (default 800; aside 640, a sheet 960)."},
                "height": {"type": "integer", "description": "For a picture of just this shape, drawn aside (default: eight to five; the user's view: the window's)."},
                "samples": {"type": "integer", "description": "Samples per pixel (default 16; aside 4)."},
                "timeout": {"type": "number", "description": "Seconds at most (default 15; aside 20)."}
            }}),
            "screenshot",
        ),
        (
            "check_scene",
            "What is wrong with the scene, measured: what floats just above what it was to stand on, has sunk into something, is hidden inside another object, shows black or burnt out, or could not be compiled; each with the move that puts it right. What is meant to be sunk in what is below it (a rock in the ground) is passed over once it is locked: true (nor does it fall or can it be dragged then). Notes: what hangs in the air, what neither the camera nor a saved view sees.",
            json!({"type": "object", "properties": {"objects": {"type": "array", "items": {"oneOf": [{"type": "integer"}, {"type": "string"}]}, "description": "Only these (default: all)."}, "timeout": {"type": "number", "description": "Seconds at most (default 8)."}}}),
            "check",
        ),
        ("drop_all", "Let every movable object fall and settle with the physics (locked objects, terrain and water stay).", json!({"type": "object", "properties": {}}), "drop_all"),
        (
            "wait",
            "Wait until something is over, instead of asking viewer_status again and again: the camera's glides (`for`: \"glide\"), a recording with its file whole (\"recording\"), or just `seconds`. A long video wants several waits. Returns the viewer's status with `waited` (seconds) and `timed_out` (true: it was still going).",
            json!({"type": "object", "properties": {
                "for": {"type": "string", "enum": ["glide", "recording", "seconds"], "description": "What to wait for (default: glide; seconds when `seconds` is given)."},
                "timeout": {"type": "number", "description": "The longest to wait, seconds (default 30, at most 110)."},
                "seconds": {"type": "number", "description": "With for: seconds, how long (at most 110)."}
            }}),
            "wait",
        ),
        (
            "hold_keys",
            "Hold keys or mouse buttons for some seconds, as if pressed: in game mode w a s d walk (or swim), shift runs, space jumps (looking down in water: dives), r / f grow and shrink, lmb is the gravity gun (held to charge, fired on release), rmb the rocket; elsewhere the editor's keys (w a s d fly, q / e turn). Look with set_camera's yaw_degrees and pitch_degrees, or glide_camera to turn smoothly (in game mode that turns the walker without moving it). Holding a key already held holds it longer. Seconds are the scene's: during a steady recording they pass a video frame at a time.",
            json!({"type": "object", "properties": {"keys": {"type": "array", "items": {"type": "string"}, "description": "e.g. [\"w\", \"shift\"]"}, "seconds": {"type": "number", "description": "How long (default 1)."}}, "required": ["keys"]}),
            "hold",
        ),
        (
            "glide_camera",
            "Ease the camera to a pose over some seconds: position, look_at, yaw_degrees (the short way round) or turn_degrees (by that much, any amount), pitch_degrees, fov_degrees. Or round a point: orbit_degrees (360 is once around, a turntable when even) about `around`, the point staying where it is in the view; pitch_degrees and fov_degrees glide with it, position and look_at do not apply. Or through saved views in one smooth curve: through_views, `seconds` for all of it (3 a view unless given). In game mode only the look moves: the walker turns where it stands (walk with hold_keys meanwhile), and there is no orbit. Seconds are the scene's: during a steady recording they pass a video frame at a time.",
            json!({"type": "object", "properties": {
                "position": {"type": "array", "items": {"type": "number"}},
                "look_at": {"type": "array", "items": {"type": "number"}},
                "yaw_degrees": {"type": "number"},
                "turn_degrees": {"type": "number"},
                "orbit_degrees": {"type": "number", "description": "Round a point by this much, either way."},
                "around": {"type": "array", "items": {"type": "number"}, "description": "The point an orbit goes round (default: what is in the middle of the view)."},
                "through_views": {"description": "Fly through saved views in turn: true for all of them, or a list of numbers (from 1) or names.", "oneOf": [{"type": "boolean"}, {"type": "array", "items": {"oneOf": [{"type": "integer"}, {"type": "string"}]}}]},
                "pitch_degrees": {"type": "number"},
                "fov_degrees": {"type": "number"},
                "seconds": {"type": "number", "description": "How long (default 2)."},
                "even": {"type": "boolean", "description": "At an even rate, not easing in and out."},
                "queue": {"type": "boolean", "description": "After the glides already going: it starts where and exactly when they end (send a path's legs at once)."}
            }}),
            "glide",
        ),
        (
            "render_video",
            "Record a video a frame at a time at full quality, into the videos folder: every frame at width x height whatever the window's size, without panels, crosshair or outline, the scene moving 1/fps between frames however long one takes (glide_camera, hold_keys, game mode, physics and water keep to it). With the scene's sound, unless the preference video_sound is off. It ends by itself after `seconds` of video (exactly seconds x fps frames), or with stop: true. viewer_status's recording shows the progress (frames, seconds_a_frame, eta_seconds); the file is whole once last_video names it. A 1080p frame of a fractal at 16 samples takes seconds; the render settings (mode, bounces, max_steps, detail) apply.",
            json!({"type": "object", "properties": {
                "width": {"type": "integer", "description": "Pixels (default 1920)."},
                "height": {"type": "integer", "description": "Pixels (default 1080)."},
                "fps": {"type": "integer", "description": "Frames a second (default 30)."},
                "samples": {"type": "integer", "description": "Samples a pixel in every frame (default 16; path-traced scenes want hundreds; 0: until it converges, at most the settings' max_samples)."},
                "quality": {"type": "integer", "description": "x264's crf: lower is sharper and bigger (default 16; 0 is lossless)."},
                "seconds": {"type": "number", "description": "Seconds of video; it then ends by itself (default: until stopped)."},
                "max_load": {"type": "number", "description": "The share of the time it keeps the GPU and the CPU busy (default 0.9, so the computer stays usable; 0.1 to 1)."},
                "stop": {"type": "boolean", "description": "End the recording now."}
            }}),
            "render_video",
        ),
        ("run_command", commands_text(), json!({"type": "object", "properties": {"name": {"type": "string", "description": "The command, e.g. game_mode, record_video, reset_scene, headlight."}}, "required": ["name"]}), "command"),
        ("undo", "Undo the last edit (redo: true redoes).", json!({"type": "object", "properties": {"redo": {"type": "boolean"}}}), "undo"),
        (
            "save_scene",
            "Save the scene: to its own file, or to path (and go on editing that file). A new scene, which has no file yet, is saved over no file that exists unless replace is true.",
            json!({"type": "object", "properties": {"path": {"type": "string"}, "replace": {"type": "boolean"}}}),
            "save",
        ),
        ("open_scene", "Open another scene file in the viewer. Unsaved edits of the scene left are kept in a file of their own (its kept_edits when it is opened again: run_command 'recover unsaved edits'); where they cannot be, it is not left, and the answer says why. A screenshot the viewer saved (P / F12, or run_command screenshot) opens too, as the moment it was taken: the scene with its edits then, the camera, every render setting, the walker in game mode; saving then writes to the scene file it was taken of.", json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}), "open"),
        (
            "quick_save",
            "Keep everything as it is now in the viewer's quick save slot (F5; the answer's \"saved\" is the file): the scene with its unsaved edits, the camera, every render setting. `ray <that file> -o shot.png` renders that view headless.",
            json!({"type": "object", "properties": {}}),
            "quick_save",
        ),
        ("quick_load", "Back to the quick save (F9): its scene, camera and render settings. Unsaved edits are kept as open_scene keeps them.", json!({"type": "object", "properties": {}}), "quick_load"),
    ]
}

/// Runs the server until stdin closes.
pub fn run() -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                reply(&mut out, json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}}))?;
                continue;
            }
        };
        // notifications (no id) need no answer
        let Some(id) = msg.get("id").cloned() else { continue };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result = match msg.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").cloned().unwrap_or_else(|| json!("2025-06-18")),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "ray", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools().into_iter().map(|(name, desc, schema, _)| json!({"name": name, "description": desc, "inputSchema": schema})).collect::<Vec<_>>()})),
            "tools/call" => Ok(call(params.get("name").and_then(Value::as_str).unwrap_or(""), params.get("arguments").cloned().unwrap_or_else(|| json!({})))),
            m => Err(json!({"code": -32601, "message": format!("unknown method {m}")})),
        };
        let msg = match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        };
        reply(&mut out, msg)?;
    }
    Ok(())
}

fn reply(out: &mut impl Write, msg: Value) -> Result<(), String> {
    writeln!(out, "{msg}").and_then(|_| out.flush()).map_err(|e| e.to_string())
}

/// One tool call, as MCP content.
fn call(name: &str, args: Value) -> Value {
    let Some((_, _, _, cmd)) = tools().into_iter().find(|t| t.0 == name) else {
        let near = crate::ui::words::nearest(name, tools().iter().map(|t| t.0)).map_or(String::new(), |n| format!(" (did you mean {n}?)"));
        return error(format!("unknown tool {name}{near}"));
    };
    let r = match cmd {
        "launch" => launch(args.get("scene").and_then(Value::as_str)),
        "status" => match send("status", &args) {
            Err(_) if UnixStream::connect(socket_path()).is_err() => Ok(json!({"running": false, "hint": "launch_viewer starts one"})),
            r => r.map(|mut v| {
                v["running"] = json!(true);
                v
            }),
        },
        "undo" if args.get("redo").and_then(Value::as_bool) == Some(true) => send("redo", &json!({})),
        // (an assistant reads the answer: see control.rs `told`)
        "add" | "add_many" | "update" | "describe" | "settings" | "preferences" if args.is_object() => {
            let mut args = args;
            args["tell"] = json!(true);
            send(cmd, &args)
        }
        _ => send(cmd, &args),
    };
    match r {
        Ok(v) if cmd == "screenshot" => {
            let data = v.get("png_base64").and_then(Value::as_str).unwrap_or("").to_string();
            // (from elsewhere: what each picture shows)
            let note = v.get("note").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!(
                "{}x{} (the view drawn at {}x{}), {} samples per pixel{}",
                v["width"],
                v["height"],
                v["rendered"][0],
                v["rendered"][1],
                v["samples"],
                if v["settled"] == json!(true) { "" } else { " (taken at the timeout: the image may not show the latest changes yet)" }
            ));
            json!({"content": [{"type": "image", "data": data, "mimeType": "image/png"}, {"type": "text", "text": note}]})
        }
        Ok(Value::String(page)) => json!({"content": [{"type": "text", "text": page}]}),
        Ok(mut v) => {
            // (a camera is put back to the last bit from what this says)
            if cmd != "camera" && cmd != "glide" {
                plain(&mut v);
            }
            json!({"content": [{"type": "text", "text": v.to_string()}]})
        }
        Err(e) => error(e),
    }
}

/// Numbers that are a single-precision one's (0.4000000059604645) as short
/// as they can be and still be read as the same (0.4). Not the camera's.
pub(crate) fn plain(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(plain),
        Value::Object(o) => o.iter_mut().filter(|(k, _)| *k != "camera").for_each(|(_, v)| plain(v)),
        Value::Number(n) if n.is_f64() => {
            if let Some(x) = n.as_f64()
                && (x as f32) as f64 == x
                && let Ok(short) = (x as f32).to_string().parse::<f64>()
            {
                *v = json!(short);
            }
        }
        _ => {}
    }
}

fn error(e: String) -> Value {
    json!({"content": [{"type": "text", "text": e}], "isError": true})
}

/// Sends one command to the viewer and waits for its answer.
fn send(cmd: &str, args: &Value) -> Result<Value, String> {
    let path = socket_path();
    let conn = UnixStream::connect(&path).map_err(|e| format!("no viewer is running ({}: {e}); launch_viewer starts one", path.display()))?;
    conn.set_read_timeout(Some(Duration::from_secs(130))).map_err(|e| e.to_string())?;
    let mut w = conn.try_clone().map_err(|e| e.to_string())?;
    writeln!(w, "{}", json!({"cmd": cmd, "args": args})).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).map_err(|e| format!("the viewer did not answer: {e}"))?;
    let v: Value = serde_json::from_str(&line).map_err(|e| format!("bad answer from the viewer: {e}"))?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    } else {
        Err(v.get("error").and_then(Value::as_str).unwrap_or("the viewer refused").to_string())
    }
}

/// Starts a viewer, unless one answers already, and waits for its socket.
fn launch(scene: Option<&str>) -> Result<Value, String> {
    if UnixStream::connect(socket_path()).is_ok() {
        return send("status", &json!({})).map(|mut v| {
            v["running"] = json!(true);
            v["note"] = json!("a viewer was already running; open_scene loads another scene in it");
            v
        });
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // the project folder (saves/, library/): here, or the one the binary was built in
    let root = std::env::current_dir()
        .ok()
        .filter(|d| d.join("saves").is_dir())
        .or_else(|| exe.ancestors().nth(3).map(PathBuf::from).filter(|d| d.join("saves").is_dir()))
        .unwrap_or_else(|| PathBuf::from("."));
    let mut c = std::process::Command::new(&exe);
    // (always named: with none the viewer opens on the scene browser, over
    // the view and holding the keys)
    c.arg(scene.unwrap_or("saves/showcase.json"));
    use std::os::unix::process::CommandExt;
    // its own process group, so it outlives this server; nothing on our stdout
    c.current_dir(&root).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).process_group(0);
    let child = c.spawn().map_err(|e| format!("could not start {}: {e}", exe.display()))?;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
        if UnixStream::connect(socket_path()).is_ok() {
            return send("status", &json!({})).map(|mut v| {
                v["running"] = json!(true);
                v["pid"] = json!(child.id());
                v
            });
        }
    }
    Err(format!("the viewer (pid {}) did not open its control socket within 30 s", child.id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tools: each named once, each with an object schema and a
    /// description; each one the viewer is sent is a command it answers
    /// (control.rs), or one answered here (launch); run_command's
    /// description names every command of the menus and keys.
    #[test]
    fn the_tools_hold_together() {
        let all = tools();
        let control = include_str!("ui/control.rs");
        for (i, (name, desc, schema, cmd)) in all.iter().enumerate() {
            assert!(!all[..i].iter().any(|t| t.0 == *name), "{name} twice");
            assert!(desc.len() > 10, "{name}: a description");
            assert_eq!(schema.get("type").and_then(Value::as_str), Some("object"), "{name}: its schema");
            // (screenshot and wait are answered later, where the commands come in)
            let answered = *cmd == "launch" || control.contains(&format!("\"{cmd}\" =>")) || control.contains(&format!("q.cmd == \"{cmd}\""));
            assert!(answered, "{name}: the viewer has no command '{cmd}'");
        }
        let run = all.iter().find(|t| t.0 == "run_command").expect("run_command");
        // (its list of names: every command but the clipboard's, the hands' alone)
        let list = run.1.split_once("): ").and_then(|(_, rest)| rest.split_once(". ")).map(|(list, _)| list).expect("run_command lists its commands");
        let named: Vec<&str> = list.split(", ").collect();
        for a in crate::ui::actions::ACTIONS {
            let n = crate::ui::actions::command_name(a);
            let hands = crate::ui::actions::HANDS_ONLY.contains(&a.act);
            assert_eq!(named.contains(&n.as_str()), !hands, "run_command and {n}");
        }
        assert!(call("no_such_tool", json!({}))["isError"] == json!(true));
        // what is always before the assistant, and what may be, are whole
        // where Claude Code cuts them, and no longer than they need be
        assert!(INSTRUCTIONS.len() <= 2048, "{} characters of instructions", INSTRUCTIONS.len());
        for (name, desc, ..) in &all {
            assert!(desc.len() <= 2048, "{name}: {} characters", desc.len());
        }
        let size = json!(all.iter().map(|t| json!({"name": t.0, "description": t.1, "inputSchema": t.2})).collect::<Vec<_>>()).to_string().len();
        println!("{} tools, {size} characters, instructions {}", all.len(), INSTRUCTIONS.len());
        assert!(size < 24_000, "{size} characters of tools");
    }

    /// A single-precision number is said short, and reads as the same one;
    /// others, and a camera, are left to the last digit.
    #[test]
    fn numbers_are_said_short() {
        let (x, y) = (0.4f32 as f64, 1.0 / 3.0);
        let mut v = json!({"bounds": [x, y, 2], "camera": {"position": [x]}});
        plain(&mut v);
        assert_eq!(v, json!({"bounds": [0.4, y, 2], "camera": {"position": [x]}}));
        assert_eq!(v["bounds"][0].as_f64().unwrap() as f32, 0.4f32);
    }
}

//! The commands the control socket (remote.rs) carries out on the UI thread:
//! what the MCP server's tools do. Every edit is checked by compiling the
//! changed scene first; one that does not compile is refused with the error,
//! and the scene stays as it was. Edits are undoable like any other.

use super::{App, Selection, Tool, actions, check, doc, format, look, physics, place, remote::Request, solid::{Solids, parts_alone}, why_not, words};
use crate::math::{Mat3, Vec3};
use crate::render::{Pick, pick_ray};
use crate::settings::Settings;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// A screenshot waiting for the image to show the latest changes and to
/// gather enough samples.
pub struct PendingShot {
    reply: std::sync::mpsc::Sender<Result<Value, String>>,
    width: usize,
    samples: u32,
    deadline: Instant,
    /// the job whose image it waits for (set when the frame that took the
    /// request has posted its job)
    serial: Option<u64>,
}

/// A `wait` over the control socket: answered when what it waits for is
/// over, or at its deadline.
pub struct PendingWait {
    reply: std::sync::mpsc::Sender<Result<Value, String>>,
    what: Wait,
    since: Instant,
    deadline: Instant,
}

/// What a `wait` waits for: the camera's glides to end; a recording to end
/// and its file to be whole; or nothing but the time.
#[derive(Clone, Copy, PartialEq)]
enum Wait {
    Glide,
    Recording,
    Seconds,
}

impl App {
    /// Carries out the commands that came in since the last frame.
    pub(super) fn serve_remote(&mut self) {
        let Some(r) = &self.remote else { return };
        let requests: Vec<Request> = r.rx.try_iter().collect();
        for q in requests {
            // (a picture from elsewhere, and the check: made aside, the
            // view left as it is, and answered from there)
            if q.cmd == "check" || (q.cmd == "screenshot" && ASIDE.iter().any(|k| q.args.get(k).is_some_and(|v| !v.is_null()))) {
                self.answer_aside(q);
                continue;
            }
            if q.cmd == "screenshot" {
                let a = &q.args;
                let width = a.get("width").and_then(Value::as_u64).unwrap_or(800).clamp(64, 4096) as usize;
                let samples = a.get("samples").and_then(Value::as_u64).unwrap_or(16).clamp(1, 4096) as u32;
                let secs = a.get("timeout").and_then(Value::as_f64).unwrap_or(15.0).clamp(0.5, 110.0);
                self.shots.push(PendingShot { reply: q.reply, width, samples, deadline: Instant::now() + Duration::from_secs_f64(secs), serial: None });
                continue;
            }
            // (answered later too: when what it waits for is over)
            if q.cmd == "wait" {
                let a = &q.args;
                let what = match a.get("for").and_then(Value::as_str).unwrap_or(if a.get("seconds").is_some() { "seconds" } else { "glide" }) {
                    "glide" | "glides" | "camera" => Wait::Glide,
                    "recording" | "video" => Wait::Recording,
                    "seconds" | "time" => Wait::Seconds,
                    other => {
                        let _ = q.reply.send(Err(format!("wait for '{other}'? It is \"glide\" (the camera's glides), \"recording\" or \"seconds\"")));
                        continue;
                    }
                };
                let limit = if what == Wait::Seconds { a.get("seconds").and_then(Value::as_f64).unwrap_or(1.0) } else { a.get("timeout").and_then(Value::as_f64).unwrap_or(30.0) };
                let now = Instant::now();
                self.waits.push(PendingWait { reply: q.reply, what, since: now, deadline: now + Duration::from_secs_f64(limit.clamp(0.0, 110.0)) });
                continue;
            }
            let rendering = self.still.is_some();
            let r = self.command(&q.cmd, &q.args).map_err(|e| words::shorter(&e));
            // ("tell": and how what the edit changed now stands, found
            // aside: the window waits for no answer's words)
            let r = match r {
                Ok(mut v) if v.get("tops").is_some() => {
                    let tops: Vec<usize> = v["tops"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|i| i as usize).collect();
                    v.as_object_mut().map(|o| o.remove("tops"));
                    if q.args.get("tell").and_then(Value::as_bool) == Some(true) && !tops.is_empty() {
                        let now = self.now_whole();
                        self.look_aside.get_or_insert_with(look::Aside::new).tell(now, tops, v, q.reply);
                        continue;
                    }
                    Ok(v)
                }
                r => r,
            };
            // (run_command screenshot: answered once the picture, rendered
            // whole first, is written)
            if r.is_ok() && !rendering && self.still.is_some() {
                self.still_waiters.push(q.reply);
                continue;
            }
            let _ = q.reply.send(r);
        }
    }

    /// Answers the waits whose time has come: what each waited for is over
    /// (the status then, and how long it took), or its deadline has passed
    /// with it still going (`timed_out`).
    pub(super) fn finish_waits(&mut self) {
        if self.waits.is_empty() {
            return;
        }
        let over = |app: &App, what: Wait| match what {
            Wait::Glide => app.glides.is_empty(),
            // (ended, and the encoder done with the file)
            Wait::Recording => app.recorder.is_none() && app.record_done.is_empty(),
            Wait::Seconds => false,
        };
        let now = Instant::now();
        let mut waiting = Vec::new();
        for w in std::mem::take(&mut self.waits) {
            let done = over(self, w.what);
            if !done && now < w.deadline {
                waiting.push(w);
                continue;
            }
            let mut status = self.status();
            status["waited"] = json!(((now - w.since).as_secs_f64() * 1000.0).round() / 1000.0);
            status["timed_out"] = json!(!done && w.what != Wait::Seconds);
            let _ = w.reply.send(Ok(status));
        }
        self.waits = waiting;
    }

    /// Answers the run_command screenshots waiting for the one rendering,
    /// once it is written (or failed): the status, what it said, its file.
    pub(super) fn finish_stills(&mut self) {
        if self.still_waiters.is_empty() || self.still.is_some() {
            return;
        }
        let mut status = self.status();
        match &self.last_still {
            Some(Ok(p)) => {
                status["said"] = json!(format!("saved {}", p.display()));
                status["file"] = json!(p);
            }
            Some(Err(e)) => status["said"] = json!(format!("screenshot failed: {e}")),
            None => {}
        }
        for w in self.still_waiters.drain(..) {
            let _ = w.send(Ok(status.clone()));
        }
    }

    /// Answers the screenshots whose image is ready (or that waited long
    /// enough). Runs after the frame's job is posted.
    pub(super) fn finish_shots(&mut self) {
        if self.shots.is_empty() {
            return;
        }
        let posted = self.posted;
        // moving water, an emitter's copies in flight and falling objects
        // restart the image every frame: a current one is as settled as it
        // gets (a fountain's never gathered the samples asked for, and its
        // screenshot came when the time was up). Rain does not: it hangs
        // while there are `shots` (rain_falling), so this is asked with them
        // still there
        let moving = self.restless() || !self.world.bodies.is_empty();
        let mut waiting = Vec::new();
        for mut p in std::mem::take(&mut self.shots) {
            let serial = *p.serial.get_or_insert(posted);
            let current = self.shown_serial >= serial;
            let settled = self.stats.settled() >= p.samples || !self.stats.traced || moving;
            let late = Instant::now() > p.deadline;
            if !(current && settled || late) {
                waiting.push(p);
                continue;
            }
            let r = match &self.shown {
                Some(img) => png_of(img, p.width).map(|(png, w, h)| {
                    json!({
                        "png_base64": base64(&png),
                        "width": w,
                        "height": h,
                        // (the pixels the view was drawn at, before scaling)
                        "rendered": img.size,
                        "samples": self.stats.samples,
                        "settled": current && settled,
                    })
                }),
                None => Err("no image yet".into()),
            };
            let _ = p.reply.send(r);
        }
        self.shots = waiting;
    }

    fn command(&mut self, cmd: &str, a: &Value) -> Result<Value, String> {
        match cmd {
            "status" => Ok(self.status()),
            "scene" if a.get("object").is_some_and(|o| !o.is_null()) => {
                let (top, sub) = self.find_part(a.get("object"))?;
                Ok(json!({ "index": top, "object": self.doc.node(top, &sub) }))
            }
            "scene" => Ok(json!({
                "status": self.status(),
                "document": self.doc.v,
                "camera": self.camera_json(),
                "settings": serde_json::to_value(self.settings).map_err(|e| e.to_string())?,
            })),
            "objects" => Ok(self.objects_json()),
            "describe" => {
                let about: Vec<&str> = match a.get("about") {
                    Some(Value::String(s)) => s.split(',').map(str::trim).collect(),
                    Some(Value::Array(l)) => l.iter().filter_map(Value::as_str).collect(),
                    _ => Vec::new(),
                };
                if !about.is_empty() {
                    return format::about(&about);
                }
                let (own, library) = self.material_names(&self.doc.v);
                Ok(if told(a) { format::page(&library, &own).into() } else { format::all() })
            }
            "materials" => Ok(self.materials_json()),
            "add" => self.cmd_add(a),
            "add_many" => {
                let nodes = a.get("nodes").and_then(Value::as_array).cloned().ok_or("add_objects needs \"nodes\": a list of scene objects")?;
                if nodes.iter().any(|n| !n.is_object()) {
                    return Err("every node must be a JSON object".into());
                }
                let first = self.doc.objects().len();
                let count = nodes.len();
                let tops: Vec<usize> = (first..first + count).collect();
                let placed: Vec<usize> = nodes.iter().enumerate().filter(|(_, n)| n.get("place").is_some()).map(|(i, _)| first + i).collect();
                let more = self.edit_objects(&tops, |v| add_to(v, nodes))?;
                let mut out = json!({"added": count, "first_index": first, "objects": self.doc.objects().len(), "tops": tops});
                if !placed.is_empty() {
                    out["placed"] = placed.iter().map(|&i| (look::name_in(&self.doc.v, i), self.doc.objects()[i]["position"].clone())).collect::<Map<_, _>>().into();
                }
                merge(&mut out, &more)?;
                Ok(out)
            }
            "update" => self.cmd_update(a),
            "delete" => {
                let top = self.find_object(a.get("object"))?;
                let name = doc::label(&self.doc.objects()[top]);
                self.sel = self.doc.delete(&Selection::Node { top, sub: vec![] });
                self.lost_bodies();
                Ok(json!({"deleted": name}))
            }
            "select" => {
                let top = self.find_object(a.get("object"))?;
                self.sel = Selection::Node { top, sub: vec![] };
                if let Some(t) = a.get("tool").and_then(Value::as_str) {
                    self.tool = match t {
                        "rotate" => Tool::Rotate,
                        "scale" => Tool::Scale,
                        _ => Tool::Move,
                    };
                }
                Ok(json!({"selected": doc::label(&self.doc.objects()[top]), "index": top}))
            }
            "settings" => {
                let mut v = serde_json::to_value(self.settings).map_err(|e| e.to_string())?;
                merge(&mut v, a.get("set").unwrap_or(&Value::Null))?;
                self.settings = Settings::from_json(&v)?;
                let all = serde_json::to_value(self.settings).map_err(|e| e.to_string())?;
                Ok(what_was_set(a, all))
            }
            // the preferences (config.rs): saved as they change, as in their
            // window; an unknown field is refused
            "preferences" => {
                let mut v = serde_json::to_value(&self.config).map_err(|e| e.to_string())?;
                let set = a.get("set").unwrap_or(&Value::Null);
                if let Some(k) = set.as_object().and_then(|o| o.keys().find(|k| v.get(k.as_str()).is_none())) {
                    let near = words::nearest(k, v.as_object().into_iter().flatten().map(|(k, _)| k.as_str()));
                    return Err(format!("no preference '{k}'{}", near.map_or(String::new(), |n| format!(" (did you mean '{n}'?)"))));
                }
                merge(&mut v, set)?;
                self.config = serde_json::from_value(v).map_err(|e| e.to_string())?;
                let all = serde_json::to_value(&self.config).map_err(|e| e.to_string())?;
                Ok(what_was_set(a, all))
            }
            "environment" => {
                let set = a.get("set").cloned().unwrap_or(Value::Null);
                self.edit(|v| {
                    let env = v.as_object_mut().ok_or("the scene is not an object")?.entry("environment").or_insert_with(|| json!({}));
                    merge(env, &set)
                })?;
                Ok(self.doc.v.get("environment").cloned().unwrap_or(Value::Null))
            }
            "material" => {
                // one, or several at once
                let mut defs: Map<String, Value> = a.get("materials").and_then(Value::as_object).cloned().unwrap_or_default();
                if defs.is_empty() || a.get("name").is_some() || a.get("definition").is_some() {
                    let name = a.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).ok_or("set_material needs a name")?.to_string();
                    let def = a.get("definition").cloned().ok_or("set_material needs a definition (a material object)")?;
                    defs.insert(name, def);
                }
                // (read now: a pattern that does not exist was found four
                // calls later, by the object that used it)
                let mut read = words::Words::new(&[], &[]);
                for (name, def) in &defs {
                    match def.as_object() {
                        Some(d) => read.definition(d, &format!("material '{name}'")),
                        None => read.errors.push(format!("material '{name}': its definition is a JSON object")),
                    }
                }
                read.refusal()?;
                let names: Vec<String> = defs.keys().cloned().collect();
                self.edit(|v| {
                    let mats = v.as_object_mut().ok_or("the scene is not an object")?.entry("materials").or_insert_with(|| json!({}));
                    mats.as_object_mut().ok_or("materials is not an object")?.extend(defs);
                    Ok(())
                })?;
                Ok(if let [name] = &names[..] { json!({"material": name}) } else { json!({"materials": names}) })
            }
            "camera" => self.cmd_camera(a),
            "glide" => self.cmd_glide(a),
            "render_video" => self.cmd_render_video(a),
            "raycast" => self.cmd_raycast(a),
            "hold" => {
                let keys: Vec<String> = a.get("keys").and_then(Value::as_array).map(|k| k.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
                if keys.is_empty() {
                    return Err("hold needs keys, e.g. [\"w\", \"shift\"]".into());
                }
                let seconds = a.get("seconds").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                self.hold(&keys, seconds);
                Ok(json!({"held": keys, "seconds": seconds}))
            }
            "drop_all" => {
                self.drop_all();
                Ok(json!({"falling": self.world.bodies.len()}))
            }
            "undo" => {
                let what = self.doc.undo_name();
                let undone = self.doc.can_undo();
                self.undo();
                Ok(json!({"undone": undone, "step": what}))
            }
            "redo" => {
                let what = self.doc.redo_name();
                let redone = self.doc.can_redo();
                self.redo();
                Ok(json!({"redone": redone, "step": what}))
            }
            "save" => {
                match a.get("path").and_then(Value::as_str) {
                    Some(p) => {
                        let taken = self.untitled() && std::path::Path::new(p).exists();
                        self.save_as(p.into(), a.get("replace").and_then(Value::as_bool).unwrap_or(false)).map_err(|e| if taken { format!("{e}, or, if that one is to go, with replace: true") } else { e })?
                    }
                    None => self.save()?,
                }
                Ok(json!({"saved": self.path.display().to_string(), "dirty": self.doc.dirty}))
            }
            "command" => {
                let name = a.get("name").and_then(Value::as_str).ok_or("run_command needs a name")?;
                let act = actions::by_command(name).ok_or_else(|| {
                    let all: Vec<String> = actions::ACTIONS.iter().map(actions::command_name).collect();
                    let near = words::nearest(name, all.iter().map(String::as_str)).map_or(String::new(), |n| format!("did you mean '{n}'? "));
                    format!("no command '{name}' ({near}see run_command's description for the list)")
                })?;
                // (nothing selected is what a deselect is for)
                if act.act == actions::Act::Deselect && !self.can(act.act) {
                    return Ok(self.status());
                }
                if !self.can(act.act) {
                    let why = why_not(act.act);
                    return Err(format!("{} cannot run now{}", actions::command_name(act), if why.is_empty() { String::new() } else { format!(": {why}") }));
                }
                let before = Instant::now();
                self.run_act(act.act);
                let mut status = self.status();
                // (and what it said on screen, if anything)
                if let Some((m, at)) = &self.message
                    && *at >= before
                {
                    status["said"] = json!(m);
                }
                Ok(status)
            }
            "quick_save" => {
                self.quick_save()?;
                Ok(json!({"saved": self.quick_save_path().display().to_string()}))
            }
            "quick_load" => {
                // (forced: a remote has no second click; the document keeps
                // its unsaved edits unless the quick save loads)
                self.quick_load_as(true)?;
                Ok(self.status())
            }
            "open" => {
                let p = a.get("path").and_then(Value::as_str).ok_or("open needs a path")?;
                // (said on screen too: whoever sits there may do something
                // about it)
                self.open(p.into()).inspect_err(|e| self.desk.toasts.push(&format!("open failed: {e}")))?;
                // (a browser open over the last scene: done with, and a Save
                // as would offer that scene's name for this one)
                self.file_dialog = None;
                Ok(self.status())
            }
            "" => Err("no command".into()),
            other => Err(format!("unknown command '{other}'")),
        }
    }

    fn status(&self) -> Value {
        let mut status = json!({
            "file": self.path.display().to_string(),
            "unsaved_edits": self.doc.dirty,
            // unsaved edits an earlier run kept of this scene (File >
            // Recover unsaved edits; run_command recover): the file
            "kept_edits": self.recovery.as_ref().map(|(p, _)| p.display().to_string()),
            "objects": self.doc.objects().len(),
            "error": self.error,
            "samples": self.stats.samples,
            "render_size": self.render_size,
            // (what a moving view is drawn at now: fewer pixels, to hold its frame rate)
            "moving_size": self.motion_size_of(self.render_size),
            // (and with how many bounces: `motion_bounces` at most)
            "moving_bounces": self.settings.moving_bounces(),
            // (the scene is moving by itself: an emitter's copies in
            // flight, water moving; and, where the view is drawn at the
            // floor under such a scene, how many beats each frame is
            // given: 0 otherwise, a frame every beat)
            "scene_moving": self.restless(),
            "floor_beats": if self.at_floor() { self.paced.k } else { 0 },
            "device": self.settings.device.label(),
            "falling_objects": self.world.bodies.len(),
            "moving": self.world.bodies.iter().map(|b| json!({
                "object": b.top,
                "speed": (b.v.length() * 1000.0).round() / 1000.0,
                "spin": (b.w.length() * 1000.0).round() / 1000.0,
                "still_for": (b.rest * 100.0).round() / 100.0,
            })).collect::<Vec<_>>(),
            "ui_frame_ms": self.frame_ms,
            "ui_frames": self.frames,
            // (the views sent to the renderer so far: it goes up while
            // anything moves or changes)
            "jobs": self.posted,
            // the last traced frame: its time (trace and post), and how the
            // GPU and the CPU shared it
            "render_ms": self.stats.trace_ms + self.stats.post_ms,
            "gpu_ms": self.stats.gpu_ms,
            "cpu_ms": self.stats.cpu_ms,
            "gpu_share": self.stats.gpu_share,
            // (the GPU's kernels begun so far: one or two for every set of
            // shape structures the scene has had, none for one it comes
            // back to)
            "shader_builds": self.gpu_state.as_ref().map_or(0, |g| g.4),
            "frame_traced": self.stats.traced,
            // the scene's clock (seconds: a steady recording moves it a frame
            // at a time), and what moves on it
            "clock": self.now(),
            "gliding": !self.glides.is_empty(),
            // fractal flames showing as quick drafts (one just changed or
            // a scene just opened, for the moments they take to draw in
            // full; one being changed by a drag, until it is let go)
            "flame_drafts": self.scene.drafts,
            "holding": self.held.iter().map(|h| h.0.clone()).collect::<Vec<_>>(),
            "recording": self.recorder.as_ref().map(|r| json!({
                "file": r.path.display().to_string(),
                "steady": self.steady.as_ref().map(|s| json!({
                    "frames": s.frames,
                    "seconds": s.frames as f32 / s.fps as f32,
                    "of_frames": s.until,
                    "size": s.size,
                    "fps": s.fps,
                    "samples": s.wants(self.settings.max_samples),
                    "max_load": s.load,
                    // the wall clock's: how long a frame takes, and the rest
                    "seconds_a_frame": s.secs_a_frame(),
                    "eta_seconds": s.until.map(|n| n.saturating_sub(s.frames) as f32 * s.secs_a_frame()),
                })),
            })),
            // the last recording finished (its file is whole), or why it failed
            "last_video": self.last_video.as_ref().map(|v| v.0.display().to_string()),
            "recording_error": self.record_error,
            // (the scene held still: run_command pause)
            "paused": self.paused.is_some(),
            // game mode's walker (null: editing)
            "game": self.game.as_ref().map(|g| json!({ "height_m": g.height, "grounded": g.grounded, "feet": g.feet_world(), "up": g.up(), "in_water": g.wet, "diving": g.diving })),
        });
        // (added here: the macro above is as deep as it goes)
        // how far the physics has fallen behind since the scene was
        // opened, seconds (it has 10 ms of a frame: with hundreds of
        // bodies in motion the simulation runs slow; not in a video
        // rendered a frame at a time)
        status["physics_behind"] = json!((self.physics_behind as f64 * 1000.0).round() / 1000.0);
        // a new scene: `file` is the name it would have, and is not there
        // until it is saved
        if self.untitled() {
            status["unnamed"] = json!(true);
        }
        // what is selected (null: nothing), and whether its outline shows
        // in the view (not in game mode, nor with View > Selection outline
        // off)
        status["selected"] = match &self.sel {
            Selection::Node { top, .. } => self.doc.objects().get(*top).map_or(Value::Null, |o| json!(doc::label(o))),
            Selection::None => Value::Null,
        };
        status["selection_outline"] = json!(self.outline_shows());
        // the object shown alone (View > Isolate selection), null: all of it
        status["isolated"] = self.isolate.and_then(|(top, _)| self.doc.objects().get(top).map(|o| json!(doc::label(o)))).unwrap_or(Value::Null);
        status
    }

    fn camera_json(&self) -> Value {
        let c = self.cam;
        let (sy, cy) = c.yaw.sin_cos();
        let (sp, cp) = c.pitch.sin_cos();
        json!({
            "position": c.exact(),
            "yaw_degrees": c.yaw.to_degrees(),
            "pitch_degrees": c.pitch.to_degrees(),
            "fov_degrees": c.fov,
            "forward": [-sy * cp, sp, -cy * cp],
        })
    }

    fn objects_json(&self) -> Value {
        let list: Vec<Value> = self
            .doc
            .objects()
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let bounds = self.scene.objects.iter().filter(|o| o.doc_index == i).map(|o| o.aabb).chain(self.scene.volumes.iter().filter(|v| v.doc_index == i).map(|v| v.aabb)).reduce(|a, b| a.union(b));
                let mut o = Map::new();
                o.insert("index".into(), i.into());
                o.insert("name".into(), doc::label(n).into());
                for k in ["type", "position", "rotation", "scale", "material", "locked"] {
                    if let Some(v) = n.get(k) {
                        // a material written out in full is long: name it
                        let v = if k == "material" && v.is_object() { json!("(own material)") } else { v.clone() };
                        o.insert(k.into(), v);
                    }
                }
                if let Some(b) = bounds.filter(|b| b.is_finite()) {
                    o.insert("bounds".into(), json!({"min": b.min.to_array(), "max": b.max.to_array()}));
                }
                Value::Object(o)
            })
            .collect();
        Value::Array(list)
    }

    fn materials_json(&self) -> Value {
        let scene: Vec<&String> = self.doc.v.get("materials").and_then(Value::as_object).map(|m| m.keys().collect()).unwrap_or_default();
        let library: Value = std::fs::read_to_string("library/materials.json").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let library: Vec<Value> = library
            .as_object()
            .map(|m| m.iter().map(|(k, v)| json!({"name": k, "definition": v})).collect())
            .unwrap_or_default();
        json!({
            "scene_materials": scene,
            "library": library,
            "how": "Give a node \"material\": \"name\" for one of the scene's materials, or a full material object (a library definition copied, or your own: see the material fields in describe_scene_format). set_material adds or changes a named scene material that many objects can share.",
        })
    }

    /// Applies `f` to a copy of the document; if the result compiles, it
    /// becomes the document (undoably), else the error comes back.
    fn edit(&mut self, f: impl FnOnce(&mut Value) -> Result<(), String>) -> Result<(), String> {
        let mut v = self.doc.v.clone();
        f(&mut v)?;
        // refused when it breaks an object (problems already there are not
        // its fault). (As the window compiles now: with quick drafts of
        // the flames that are not there in full, which no edit waits for)
        let s = self.compiler()(&v, &mut self.cache)?;
        if let Some(p) = s.problems.iter().find(|p| !self.scene.problems.contains(p)) {
            return Err(p.clone());
        }
        self.doc.checkpoint(true);
        self.doc.v = v;
        self.doc.touch();
        // compiled now, so a body for a new object finds it this frame (the
        // check's compile is it, unless emitters' copies join the document's
        // objects)
        if self.emitters.particles.is_empty() {
            self.adopt(s);
            self.compiled = self.doc.version;
            self.compiled_emit = self.emitters.version;
        } else {
            self.compile();
        }
        Ok(())
    }

    /// Adds what the clipboard holds to the scene, when that is an object's
    /// JSON (as Copy puts one there) or a list of them, and says how it went.
    pub(super) fn paste(&mut self, text: &str) {
        let said = self.paste_nodes(text).unwrap_or_else(|e| e);
        self.say(said);
    }

    /// The objects in `text` as new top-level objects, the first selected.
    /// One that would stand where an object already stands (a copy pasted
    /// into its own scene) goes a little aside, as Duplicate puts it, and is
    /// named a copy. Refused whole when one of them does not compile.
    fn paste_nodes(&mut self, text: &str) -> Result<String, String> {
        let not_one = "the clipboard holds no scene object (an object's JSON, as Ctrl+C copies one)";
        let mut nodes = match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Array(a)) => a,
            Ok(o @ Value::Object(_)) => vec![o],
            _ => return Err(not_one.into()),
        };
        if nodes.is_empty() || nodes.iter().any(|n| n.get("type").and_then(Value::as_str).is_none()) {
            return Err(not_one.into());
        }
        let place = |n: &Value| -> [f64; 3] {
            let p = n.get("position").and_then(Value::as_array);
            std::array::from_fn(|i| p.and_then(|p| p.get(i)).and_then(Value::as_f64).unwrap_or(0.0))
        };
        let mut taken: Vec<[f64; 3]> = self.doc.objects().iter().map(place).collect();
        for n in &mut nodes {
            let mut p = place(n);
            let mut aside = false;
            while taken.contains(&p) {
                p = [p[0] + 0.6, p[1], p[2] + 0.6];
                aside = true;
            }
            taken.push(p);
            if aside && let Some(o) = n.as_object_mut() {
                o.insert("position".into(), doc::vec3(p));
                if let Some(Value::String(name)) = o.get("name").cloned() {
                    o.insert("name".into(), Value::String(format!("{name} copy")));
                }
            }
        }
        let (first, count) = (self.doc.objects().len(), nodes.len());
        let name = doc::label(&nodes[0]);
        self.edit(|v| {
            let objs = v.as_object_mut().ok_or("the scene is not an object")?.entry("objects").or_insert_with(|| json!([]));
            objs.as_array_mut().ok_or("objects is not a list")?.extend(nodes);
            Ok(())
        })
        .map_err(|e| format!("not pasted: {e}"))?;
        self.sel = Selection::Node { top: first, sub: vec![] };
        Ok(if count == 1 { format!("pasted {name}") } else { format!("pasted {count} objects") })
    }

    /// An object by index, or by name (exact, then ignoring case).
    fn find_object(&self, r: Option<&Value>) -> Result<usize, String> {
        find(self.doc.objects(), r)
    }

    /// An object, or a part of one: "cart/left wheel", "cart/3".
    fn find_part(&self, r: Option<&Value>) -> Result<(usize, Vec<usize>), String> {
        find_part(self.doc.objects(), r)
    }

    /// The names of a document's own materials, and of the library's.
    fn material_names(&self, v: &Value) -> (Vec<String>, Vec<String>) {
        let own = v.get("materials").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default();
        (own, self.library.items.iter().map(|i| i.0.clone()).collect())
    }

    /// An edit of the objects `tops` (by their indices once `f` has made
    /// it): read first (words.rs), then put where the "place" of each says,
    /// in turn, so that one can stand on one before it; the library's
    /// materials they name are taken into the scene. One step to undo, or
    /// nothing changed. What there is to say of it comes back.
    fn edit_objects(&mut self, tops: &[usize], f: impl FnOnce(&mut Value) -> Result<(), String>) -> Result<Value, String> {
        let mut v = self.doc.v.clone();
        f(&mut v)?;
        // ("place" is an order, not a field of the scene's)
        let mut places = Vec::new();
        let mut said = Map::new();
        {
            let (own, library) = self.material_names(&v);
            let mut read = words::Words::new(&own, &library);
            let mut was = words::Words::new(&own, &library);
            for &top in tops {
                let n = v.get_mut("objects").and_then(|o| o.get_mut(top)).ok_or("the object went away")?;
                if let Some(p) = n.as_object_mut().and_then(|o| o.remove("place")).filter(|p| !p.is_null()) {
                    places.push((top, p));
                }
                let n = &v["objects"][top];
                let name = n.get("name").and_then(Value::as_str).map_or_else(|| format!("object {top}"), str::to_string);
                read.node(n, &name);
                if let Some(n) = self.doc.objects().get(top) {
                    was.node(n, &name);
                }
            }
            // (what was wrong before is not this edit's fault)
            read.errors.retain(|e| !was.errors.contains(e));
            read.warnings.retain(|e| !was.warnings.contains(e));
            read.refusal()?;
            if !read.warnings.is_empty() {
                said.insert("passed_over".into(), json!(read.warnings));
            }
            if !read.wanted.is_empty() {
                let mats = v.as_object_mut().ok_or("the scene is not an object")?.entry("materials").or_insert_with(|| json!({}));
                let mats = mats.as_object_mut().ok_or("materials is not an object")?;
                for name in &read.wanted {
                    mats.insert(name.clone(), self.library.get(name).cloned().unwrap_or_default());
                }
                said.insert("from_library".into(), json!(read.wanted));
            }
        }
        if !places.is_empty() {
            let objects = v.get("objects").and_then(Value::as_array).ok_or("objects is not a list")?;
            let count = objects.len();
            // what is placed on a part ("bookcase/middle shelf") is measured
            // by the part alone, compiled after the scene's own objects
            let mut parts: Vec<(usize, Vec<usize>)> = Vec::new();
            let mut orders = Vec::new();
            for (top, p) in places {
                let mut find = |r: &Value| {
                    let (t, sub) = find_part(objects, Some(r))?;
                    if sub.is_empty() {
                        return Ok(t);
                    }
                    let k = parts.iter().position(|p| *p == (t, sub.clone()));
                    Ok(count + k.unwrap_or_else(|| {
                        parts.push((t, sub));
                        parts.len() - 1
                    }))
                };
                orders.push((top, place::read(&p, &mut find).map_err(|e| format!("{}: {e}", look::name_of(objects, top)))?));
            }
            let mut with = v.clone();
            if let Some(o) = with.get_mut("objects").and_then(Value::as_array_mut) {
                o.extend(parts.iter().map(|(t, sub)| parts_alone(&objects[*t], &[sub])));
            }
            let s = self.compiler()(&with, &mut self.cache)?;
            let mut solids = Solids::with_parts(&s, count, parts.iter().map(|p| p.0).collect());
            let name = |i: usize| i.checked_sub(count).map_or_else(|| look::name_of(objects, i), |k| look::part_name(&v, &parts[k]));
            // (the window stands still for it: what a tree of a thousand
            // surfaces stands on is found about, and that is said)
            let end = Instant::now() + PLACE_ALL;
            let mut about = Vec::new();
            for (top, p) in &orders {
                solids.until = Some(end.min(Instant::now() + PLACE_ONE));
                if !place::put(&mut solids, *top, p, objects[*top].get("position").is_some(), &name).map_err(|e| format!("{e}\n(nothing was changed)"))? {
                    about.push(name(*top));
                }
            }
            if !about.is_empty() {
                said.insert("placed_about".into(), json!(format!("{}: no time to measure it whole here, so it may float or have sunk in (check_scene says)", about.join(", "))));
            }
            let to: Vec<(usize, Value)> = orders.iter().map(|&(top, _)| (top, place::moved(&objects[top], solids.moved(top)))).collect();
            for (top, to) in to {
                v["objects"][top]["position"] = to;
            }
        }
        self.edit(|d| {
            *d = v;
            Ok(())
        })?;
        Ok(said.into())
    }

    fn cmd_add(&mut self, a: &Value) -> Result<Value, String> {
        let node = a.get("node").cloned().ok_or("add needs a \"node\" (a scene object as JSON)")?;
        if !node.is_object() {
            return Err("the node must be a JSON object".into());
        }
        let top = self.doc.objects().len();
        let placed = node.get("place").is_some();
        let more = self.edit_objects(&[top], |v| add_to(v, vec![node]))?;
        self.sel = Selection::Node { top, sub: vec![] };
        // "drop": let it fall and settle with the physics
        let drop = a.get("drop").and_then(Value::as_bool) == Some(true);
        if drop && let Some(b) = physics::body_of(&self.doc.v, top) {
            self.world.bodies.push(b);
        }
        let mut out = json!({"index": top, "name": if told(a) { look::name_in(&self.doc.v, top) } else { doc::label(&self.doc.objects()[top]) }});
        if placed {
            out["position"] = self.doc.objects()[top]["position"].clone();
        }
        // (one that falls is told of when it has landed)
        if !drop {
            out["tops"] = json!([top]);
        }
        merge(&mut out, &more)?;
        Ok(out)
    }

    /// Changes an object, a part of one, or ("updates") several at once.
    fn cmd_update(&mut self, a: &Value) -> Result<Value, String> {
        let many = a.get("updates").and_then(Value::as_array);
        let list: Vec<&Value> = many.map_or_else(|| vec![a], |l| l.iter().collect());
        if list.is_empty() {
            return Err("updates: a list of {\"object\", \"set\", \"move\", \"turn\", \"place\", \"remove\"}".into());
        }
        let mut whole = Vec::new();
        for u in &list {
            const KNOWN: [&str; 9] = ["object", "set", "remove", "move", "turn", "place", "drop", "tell", "updates"];
            // ("position" given beside "object" did nothing, and said nothing)
            let other = u.as_object().ok_or("an update is a JSON object")?.keys().find(|k| !KNOWN.contains(&k.as_str()));
            if let Some(k) = other.filter(|_| told(a) || many.is_some()) {
                let hint = if doc_field(k) { format!("\"set\": {{\"{k}\": ...}}") } else { "it takes object, set, remove, move, turn, place and drop".into() };
                return Err(format!("update_object has no '{k}': {hint}"));
            }
            let (top, sub) = self.find_part(u.get("object"))?;
            if !sub.is_empty() && u.get("place").is_some_and(|p| !p.is_null()) {
                return Err("place is for whole objects, not for a part of one (move takes a part along)".into());
            }
            whole.push((top, sub, *u));
        }
        let mut tops: Vec<usize> = Vec::new();
        for (top, ..) in &whole {
            if !tops.contains(top) {
                tops.push(*top);
            }
        }
        let more = self.edit_objects(&tops, |v| {
            let objects = v.get_mut("objects").and_then(Value::as_array_mut).ok_or("objects is not a list")?;
            for (top, sub, u) in &whole {
                let n = sub.iter().try_fold(objects.get_mut(*top).ok_or("the object went away")?, |n, &k| doc::child_mut(n, k)).ok_or("the part went away")?;
                change_node(n, u)?;
            }
            Ok(())
        })?;
        // it is where it was put: no longer falling, and the waves leave it be
        for &top in &tops {
            if let Some(i) = self.world.find(top) {
                self.world.bodies.swap_remove(i);
            }
            self.placed.0.insert(top);
        }
        let mut falls = Vec::new();
        for (top, _, u) in &whole {
            if u.get("drop").and_then(Value::as_bool) == Some(true) {
                self.placed.0.remove(top);
                falls.push(*top);
                if let Some(b) = physics::body_of(&self.doc.v, *top) {
                    self.world.bodies.push(b);
                }
            }
        }
        if !told(a) && many.is_none() {
            return Ok(self.doc.objects()[tops[0]].clone());
        }
        // (short: where it is now, not all it is made of)
        let short = |top: usize| {
            let n = &self.doc.objects()[top];
            let mut o = Map::new();
            o.insert("index".into(), top.into());
            o.insert("name".into(), look::name_in(&self.doc.v, top).into());
            for k in ["position", "rotation"] {
                if let Some(x) = n.get(k) {
                    o.insert(k.into(), x.clone());
                }
            }
            Value::Object(o)
        };
        let mut out = if many.is_some() { json!({ "updated": tops.iter().map(|&t| short(t)).collect::<Vec<_>>() }) } else { short(tops[0]) };
        out["tops"] = json!(tops.iter().filter(|t| !falls.contains(t)).collect::<Vec<_>>());
        merge(&mut out, &more)?;
        Ok(out)
    }

    /// The scene as it is, to be looked at aside: whole, whatever the view
    /// shows of it.
    fn now_whole(&self) -> look::Now {
        let copies = self.emitters.particles.iter().map(|p| p.id).zip(self.emitters.nodes()).collect();
        look::Now { scene: self.scene.clone(), doc: self.doc.v.clone(), flames: self.cache.full_flames(), copies, settings: self.settings }
    }

    /// A screenshot from elsewhere, or the check: asked of the thread that
    /// answers them (look.rs).
    fn answer_aside(&mut self, q: Request) {
        let a = &q.args;
        let of = |k: &str| -> Result<Vec<look::Part>, String> {
            match a.get(k) {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(Value::Array(l)) => l.iter().map(|r| self.find_part(Some(r))).collect(),
                r => Ok(vec![self.find_part(r)?]),
            }
        };
        // whole objects, and parts of some
        let sort = |l: Vec<look::Part>| -> (Vec<usize>, Vec<look::Part>) {
            let (whole, parts): (Vec<_>, Vec<_>) = l.into_iter().partition(|p| p.1.is_empty());
            (whole.into_iter().map(|p| p.0).collect(), parts)
        };
        let secs = |d: f64| Duration::from_secs_f64(a.get("timeout").and_then(Value::as_f64).unwrap_or(d).clamp(0.5, 110.0));
        let of_all = || -> Result<Vec<look::Part>, String> {
            let mut l = of("object")?;
            l.extend(of("objects")?);
            Ok(l)
        };
        if q.cmd == "check" {
            match of_all() {
                Ok(of) => {
                    // (a part stands as its object does)
                    let mut of: Vec<usize> = of.into_iter().map(|p| p.0).collect();
                    of.sort_unstable();
                    of.dedup();
                    let ask = check::Ask { of, within: secs(8.0), cam: self.cam };
                    let now = self.now_whole();
                    self.look_aside.get_or_insert_with(look::Aside::new).check(now, ask, q.reply);
                }
                Err(e) => {
                    let _ = q.reply.send(Err(e));
                }
            }
            return;
        }
        let ask = (|| -> Result<look::Look, String> {
            let ((of, parts), (hide, hide_parts)) = (sort(of_all()?), sort(of("hide")?));
            let flag = |k: &str| a.get(k).and_then(Value::as_bool).unwrap_or(false);
            let v3 = |k: &str| a.get(k).and_then(doc::as_vec3).map(|p| Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32));
            let alone = flag("alone");
            if alone && of.is_empty() && parts.is_empty() {
                return Err("alone: which object?".into());
            }
            let mut eyes = Vec::new();
            for v in match a.get("views") {
                Some(Value::Array(l)) => l.clone(),
                Some(v @ (Value::String(_) | Value::Number(_))) => vec![v.clone()],
                Some(Value::Bool(true)) => look::SHEET.map(Value::from).to_vec(),
                _ => Vec::new(),
            } {
                let name = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                eyes.push(if name.eq_ignore_ascii_case("camera") {
                    look::Eye::From(self.cam, "the user's camera".into())
                } else if let Some(s) = look::SIDES.iter().find(|s| s.name == name.to_lowercase()) {
                    look::Eye::Side(s)
                } else if let Some(v) = self.scene.view(&name) {
                    look::Eye::From(v.camera(), format!("saved view {}", v.name))
                } else {
                    let known = look::SIDES.iter().map(|s| s.name).chain(["camera"]).chain(self.scene.views.iter().map(|v| v.name.as_str()));
                    return Err(format!("no view '{name}': {}", known.collect::<Vec<_>>().join(", ")));
                });
            }
            let fov = a.get("fov_degrees").and_then(Value::as_f64).map(|f| (f as f32).clamp(5.0, 150.0));
            if a.get("position").is_some() || a.get("look_at").is_some() || (fov.is_some() && eyes.is_empty()) {
                let mut c = self.cam;
                if let Some(p) = a.get("position").and_then(doc::as_vec3) {
                    c.set_exact(p);
                }
                let at = v3("look_at").or_else(|| {
                    a.get("position")?;
                    let s = Solids::new(&self.scene, self.doc.objects().len());
                    let of: Vec<usize> = of.iter().copied().chain(parts.iter().map(|p| p.0)).collect();
                    if of.is_empty() { look::everything(&s, self.doc.objects().len()).1.map(|b| b.center()) } else { of.iter().filter_map(|&i| s.bounds(i)).reduce(|a, b| a.union(b)).map(|b| b.center()) }
                });
                if let Some(at) = at {
                    let d = (at - c.pos).normalize();
                    if d.is_finite() {
                        (c.pitch, c.yaw) = (d.y.clamp(-1.0, 1.0).asin(), (-d.x).atan2(-d.z));
                    }
                }
                c.fov = fov.unwrap_or(50.0);
                eyes.insert(0, look::Eye::From(c, "from there".into()));
            }
            if eyes.is_empty() {
                let of = if of.is_empty() && parts.is_empty() && (!(hide.is_empty() && hide_parts.is_empty()) || a.get("height").is_some()) { vec!["camera"] } else { look::SHEET.to_vec() };
                eyes = of.into_iter().map(|n| look::SIDES.iter().find(|s| s.name == n).map_or_else(|| look::Eye::From(self.cam, "the user's camera".into()), look::Eye::Side)).collect();
            }
            if eyes.len() > look::MOST_VIEWS {
                return Err(format!("{} views: {} at most", eyes.len(), look::MOST_VIEWS));
            }
            let width = a.get("width").and_then(Value::as_u64).unwrap_or(if eyes.len() > 1 { 960 } else { 640 }).clamp(64, 1920) as usize;
            let height = a.get("height").and_then(Value::as_u64).map(|h| h.clamp(64, 1920) as usize);
            let samples = a.get("samples").and_then(Value::as_u64).unwrap_or(4).clamp(1, 256) as u32;
            Ok(look::Look { eyes, of, parts, alone, hide, hide_parts, light: flag("light"), width, height, samples, within: secs(20.0) })
        })();
        match ask {
            Ok(l) => {
                let now = self.now_whole();
                self.look_aside.get_or_insert_with(look::Aside::new).look(now, l, q.reply);
            }
            Err(e) => {
                let _ = q.reply.send(Err(e));
            }
        }
    }

    fn cmd_camera(&mut self, a: &Value) -> Result<Value, String> {
        let v3 = |k: &str| a.get(k).and_then(doc::as_vec3).map(|p| Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32));
        // (in the world's terms: upright, out of a walker's floor of its own,
        // looking the way it did)
        self.level_view();
        // the camera put somewhere, or turned: a glide under way is over
        // (it went on moving the camera from wherever this put it)
        if ["view", "position", "look_at", "yaw_degrees", "pitch_degrees", "fov_degrees"].iter().any(|k| a.get(*k).is_some_and(|v| !v.is_null())) {
            self.glides.clear();
        }
        // one of the scene's saved views first: its number (from 1) or name
        if let Some(which) = a.get("view") {
            let which = which.as_str().map(str::to_string).or_else(|| which.as_u64().map(|n| n.to_string())).ok_or("view: a saved view's number or name")?;
            let v = self.scene.view(&which).cloned().ok_or_else(|| {
                let names: Vec<&str> = self.scene.views.iter().map(|v| v.name.as_str()).collect();
                format!("no view '{which}' (the scene has {})", if names.is_empty() { "none saved".to_string() } else { names.join(", ") })
            })?;
            self.glides.clear();
            self.stop_dolly();
            self.cam.set_exact(v.position);
            (self.cam.yaw, self.cam.pitch, self.cam.fov) = (v.yaw, v.pitch, v.fov);
        }
        if let Some(p) = a.get("position").and_then(doc::as_vec3) {
            self.cam.set_exact(p);
            // (put there: a wheel's glide in hand would carry it on)
            self.stop_dolly();
        }
        if let Some(t) = v3("look_at") {
            let d = (t - self.cam.pos).normalize();
            if d.is_finite() {
                self.cam.pitch = d.y.clamp(-1.0, 1.0).asin();
                self.cam.yaw = (-d.x).atan2(-d.z);
            }
        }
        if let Some(y) = a.get("yaw_degrees").and_then(Value::as_f64) {
            self.cam.yaw = (y as f32).to_radians();
        }
        if let Some(p) = a.get("pitch_degrees").and_then(Value::as_f64) {
            self.cam.pitch = (p as f32).to_radians().clamp(-1.55, 1.55);
        }
        if let Some(f) = a.get("fov_degrees").and_then(Value::as_f64) {
            self.cam.fov = (f as f32).clamp(5.0, 150.0);
        }
        // and the camera as it now is kept as a view of the scene's: under a
        // name (over the view of that name, if there is one), or true for
        // the next number
        let mut out = self.camera_json();
        if let Some(keep) = a.get("save_view").filter(|k| !k.is_null() && **k != json!(false)) {
            let name = keep.as_str();
            let slot = name.and_then(|n| self.scene.views.iter().position(|v| v.name == n)).unwrap_or(self.scene.views.len());
            out["saved_view"] = json!(self.save_view(slot, name));
        }
        out["views"] = json!(self.scene.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>());
        Ok(out)
    }

    /// The camera eases to a pose over `seconds` of the scene's clock (as
    /// set_camera takes it; yaw the short way round, or `turn_degrees` by
    /// that much either way; smoothly, or at an even rate with `even`). In
    /// game mode only the look: the walker turns where it stands. `queue`:
    /// after the glides already going, from where they end and exactly when
    /// (a path of legs, sent at once, with no pause between them).
    fn cmd_glide(&mut self, a: &Value) -> Result<Value, String> {
        let num = |k: &str| a.get(k).and_then(Value::as_f64).map(|v| v as f32);
        let secs = num("seconds").unwrap_or(2.0).clamp(0.0, 600.0);
        let queue = a.get("queue").and_then(Value::as_bool).unwrap_or(false);
        if !queue {
            self.glides.clear();
        }
        // where it starts from: the last queued glide's end, or the camera now
        let (base_pos, [base_yaw, base_pitch, base_fov], t0) = match self.glides.back() {
            Some(g) => (g.to_pos.unwrap_or(g.from_pos), g.to, g.t0 + g.secs as f64),
            None => (self.cam.exact(), [self.cam.yaw, self.cam.pitch, self.cam.fov], self.cam_now()),
        };
        let to_pos = a.get("position").and_then(doc::as_vec3).filter(|_| self.game.is_none());
        let (mut yaw, mut pitch) = (base_yaw, base_pitch);
        if let Some(t) = a.get("look_at").and_then(doc::as_vec3) {
            let from = to_pos.unwrap_or(base_pos);
            let d = Vec3::new((t[0] - from[0]) as f32, (t[1] - from[1]) as f32, (t[2] - from[2]) as f32).normalize();
            if d.is_finite() {
                pitch = d.y.clamp(-1.0, 1.0).asin();
                yaw = (-d.x).atan2(-d.z);
            }
        }
        if let Some(y) = num("yaw_degrees") {
            yaw = y.to_radians();
        }
        // (the short way round)
        let tau = std::f32::consts::TAU;
        yaw = base_yaw + (yaw - base_yaw + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
        if let Some(t) = num("turn_degrees") {
            yaw = base_yaw + t.to_radians();
        }
        if let Some(p) = num("pitch_degrees") {
            pitch = p.to_radians();
        }
        let fov = num("fov_degrees").unwrap_or(base_fov).clamp(5.0, 150.0);
        let linear = a.get("even").and_then(Value::as_bool).unwrap_or(false);
        // through saved views in turn, in one smooth curve: all of them
        // (true), or those named (their numbers from 1, or names)
        if let Some(which) = a.get("through_views").filter(|w| !w.is_null() && **w != json!(false)) {
            if self.game.is_some() {
                return Err("through_views: not in game mode (the walker stands where it stands; leave game mode first)".into());
            }
            let views: Vec<usize> = match which.as_array() {
                Some(list) => list
                    .iter()
                    .map(|w| {
                        let name = w.as_str().map(str::to_string).or_else(|| w.as_u64().map(|n| n.to_string())).ok_or("through_views: saved views' numbers or names")?;
                        let v = self.scene.view(&name).ok_or_else(|| format!("no view '{name}' (the scene has {})", self.scene.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")))?;
                        Ok(self.scene.views.iter().position(|x| std::ptr::eq(x, v)).unwrap_or(0))
                    })
                    .collect::<Result<_, String>>()?,
                None => (0..self.scene.views.len()).collect(),
            };
            let from = (base_pos, [base_yaw, base_pitch, base_fov]);
            let g = self.tour_glide(from, &views, t0, a.get("seconds").and_then(Value::as_f64).map(|s| (s as f32).clamp(0.0, 600.0)), linear).ok_or("through_views: no saved views to go through (set_camera save_view saves one)")?;
            let out = json!({"seconds": g.secs, "starts_in": t0 - self.cam_now(), "through": g.path.len() - 1, "position": g.to_pos.unwrap_or(base_pos), "yaw_degrees": g.to[0].to_degrees(), "pitch_degrees": g.to[1].to_degrees(), "fov_degrees": g.to[2]});
            self.glides.push_back(g);
            return Ok(out);
        }
        // round a point: by so many degrees, the point staying where it is
        // in the view (a place, a look_at or a turn given with it do not
        // apply; the pitch and the field of view glide as asked)
        if let Some(degrees) = num("orbit_degrees") {
            if self.game.is_some() {
                return Err("orbit_degrees: not in game mode (the walker turns where it stands; leave game mode first)".into());
            }
            let pivot = match a.get("around").and_then(doc::as_vec3) {
                Some(p) => p,
                // (what is in the middle of the view the glide starts from)
                None => {
                    let mut c = self.view_cam();
                    c.set_exact(base_pos);
                    (c.yaw, c.pitch) = (base_yaw, base_pitch);
                    let (w, h) = (self.view_rect.width().max(1.0) as u32, self.view_rect.height().max(1.0) as u32);
                    c.setup(w, h);
                    let t = pick_ray(&self.scene, &c, &self.settings, c.pos, c.f).map_or(self.speed * 2.0, |p| p.t) as f64;
                    [base_pos[0] + c.f.x as f64 * t, base_pos[1] + c.f.y as f64 * t, base_pos[2] + c.f.z as f64 * t]
                }
            };
            let to_pitch = num("pitch_degrees").map_or(base_pitch, f32::to_radians);
            let g = App::orbit_glide(pivot, degrees.to_radians(), base_pos, [base_yaw, base_pitch, base_fov], to_pitch, fov, t0, secs, linear);
            let out = json!({"seconds": secs, "starts_in": t0 - self.cam_now(), "around": pivot, "orbit_degrees": degrees, "position": g.to_pos.unwrap_or(base_pos), "yaw_degrees": g.to[0].to_degrees(), "pitch_degrees": g.to[1].to_degrees(), "fov_degrees": fov});
            self.glides.push_back(g);
            return Ok(out);
        }
        self.glides.push_back(super::Glide {
            from_pos: base_pos,
            to_pos,
            from: [base_yaw, base_pitch, base_fov],
            to: [yaw, pitch.clamp(-1.55, 1.55), fov],
            t0,
            secs,
            linear,
            orbit: None,
            path: Vec::new(),
        });
        Ok(json!({"seconds": secs, "starts_in": t0 - self.cam_now(), "position": to_pos.unwrap_or(base_pos), "yaw_degrees": yaw.to_degrees(), "pitch_degrees": pitch.to_degrees(), "fov_degrees": fov}))
    }

    /// A steady recording at a size, rate and samples of its own (not the
    /// preferences'), ending by itself after `seconds`; or (stop) the
    /// recording ended.
    fn cmd_render_video(&mut self, a: &Value) -> Result<Value, String> {
        if a.get("stop").and_then(Value::as_bool).unwrap_or(false) {
            let file = self.recorder.as_ref().map(|r| r.path.display().to_string()).ok_or("not recording")?;
            self.stop_recording();
            return Ok(json!({"finishing": file}));
        }
        if self.recorder.is_some() {
            return Err("already recording (stop: true ends it)".into());
        }
        let int = |k: &str, d: u64| a.get(k).and_then(Value::as_u64).unwrap_or(d);
        let size = super::video_size(int("width", 1920) as f32, int("height", 1080) as f32);
        let fps = int("fps", 30).clamp(5, 120) as u32;
        let until = a.get("seconds").and_then(Value::as_f64).map(|s| (s * fps as f64).round().max(1.0) as u64);
        let quality = int("quality", 16).min(51) as u32;
        let mut steady = super::record::Steady::new(fps, int("samples", 16).min(1 << 16) as u32, size, until, self.now());
        steady.load = a.get("max_load").and_then(Value::as_f64).unwrap_or(0.9).clamp(0.1, 1.0) as f32;
        let (samples, load) = (steady.wants(self.settings.max_samples), steady.load);
        let file = self.start_recording(Some(steady), quality)?;
        Ok(json!({"file": file, "size": size, "fps": fps, "samples": samples, "quality": quality, "frames": until, "max_load": load}))
    }

    fn cmd_raycast(&mut self, a: &Value) -> Result<Value, String> {
        let v3 = |k: &str| a.get(k).and_then(doc::as_vec3).map(|p| Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32));
        let num = |k: &str| a.get(k).and_then(Value::as_f64).map(|v| v as f32);
        let many = a.get("points").filter(|p| !p.is_null());
        let only = a.get("object").filter(|o| !o.is_null());
        if many.is_some() || only.is_some() {
            return self.heights(many, only, num("x").zip(num("z")));
        }
        // straight down onto (x, z), or along a ray
        let (o, d) = match (num("x"), num("z"), v3("origin"), v3("direction")) {
            (Some(x), Some(z), _, _) => (Vec3::new(x, 900.0, z), Vec3::new(0.0, -1.0, 0.0)),
            (_, _, Some(o), Some(d)) => (o, d.normalize()),
            _ => return Err("give x and z (the ground below), points, or origin and direction".into()),
        };
        let Some(p) = self.cast(o, d) else { return Ok(json!({"hit": false})) };
        let ob = self.scene.objects.get(p.object as usize);
        Ok(json!({
            "hit": true,
            "point": p.point.to_array(),
            "normal": p.normal.to_array(),
            "distance": p.t,
            "object": ob.map(|o| o.doc_index),
            "object_name": ob.and_then(|o| self.doc.objects().get(o.doc_index)).map(doc::label),
        }))
    }

    /// The heights at many places in one answer: of whatever is highest there,
    /// and what that is; or of one object, whatever is over it.
    fn heights(&self, many: Option<&Value>, only: Option<&Value>, one: Option<(f32, f32)>) -> Result<Value, String> {
        const MOST: usize = 200;
        let at: Vec<[f32; 2]> = match many {
            Some(p) => {
                let two = |p: &Value| p.as_array().filter(|p| p.len() == 2).and_then(|p| Some([p[0].as_f64()? as f32, p[1].as_f64()? as f32]));
                p.as_array().and_then(|l| l.iter().map(two).collect()).ok_or("points: a list of [x, z]")?
            }
            None => vec![one.map(|(x, z)| [x, z]).ok_or("object: at which x and z, or points?")?],
        };
        if at.is_empty() || at.len() > MOST {
            return Err(format!("{} points: 1 to {MOST}", at.len()));
        }
        let y = |h: Option<f32>| h.map(|h| (h as f64 * 1e4).round() / 1e4 + 0.0);
        let end = Instant::now() + RAYS_ALL;
        let short = |got: usize| if got < at.len() { Err(format!("no time here for more than {got} of the {} points: ask for so many at once", at.len())) } else { Ok(()) };
        let objs = self.doc.objects();
        if only.is_some() {
            let i = find(objs, only)?;
            let mut s = Solids::new(&self.scene, objs.len());
            s.until = Some(end);
            if !s.solid(i) {
                return Err(format!("{}: nothing solid of it", look::name_of(objs, i)));
            }
            let heights: Vec<Option<f64>> = s.heights(i, &at).into_iter().map(y).collect();
            short(heights.len())?;
            return Ok(json!({ "object": look::name_of(objs, i), "heights": heights }));
        }
        let hits: Vec<Option<Pick>> = at.iter().enumerate().take_while(|(i, _)| *i == 0 || Instant::now() < end).map(|(_, p)| self.cast(Vec3::new(p[0], 900.0, p[1]), Vec3::new(0.0, -1.0, 0.0))).collect();
        short(hits.len())?;
        let names: Vec<Option<String>> = hits.iter().map(|p| self.scene.objects.get(p.as_ref()?.object as usize).map(|o| look::name_of(objs, o.doc_index))).collect();
        let mut out = json!({ "heights": hits.iter().map(|p| y(p.as_ref().map(|p| p.point.y))).collect::<Vec<_>>() });
        // (all on one, as a rule the ground: its name once)
        match &names[0] {
            Some(n) if names.iter().all(|m| m.as_ref() == Some(n)) => out["object"] = json!(n),
            _ => out["objects"] = json!(names),
        }
        Ok(out)
    }

    /// What a ray hits first, however far off.
    fn cast(&self, o: Vec3, d: Vec3) -> Option<Pick> {
        // (as the still view sees it: its fractal detail is the whole
        // frame's. The moving view's coarser one made the answer depend on
        // whether an edit had just been made: a tenth of a millimetre here)
        let c = self.still_cam();
        let mut p = pick_ray(&self.scene, &c, &self.settings, o, d)?;
        // (a march stops within a pixel's footprint of a surface, as seen from
        // where the ray began: from 900 m up, 8 cm off on a fractal. Begun
        // again a little short of the hit, twice, it lands within a micrometre;
        // a ray that then misses only grazed it, and the first hit stands)
        let (mut from, mut leg) = (0.0, p.t);
        for _ in 0..2 {
            let s = p.t - (2.0 * leg * c.pixel_angle + 1e-4);
            if s <= from {
                break;
            }
            let Some(q) = pick_ray(&self.scene, &c, &self.settings, o + d * s, d) else { break };
            (from, leg) = (s, q.t);
            p = Pick { t: s + q.t, ..q };
        }
        Some(p)
    }
}

/// Merges `set` into `v`: its keys replace v's (an object merges into an
/// object, but a material, and a "child" given with its type, replace the one
/// there), and a null removes the key.
fn merge(v: &mut Value, set: &Value) -> Result<(), String> {
    let Some(set) = set.as_object() else {
        return if set.is_null() { Ok(()) } else { Err("\"set\" must be a JSON object".into()) };
    };
    let v = v.as_object_mut().ok_or("cannot set fields on something that is not an object")?;
    for (k, x) in set {
        match (v.get_mut(k), x) {
            (_, Value::Null) => {
                v.remove(k);
            }
            (Some(old @ Value::Object(_)), Value::Object(_)) if k != "material" && (k != "child" || x.get("type").is_none()) => merge(old, x)?,
            _ => {
                v.insert(k.clone(), x.clone());
            }
        }
    }
    Ok(())
}

/// How long the window may stand still to find where an object is to be
/// put, and all those of one call (as Set down may).
const PLACE_ONE: Duration = Duration::from_millis(250);
const PLACE_ALL: Duration = Duration::from_secs(2);
/// And for the heights at many points.
const RAYS_ALL: Duration = Duration::from_secs(1);

/// What a screenshot is asked with when it is to be from elsewhere.
/// (Or of a height: the window has a shape of its own.)
const ASIDE: [&str; 10] = ["views", "object", "objects", "position", "look_at", "fov_degrees", "alone", "hide", "light", "height"];

/// Whether the one who asks reads the answer (`ray mcp`): it is then short,
/// and says how what was changed stands. A program on the socket, which
/// may ask many times a second, has the answers it always had.
fn told(a: &Value) -> bool {
    a.get("tell").and_then(Value::as_bool) == Some(true)
}

/// The answer to a change of settings: all of them, or to a reader those it
/// set (all where it set none), each where it is in the whole answer.
fn what_was_set(a: &Value, all: Value) -> Value {
    match a.get("set").and_then(Value::as_object) {
        Some(set) if told(a) && !set.is_empty() => Value::Object(set.keys().filter_map(|k| Some((k.clone(), all.get(k)?.clone()))).collect()),
        _ => all,
    }
}

/// Whether a node may have such a field.
fn doc_field(k: &str) -> bool {
    super::schema::shapes().iter().any(|s| s.fields.iter().any(|f| f.0 == k)) || super::schema::COMMON.iter().any(|f| f.0 == k)
}

/// Adds nodes to a document.
fn add_to(v: &mut Value, nodes: Vec<Value>) -> Result<(), String> {
    let objs = v.as_object_mut().ok_or("the scene is not an object")?.entry("objects").or_insert_with(|| json!([]));
    objs.as_array_mut().ok_or("objects is not a list")?.extend(nodes);
    Ok(())
}

/// One update of a node: its fields set and removed; then moved, turned
/// about the upright axis, and its "place" noted (`edit_objects` takes it).
fn change_node(n: &mut Value, u: &Value) -> Result<(), String> {
    merge(n, u.get("set").unwrap_or(&Value::Null))?;
    let o = n.as_object_mut().ok_or("the object is not a JSON object")?;
    for k in u.get("remove").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        o.remove(k);
    }
    let v3 = |o: &Map<String, Value>, k: &str| o.get(k).and_then(doc::as_vec3).unwrap_or([0.0; 3]);
    if let Some(m) = u.get("move").filter(|m| !m.is_null()) {
        let m = doc::as_vec3(m).ok_or("move: [x, y, z] in metres")?;
        let p = v3(o, "position");
        o.insert("position".into(), doc::vec3([p[0] + m[0], p[1] + m[1], p[2] + m[2]]));
    }
    if let Some(t) = u.get("turn").filter(|t| !t.is_null()) {
        let t = t.as_f64().ok_or("turn: degrees about the y axis")?;
        let was = v3(o, "rotation");
        // (upright, or tipped about one axis: the angles as they were
        // written, one of them changed)
        let r = if was[2] == 0.0 {
            [was[0], (was[1] + t + 180.0).rem_euclid(360.0) - 180.0, 0.0]
        } else {
            Mat3::euler_deg([0.0, t as f32, 0.0]).mul(Mat3::euler_deg(was.map(|v| v as f32))).to_euler_deg().map(|v| (v as f64 * 100.0).round() / 100.0)
        };
        o.insert("rotation".into(), doc::vec3(r));
    }
    if let Some(p) = u.get("place") {
        o.insert("place".into(), p.clone());
    }
    Ok(())
}

/// An object of a list by index, or by name (exact, then ignoring case);
/// "apple #15", as answers call one of several with that name (`name_of`), or
/// "box #3", one without; or its index as text.
fn find(objs: &[Value], r: Option<&Value>) -> Result<usize, String> {
    match r {
        Some(Value::Number(n)) => n.as_u64().map(|i| i as usize).filter(|&i| i < objs.len()).ok_or(format!("no object {n} (there are {})", objs.len())),
        Some(Value::String(s)) => {
            let by = |f: &dyn Fn(&str) -> bool| objs.iter().position(|n| f(&doc::label(n)) || n.get("name").and_then(Value::as_str).is_some_and(f));
            let numbered = || {
                let (name, i) = s.rsplit_once('#')?;
                let (name, i) = (name.trim(), i.trim().parse::<usize>().ok()?);
                let n = objs.get(i)?;
                ["name", "type"].iter().any(|k| n.get(*k).and_then(Value::as_str).is_some_and(|t| t.trim().eq_ignore_ascii_case(name))).then_some(i)
            };
            let index = || s.trim().parse::<usize>().ok().filter(|&i| i < objs.len());
            by(&|l: &str| l == s).or_else(|| by(&|l: &str| l.eq_ignore_ascii_case(s))).or_else(numbered).or_else(index).ok_or_else(|| {
                let names = objs.iter().filter_map(|n| n.get("name").and_then(Value::as_str));
                format!("no object named '{s}'{}", words::nearest(s, names).map_or(String::new(), |n| format!(" (did you mean '{n}'?)")))
            })
        }
        _ => Err("give \"object\" as an index or a name".into()),
    }
}

/// An object, or a part of one by its path: "cart/left wheel", "cart/3" (an
/// object that has such a name itself comes first).
fn find_part(objs: &[Value], r: Option<&Value>) -> Result<(usize, Vec<usize>), String> {
    let whole = find(objs, r);
    let Some((first, rest)) = r.and_then(Value::as_str).filter(|_| whole.is_err()).and_then(|s| s.split_once('/')) else { return whole.map(|t| (t, vec![])) };
    let top = find(objs, Some(&first.into()))?;
    let mut n = &objs[top];
    let mut sub = Vec::new();
    let mut path = first.to_string();
    for part in rest.split('/') {
        let kids = doc::children(n);
        let named = |f: &dyn Fn(&str) -> bool| kids.iter().position(|k| k.get("name").and_then(Value::as_str).is_some_and(f));
        let i = named(&|k| k == part).or_else(|| named(&|k| k.eq_ignore_ascii_case(part))).or_else(|| part.parse().ok().filter(|&i: &usize| i < kids.len())).or_else(|| (kids.len() == 1 && ["child", "emit"].contains(&part)).then_some(0));
        let Some(i) = i else {
            let parts: Vec<String> = kids.iter().enumerate().take(30).map(|(i, k)| words::part_name(k, i)).collect();
            return Err(format!("{path} has no part '{part}'{}", if parts.is_empty() { " (nor any)".into() } else { format!(": {}", parts.join(", ")) }));
        };
        sub.push(i);
        path += &format!("/{part}");
        n = kids[i];
    }
    Ok((top, sub))
}

/// The image `width` wide (no wider than it is), as PNG bytes.
pub(super) fn png_of(img: &eframe::egui::ColorImage, width: usize) -> Result<(Vec<u8>, usize, usize), String> {
    let [sw, sh] = img.size;
    let (w, h) = if sw > width { (width, (sh * width / sw).max(1)) } else { (sw, sh) };
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let (y0, y1) = (y * sh / h, ((y + 1) * sh / h).max(y * sh / h + 1));
        for x in 0..w {
            let (x0, x1) = (x * sw / w, ((x + 1) * sw / w).max(x * sw / w + 1));
            // the average of the source pixels this one covers
            let mut sum = [0u32; 3];
            for yy in y0..y1 {
                for p in &img.pixels[yy * sw + x0..yy * sw + x1] {
                    sum[0] += p.r() as u32;
                    sum[1] += p.g() as u32;
                    sum[2] += p.b() as u32;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            rgb.extend(sum.map(|s| ((s + n / 2) / n) as u8));
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(&rgb).map_err(|e| e.to_string())?;
    }
    Ok((out, w, h))
}

pub(super) fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cart() -> Vec<Value> {
        let v = json!([
            { "type": "box", "name": "bed" },
            { "type": "union", "name": "Cart", "children": [
                { "type": "box", "name": "bed" },
                { "type": "mirror", "axes": "x", "child": { "type": "cylinder", "name": "wheel" } },
                { "type": "sphere" }
            ] },
            { "type": "box", "name": "a/b" }
        ]);
        v.as_array().unwrap().clone()
    }

    /// A part by the names on the way to it, or their numbers; what a name
    /// was near to, and what parts there are, where there is none such.
    #[test]
    fn objects_and_parts_by_name() {
        let o = cart();
        let f = |r: Value| find_part(&o, Some(&r));
        assert_eq!(f(json!("bed")).unwrap(), (0, vec![]));
        assert_eq!(f(json!("cart")).unwrap(), (1, vec![]));
        assert_eq!(f(json!(1)).unwrap(), (1, vec![]));
        assert_eq!(f(json!("cart/bed")).unwrap(), (1, vec![0]));
        assert_eq!(f(json!("Cart/1/wheel")).unwrap(), (1, vec![1, 0]));
        assert_eq!(f(json!("Cart/1/child")).unwrap(), (1, vec![1, 0]));
        assert_eq!(f(json!("1/2")).unwrap(), (1, vec![2]));
        // (a name with a stroke in it is a name)
        assert_eq!(f(json!("a/b")).unwrap(), (2, vec![]));
        assert_eq!(f(json!("cart/axle")).unwrap_err(), "cart has no part 'axle': bed, 1, 2");
        assert_eq!(f(json!("card")).unwrap_err(), "no object named 'card' (did you mean 'Cart'?)");
        assert!(f(json!(9)).unwrap_err().contains("no object 9"));
        assert!(find_part(&o, None).is_err());
    }

    /// Moved from where it is, turned as seen from above however it lies.
    #[test]
    fn a_node_moved_and_turned() {
        let mut n = json!({ "type": "box", "position": [1, 2, 3], "rotation": [90, 170, 0], "radius": 1 });
        change_node(&mut n, &json!({ "set": { "name": "x" }, "move": [0, -0.5, 0.25], "turn": 20, "remove": ["radius"], "place": { "on": true } })).unwrap();
        assert_eq!(n, json!({ "type": "box", "name": "x", "position": [1.0, 1.5, 3.25], "rotation": [90.0, -170.0, 0.0], "place": { "on": true } }));
        let mut n = json!({ "type": "box", "rotation": [10, 20, 30] });
        change_node(&mut n, &json!({ "turn": 90 })).unwrap();
        let turned = Mat3::euler_deg([0.0, 90.0, 0.0]).mul(Mat3::euler_deg([10.0, 20.0, 30.0]));
        let is = Mat3::euler_deg(doc::as_vec3(&n["rotation"]).unwrap().map(|v| v as f32));
        for v in [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)] {
            assert!((turned.apply(v) - is.apply(v)).length() < 1e-3);
        }
        assert!(change_node(&mut n, &json!({ "move": 3 })).is_err());
        assert!(change_node(&mut n, &json!({ "turn": "left" })).is_err());
    }

    /// What is inside a mirror or a repeat is changed by its fields too; one
    /// given whole, with its type, is another in its place, and so is a
    /// material.
    #[test]
    fn a_child_is_changed_or_replaced() {
        let posts = || json!({ "type": "mirror", "axes": "z", "material": { "color": [1, 0, 0], "roughness": 0.2 }, "child": { "type": "cylinder", "radius": 0.055, "height": 1.3, "position": [0, 0, 0.6] } });
        let mut n = posts();
        change_node(&mut n, &json!({ "set": { "child": { "height": 1.4, "position": [0, 0.05, 0.6] } } })).unwrap();
        assert_eq!(n["child"], json!({ "type": "cylinder", "radius": 0.055, "height": 1.4, "position": [0, 0.05, 0.6] }));
        let mut n = posts();
        change_node(&mut n, &json!({ "set": { "child": { "type": "box" }, "material": { "color": [0, 1, 0] } } })).unwrap();
        assert_eq!((&n["child"], &n["material"]), (&json!({ "type": "box" }), &json!({ "color": [0, 1, 0] })));
    }

    /// Several of one name are told apart by their index, in the words the
    /// answers use; a number is a name first, then an index, alone and before
    /// a part.
    #[test]
    fn one_of_several_by_name_and_index() {
        let v = json!([
            { "type": "box", "name": "floor" },
            { "type": "sphere", "name": "apple" },
            { "type": "sphere", "name": "Apple" },
            { "type": "box" },
            { "type": "union", "name": "1", "children": [{ "type": "box", "name": "top" }] }
        ]);
        let o = v.as_array().unwrap();
        let f = |r: &str| find_part(o, Some(&json!(r)));
        assert_eq!((0..5).map(|i| look::name_of(o, i)).collect::<Vec<_>>(), ["floor", "apple #1", "Apple #2", "box #3", "1"]);
        for i in 0..5 {
            assert_eq!(f(&look::name_of(o, i)).unwrap(), (i, vec![]), "{}", look::name_of(o, i));
        }
        assert_eq!(f("apple").unwrap().0, 1);
        assert_eq!(f("Apple").unwrap().0, 2);
        assert_eq!(f("sphere #2").unwrap().0, 2);
        assert_eq!(f("1/top").unwrap(), (4, vec![0]));
        assert_eq!(f("4/top").unwrap(), (4, vec![0]));
        assert_eq!(f("2").unwrap().0, 2);
        // (the list has changed since: it is another object now)
        assert!(f("apple #3").is_err() && f("apple #9").is_err() && f("9").is_err());
    }
}

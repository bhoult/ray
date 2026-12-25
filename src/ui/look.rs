//! Pictures of the scene from elsewhere, for an assistant on the control
//! socket: from any place, or an object from its front, its side and above
//! on one sheet, while the user's view stays as it is. A thread of its own
//! draws them with ray's CPU renderer on half the cores, at a low priority:
//! no job of the view is posted, given up or changed for them. The scene's
//! check (check.rs) runs there too. How an edit's objects stand is found on
//! another, so that an edit's answer waits for no picture.

use super::check;
use super::solid::{Solids, parts_alone};
use super::{doc, words};
use crate::camera::Camera;
use crate::math::{Aabb, Vec3};
use crate::render::{Renderer, STILL, View};
use crate::scene::flame::FlameGrid;
use crate::scene::{Scene, TerrainCache};
use crate::settings::{Device, Mode, Settings};
use eframe::egui;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

type Reply = Sender<Result<Value, String>>;

/// The scene as it is when asked about.
pub struct Now {
    pub scene: Arc<Scene>,
    pub doc: Value,
    /// its flames in full, for a scene compiled without some of its objects
    pub flames: Vec<(String, Arc<FlameGrid>)>,
    /// what its emitters have sent out: each copy's index in the scene, and
    /// its node (they are not in the document)
    pub copies: Vec<(usize, Value)>,
    pub settings: Settings,
}

/// From where a picture is taken.
#[derive(Clone, Debug)]
pub enum Eye {
    /// front, back, left, right, top, below or corner: of what the look is
    /// at, from a distance that fits it
    Side(&'static Side),
    /// a camera, and what it is called
    From(Camera, String),
}

/// A side to look from.
#[derive(Debug)]
pub struct Side {
    pub name: &'static str,
    /// the way the camera looks (yaw and pitch, degrees)
    yaw: f32,
    pitch: f32,
    said: &'static str,
}

pub const SIDES: [Side; 7] = [
    Side { name: "front", yaw: 0.0, pitch: 0.0, said: "from +z: +x right, +y up" },
    Side { name: "back", yaw: 180.0, pitch: 0.0, said: "from -z: -x right, +y up" },
    Side { name: "right", yaw: 90.0, pitch: 0.0, said: "from +x: -z right, +y up" },
    Side { name: "left", yaw: -90.0, pitch: 0.0, said: "from -x: +z right, +y up" },
    Side { name: "top", yaw: 0.0, pitch: -90.0, said: "from above: +x right, +z down" },
    Side { name: "below", yaw: 0.0, pitch: 90.0, said: "from below: +x right, +z up" },
    Side { name: "corner", yaw: 35.0, pitch: -28.0, said: "from +x +y +z" },
];

/// The sheet's views where none are named.
pub const SHEET: [&str; 4] = ["front", "right", "top", "corner"];
/// The most views on a sheet.
pub const MOST_VIEWS: usize = 9;

pub struct Look {
    pub eyes: Vec<Eye>,
    /// the objects it is of (none: all but the ground)
    pub of: Vec<usize>,
    /// and parts of objects: "cart/left wheel"
    pub parts: Vec<Part>,
    /// nothing else shows
    pub alone: bool,
    pub hide: Vec<usize>,
    pub hide_parts: Vec<Part>,
    /// under the headlight
    pub light: bool,
    /// of the whole sheet; the height (none: eight to five) too
    pub width: usize,
    pub height: Option<usize>,
    pub samples: u32,
    pub within: Duration,
}

/// A part of an object: the object, and the way down to it.
pub type Part = (usize, Vec<usize>);

enum Task {
    Look(Now, Look, Reply),
    Check(Now, check::Ask, Reply),
    /// an edit's answer, to be told with how what it changed (these) stands
    Tell(Now, Vec<usize>, Value, Instant, Reply),
}

pub struct Aside {
    pictures: Sender<Task>,
    answers: Sender<Task>,
}

/// How long an edit's answer may take: waiting its turn, and measuring.
const TURN: Duration = Duration::from_secs(4);
const MEASURE: Duration = Duration::from_secs(3);
/// After so long without a task what was compiled for the last ones is let
/// go (another scene may be open by then).
const IDLE: Duration = Duration::from_secs(30);

unsafe extern "C" {
    /// (Linux: of the calling thread alone)
    fn nice(inc: i32) -> i32;
}

impl Aside {
    pub fn new() -> Aside {
        let thread = |name: &str, share: usize| {
            let (tx, rx) = channel();
            let _ = std::thread::Builder::new().name(name.into()).spawn(move || run(rx, share));
            tx
        };
        Aside { pictures: thread("aside", 2), answers: thread("aside answers", 4) }
    }

    pub fn look(&self, now: Now, look: Look, reply: Reply) {
        send(&self.pictures, Task::Look(now, look, reply));
    }

    pub fn check(&self, now: Now, ask: check::Ask, reply: Reply) {
        send(&self.pictures, Task::Check(now, ask, reply));
    }

    pub fn tell(&self, now: Now, tops: Vec<usize>, answer: Value, reply: Reply) {
        send(&self.answers, Task::Tell(now, tops, answer, Instant::now(), reply));
    }
}

fn send(to: &Sender<Task>, task: Task) {
    match to.send(task).map_err(|e| e.0) {
        Ok(()) => {}
        // (the edit is made, whatever there is to say of it)
        Err(Task::Tell(_, _, answer, _, reply)) => drop(reply.send(Ok(answer))),
        Err(Task::Look(_, _, reply) | Task::Check(_, _, reply)) => drop(reply.send(Err("the thread that looks aside has stopped".into()))),
    }
}

/// The next task; none when the window has gone. What was compiled for the
/// last ones is let go after `idle` without one.
fn next(rx: &Receiver<Task>, cache: &mut TerrainCache, idle: Duration) -> Option<Task> {
    match rx.recv_timeout(idle) {
        Ok(t) => return Some(t),
        Err(RecvTimeoutError::Disconnected) => return None,
        Err(RecvTimeoutError::Timeout) => *cache = TerrainCache::default(),
    }
    rx.recv().ok()
}

/// Answers what is asked, on one core of so many (`share`).
fn run(rx: Receiver<Task>, share: usize) {
    // SAFETY: nice takes and returns an integer.
    let gentle = || unsafe {
        nice(10);
    };
    gentle();
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    // (RAYON_NUM_THREADS holds for these as for the view's)
    let cores = std::env::var("RAYON_NUM_THREADS").ok().and_then(|n| n.parse().ok()).filter(|&n| n > 0).map_or(cores, |n: usize| cores.min(n));
    let Ok(pool) = rayon::ThreadPoolBuilder::new()
        .num_threads((cores / share).max(1))
        .start_handler(move |_| gentle())
        .thread_name(|i| format!("aside {i}"))
        .build()
    else {
        return;
    };
    let mut cache = TerrainCache::default();
    while let Some(task) = next(&rx, &mut cache, IDLE) {
        // (a scene that panics the renderer gets an answer all the same)
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.install(|| match &task {
                Task::Look(now, l, _) => look(now, l, &mut cache),
                Task::Check(now, ask, _) => Ok(check::answer(now, ask)),
                Task::Tell(now, tops, answer, asked, _) => {
                    // (many edits at once: rather an answer than all of it)
                    let more = if asked.elapsed() > TURN { json!({ "not_all_checked": "no time here: check_scene" }) } else { check::standing(now, tops, MEASURE) };
                    let mut v = answer.clone();
                    if let (Some(v), Value::Object(more)) = (v.as_object_mut(), more) {
                        v.extend(more);
                    }
                    Ok(v)
                }
            })
        }));
        let failed = || Err("that could not be drawn (the renderer failed on it)".to_string());
        let (reply, or) = match task {
            Task::Look(_, _, reply) | Task::Check(_, _, reply) => (reply, failed()),
            // (the edit is made, whatever there is to say of it)
            Task::Tell(_, _, answer, _, reply) => (reply, Ok(answer)),
        };
        if done.is_err() {
            cache = TerrainCache::default();
        }
        let _ = reply.send(done.unwrap_or(or));
    }
}

/// The names an answer gives objects by: their own, else type and index; and
/// where several have the same, name and index, which the tools take too.
pub fn name_in(doc: &Value, top: usize) -> String {
    name_of(doc.get("objects").and_then(Value::as_array).map_or(&[], Vec::as_slice), top)
}

pub fn name_of(objects: &[Value], top: usize) -> String {
    let text = |n: &Value, k: &str| n.get(k).and_then(Value::as_str).filter(|t| !t.trim().is_empty()).map(str::to_string);
    let Some(n) = objects.get(top) else { return format!("object #{top}") };
    let Some(name) = text(n, "name") else { return format!("{} #{top}", text(n, "type").unwrap_or("object".into())) };
    // (an unnamed one is found by its type: a "box" beside a box)
    let same = |o: &Value| text(o, "name").or_else(|| text(o, "type")).is_some_and(|t| t.eq_ignore_ascii_case(&name));
    if objects.iter().enumerate().any(|(i, o)| i != top && same(o)) { format!("{name} #{top}") } else { name }
}

/// "cart/left wheel".
pub fn part_name(doc: &Value, (top, sub): &Part) -> String {
    let mut name = name_in(doc, *top);
    let mut n = doc.get("objects").and_then(|o| o.get(*top));
    for &k in sub {
        n = n.and_then(|n| doc::child(n, k));
        name += &format!("/{}", n.map_or(k.to_string(), |n| words::part_name(n, k)));
    }
    name
}

fn count(doc: &Value) -> usize {
    doc.get("objects").and_then(Value::as_array).map_or(0, Vec::len)
}

/// The scene of `v` with some of its objects switched off, each in its
/// place: the one there is where `v` is as it was and none is off. What was
/// under a roof that is off stays dry: such a scene has no rain and is not
/// wet at all. `rain`: whether drops fall in it otherwise.
fn without(now: &Now, v: Option<&Value>, off: &dyn Fn(usize) -> bool, rain: bool, cache: &mut TerrainCache) -> Result<Arc<Scene>, String> {
    let n = count(&now.doc);
    let any = (0..n).any(off);
    // (flames that show as drafts are drawn in full for a picture)
    if v.is_none() && !any && now.scene.drafts == 0 && (rain || now.scene.env.rain <= 0.0) {
        return Ok(now.scene.clone());
    }
    let mut v = v.unwrap_or(&now.doc).clone();
    let hide = |o: &mut Value| drop(o.as_object_mut().map(|o| o.insert("disabled".into(), true.into())));
    if let Some(objects) = v.get_mut("objects").and_then(Value::as_array_mut) {
        objects.iter_mut().enumerate().filter(|(i, _)| off(*i)).for_each(|(_, o)| hide(o));
        // (the emitters' copies are the scene's, not the document's)
        objects.extend(now.copies.iter().map(|c| c.1.clone()));
    }
    for (key, grid) in &now.flames {
        cache.put_flame(key.clone(), grid.clone());
    }
    let mut s = Scene::from_value(&v, cache)?;
    let index = |i: &mut usize| *i = if *i < n { *i } else { now.copies.get(*i - n).map_or(usize::MAX, |c| c.0) };
    s.objects.iter_mut().for_each(|o| index(&mut o.doc_index));
    s.volumes.iter_mut().for_each(|c| index(&mut c.doc_index));
    if any || !rain {
        s.env.rain = 0.0;
    }
    if any {
        s.env.wet = 0.0;
    }
    Ok(Arc::new(s))
}

/// What a look at everything is of: the solid objects but the ground, which
/// has no end or is so much larger than the rest that they would be dots.
pub fn everything(solids: &Solids, n: usize) -> (Vec<usize>, Option<Aabb>) {
    let mut all: Vec<(usize, Aabb)> = (0..n).filter(|&i| !solids.ground(i) && !solids.water(i)).filter_map(|i| Some((i, solids.bounds(i).filter(|b| b.is_finite())?))).collect();
    all.sort_by(|a, b| b.1.size().length().total_cmp(&a.1.size().length()));
    let round = |s: &[(usize, Aabb)]| s.iter().map(|x| x.1).reduce(Aabb::union);
    while all.len() > 1 && round(&all[1..]).is_some_and(|r| all[0].1.size().length() > 3.0 * r.size().length()) {
        all.remove(0);
    }
    let b = round(&all);
    (all.into_iter().map(|x| x.0).collect(), b)
}

/// A camera that looks this way at the box `b` and has it whole in a
/// picture of this shape, with a little room round it.
fn fit(b: Aabb, yaw: f32, pitch: f32, fov: f32, (w, h): (usize, usize)) -> Camera {
    let mut c = Camera::new(b.center(), yaw.to_radians(), pitch.to_radians(), fov);
    c.setup(w as u32, h as u32);
    let ty = (fov.to_radians() * 0.5).tan() * 0.9;
    let tx = ty * w as f32 / h as f32;
    let far = (0..8)
        .map(|i| {
            let k = |bit: usize, lo: f32, hi: f32| if i & bit == 0 { lo } else { hi };
            let d = Vec3::new(k(1, b.min.x, b.max.x), k(2, b.min.y, b.max.y), k(4, b.min.z, b.max.z)) - c.pos;
            (d.dot(c.r).abs() / tx).max(d.dot(c.u).abs() / ty) - d.dot(c.f)
        })
        .fold(0.05, f32::max);
    c.place(b.center() - c.f * far);
    c
}

/// The pictures asked for, on one sheet.
fn look(now: &Now, l: &Look, cache: &mut TerrainCache) -> Result<Value, String> {
    let until = Instant::now() + l.within;
    let n = count(&now.doc);
    // parts are measured by themselves, after the scene's own objects
    let node = |top: usize| now.doc["objects"].get(top).cloned().unwrap_or_default();
    let measured = if l.parts.is_empty() {
        now.scene.clone()
    } else {
        let mut v = now.doc.clone();
        if let Some(o) = v.get_mut("objects").and_then(Value::as_array_mut) {
            o.extend(l.parts.iter().map(|(top, sub)| parts_alone(&node(*top), &[sub])));
        }
        for (key, grid) in &now.flames {
            cache.put_flame(key.clone(), grid.clone());
        }
        Arc::new(Scene::from_value(&v, cache)?)
    };
    let mut solids = Solids::with_parts(&measured, n, l.parts.iter().map(|p| p.0).collect());
    // (a tree's thousand leaves are measured for seconds: then by its box)
    solids.until = Some(Instant::now() + l.within / 4);
    let asked: Vec<usize> = l.of.iter().copied().chain(l.parts.iter().map(|p| p.0)).collect();
    // what is drawn: the document, but for the parts that are not to show
    let mut shown: Option<Value> = None;
    if l.alone || !l.hide_parts.is_empty() {
        for (top, _) in l.parts.iter().filter(|p| l.alone && !l.of.contains(&p.0)) {
            let paths: Vec<&[usize]> = l.parts.iter().filter(|p| p.0 == *top).map(|p| p.1.as_slice()).collect();
            shown.get_or_insert_with(|| now.doc.clone())["objects"][*top] = parts_alone(&node(*top), &paths);
        }
        for (top, sub) in &l.hide_parts {
            let o = &mut shown.get_or_insert_with(|| now.doc.clone())["objects"][*top];
            if let Some(o) = sub.iter().try_fold(o, |o, &k| doc::child_mut(o, k)).and_then(Value::as_object_mut) {
                o.insert("disabled".into(), true.into());
            }
        }
    }
    let columns = if l.eyes.len() <= 2 { l.eyes.len().max(1) } else { (l.eyes.len() as f32).sqrt().ceil() as usize };
    let rows = l.eyes.len().div_ceil(columns);
    let w = (l.width / columns).max(64);
    let size = (w, l.height.map_or(w * 5 / 8, |h| (h / rows).max(40)));
    // what the sides look at, and points on it, to see what is in the way
    let sides = l.eyes.iter().any(|e| matches!(e, Eye::Side(_)));
    let (of, whole) = if asked.is_empty() { everything(&solids, n) } else { (l.of.iter().copied().chain(n..n + l.parts.len()).collect(), None) };
    let clouds = || now.scene.volumes.iter().filter(|v| l.of.contains(&v.doc_index)).map(|v| v.aabb);
    let some: Vec<usize> = of.iter().copied().step_by(of.len().div_ceil(48).max(1)).collect();
    let points: Vec<(usize, Vec<Vec3>)> = if sides { some.iter().map(|&i| (i, solids.points(i))).collect() } else { Vec::new() };
    let target = if !asked.is_empty() {
        // (the box that fits it: the compiled one may be roomier)
        points.iter().filter_map(|(i, p)| Solids::fitted(p).or_else(|| solids.bounds(*i))).chain(clouds()).filter(|b| b.is_finite()).reduce(Aabb::union)
    } else {
        whole.or_else(|| now.scene.volumes.iter().map(|v| v.aabb).reduce(Aabb::union))
    };
    if sides && target.is_none() {
        return Err("nothing there to frame: only ground, water or hidden objects (give a position and look_at)".into());
    }
    let mut said = Vec::new();
    let mut sheet = egui::ColorImage::filled([size.0 * columns, size.1 * rows], egui::Color32::BLACK);
    let mut least = u32::MAX;
    let mut light = [0.0f64; 3];
    let mut compiled: Vec<(Vec<usize>, bool, Arc<Scene>)> = Vec::new();
    for (k, eye) in l.eyes.iter().enumerate() {
        let (cam, name, side) = match eye {
            Eye::Side(s) => (fit(target.unwrap_or(Aabb::cube(1.0)), s.yaw, s.pitch, if s.name == "corner" { 35.0 } else { 22.0 }, size), format!("{} ({}", s.name, s.said), true),
            Eye::From(c, name) => (*c, name.clone(), false),
        };
        // out of the picture: what was asked to be, and what stands before
        // most of what the look is at (a ceiling from above, the near wall)
        let mut off: Vec<usize> = (0..n).filter(|i| l.hide.contains(i) || (l.alone && !asked.contains(i))).collect();
        let mut way = Vec::new();
        if side && !l.alone {
            let big = target.map_or(0.0, |b| b.size().length()) * 0.15;
            for b in (0..n).filter(|b| !off.contains(b) && !asked.contains(b) && !solids.water(*b)) {
                if asked.is_empty() && solids.bounds(b).is_none_or(|x| x.size().length() < big) {
                    continue;
                }
                let hidden = |p: &Vec<Vec3>, share: f32| !p.is_empty() && solids.hides(b, cam.pos, p) as f32 > share * p.len() as f32;
                let before = points.iter().filter(|(o, p)| *o != b && hidden(p, if asked.is_empty() { 0.5 } else { 0.3 })).count();
                if before * 5 > points.len().saturating_sub(asked.is_empty() as usize) * 2 {
                    way.push(b);
                }
            }
            off.extend(&way);
            off.sort();
        }
        let dry = !off.is_empty() && now.scene.env.wet.max(now.scene.env.rain) > 0.0;
        // (a side is seen from further off than the scene is meant to be
        // seen from: no rain before it, as no fog)
        let scene = match compiled.iter().find(|c| c.0 == off && c.1 == side) {
            Some(c) => c.2.clone(),
            None => {
                let s = without(now, shown.as_ref(), &|i| off.binary_search(&i).is_ok(), !side, cache)?;
                compiled.push((off, side, s.clone()));
                s
            }
        };
        let mut s = Settings { device: Device::Cpu, spp: 1, accumulate: true, max_samples: l.samples, scale: 1.0, fast_motion: false, aperture: 0.0, ..now.settings };
        if side {
            // (from further off than the scene is meant to be seen from)
            (s.fog, s.haze_strength, s.vignette) = (false, 0.0, false);
        }
        if l.light || l.alone {
            s.headlight = s.headlight.max(1.0);
        }
        // (a path-traced picture of few samples is speckle)
        if s.mode == Mode::PathTrace {
            s.max_samples = s.max_samples.max(64);
        }
        let mut r = Renderer::new();
        let share = until.saturating_duration_since(Instant::now()) / (l.eyes.len() - k) as u32;
        let end = Instant::now() + share;
        let mut got = 0;
        while got < s.max_samples && (got == 0 || Instant::now() < end) {
            r.render(&scene, &cam, &s, size.0, size.1, 1, &View::default(), STILL);
            got += 1;
        }
        least = least.min(got);
        // (as the view's own still picture: the grain is filtered out)
        r.denoise(&scene, &cam, &s, &View::default(), &|| Instant::now() > until);
        let Some(f) = r.picture() else { return Err("no picture".into()) };
        let (x0, y0) = (k % columns * size.0, k / columns * size.1);
        for y in 0..size.1.min(f.h) {
            for x in 0..size.0.min(f.w) {
                let p = f.out[y * f.pw + x];
                let c = egui::Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, p as u8);
                sheet.pixels[(y0 + y) * size.0 * columns + x0 + x] = c;
                let v = c.r().max(c.g()).max(c.b());
                light[0] += (c.r() as f64 * 0.3 + c.g() as f64 * 0.59 + c.b() as f64 * 0.11) / 255.0;
                light[1] += (v < 10) as u32 as f64;
                light[2] += (c.r().min(c.g()).min(c.b()) > 250) as u32 as f64;
            }
        }
        let mut text = name;
        if side {
            let mut c = cam;
            c.setup(size.0 as u32, size.1 as u32);
            let d = target.map_or(1.0, |b| (b.center() - cam.pos).length());
            let m = 1.0 / (d * c.pixel_angle);
            text += &format!("; 1 m = {} px)", if m < 10.0 { format!("{m:.1}") } else { format!("{m:.0}") });
        }
        if !way.is_empty() {
            text += &format!(", without {} (in the way)", some_names(&now.doc, &way));
        }
        if dry {
            text += ", drawn dry";
        }
        said.push(text);
    }
    let px = (size.0 * size.1 * l.eyes.len()) as f64;
    let [mean, dark, burnt] = light.map(|v| v / px);
    let mut note = format!("{}x{}, {least} samples: ", sheet.size[0], sheet.size[1]);
    note += &if l.eyes.len() == 1 { said.remove(0) } else { said.iter().enumerate().map(|(k, s)| format!("[row {} column {}] {s}", k / columns + 1, k % columns + 1)).collect::<Vec<_>>().join("; ") };
    if sides && !l.parts.is_empty() {
        let names: Vec<String> = l.parts.iter().map(|p| part_name(&now.doc, p)).collect();
        note += &format!(". Framed: {}{}", names.join(", "), if l.alone { ", by itself" } else { " (alone: true shows it without the rest of its object)" });
    }
    if mean < 0.12 || dark > 0.5 {
        note += &format!(". Dark: mean brightness {:.0}%, {:.0}% of it black (light: true lights a look; the scene wants lamps, sun or exposure)", mean * 100.0, dark * 100.0);
    } else if burnt > 0.15 {
        note += &format!(". Burnt out: {:.0}% of it is white", burnt * 100.0);
    }
    let (png, w, h) = super::control::png_of(&sheet, sheet.size[0])?;
    Ok(json!({ "png_base64": super::control::base64(&png), "width": w, "height": h, "rendered": sheet.size, "samples": least, "settled": least >= l.samples, "note": note }))
}

/// The names of these objects, the first few.
pub fn some_names(doc: &Value, of: &[usize]) -> String {
    let mut names: Vec<String> = of.iter().take(5).map(|&i| name_in(doc, i)).collect();
    if of.len() > 5 {
        names.push(format!("{} more", of.len() - 5));
    }
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(objects: Value) -> Now {
        let doc = json!({ "objects": objects });
        let scene = Arc::new(Scene::from_value(&doc, &mut TerrainCache::default()).unwrap());
        Now { scene, doc, flames: Vec::new(), copies: Vec::new(), settings: Settings::default() }
    }

    fn sides(names: &[&str]) -> Vec<Eye> {
        names.iter().map(|n| Eye::Side(SIDES.iter().find(|s| s.name == *n).unwrap())).collect()
    }

    fn ask(eyes: Vec<Eye>, of: Vec<usize>) -> Look {
        Look { eyes, of, parts: vec![], alone: false, hide: vec![], hide_parts: vec![], light: false, width: 160, height: None, samples: 1, within: Duration::from_secs(20) }
    }

    /// Every side has the whole box in the picture, and no more room round
    /// it than it must have.
    #[test]
    fn a_side_fits_the_box() {
        let b = Aabb::new(Vec3::new(1.0, 0.0, -3.0), Vec3::new(1.5, 2.0, 1.0));
        for s in &SIDES {
            let mut c = fit(b, s.yaw, s.pitch, 22.0, (320, 200));
            c.setup(320, 200);
            let mut edge = 0.0f32;
            for i in 0..8 {
                let k = |bit: usize, lo: f32, hi: f32| if i & bit == 0 { lo } else { hi };
                let d = Vec3::new(k(1, b.min.x, b.max.x), k(2, b.min.y, b.max.y), k(4, b.min.z, b.max.z)) - c.pos;
                let z = d.dot(c.f);
                assert!(z > 0.0, "{}: in front of the camera", s.name);
                let half = (22.0f32.to_radians() * 0.5).tan();
                edge = edge.max((d.dot(c.u) / z / half).abs()).max((d.dot(c.r) / z / half / 1.6).abs());
            }
            assert!((0.85..0.95).contains(&edge), "{}: {edge}", s.name);
        }
    }

    /// A room from above has its ceiling left out, and says so; from the
    /// front, open there, nothing is; the ground is no part of what is framed.
    #[test]
    fn what_is_in_the_way_is_left_out() {
        let now = now(json!([
            { "type": "plane" },
            { "type": "box", "name": "ceiling", "size": [5, 0.1, 4], "position": [0, 2.75, 0] },
            { "type": "box", "name": "table", "size": [1.4, 0.7, 0.8], "position": [0, 0.35, 0] },
            { "type": "box", "name": "chair", "size": [0.4, 0.9, 0.4], "position": [-1, 0.45, 0] }
        ]));
        let r = look(&now, &ask(sides(&["top", "front"]), vec![]), &mut TerrainCache::default()).unwrap();
        let note = r["note"].as_str().unwrap();
        assert!(note.contains("without ceiling"), "{note}");
        assert_eq!(note.matches("without").count(), 1, "{note}");
        assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(160), Some(50)));
        // (a height given is that of the whole sheet)
        let r = look(&now, &Look { height: Some(120), ..ask(sides(&["top", "front", "left"]), vec![]) }, &mut TerrainCache::default()).unwrap();
        assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(160), Some(120)));
        let r = look(&now, &ask(sides(&["below"]), vec![2]), &mut TerrainCache::default()).unwrap();
        assert!(r["note"].as_str().unwrap().contains("without plane #0"), "{}", r["note"]);
        let only = Look { of: vec![0], ..ask(sides(&["front"]), vec![0]) };
        assert!(look(&now, &only, &mut TerrainCache::default()).is_err(), "a plane has no front");
    }

    fn picture(v: &Value) -> usize {
        v["png_base64"].as_str().map_or(0, str::len)
    }

    /// A part is framed by itself and named so, shown alone or left out where
    /// that is asked for.
    #[test]
    fn a_part_is_what_it_says() {
        let now = now(json!([
            { "type": "plane" },
            { "type": "union", "name": "cart", "position": [0, 1, 0], "children": [
                { "type": "box", "name": "bed", "size": [3, 0.4, 1] },
                { "type": "mirror", "name": "pins", "axes": "x", "child": { "type": "cylinder", "name": "pin", "radius": 0.02, "height": 0.2, "position": [1, 0.3, 0] } }
            ] }
        ]));
        let scale = |v: &Value| v["note"].as_str().and_then(|n| n.split("1 m = ").nth(1)?.split(' ').next()?.parse::<f32>().ok()).unwrap();
        let mut cache = TerrainCache::default();
        let cart = look(&now, &ask(sides(&["front"]), vec![1]), &mut cache).unwrap();
        let bed = Look { parts: vec![(1, vec![0])], ..ask(sides(&["front"]), vec![]) };
        let pin = Look { parts: vec![(1, vec![1])], ..ask(sides(&["right"]), vec![]) };
        let (bed, pin) = (look(&now, &bed, &mut cache).unwrap(), look(&now, &pin, &mut cache).unwrap());
        assert!(!cart["note"].as_str().unwrap().contains("Framed"));
        assert!(bed["note"].as_str().unwrap().contains("Framed: cart/bed (alone: true"), "{}", bed["note"]);
        assert!(scale(&pin) > scale(&cart) * 3.0, "{} {}", pin["note"], cart["note"]);
        let alone = look(&now, &Look { parts: vec![(1, vec![1, 0])], alone: true, ..ask(sides(&["front"]), vec![]) }, &mut cache).unwrap();
        assert!(alone["note"].as_str().unwrap().contains("Framed: cart/pins/pin, by itself"), "{}", alone["note"]);
        // (the two pins and the sky: a smaller picture than one of all of it)
        let less = look(&now, &Look { hide_parts: vec![(1, vec![0])], ..ask(sides(&["front"]), vec![1]) }, &mut cache).unwrap();
        assert!(picture(&less) != picture(&cart) && picture(&less) > 0);
    }

    /// With something left out, what the emitters have sent out is there all
    /// the same, known by its index.
    #[test]
    fn copies_stay_in_the_picture() {
        let mut now = now(json!([{ "type": "plane" }, { "type": "box", "name": "wall" }]));
        now.copies = vec![(crate::ui::emitter::BASE + 7, json!({ "type": "sphere", "radius": 0.1, "position": [0, 2, 0] }))];
        let s = without(&now, None, &|i| i == 1, true, &mut TerrainCache::default()).unwrap();
        let mut of: Vec<usize> = s.objects.iter().map(|o| o.doc_index).collect();
        of.sort();
        assert_eq!(of, [0, crate::ui::emitter::BASE + 7]);
    }

    /// A room seen from above without its ceiling is as dry as with it, and
    /// is said to be drawn so; a side shows no drops before it; a look from
    /// a place has the weather that is there.
    #[test]
    fn it_does_not_rain_into_an_open_room() {
        let mut now = now(json!([
            { "type": "box", "name": "floor", "size": [4, 0.1, 4] },
            { "type": "box", "name": "table", "size": [1, 0.6, 1], "position": [0, 0.35, 0] },
            { "type": "box", "name": "ceiling", "size": [4, 0.1, 4], "position": [0, 2.5, 0] }
        ]));
        now.doc["environment"] = json!({ "rain": 0.6 });
        let mut cache = TerrainCache::default();
        now.scene = Arc::new(Scene::from_value(&now.doc, &mut cache).unwrap());
        let mut air = |off: Option<usize>, rain: bool| {
            let s = without(&now, None, &|i| Some(i) == off, rain, &mut cache).unwrap();
            (s.env.rain, s.env.wet > 0.0)
        };
        assert_eq!([air(None, true), air(None, false), air(Some(2), true), air(Some(2), false)], [(0.6, true), (0.0, true), (0.0, false), (0.0, false)]);
        let mut note = |l: Look| look(&now, &l, &mut cache).unwrap()["note"].as_str().unwrap().to_string();
        let top = note(ask(sides(&["top"]), vec![]));
        assert!(top.contains("without ceiling (in the way), drawn dry"), "{top}");
        let inside = Camera::new(Vec3::new(0.0, 1.5, 1.8), 0.0, -0.3, 60.0);
        assert!(!note(ask(vec![Eye::From(inside, "inside".into())], vec![])).contains("dry"));
    }

    /// The grain is filtered out of a picture of few samples, where the
    /// view's own is.
    #[test]
    fn its_grain_is_filtered() {
        let mut now = now(json!([{ "type": "plane" }, { "type": "sphere", "radius": 0.5, "position": [0, 0.5, 0], "material": { "roughness": 0.4, "metallic": 1.0 } }]));
        let l = Look { samples: 4, ..ask(sides(&["corner"]), vec![1]) };
        let mut cache = TerrainCache::default();
        let filtered = picture(&look(&now, &l, &mut cache).unwrap());
        now.settings.denoise = false;
        let traced = picture(&look(&now, &l, &mut cache).unwrap());
        // (a picture's size as a PNG goes by its grain; 0.93 of it here)
        assert!(filtered > 0 && filtered < traced * 96 / 100, "{filtered} and {traced} bytes");
    }

    /// An edit's answer waits for no picture; and one that waited too long
    /// for others' says what it did not look at.
    #[test]
    fn an_answer_waits_for_no_picture() {
        let a = Aside::new();
        let (tx, picture) = channel();
        a.look(now(json!([{ "type": "plane" }, { "type": "sphere" }])), Look { samples: 4000, width: 640, within: Duration::from_secs(6), ..ask(sides(&["front", "top", "corner"]), vec![]) }, tx);
        let (tx, answer) = channel();
        a.tell(now(json!([{ "type": "plane", "name": "ground" }, { "type": "box", "name": "crate", "position": [0, 0.52, 0] }])), vec![1], json!({ "index": 1 }), tx);
        let v = answer.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
        assert!(picture.try_recv().is_err(), "the picture came first");
        assert!(v["index"] == json!(1) && v["problems"].to_string().contains("crate floats 2.0 cm"), "{v}");
        assert!(picture.recv_timeout(Duration::from_secs(60)).unwrap().is_ok());
        let (tx, answer) = channel();
        if let Some(long_ago) = Instant::now().checked_sub(TURN * 2) {
            send(&a.answers, Task::Tell(now(json!([{ "type": "box" }])), vec![0], json!({ "index": 0 }), long_ago, tx));
            let v = answer.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
            assert!(v["index"] == json!(0) && v.get("not_all_checked").is_some() && v.get("bounds").is_none(), "{v}");
        }
    }

    /// What was compiled for the last pictures is let go when none are asked
    /// for (another scene's flames and landscapes), and the next one comes.
    #[test]
    fn an_idle_thread_keeps_no_scene() {
        let (tx, rx) = channel();
        let mut cache = TerrainCache::default();
        without(&now(json!([{ "type": "plane" }, { "type": "box" }])), None, &|i| i == 1, true, &mut cache).unwrap();
        assert_eq!(cache.read, 2);
        let asks = |tx: &Sender<Task>| {
            let (reply, _) = channel();
            tx.send(Task::Look(now(json!([])), ask(vec![], vec![]), reply)).unwrap();
        };
        asks(&tx);
        assert!(next(&rx, &mut cache, Duration::from_secs(60)).is_some() && cache.read == 2, "one after the other");
        let later = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            asks(&tx);
        });
        assert!(next(&rx, &mut cache, Duration::from_millis(20)).is_some() && cache.read == 0);
        later.join().unwrap();
        assert!(next(&rx, &mut cache, Duration::from_millis(20)).is_none(), "the window has gone");
    }

    /// The time a picture is given holds for a tree of a thousand leaves too,
    /// whose surfaces take seconds to measure.
    #[test]
    fn a_short_look_at_a_tree() {
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string("saves/bonsai.json").unwrap()).unwrap();
        crate::scene::json::migrate(&mut v);
        let of: Vec<usize> = (0..count(&v)).filter(|&i| name_in(&v, i) == "tree").collect();
        assert_eq!(of.len(), 1);
        let scene = Arc::new(Scene::from_value(&v, &mut TerrainCache::default()).unwrap());
        let now = Now { scene, doc: v, flames: Vec::new(), copies: Vec::new(), settings: Settings::default() };
        let t = Instant::now();
        look(&now, &Look { within: Duration::from_secs(1), ..ask(sides(&SHEET), of) }, &mut TerrainCache::default()).unwrap();
        println!("four sides of the bonsai, 1 s given: {:.2} s", t.elapsed().as_secs_f32());
        // (0.3 s; 3.7 where the measuring has no end to it)
        assert!(t.elapsed().as_secs_f32() < 2.0, "{:?}", t.elapsed());
    }
}

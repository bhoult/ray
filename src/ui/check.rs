//! What is wrong with a scene, as far as it can be measured: what floats a
//! little above what it was to stand on, has sunk into something, is hidden
//! inside another object, or shows black or burnt out in the picture; each
//! with the numbers to correct it by. For an assistant building over the
//! control socket, which sees a scene in a few small pictures: a chair three
//! centimetres above the floor looks right in every one of them.
//!
//! What may well be meant is not called a problem: a balloon in the air, a
//! lamp that hangs from something, a tree let into a landscape, a bank laid
//! into a hill, walls that share a corner (less of either than a ninth of it
//! each way: no point of the one's surface looked at is in the other). And
//! `locked: true` says of an object that it is meant to be as deep as it is
//! in what is below it.

use super::look::{Now, name_in, some_names};
use super::solid::{DOWN, Meeting, Other, Solids, UP};
use crate::math::{Aabb, Vec3};
use crate::render::{Renderer, STILL, View};
use crate::scene::Shape;
use crate::settings::{Device, Mode, Settings};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// What to check.
pub struct Ask {
    /// these objects (none: every one)
    pub of: Vec<usize>,
    pub within: Duration,
    /// the user's camera
    pub cam: crate::camera::Camera,
}

/// The most lines of each kind in an answer.
const MOST_LINES: usize = 12;

/// How the objects stand: what is wrong, and what is only worth knowing.
#[derive(Default, Debug)]
pub struct Found {
    /// (how bad, what)
    pub problems: Vec<(f32, String)>,
    pub notes: Vec<String>,
    /// per object asked about, what it touches
    pub touches: Vec<(usize, Vec<usize>)>,
    /// objects there was no time to look at, or not at all of what is near
    /// them: what is said of these may not be all there is to say
    pub skipped: usize,
}

/// Two surfaces this near touch, for things of this size.
fn slack(size: f32) -> f32 {
    (size * 0.01).clamp(0.001, 0.03)
}

fn metres(m: f32) -> String {
    match m.abs() {
        a if a < 0.01 => format!("{:.1} mm", m * 1e3),
        a if a < 1.0 => format!("{:.1} cm", m * 1e2),
        _ => format!("{m:.2} m"),
    }
}

/// A move, as update_object takes it.
fn by(v: Vec3) -> String {
    let r = v.to_array().map(|x| format!("{}", ((x as f64) * 1e4).round() / 1e4 + 0.0));
    format!("move [{}]", r.join(", "))
}

/// Whether a node is meant to hang in the air: it does not fall.
fn floats_by_nature(doc: &Value, top: usize) -> bool {
    let n = doc.get("objects").and_then(|o| o.get(top));
    n.and_then(|n| n.get("gravity")).and_then(Value::as_bool) == Some(false) || n.and_then(|n| n.get("type")).and_then(Value::as_str) == Some("emitter")
}

/// How the objects of a scene stand to one another; only `of` where it
/// names some (an edit asks this of what it changed).
pub fn geometry(solids: &Solids, doc: &Value, n: usize, of: &[usize], until: Instant) -> Found {
    let mut found = Found::default();
    let some = !of.is_empty();
    let there: Vec<usize> = (0..n).filter(|&i| solids.solid(i) && !solids.water(i)).collect();
    let ends = |i: usize| solids.bounds(i).is_some_and(|b| b.is_finite());
    let asked: Vec<usize> = if some { of.iter().copied().filter(|i| there.contains(i)).collect() } else { there.clone() };
    // the pairs whose boxes meet
    let boxes: Vec<Aabb> = (0..n).map(|i| if solids.solid(i) && !solids.water(i) { solids.bounds(i).unwrap_or(Aabb::EMPTY) } else { Aabb::EMPTY }).collect();
    let size = |i: usize| if ends(i) { boxes[i].size().length() } else { f32::INFINITY };
    let reach = |a: usize, b: usize| slack(size(a).min(size(b)));
    let beside = |a: usize| there.iter().copied().filter(move |&b| b != a).filter(|&b| !boxes[a].grow(reach(a, b)).intersect(boxes[b]).is_empty()).collect::<Vec<usize>>();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    if some {
        for &a in &asked {
            pairs.extend(beside(a).into_iter().filter(|b| !(asked.contains(b) && *b < a)).map(|b| (a, b)));
        }
    } else {
        let mut by_x = there.clone();
        by_x.sort_by(|&a, &b| boxes[a].min.x.total_cmp(&boxes[b].min.x));
        for (k, &a) in by_x.iter().enumerate() {
            for &b in &by_x[k + 1..] {
                if boxes[b].min.x > boxes[a].max.x + 0.03 {
                    break;
                }
                if !boxes[a].grow(reach(a, b)).intersect(boxes[b]).is_empty() {
                    pairs.push((a, b));
                }
            }
        }
    }
    let late = || Instant::now() > until;
    let mut points: Vec<Option<Vec<Vec3>>> = vec![None; n];
    // the objects some measurement of which the end of the time cut short
    let mut cut = vec![false; n];
    let measure = |pairs: &mut [(usize, usize)], more: &[usize], points: &mut Vec<Option<Vec<Vec3>>>, cut: &mut [bool]| -> Vec<(usize, usize, Meeting)> {
        let mut wanted: Vec<bool> = vec![false; n];
        for &a in more {
            wanted[a] = true;
        }
        for p in pairs.iter_mut() {
            // (what has an end is put to what has none)
            if !ends(p.0) || (!some && solids.ground(p.0)) {
                *p = (p.1, p.0);
            }
            (wanted[p.0], wanted[p.1]) = (true, true);
        }
        let new: Vec<(usize, Vec<Vec3>)> = (0..n).into_par_iter().filter(|&i| wanted[i] && ends(i) && points[i].is_none()).map(|i| (i, solids.points(i))).collect();
        for (i, p) in new {
            // (none in time; or it is too thin for a ray to meet)
            if p.is_empty() && late() { cut[i] = true } else { points[i] = Some(p) }
        }
        let of = |i: usize| points[i].as_deref().unwrap_or(&[]);
        let all: Vec<(usize, usize, Option<Meeting>, bool)> = pairs.par_iter().map(|&(a, b)| (a, b, if late() { None } else { solids.meeting(a, of(a), b, of(b), reach(a, b)) }, late())).collect();
        let mut met = Vec::new();
        for (a, b, m, short) in all {
            if short {
                (cut[a], cut[b]) = (true, true);
            } else if let Some(m) = m {
                met.push((a, b, m));
            }
        }
        met
    };
    let met = measure(&mut pairs, &asked, &mut points, &mut cut);
    let none = Vec::new();
    let name = |i: usize| name_in(doc, i);
    // ground, or shaped like it: a bank, a shore, a hill
    let broad = |i: usize| {
        let s = boxes[i].size();
        solids.ground(i) || (s.x.min(s.z) >= 10.0 && s.x.min(s.z) >= s.y * 8.0)
    };
    let mut grounds = Vec::new();
    let mut touches: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (a, b, _) in &met {
        touches[*a].push(*b);
        touches[*b].push(*a);
    }
    for (a, b, m) in &met {
        let (a, b) = (*a, *b);
        // one wholly inside the other: it cannot be seen
        let inside = [(a, b), (b, a)].into_iter().zip(m.buried).find(|x| x.1).map(|x| x.0);
        if let Some((a, b)) = inside.filter(|&(_, b)| !solids.clear(b)) {
            found.problems.push((3.0, format!("{} is hidden inside {}", name(a), name(b))));
            continue;
        }
        let deep = -m.apart;
        let fixed = |i: usize| solids.ground(i) || solids.locked(i);
        if deep <= reach(a, b) || (fixed(a) && fixed(b)) || solids.clear(a) || solids.clear(b) {
            continue;
        }
        // (the one to move: the smaller, or what is not fixed)
        let (a, b) = if fixed(a) || (!fixed(b) && size(a) > size(b)) { (b, a) } else { (a, b) };
        if !ends(a) {
            continue;
        }
        // (two banks: to be out of one another they would lie in the air)
        if broad(a) && broad(b) {
            grounds.push(format!("{} in {}", name(a), name(b)));
            continue;
        }
        let fitted = Solids::fitted(points[a].as_ref().unwrap_or(&none)).unwrap_or(boxes[a]);
        let out = solids.way_out(a, b);
        if late() {
            (cut[a], cut[b]) = (true, true);
            continue;
        }
        let Some((way, far)) = out else { continue };
        if far <= reach(a, b) {
            continue;
        }
        // (what is locked and in the larger from above, a rock in a bank, is
        // meant to be; what has sunk into a locked plinth is not)
        if way == DOWN && solids.locked(b) && size(b) <= size(a) {
            continue;
        }
        let share = far / fitted.size().get(way.axis).max(1e-4);
        // (on a slope one side of it has to be in the ground)
        let base = Vec3::new(fitted.center().x, fitted.min.y + far, fitted.center().z);
        if share < 0.3 && (solids.terrain(b) || (broad(b) && way == UP && solids.slope(b, base) > 0.02)) {
            continue;
        }
        let meant = if broad(b) { " (if it is meant: locked: true)" } else { "" };
        found.problems.push((1.0 + share, format!("{} is {} deep in {}: {} clears it{meant}", name(a), metres(far), name(b), by(way.dir() * far))));
    }
    // what stands on nothing: neither it nor what it touches, and so on,
    // touches what is fixed
    let mut held = vec![false; n];
    let mut next: Vec<usize> = there.iter().copied().filter(|&i| !ends(i) || solids.ground(i) || solids.locked(i) || floats_by_nature(doc, i)).collect();
    for &i in &next {
        held[i] = true;
    }
    if !some {
        while let Some(i) = next.pop() {
            for &j in &touches[i] {
                if !std::mem::replace(&mut held[j], true) {
                    next.push(j);
                }
            }
        }
    }
    let lowest_of_all = there.iter().map(|&i| boxes[i].min.y).fold(f32::INFINITY, f32::min);
    let mut seen = vec![false; n];
    // (of an edit's objects only what they touch themselves is measured so
    // far: what that touches in turn as it is come to)
    let mut known = vec![!some; n];
    for &i in &asked {
        known[i] = true;
    }
    let mut aloft = Vec::new();
    for &i in &asked {
        if held[i] || seen[i] || points[i].as_ref().is_none_or(Vec::is_empty) {
            continue;
        }
        // (it and all that hangs together with it, the lowest first, which
        // most likely stands on something)
        let (mut together, mut open, mut stands) = (vec![i], vec![i], false);
        seen[i] = true;
        while let Some(k) = (0..open.len()).min_by(|&x, &y| boxes[open[x]].min.y.total_cmp(&boxes[open[y]].min.y)).filter(|_| !stands) {
            let j = open.swap_remove(k);
            if !std::mem::replace(&mut known[j], true) {
                let mut pairs: Vec<(usize, usize)> = beside(j).into_iter().filter(|&b| !known[b]).map(|b| (j, b)).collect();
                for (a, b, _) in measure(&mut pairs, &[], &mut points, &mut cut) {
                    touches[a].push(b);
                    touches[b].push(a);
                }
            }
            for &m in &touches[j] {
                stands |= held[m];
                if !held[m] && !std::mem::replace(&mut seen[m], true) {
                    together.push(m);
                    open.push(m);
                }
            }
        }
        if stands {
            for &j in &together {
                held[j] = true;
            }
            continue;
        }
        // in water it floats
        let wet = solids.scene.water.is_some_and(|(level, _)| together.iter().any(|&j| boxes[j].min.y < level));
        if wet {
            continue;
        }
        let under = together.iter().filter_map(|&j| solids.sweep(j, Other::AllBut(&together), DOWN).map(|s| (j, s))).min_by(|a, b| a.1.travel.total_cmp(&b.1.travel));
        // (by what was cut short nothing is said to float)
        if late() || together.iter().any(|&j| cut[j]) {
            for &j in &together {
                cut[j] = true;
            }
            continue;
        }
        let tall = together.iter().map(|&j| boxes[j].size().y).fold(0.0, f32::max);
        let lowest = under.map_or(i, |u| u.0);
        let low = together.iter().map(|&j| boxes[j].min.y).fold(f32::INFINITY, f32::min);
        let with = if together.len() > 1 { format!(" (with {})", some_names(doc, &together.iter().copied().filter(|&j| j != lowest).collect::<Vec<_>>())) } else { String::new() };
        match under {
            // (it stands there, or in it, by the sweep's finer look)
            Some((j, s)) if s.travel <= slack(size(j)) => {}
            Some((j, s)) if s.travel < (tall * 0.35).clamp(0.05, 0.5) => {
                found.problems.push((2.0, format!("{}{with} floats {} above {}: {} sets it down", name(j), metres(s.travel), name(s.on), by(Vec3::new(0.0, -s.travel, 0.0)))));
            }
            Some((j, s)) => aloft.push((j, format!("{}{with} {} above {}", name(j), metres(s.travel), name(s.on)))),
            // (a floor with a room on it, and nothing in the scene lower: it
            // is the ground there)
            None if together.len() > 1 && low <= lowest_of_all => {}
            None => aloft.push((i, format!("{}{with} above nothing", name(i)))),
        }
    }
    if !some && !grounds.is_empty() {
        let more = grounds.len().saturating_sub(4);
        grounds.truncate(4);
        if more > 0 {
            grounds.push(format!("{more} more"));
        }
        found.notes.push(format!("ground laid into ground, taken as meant: {}", grounds.join("; ")));
    }
    if !aloft.is_empty() {
        let more = aloft.len().saturating_sub(6);
        let mut list: Vec<String> = aloft.into_iter().take(6).map(|a| a.1).collect();
        if more > 0 {
            list.push(format!("{more} more"));
        }
        found.notes.push(format!("in the air, touching nothing: {}", list.join("; ")));
    }
    found.skipped = asked.iter().filter(|&&i| cut[i]).count();
    found.touches = asked.iter().map(|&i| (i, std::mem::take(&mut touches[i]))).collect();
    found.problems.sort_by(|a, b| b.0.total_cmp(&a.0));
    found
}

/// How the picture shows the objects, from the user's camera and the saved
/// views: what is black, burnt out, or in none of them.
fn pictures(now: &Now, ask: &Ask, n: usize, until: Instant) -> Found {
    let mut found = Found::default();
    let mut cams = vec![ask.cam];
    cams.extend(now.scene.views.iter().take(5).map(|v| v.camera()));
    let s = Settings {
        device: Device::Cpu,
        spp: 1,
        accumulate: true,
        max_samples: 2,
        scale: 1.0,
        fast_motion: false,
        aperture: 0.0,
        mode: if now.settings.mode == Mode::PathTrace { Mode::PathTrace } else { Mode::Direct },
        ..now.settings
    };
    let samples = if s.mode == Mode::PathTrace { 12 } else { 2 };
    let s = Settings { max_samples: samples, ..s };
    // per object: pixels, their brightness, how many black, how many white
    let mut of = vec![[0.0f64; 4]; n];
    let mut whole = [0.0f64; 3];
    let mut looked = 0;
    for cam in &cams {
        if looked > 0 && Instant::now() > until {
            break;
        }
        looked += 1;
        let mut r = Renderer::new();
        for _ in 0..samples {
            r.render(&now.scene, cam, &s, 192, 120, 1, &View::default(), STILL);
            if Instant::now() > until {
                break;
            }
        }
        let Some(f) = r.picture() else { continue };
        for y in 0..f.h {
            for x in 0..f.w {
                let p = f.out[y * f.pw + x];
                let c = [(p >> 16) & 255, (p >> 8) & 255, p & 255].map(|v| v as f64 / 255.0);
                let light = c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11;
                let (black, white) = ((c[0].max(c[1]).max(c[2]) < 0.03) as u32 as f64, (c[0].min(c[1]).min(c[2]) > 0.98) as u32 as f64);
                whole[0] += 1.0;
                whole[1] += light;
                whole[2] += black;
                if let Some(o) = usize::try_from(f.ids[y * f.pw + x]).ok().and_then(|i| now.scene.objects.get(i))
                    && let Some(t) = of.get_mut(o.doc_index)
                {
                    *t = [t[0] + 1.0, t[1] + light, t[2] + black, t[3] + white];
                }
            }
        }
    }
    let glows = |i: usize| now.scene.objects.iter().filter(|o| o.doc_index == i).any(|o| now.scene.materials.get(o.material as usize).is_some_and(|m| m.emission.max_comp() > 0.5 || m.emission2.max_comp() > 0.5) || matches!(&o.shape, Shape::Sdf(p) if p.leaf_bounds.iter().any(|l| now.scene.materials.get((l.0 & 0xffff) as usize).is_some_and(|m| m.emission.max_comp() > 0.5))));
    let shows: Vec<usize> = (0..n).filter(|&i| ask.of.is_empty() || ask.of.contains(&i)).filter(|&i| now.scene.objects.iter().any(|o| o.doc_index == i)).collect();
    let share = |i: usize, k: usize| of[i][k] / of[i][0].max(1.0);
    let dark: Vec<usize> = shows.iter().copied().filter(|&i| of[i][0] >= 40.0 && share(i, 2) > 0.9).collect();
    let burnt: Vec<usize> = shows.iter().copied().filter(|&i| of[i][0] >= 40.0 && share(i, 3) > 0.6 && !glows(i)).collect();
    // (what is too small there to see is not out of sight: a knife)
    let shows_at_all = |i: usize| {
        let b = now.scene.objects.iter().filter(|o| o.doc_index == i).map(|o| o.aabb).reduce(Aabb::union);
        b.filter(|b| b.is_finite()).is_none_or(|b| {
            cams[..looked].iter().any(|c| {
                let mut c = *c;
                c.setup(192, 120);
                b.size().length() > 6.0 * c.pixel_angle * (b.center() - c.pos).length()
            })
        })
    };
    let out: Vec<usize> = shows.iter().copied().filter(|&i| of[i][0] == 0.0 && shows_at_all(i)).collect();
    let from = if looked > 1 { format!("the camera and {} saved views", looked - 1) } else { "the camera".into() };
    let (mean, black) = (whole[1] / whole[0].max(1.0), whole[2] / whole[0].max(1.0));
    if mean < 0.1 {
        found.problems.push((2.5, format!("the picture is dark: mean brightness {:.0}%, {:.0}% of it black (exposure is {}, sun, sky and lamps light it)", mean * 100.0, black * 100.0, now.settings.exposure)));
    } else if !dark.is_empty() {
        found.problems.push((1.5, format!("black in the picture (no light reaches them): {}", some_names(&now.doc, &dark))));
    }
    if !burnt.is_empty() {
        found.problems.push((1.5, format!("burnt out to white: {} (a darker colour, less light, or exposure below {})", some_names(&now.doc, &burnt), now.settings.exposure)));
    }
    if !out.is_empty() {
        found.notes.push(format!("not seen from {from}: {}", some_names(&now.doc, &out)));
    }
    found
}

/// The answer to a check.
pub fn answer(now: &Now, ask: &Ask) -> Value {
    let t = Instant::now();
    let n = now.doc.get("objects").and_then(Value::as_array).map_or(0, Vec::len);
    let mut solids = Solids::new(&now.scene, n);
    solids.until = Some(t + ask.within.mul_f32(0.6));
    let mut found = geometry(&solids, &now.doc, n, &ask.of, t + ask.within.mul_f32(0.6));
    let seen = pictures(now, ask, n, t + ask.within);
    found.problems.extend(seen.problems);
    found.notes.extend(seen.notes);
    found.problems.extend(now.scene.problems.iter().map(|p| (9.0, format!("left out: {p}"))));
    found.problems.sort_by(|a, b| b.0.total_cmp(&a.0));
    let more = found.problems.len().saturating_sub(MOST_LINES);
    let mut lines: Vec<String> = found.problems.into_iter().take(MOST_LINES).map(|p| p.1).collect();
    if more > 0 {
        lines.push(format!("{more} more"));
    }
    let checked = if ask.of.is_empty() { n } else { ask.of.len() };
    let mut out = json!({ "checked": checked, "problems": lines });
    if !found.notes.is_empty() {
        out["notes"] = json!(found.notes);
    }
    if found.skipped > 0 {
        out["skipped"] = json!(format!("{} objects not looked at in full: no time (ask for some by name, or give a longer timeout)", found.skipped));
    }
    out
}

/// The most objects an edit's answer says of each what it touches.
const MOST_TOLD: usize = 12;

/// What an edit's answer says of the objects it changed: what each touches
/// (one alone: and its box), and what is wrong with where they are.
pub fn standing(now: &Now, tops: &[usize], within: Duration) -> Value {
    let n = now.doc.get("objects").and_then(Value::as_array).map_or(0, Vec::len);
    let until = Instant::now() + within;
    let mut solids = Solids::new(&now.scene, n);
    solids.until = Some(until);
    let found = geometry(&solids, &now.doc, n, tops, until);
    let mut out = json!({});
    if let [top] = tops {
        if let Some(b) = solids.bounds(*top).filter(|b| b.is_finite()) {
            out["bounds"] = json!({ "min": b.min.to_array(), "max": b.max.to_array() });
        }
        if let Some((_, t)) = found.touches.first().filter(|t| !t.1.is_empty()) {
            out["touches"] = json!(some_names(&now.doc, t));
        }
    } else if tops.len() <= MOST_TOLD {
        let each: serde_json::Map<String, Value> = found.touches.iter().filter(|t| !t.1.is_empty()).map(|(i, t)| (name_in(&now.doc, *i), some_names(&now.doc, t).into())).collect();
        if !each.is_empty() {
            out["touches"] = Value::Object(each);
        }
    }
    if !found.problems.is_empty() {
        let more = found.problems.len().saturating_sub(MOST_LINES);
        let mut lines: Vec<String> = found.problems.into_iter().take(MOST_LINES).map(|p| p.1).collect();
        if more > 0 {
            lines.push(format!("{more} more"));
        }
        out["problems"] = json!(lines);
    }
    if !found.notes.is_empty() {
        out["notes"] = json!(found.notes);
    }
    if found.skipped > 0 {
        out["not_all_checked"] = json!("no time here: check_scene");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{format, place, words};
    use super::*;
    use crate::scene::{Scene, TerrainCache};
    use std::sync::Arc;

    fn of(doc: Value) -> Now {
        let scene = Arc::new(Scene::from_value(&doc, &mut TerrainCache::default()).unwrap());
        Now { scene, doc, flames: Vec::new(), copies: Vec::new(), settings: Settings::default() }
    }

    fn stands(objects: Value) -> (Vec<String>, Vec<String>) {
        let now = of(json!({ "objects": objects }));
        let n = now.doc["objects"].as_array().unwrap().len();
        let f = geometry(&Solids::new(&now.scene, n), &now.doc, n, &[], Instant::now() + Duration::from_secs(20));
        assert_eq!(f.skipped, 0);
        (f.problems.into_iter().map(|p| p.1).collect(), f.notes)
    }

    fn room(more: Value) -> Value {
        let mut l = json!([
            { "type": "box", "name": "floor", "size": [6, 0.1, 5], "position": [0, -0.05, 0] },
            { "type": "box", "name": "ceiling", "size": [6, 0.1, 5], "position": [0, 2.75, 0] },
            { "type": "box", "name": "back wall", "size": [6, 2.7, 0.1], "position": [0, 1.35, -2.45] },
            { "type": "box", "name": "left wall", "size": [0.1, 2.7, 5], "position": [-2.95, 1.35, 0] },
            { "type": "box", "name": "table", "size": [1.4, 0.7, 0.8], "position": [0, 0.35, 0] }
        ]);
        l.as_array_mut().unwrap().extend(more.as_array().unwrap().clone());
        l
    }

    /// The example every session reads (format.rs) is one to follow: every
    /// field and material in it is there, it compiles, its "place"s work, and
    /// the check has nothing to say of what comes of it.
    #[test]
    fn the_pages_example_is_sound() {
        let library: Value = serde_json::from_str(include_str!("../../library/materials.json")).unwrap();
        // (after what a new scene has: its floor)
        let mut list: Vec<Value> = vec![super::super::floor([0.0, 0.0])];
        list.extend(serde_json::from_str::<Vec<Value>>(format::EXAMPLE).unwrap());
        let names: Vec<String> = library.as_object().unwrap().keys().cloned().collect();
        let mut w = words::Words::new(&names, &[]);
        let mut places = Vec::new();
        for (i, n) in list.iter_mut().enumerate() {
            places.extend(n.as_object_mut().unwrap().remove("place").map(|p| (i, p)));
            w.node(n, "it");
        }
        assert!(w.errors.is_empty() && w.warnings.is_empty(), "{:?} {:?}", w.errors, w.warnings);
        assert_eq!(places.len(), 3);
        let now = of(json!({ "objects": list, "materials": library }));
        assert!(now.scene.problems.is_empty(), "{:?}", now.scene.problems);
        let mut solids = Solids::new(&now.scene, list.len());
        for (i, p) in &places {
            let p = place::read(p, &mut |v| list.iter().position(|o| o.get("name") == Some(v)).ok_or("no such object".into())).unwrap();
            place::put(&mut solids, *i, &p, true, &|i| list[i]["name"].to_string()).unwrap();
        }
        for (i, n) in list.iter_mut().enumerate() {
            n["position"] = place::moved(n, solids.moved(i));
        }
        assert_eq!(list[1]["position"], json!([0.0, 0.0, -0.5]), "the table on the floor");
        assert!((list[2]["position"][1].as_f64().unwrap() - 0.75).abs() < 1e-3, "the lamp stands on the table: {}", list[2]["position"]);
        let now = of(json!({ "objects": list, "materials": library }));
        let f = geometry(&Solids::new(&now.scene, list.len()), &now.doc, list.len(), &[], Instant::now() + Duration::from_secs(20));
        assert!(f.problems.is_empty() && f.notes.is_empty(), "{:?} {:?}", f.problems, f.notes);
    }

    /// What floats a little, what has sunk in and what is out of sight inside
    /// another, each with the move that puts it right; and nothing of what
    /// may be meant: walls that share a corner, a lamp that hangs, a cup on
    /// a table, wine in its glass, a balloon.
    #[test]
    fn what_is_wrong_and_what_is_not() {
        let (p, _) = stands(room(json!([
            { "type": "cylinder", "name": "cord", "radius": 0.01, "height": 0.6, "position": [0, 2.4, 0] },
            { "type": "sphere", "name": "shade", "radius": 0.2, "position": [0, 1.9, 0] },
            { "type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1, "position": [0.3, 0.75, 0] },
            { "type": "cylinder", "name": "glass", "radius": 0.05, "height": 0.2, "position": [-0.3, 0.8, 0], "material": { "transmission": 1 } },
            { "type": "cylinder", "name": "wine", "radius": 0.04, "height": 0.1, "position": [-0.3, 0.8, 0], "material": { "color": [0.3, 0, 0] } }
        ])));
        assert!(p.is_empty(), "{p:?}");
        let (p, notes) = stands(room(json!([
            { "type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1, "position": [0.3, 0.78, 0] },
            { "type": "box", "name": "chair", "size": [0.4, 0.9, 0.4], "position": [1.5, 0.41, 0] },
            { "type": "sphere", "name": "marble", "radius": 0.05, "position": [0, 0.4, 0] },
            { "type": "sphere", "name": "balloon", "radius": 0.15, "position": [2, 1.8, 1] }
        ])));
        let all = p.join("\n");
        assert_eq!(p.len(), 3, "{all}");
        assert!(all.contains("marble is hidden inside table"), "{all}");
        assert!(all.contains("cup floats 3.0 cm above table: move [0, -0.03, 0]"), "{all}");
        assert!(all.contains("chair is 4.0 cm deep in floor: move [0, 0.04, 0]"), "{all}");
        assert!(notes.len() == 1 && notes[0].contains("balloon 1.65 m above floor"), "{notes:?}");
    }

    /// Things that stand on one another go down together, by the least any
    /// has to; and the edit's answer names what an object touches.
    #[test]
    fn a_pile_floats_as_one() {
        let pile = json!([
            { "type": "plane", "name": "ground" },
            { "type": "box", "name": "table", "size": [1, 0.7, 1], "position": [0, 0.37, 0] },
            { "type": "box", "name": "book", "size": [0.2, 0.04, 0.3], "position": [0, 0.74, 0] }
        ]);
        let (p, _) = stands(pile.clone());
        assert_eq!(p, ["table (with book) floats 2.0 cm above ground: move [0, -0.02, 0] sets it down"]);
        let v = standing(&of(json!({ "objects": pile })), &[2], Duration::from_secs(20));
        assert_eq!(v["touches"], json!("table"));
        assert_eq!(v["problems"], json!(p), "the book is on the table, but that floats");
        assert!((v["bounds"]["max"][1].as_f64().unwrap() - 0.76).abs() < 1e-4);
        // without any ground a floor is it, for what stands on it; what lies
        // beyond its edge has nothing under it
        let (p, notes) = stands(json!([
            { "type": "box", "name": "floor", "size": [4, 0.1, 4], "position": [0, -0.05, 0] },
            { "type": "box", "name": "crate", "position": [0, 0.5, 0] },
            { "type": "sphere", "name": "ball", "position": [9, 1, 0] }
        ]));
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(notes, ["in the air, touching nothing: ball above nothing"]);
    }

    /// What is let into the ground on purpose: banks and shores lie in one
    /// another, reeds are rooted in a bank's side; where it is level a thing
    /// that is in it is named with the way out, and `locked` ends that.
    #[test]
    fn meant_to_be_in_the_ground() {
        let shore = |more: Value| {
            let mut l = json!([
                { "type": "plane", "name": "bed", "offset": -1.6 },
                { "type": "cone", "name": "shore", "radius": 22, "top_radius": 17.5, "height": 1.4, "position": [-14, -0.9, 1] },
                { "type": "cone", "name": "bank", "radius": 21, "top_radius": 17, "height": 1.6, "position": [-14, -0.8, 1] }
            ]);
            l.as_array_mut().unwrap().extend(more.as_array().unwrap().clone());
            stands(l)
        };
        // (its side goes down from 0 at 17 to -1.6 at 21 from the middle)
        let reeds = json!({ "type": "cylinder", "name": "reeds", "radius": 0.02, "height": 1.2, "position": [4.5, -0.03, 1] });
        let (p, notes) = shore(json!([reeds]));
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(notes, ["ground laid into ground, taken as meant: bank in shore"]);
        // an edit's answer has no word of it
        let v = standing(&of(json!({ "objects": [{ "type": "cone", "name": "shore", "radius": 22, "top_radius": 17.5, "height": 1.4, "position": [0, 0.7, 0] }, { "type": "cone", "name": "bank", "radius": 21, "top_radius": 17, "height": 1.6, "position": [0, 0.8, 0] }] })), &[1], Duration::from_secs(20));
        assert!(v.get("notes").is_none() && v.get("problems").is_none(), "{v}");
        // on the level it is said, how far from without an end too
        let rock = |locked: bool| json!([{ "type": "plane", "name": "ground" }, { "type": "sphere", "name": "rock", "radius": 3, "position": [40, 1, -6], "locked": locked }, { "type": "box", "name": "crate", "size": [0.7, 1.6, 0.7], "position": [-0.1, 0.5, -6.4] }]);
        let (p, _) = stands(rock(false));
        assert_eq!(p, ["rock is 2.00 m deep in ground: move [0, 2, 0] clears it (if it is meant: locked: true)", "crate is 30.0 cm deep in ground: move [0, 0.3, 0] clears it (if it is meant: locked: true)"]);
        let (p, _) = stands(rock(true));
        assert!(p.len() == 1 && p[0].starts_with("crate is"), "{p:?}");
        // in a floor of a room nothing is passed over, but what is locked
        let chest = |locked: bool| room(json!([{ "type": "box", "name": "chest", "size": [0.8, 0.5, 0.4], "position": [-1.5, 0.23, 1.5], "locked": locked }]));
        assert_eq!(stands(chest(false)).0, ["chest is 2.0 cm deep in floor: move [0, 0.02, 0] clears it"]);
        assert!(stands(chest(true)).0.is_empty());
        // (locked for another reason: a larger thing has sunk into it, or was
        // pushed into it from the side)
        let plinth = |y: f32, x: f32| stands(json!([{ "type": "plane", "name": "ground" }, { "type": "box", "name": "plinth", "size": [0.6, 0.5, 0.6], "position": [0, 0.25, 0], "locked": true }, { "type": "box", "name": "statue", "size": [0.9, 2, 0.9], "position": [x, y, 0] }])).0;
        assert_eq!(plinth(1.44, 0.0), ["statue is 6.0 cm deep in plinth: move [0, 0.06, 0] clears it"]);
        assert_eq!(plinth(1.0, 0.65), ["statue is 10.0 cm deep in plinth: move [0.1, 0, 0] clears it"]);
    }

    /// Of several objects changed at once the answer says of each what it
    /// touches, by the names the tools take; of very many only what is wrong.
    #[test]
    fn what_each_of_several_touches() {
        let mut l = vec![json!({ "type": "plane", "name": "ground" }), json!({ "type": "box", "name": "table", "size": [1, 0.7, 1], "position": [0, 0.35, 0] })];
        l.extend([-0.2, 0.2].map(|x| json!({ "type": "sphere", "name": "apple", "radius": 0.04, "position": [x, 0.74, 0] })));
        let now = of(json!({ "objects": l }));
        let v = standing(&now, &[1, 2, 3], Duration::from_secs(20));
        assert_eq!(v, json!({ "touches": { "table": "ground, apple #2, apple #3", "apple #2": "table", "apple #3": "table" } }));
        l.extend((0..20).map(|i| json!({ "type": "box", "position": [3 * i + 5, 0.5, 0] })));
        assert_eq!(standing(&of(json!({ "objects": l })), &(1..24).collect::<Vec<_>>(), Duration::from_secs(20)), json!({}));
    }

    /// The picture: what no light reaches, what is burnt out, and what the
    /// camera does not see.
    #[test]
    fn what_the_picture_shows() {
        let now = of(json!({ "environment": { "sky": "off", "sun_level": 0, "ambient_level": 0 }, "objects": [
            { "type": "plane", "name": "ground" },
            { "type": "sphere", "name": "ball", "radius": 1, "position": [0, 1, 0] },
            { "type": "sphere", "name": "behind", "position": [0, 1, 20] }
        ] }));
        let cam = crate::camera::Camera::new(Vec3::new(0.0, 1.0, 6.0), 0.0, 0.0, 50.0);
        let v = answer(&now, &Ask { of: vec![], within: Duration::from_secs(20), cam });
        let (p, n) = (v["problems"].to_string(), v["notes"].to_string());
        assert!(p.contains("the picture is dark"), "{v}");
        assert!(n.contains("not seen from the camera: behind"), "{v}");
    }

    fn ends_somewhere(s: &Solids, i: usize) -> bool {
        s.bounds(i).is_some_and(|b| b.is_finite()) && !s.ground(i) && !s.water(i)
    }

    /// How many lines the check has for the scenes that come with ray, and
    /// how long it takes: to set what counts as wrong by.
    /// RAY_CHECK=folder or files: others.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure() {
        let from = std::env::var("RAY_CHECK").unwrap_or("saves".into());
        let mut files: Vec<_> = if std::path::Path::new(&from).is_dir() { std::fs::read_dir(&from).unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect() } else { from.split(',').map(Into::into).collect() };
        files.sort();
        for p in files {
            let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
            crate::scene::json::migrate(&mut v);
            let mut now = of(v);
            now.settings = crate::initial_settings(&now.scene, None).unwrap();
            let n = now.doc["objects"].as_array().map_or(0, Vec::len);
            let t = Instant::now();
            let mut solids = Solids::new(&now.scene, n);
            solids.until = Some(t + Duration::from_secs(20));
            let f = geometry(&solids, &now.doc, n, &[], t + Duration::from_secs(20));
            println!("== {}: {n} objects, {} lines, {} skipped, {:.2} s", p.display(), f.problems.len(), f.skipped, t.elapsed().as_secs_f32());
            for (w, l) in f.problems.iter().take(12) {
                println!("   {w:.2} {l}");
            }
            for l in &f.notes {
                println!("   note: {l}");
            }
            // (and each object put on what is below it, as an edit is allowed
            // to: what moves that stood right, and how long the window waits)
            let on = place::read(&json!({ "on": true }), &mut |_| Err(String::new())).unwrap();
            let (mut slow, mut about, mut moved) = ((0.0f32, 0), 0, Vec::new());
            for i in (0..n).filter(|&i| ends_somewhere(&solids, i)) {
                let mut s = Solids::new(&now.scene, n);
                let t = Instant::now();
                s.until = Some(t + Duration::from_millis(250));
                let whole = place::put(&mut s, i, &on, true, &|i| i.to_string());
                slow = if t.elapsed().as_secs_f32() > slow.0 { (t.elapsed().as_secs_f32(), i) } else { slow };
                about += (whole == Ok(false)) as usize;
                if whole == Ok(false) {
                    println!("   {} about: {:.3}, box from {:.3}", name_in(&now.doc, i), s.moved(i).y, solids.bounds(i).map_or(0.0, |b| b.min.y));
                } else if s.moved(i).y > 0.05 {
                    moved.push(format!("{} up {:.3}", name_in(&now.doc, i), s.moved(i).y));
                }
            }
            println!("   placed: {:.2} s at most ({}), {about} only about; {} went up over 5 cm: {}", slow.0, name_in(&now.doc, slow.1), moved.len(), moved.iter().take(8).cloned().collect::<Vec<_>>().join(", "));
            // (and the heights of each at 200 places, for which it waits too)
            let mut slow = (0.0f32, 0);
            for i in (0..n).filter(|&i| ends_somewhere(&solids, i)) {
                let b = solids.bounds(i).unwrap();
                let at: Vec<[f32; 2]> = (0..200).map(|k| [b.min.x + b.size().x * ((k % 20) as f32 + 0.5) / 20.0, b.min.z + b.size().z * ((k / 20) as f32 + 0.5) / 10.0]).collect();
                let (s, t) = (Solids::new(&now.scene, n), Instant::now());
                s.heights(i, &at);
                slow = if t.elapsed().as_secs_f32() > slow.0 { (t.elapsed().as_secs_f32(), i) } else { slow };
            }
            println!("   heights at 200 places: {:.2} s at most ({})", slow.0, name_in(&now.doc, slow.1));
            // (and its picture, from its own camera and views)
            let ask = Ask { of: vec![], within: Duration::from_secs(20), cam: crate::start_camera(&now.scene) };
            let t = Instant::now();
            let f = pictures(&now, &ask, n, t + ask.within);
            println!("   picture: {} lines, {:.2} s", f.problems.len(), t.elapsed().as_secs_f32());
            for l in f.problems.iter().map(|p| &p.1).chain(&f.notes) {
                println!("   picture: {l}");
            }
        }
    }

    /// What is in a thing is not what it floats above; and no distance is
    /// ever less than nothing.
    #[test]
    fn a_bookcase_is_not_above_its_books() {
        let case = json!({ "type": "union", "name": "bookcase", "position": [0, 0.03, 0], "children": [
            { "type": "box", "size": [0.8, 0.02, 0.3], "position": [0, 0.01, 0] }, { "type": "box", "size": [0.8, 0.02, 0.3], "position": [0, 0.6, 0] }, { "type": "box", "size": [0.8, 0.02, 0.3], "position": [0, 1.19, 0] },
            { "type": "box", "size": [0.02, 1.2, 0.3], "position": [0.39, 0.6, 0] }, { "type": "box", "size": [0.02, 1.2, 0.3], "position": [-0.39, 0.6, 0] } ] });
        for y in [0.7, 0.74, 0.755, 0.8, 0.9] {
            let (p, n) = stands(json!([
                { "type": "box", "name": "floor", "size": [5, 0.1, 4], "position": [0, -0.05, 0] },
                case,
                { "type": "box", "name": "book", "size": [0.1, 0.2, 0.15], "position": [0.1, y, 0] }
            ]));
            let all = [p, n].concat().join("\n");
            assert!(!all.contains("floats -") && !all.contains(" above book:") && !all.contains(" above book;"), "book at {y}: {all}");
            assert!(all.contains("bookcase") && all.contains("floats 3.0 cm above floor: move [0, -0.03, 0]"), "book at {y}: {all}");
        }
    }

    /// Of two with one name the advice says which, in words the tools take.
    #[test]
    fn advice_names_one_of_several() {
        let (p, _) = stands(json!([
            { "type": "box", "name": "floor", "size": [5, 0.1, 4], "position": [0, -0.05, 0] },
            { "type": "box", "name": "chair", "size": [0.4, 0.9, 0.4], "position": [-1, 0.45, 0] },
            { "type": "box", "name": "chair", "size": [0.4, 0.9, 0.4], "position": [1, 0.48, 0] }
        ]));
        assert_eq!(p, ["chair #2 floats 3.0 cm above floor: move [0, -0.03, 0] sets it down"]);
    }

    /// An edit's answer follows what touches what it changed, down to what
    /// all of it stands on: a table with its cup floats, whichever of them
    /// was changed, and one that stands has nothing said of it.
    #[test]
    fn an_edits_answer_follows_the_pile() {
        let of_ = |up: f64, tops: &[usize]| {
            standing(
                &of(json!({ "objects": [
                    { "type": "box", "name": "floor", "size": [5, 0.1, 4], "position": [0, -0.05, 0] },
                    { "type": "box", "name": "table", "size": [1.2, 0.7, 0.7], "position": [0, 0.35 + up, 0] },
                    { "type": "box", "name": "tray", "size": [0.4, 0.02, 0.3], "position": [0.2, 0.71 + up, 0.1] },
                    { "type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1, "position": [0.2, 0.77 + up, 0.1] }
                ] })),
                tops,
                Duration::from_secs(20),
            )
        };
        for tops in [&[1, 2, 3][..], &[1], &[3], &[2, 3]] {
            let v = of_(0.03, tops);
            assert!(v["problems"].to_string().contains("table (with ") && v["problems"].to_string().contains("floats 3.0 cm above floor: move [0, -0.03, 0]"), "{tops:?}: {v}");
            assert_eq!(v["problems"].as_array().map(Vec::len), Some(1), "{v}");
            assert!(of_(0.0, tops).get("problems").is_none(), "{tops:?}: {}", of_(0.0, tops));
        }
    }

    /// A check cut short says of how many objects it does not know all.
    #[test]
    fn what_was_cut_short_is_said() {
        let mut l = vec![json!({ "type": "plane", "name": "ground" })];
        // (stools two and two, in one another and a little above the ground)
        l.extend((0..400).map(|i| json!({ "type": "union", "smooth": 0.02, "position": [(i % 20) as f64 + (i / 20 % 2) as f64 * 0.3, 0.02, (i / 40) as f64], "children": [{ "type": "box", "size": [0.4, 0.04, 0.4], "position": [0, 0.43, 0] }, { "type": "cylinder", "radius": 0.1, "height": 0.42, "position": [0, 0.21, 0] }] })));
        let now = of(json!({ "objects": l }));
        let within = |t: Duration| {
            let mut s = Solids::new(&now.scene, l.len());
            let until = Instant::now() + t;
            s.until = Some(until);
            let f = geometry(&s, &now.doc, l.len(), &[], until);
            (f.problems.len(), f.skipped)
        };
        let whole = within(Duration::from_secs(60));
        assert!(whole.0 >= 200 && whole.1 == 0, "{whole:?}");
        let mut short = 0;
        for ms in [1, 3, 6, 12, 25, 50, 100, 200, 400] {
            let f = within(Duration::from_millis(ms));
            assert!(f.1 > 0 || f == whole, "in {ms} ms {f:?}, of {whole:?}");
            short += (f.1 > 0) as usize;
        }
        assert!(short > 0);
    }
}

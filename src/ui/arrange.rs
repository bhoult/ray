//! Several objects at once in the window: picking them (a click with Shift or
//! Ctrl, a box), what is done to them (several.rs works each edit out; here
//! it becomes a step of the document and the physics follows), lining them
//! up, and the panel that says what is selected.

use super::actions::{self, Act};
use super::doc::{Place, Selection};
use super::icons::{self, Icon};
use super::several::{self, Done};
use super::{App, Gesture, Hold, emitter, physics, style};
use crate::math::{Aabb, Vec3};
use crate::render::trace;
use crate::scene::{Scene, TerrainCache};
use crate::settings::Settings;
use crate::simd::{F8, M8, V8};
use eframe::egui;
use rayon::prelude::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Lining several up: a command of Edit > Arrange and of the palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    /// along this axis, the low sides (-1), the middles (0) or the high sides
    /// (1) to where the farthest of them is
    Up(usize, i32),
    /// along this axis, the same gap between each and the next
    Space(usize),
}

impl Line {
    /// How many must be selected for it.
    pub fn least(self) -> usize {
        if matches!(self, Line::Space(_)) { 3 } else { 2 }
    }

    pub fn why_not(self) -> &'static str {
        if self.least() == 3 { "Select three objects or more first (Shift + click adds one)." } else { "Select two objects or more first (Shift + click adds one)." }
    }
}

pub const LINES: [(Line, &str, &str); 12] = [
    (Line::Up(0, -1), "Left sides (x)", "Move them along x until their left sides are where the leftmost one's is."),
    (Line::Up(0, 0), "Middles in x", "Move them along x until their middles are level, halfway between the outermost sides."),
    (Line::Up(0, 1), "Right sides (x)", "Move them along x until their right sides are where the rightmost one's is."),
    (Line::Up(1, -1), "Undersides (y)", "Move them up or down until their undersides are as low as the lowest one's."),
    (Line::Up(1, 0), "Middles in y", "Move them up or down until their middles are at one height."),
    (Line::Up(1, 1), "Tops (y)", "Move them up or down until their tops are as high as the highest one's."),
    (Line::Up(2, -1), "Far sides (z)", "Move them along z until their far sides (toward -z, away from the start view of a new scene) are level."),
    (Line::Up(2, 0), "Middles in z", "Move them along z until their middles are level."),
    (Line::Up(2, 1), "Near sides (z)", "Move them along z until their near sides (toward +z) are level."),
    (Line::Space(0), "Space out in x", "Move those between the leftmost and the rightmost so that the gaps from each to the next are the same (three objects or more)."),
    (Line::Space(1), "Space out in y", "Move those between the lowest and the highest so that the gaps from each to the next are the same (three objects or more)."),
    (Line::Space(2), "Space out in z", "Move those between the farthest and the nearest so that the gaps from each to the next are the same (three objects or more)."),
];

/// The Repeat window: how many copies, and how far each is from the last.
#[derive(Clone, Copy)]
pub struct Repeat {
    copies: usize,
    by: [f64; 3],
}

/// Points of a surface looked at along each side of what is measured, before
/// the best of them is looked at more closely.
const GRID: usize = 25;

/// How far down something to stand on is looked for, metres.
const DOWN: f32 = 1000.0;

/// How far from each of `from` along `d` the surface is whose distance `dist`
/// gives (8 at a time; from inside it, back to where it ends): infinity where
/// there is none within `most`. Found to within `eps` (see `fine`).
fn hits(from: &[Vec3], d: Vec3, most: f32, eps: f32, dist: &mut dyn FnMut(V8) -> F8) -> Vec<f32> {
    let mut out = Vec::with_capacity(from.len());
    for eight in from.chunks(8) {
        let p = |i: usize| eight[i.min(eight.len() - 1)];
        let mut t = [0.0f32; 8];
        let mut done = [false; 8];
        let mut last = [f32::INFINITY; 8];
        for _ in 0..400 {
            let at: [Vec3; 8] = std::array::from_fn(|i| p(i) + d * t[i]);
            let h = dist(V8::new(F8::from_array(at.map(|p| p.x)), F8::from_array(at.map(|p| p.y)), F8::from_array(at.map(|p| p.z))));
            for i in 0..8 {
                let h = h.lane(i);
                if done[i] {
                    continue;
                }
                last[i] = h.abs();
                if !h.is_finite() || t[i] > most {
                    (t[i], done[i]) = (f32::INFINITY, true);
                } else if h.abs() < eps {
                    done[i] = true;
                } else {
                    t[i] += h * 0.9;
                }
            }
            if done.iter().all(|d| *d) {
                break;
            }
        }
        // (one still on its way: as good as there, or along a surface)
        out.extend((0..eight.len()).map(|i| if done[i] || last[i] < eps * 50.0 { t[i] } else { f32::INFINITY }));
    }
    out
}

/// How closely a surface of what is in `b` can be found: a hundred thousandth
/// of its size, and no closer than its numbers are told apart that far out.
fn fine(b: &Aabb) -> f32 {
    b.size().max_comp().max(1e-9) * 1e-5 + b.min.abs().max(b.max.abs()).max_comp() * 5e-7
}

/// The least of `f` over the rectangle from `lo` to `hi`: on a grid, then
/// closer and closer round the best of it. (The lowest point of a ball lies
/// between any grid's.)
fn least(lo: [f32; 2], hi: [f32; 2], f: &mut dyn FnMut(&[[f32; 2]]) -> Vec<f32>) -> f32 {
    let size = [hi[0] - lo[0], hi[1] - lo[1]];
    let mut best = (f32::INFINITY, [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5]);
    // (a hair inside the edge: along the edge itself a ray may miss)
    let within = |c: [f32; 2]| -> [f32; 2] { std::array::from_fn(|i| c[i].clamp(lo[i] + size[i] * 1e-4, hi[i] - size[i] * 1e-4)) };
    let mut look = |points: Vec<[f32; 2]>, best: &mut (f32, [f32; 2])| {
        for (v, p) in f(&points).into_iter().zip(points) {
            if v < best.0 {
                *best = (v, p);
            }
        }
    };
    let n = GRID - 1;
    let share = |k: usize| k as f32 / n as f32;
    look((0..GRID * GRID).map(|k| within([lo[0] + size[0] * share(k % GRID), lo[1] + size[1] * share(k / GRID)])).collect(), &mut best);
    let mut step = [size[0] / n as f32, size[1] / n as f32];
    for _ in 0..8 {
        if !best.0.is_finite() {
            break;
        }
        step = step.map(|s| s * 0.45);
        let c = best.1;
        look((0..25).map(|k| within([c[0] + step[0] * (k % 5) as f32 - step[0] * 2.0, c[1] + step[1] * (k / 5) as f32 - step[1] * 2.0])).collect(), &mut best);
    }
    best.0
}

/// Things standing where they do, compiled on their own to be measured: each
/// by its place among the selection's.
struct Measured {
    scene: Scene,
    places: Vec<Place>,
}

impl Measured {
    /// Those of `places` that can be moved.
    fn of(d: &Value, objects: &[Value], places: Vec<Place>) -> Option<Measured> {
        let nodes = several::on_their_own(objects, &places);
        if nodes.len() != places.len() {
            return None;
        }
        let nodes: Vec<Value> = nodes
            .into_iter()
            .map(|mut n| {
                // (hidden, it has its size all the same)
                if let Some(o) = n.as_object_mut() {
                    o.shift_remove("disabled");
                }
                n
            })
            .collect();
        let v = json!({ "materials": d.get("materials").cloned().unwrap_or_else(|| json!({})), "objects": nodes });
        Some(Measured { scene: Scene::from_value_least(&v, &mut TerrainCache::default()).ok()?, places })
    }

    /// The compiled objects of the `k`th.
    fn parts(&self, k: usize) -> Vec<usize> {
        (0..self.scene.objects.len()).filter(|&i| self.scene.objects[i].doc_index == k).collect()
    }

    /// The boxes the `k`th is within.
    fn bounds(&self, k: usize) -> Option<Aabb> {
        let clouds = self.scene.volumes.iter().filter(|v| v.doc_index == k).map(|v| v.aabb);
        self.parts(k).into_iter().map(|i| self.scene.objects[i].aabb).chain(clouds).reduce(|a, b| a.union(b)).filter(|b| b.is_finite() && !b.is_empty())
    }

    /// From where to where the `k`th reaches along `axis`. (Looked for: the
    /// box of a ball in something turned is that of a turned box's corners.)
    fn reach(&self, s: &Settings, k: usize, axis: usize) -> Option<(f32, f32)> {
        let b = self.bounds(k)?;
        let parts = self.parts(k);
        let (lo, hi) = (b.min.get(axis), b.max.get(axis));
        // (a cloud is its box)
        if self.scene.volumes.iter().any(|v| v.doc_index == k) {
            return Some((lo, hi));
        }
        let size = b.size().max_comp().max(1e-9);
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let end = |plus: bool| {
            let (start, way) = if plus { (hi + size * 0.01, -1.0) } else { (lo - size * 0.01, 1.0) };
            let t = crate::render::query(&self.scene, s, |ctx, regs| {
                let mut d = [0.0; 3];
                d[axis] = way;
                least([b.min.get(u), b.min.get(v)], [b.max.get(u), b.max.get(v)], &mut |points| {
                    let from: Vec<Vec3> = points
                        .iter()
                        .map(|p| {
                            let mut a = [0.0; 3];
                            (a[axis], a[u], a[v]) = (start, p[0], p[1]);
                            Vec3::from_array(a)
                        })
                        .collect();
                    hits(&from, Vec3::from_array(d), hi - lo + size * 0.03, fine(&b), &mut |p| parts_dist(ctx, regs, &parts, p))
                })
            });
            // (nothing met: its box)
            if t.is_finite() { start + way * t } else if plus { hi } else { lo }
        };
        Some((end(false), end(true)))
    }
}

/// The distance at `p` to the nearest of the compiled objects `parts`, as far
/// as a ray may safely step.
fn parts_dist(ctx: &crate::render::Ctx, regs: &mut crate::render::vm::Regs, parts: &[usize], p: V8) -> F8 {
    parts.iter().fold(F8::splat(1e6), |best, &i| {
        let d = trace::object_dist(ctx, regs, i, p, p - V8::splat(ctx.anchor), best, M8::from_bits(0), false);
        best.min(d * ctx.scene.objects[i].step.clamp(0.05, 1.0))
    })
}

/// How far down the `k`th of `m`, whose underside is at `lo`, can go before it
/// meets what `dist` gives the distance to: less than nothing where it is sunk
/// in it. Infinity: there is nothing below it.
fn gap(m: &Measured, k: usize, s: &Settings, lo: f32, dist: &mut dyn FnMut(V8) -> F8) -> f32 {
    let Some(b) = m.bounds(k) else { return f32::INFINITY };
    let parts = m.parts(k);
    let size = b.size().max_comp().max(1e-9);
    let (under, middle, eps) = (lo - size * 0.01, (lo + b.max.y) * 0.5, fine(&b));
    crate::render::query(&m.scene, s, |ctx, regs| {
        least([b.min.x, b.min.z], [b.max.x, b.max.z], &mut |points| {
            let mut out = vec![f32::INFINITY; points.len()];
            let from: Vec<Vec3> = points.iter().map(|p| Vec3::new(p[0], under, p[1])).collect();
            // (a cloud's underside is its box's)
            let up = if parts.is_empty() { vec![lo - under; points.len()] } else { hits(&from, Vec3::Y, b.max.y - under + size * 0.02, eps, &mut |p| parts_dist(ctx, regs, &parts, p)) };
            // (what is below is looked for only where there is an underside)
            let there: Vec<usize> = (0..points.len()).filter(|&i| up[i].is_finite()).collect();
            let from: Vec<Vec3> = there.iter().map(|&i| Vec3::new(points[i][0], middle, points[i][1])).collect();
            for (i, down) in there.into_iter().zip(hits(&from, -Vec3::Y, DOWN, eps, dist)) {
                out[i] = (under + up[i]) - (middle - down);
            }
            out
        })
    })
}

/// How far down each of `m` goes to stand on what is below it in `scene`
/// (whose objects `own` are the selection's, and count for nothing), or on one
/// of the others set down before it: less than nothing, up, for what is sunk
/// in the ground. None: there is nothing below it.
fn settle(m: &Measured, scene: &Scene, own: &[u32], s: &Settings) -> Vec<Option<f32>> {
    let found: Vec<Option<(f32, f32)>> = (0..m.places.len())
        .into_par_iter()
        .map(|k| {
            let lo = m.reach(s, k, 1)?.0;
            Some((lo, crate::render::query(scene, s, |ctx, regs| gap(m, k, s, lo, &mut |p| trace::dist_query(ctx, regs, p, 4.0, M8::from_bits(0), own).0))))
        })
        .collect();
    // the lowest first: what stands on it comes down onto it
    let mut order: Vec<(usize, f32, f32, Aabb)> = found.into_iter().enumerate().filter_map(|(k, f)| f.and_then(|(lo, gap)| Some((k, lo, gap, m.bounds(k)?)))).collect();
    order.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut out: Vec<Option<f32>> = vec![None; m.places.len()];
    for (n, &(k, lo, mut by, b)) in order.iter().enumerate() {
        for &(j, _, _, below) in &order[..n] {
            // (one of them below it, by where that is now)
            if b.min.x < below.max.x && below.min.x < b.max.x && b.min.z < below.max.z && below.min.z < b.max.z {
                let parts = m.parts(j);
                let down = V8::splat(Vec3::Y * out[j].unwrap_or(0.0));
                by = by.min(crate::render::query(&m.scene, s, |ctx, regs| gap(m, k, s, lo, &mut |p| parts_dist(ctx, regs, &parts, p + down))));
            }
        }
        out[k] = by.is_finite().then_some(by);
    }
    out
}

impl App {
    /// The document's list of objects has changed: `from` says where each of
    /// before is now. What goes by an object's place in the list goes on with
    /// the object: what is falling, what was placed by hand, what is shown
    /// alone. A handle being dragged is let go.
    pub(super) fn relisted(&mut self, from: &[Option<usize>]) {
        self.let_go();
        let to = |top: usize| if top >= emitter::BASE { Some(top) } else { from.get(top).copied().flatten() };
        self.world.bodies.retain_mut(|b| match to(b.top) {
            Some(t) => {
                b.top = t;
                true
            }
            None => false,
        });
        self.placed = (self.placed.0.iter().filter_map(|&t| to(t)).collect(), self.doc.objects().len());
        self.wake = self.wake.and_then(to);
        self.isolate = self.isolate.take().and_then(|(tops, _)| {
            let tops: Vec<usize> = tops.into_iter().filter_map(to).collect();
            (!tops.is_empty()).then_some((tops, self.doc.objects().len()))
        });
        if let Some(Gesture::Carry { top, .. }) = &mut self.gesture {
            match to(*top) {
                Some(t) => *top = t,
                None => self.gesture = None,
            }
        }
        self.forget_walker();
    }

    /// Makes an edit of several the document's, as one step; unless something
    /// that did would no longer compile with it: then it says what, and
    /// nothing is changed.
    fn carry_out(&mut self, done: Done) -> bool {
        let mut v = self.doc.v.clone();
        let Some(o) = v.as_object_mut() else { return false };
        // (what is falling and is changed by it falls on as it is then)
        let moving = |top: usize| -> Option<usize> {
            let to = (*done.from.get(top)?)?;
            (done.objects.get(to) != self.doc.objects().get(top)).then_some(to)
        };
        let changed: Vec<usize> = self.world.bodies.iter().filter_map(|b| moving(b.top)).collect();
        o.insert("objects".into(), Value::Array(done.objects));
        let compile = self.compiler();
        // (how much is wrong with the scene as it is: it may be edited out of it)
        let wrong = |app: &mut App| compile(&app.doc.v, &mut app.cache).map_or(usize::MAX, |s| s.problems.len());
        let scene = match compile(&v, &mut self.cache) {
            Ok(s) => {
                if !s.problems.is_empty() && s.problems.len() > wrong(self) {
                    let p = s.problems.iter().find(|p| !self.scene.problems.contains(p)).unwrap_or(&s.problems[0]).clone();
                    self.say(format!("not done ({}): {p}", done.name));
                    return false;
                }
                Some(s)
            }
            Err(e) => {
                if wrong(self) != usize::MAX {
                    self.say(format!("not done ({}): {e}", done.name));
                    return false;
                }
                None
            }
        };
        let before = std::mem::replace(&mut self.sel, done.sel);
        self.doc.put(done.name, v, &before, &self.sel);
        self.relisted(&done.from);
        // (the check's compile is the scene's, unless emitters' copies join
        // the document's objects)
        match scene.filter(|_| self.emitters.particles.is_empty()) {
            Some(s) => {
                self.adopt(s);
                (self.compiled, self.compiled_emit) = (self.doc.version, self.emitters.version);
                self.isolate_scene();
            }
            None => self.compile(),
        }
        for top in changed {
            self.refresh_body(top);
        }
        true
    }

    /// `carry_out`, and says what was done, and to how many it was not.
    fn carry_out_and_say(&mut self, done: Option<Done>, nothing: &str, why_left: &str) -> bool {
        let Some(done) = done else {
            self.say(nothing);
            return false;
        };
        let left = if done.left > 0 { format!("; {} stayed: {why_left}", done.left) } else { String::new() };
        let what = format!("{}{left}", done.name);
        let did = self.carry_out(done);
        if did {
            self.say(what);
        }
        did
    }

    pub(super) fn delete_several(&mut self) -> bool {
        let done = several::delete(self.doc.objects(), &self.sel.places());
        let only = "the last part of a thing goes only with it";
        self.carry_out_and_say(done, &format!("nothing deleted: {only}"), only)
    }

    pub(super) fn duplicate_several(&mut self) {
        let done = several::duplicate(self.doc.objects(), &self.sel.places(), [0.6, 0.0, 0.6]);
        let why = "what an emitter sends out has no copies beside it";
        self.carry_out_and_say(done, &format!("nothing to copy: {why}"), why);
    }

    /// What is selected as the clipboard has it: a list of objects, each
    /// where it is seen.
    pub(super) fn several_text(&self) -> String {
        let mut nodes = several::on_their_own(self.doc.objects(), &self.sel.places());
        let v = if nodes.len() == 1 { nodes.remove(0) } else { Value::Array(nodes) };
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    /// Copies what is selected to the clipboard; `cut`: and takes it out of
    /// the scene.
    pub(super) fn copy_several(&mut self, cut: bool) {
        let name = several::said(self.doc.objects(), &self.sel.places());
        self.ctx.copy_text(self.several_text());
        if !cut {
            self.say(format!("copied {name} (Ctrl+V adds them, here or in another scene)"));
        } else if self.delete_several() {
            self.say(format!("cut {name} (Ctrl+V puts them back, here or in another scene)"));
        }
    }

    pub(super) fn group(&mut self) {
        match several::group(self.doc.objects(), &self.sel.places()) {
            Ok(done) => _ = self.carry_out_and_say(Some(done), "", ""),
            Err(why) => self.say(format!("not grouped: {why}")),
        }
    }

    pub(super) fn take_apart(&mut self) {
        let done = several::ungroup(self.doc.objects(), &self.sel.places());
        self.carry_out_and_say(done, "no group is selected", "no groups");
    }

    pub(super) fn hide_selected(&mut self) {
        let done = several::hide(self.doc.objects(), &self.sel);
        self.carry_out_and_say(done, "what an emitter sends out shows and hides with the emitter", "");
    }

    pub(super) fn lock_selected(&mut self) {
        let done = several::lock(self.doc.objects(), &self.sel);
        self.carry_out_and_say(done, "the ground is always fixed in place", "");
    }

    /// Gives what is selected (several) `material`.
    pub(super) fn give_several(&mut self, material: &Value) {
        let done = several::material(self.doc.objects(), &self.sel, Some(material));
        self.carry_out_and_say(done, "nothing is selected", "");
    }

    /// Sets the objects selected falling, as Drop all does every one.
    pub(super) fn drop_selected(&mut self) {
        let tops: std::collections::BTreeSet<usize> = self.sel.places().into_iter().map(|p| p.0).collect();
        let places: Vec<Place> = tops.iter().map(|&t| (t, vec![])).collect();
        let what = several::said(self.doc.objects(), &places);
        self.compile();
        let falling = |app: &App, top: usize| app.world.find(top).is_some();
        let bodies: Vec<physics::Body> = tops.iter().filter(|&&t| !falling(self, t)).filter_map(|&t| Self::body_for(&self.doc, &self.scene, self.object_of(t)?)).collect();
        let fall = tops.iter().filter(|&&t| falling(self, t)).count() + bodies.len();
        if bodies.is_empty() {
            return self.say(if fall > 0 { "falling already" } else { "nothing here can fall: it is locked, hidden or the ground" });
        }
        // (held still, nothing would fall)
        self.pause(false);
        self.doc.step_of(format!("drop {what}"), &self.sel);
        for b in bodies {
            self.placed.0.remove(&b.top);
            self.world.bodies.push(b);
        }
        let left = tops.len() - fall;
        let left = if left > 0 { format!("; {left} stayed: locked, hidden or the ground") } else { String::new() };
        self.say(format!("drop {what}{left}"));
    }

    // --- picking

    /// What is under `pos` in the view, selected too, or no longer.
    pub(super) fn select_more_at(&mut self, pos: egui::Pos2) {
        // (a click that missed does not undo the picking so far)
        let Some((place, at)) = self.node_at(pos) else { return };
        self.sel = several::gathered(self.doc.objects(), &self.sel, place.clone());
        self.clicked = Some((place, at));
        self.say_selected();
    }

    /// How many are selected, when it is more than one.
    pub(super) fn say_selected(&mut self) {
        if self.sel.several() {
            self.say(format!("{} selected (Shift + click adds one or takes it away)", several::said(self.doc.objects(), &self.sel.places())));
        }
    }

    /// Selects too the objects whose middle is in the box `r` of the view and
    /// of which something can be seen there. Not the ground, nor what has no
    /// end.
    pub(super) fn select_box(&mut self, r: egui::Rect) {
        let r = r.intersect(self.view_rect);
        let n = self.doc.objects().len();
        let ground = |top: usize| matches!(self.doc.objects()[top].get("type").and_then(Value::as_str), Some("plane" | "terrain" | "water"));
        let scene = self.seen();
        let mut middles: HashMap<usize, Aabb> = HashMap::new();
        let boxes = scene.objects.iter().map(|o| (o.doc_index, o.aabb)).chain(scene.volumes.iter().map(|v| (v.doc_index, v.aabb)));
        for (top, b) in boxes.filter(|(top, _)| *top < n) {
            middles.entry(top).and_modify(|a| *a = a.union(b)).or_insert(b);
        }
        let inside: Vec<(usize, egui::Pos2)> = middles.into_iter().filter(|(top, b)| b.is_finite() && !ground(*top)).filter_map(|(top, b)| Some((top, self.to_screen(b.center())?))).filter(|(_, p)| r.contains(*p)).collect();
        // rays all over the box, one a dozen points or so, and one at the
        // middle of each (for what is smaller than that)
        let (nx, ny) = (((r.width() / 12.0) as usize).clamp(4, 48), ((r.height() / 12.0) as usize).clamp(4, 32));
        let grid = (0..nx * ny).map(|k| egui::pos2(r.left() + r.width() * ((k % nx) as f32 + 0.5) / nx as f32, r.top() + r.height() * ((k / nx) as f32 + 0.5) / ny as f32));
        let points: Vec<egui::Pos2> = if inside.is_empty() { Vec::new() } else { grid.chain(inside.iter().map(|i| i.1)).collect() };
        let (cam, _) = self.view_ray(r.center());
        let settings = &self.settings;
        let rays: Vec<Vec3> = points.iter().map(|p| self.view_ray(*p).1).collect();
        let seen: HashSet<usize> = rays
            .into_par_iter()
            .filter_map(|d| {
                let solid = crate::render::pick_ray(scene, &cam, settings, cam.pos, d).map(|p| (p.t, scene.objects[p.object as usize].doc_index));
                let cloud = crate::render::volume::pick(scene, cam.pos, d);
                match (solid, cloud) {
                    (Some(a), Some(b)) => Some(if a.0 < b.0 { a.1 } else { b.1 }),
                    (a, b) => a.or(b).map(|h| h.1),
                }
            })
            .collect();
        let mut found: Vec<Place> = inside.into_iter().map(|i| i.0).filter(|t| seen.contains(t)).map(|t| (t, vec![])).collect();
        found.sort();
        if found.is_empty() {
            return self.say("nothing in the box: it takes the objects whose middle is in it");
        }
        // (a part selected before counts as its object, as with a click)
        let objects = self.doc.objects();
        let before = self.sel.places().into_iter().map(|p| several::whole(objects, &p));
        self.sel = Selection::of(before.chain(found).collect());
        self.say_selected();
    }

    /// The box being drawn round what is to be selected.
    pub(super) fn draw_box(&self, ui: &egui::Ui) {
        let Some(Gesture::Box(from)) = self.gesture else { return };
        let to = ui.ctx().input(|i| i.pointer.latest_pos()).unwrap_or(from);
        let r = egui::Rect::from_two_pos(from, to).intersect(self.view_rect);
        let c = style::ACCENT;
        ui.painter_at(self.view_rect).rect(r, 0.0, c.gamma_multiply(0.12), egui::Stroke::new(1.0, c), egui::StrokeKind::Inside);
    }

    /// The compiled objects of each node selected among those of `scene`,
    /// first and one past the last, when there are several: each has an
    /// outline of its own.
    pub(super) fn each_selected(&self, scene: &Scene) -> Option<Arc<[(u32, u32)]>> {
        let Selection::Several(places) = &self.sel else { return None };
        let mut by_top: HashMap<usize, Vec<(usize, &[usize])>> = HashMap::new();
        for (k, (top, sub)) in places.iter().enumerate() {
            by_top.entry(*top).or_default().push((k, sub));
        }
        let mut ranges = vec![(u32::MAX, 0); places.len()];
        for (i, o) in scene.objects.iter().enumerate() {
            for (k, sub) in by_top.get(&o.doc_index).into_iter().flatten() {
                // (one path leads on from the other)
                if o.path.iter().zip(*sub).all(|(x, y)| x == y) {
                    let r = &mut ranges[*k];
                    *r = (r.0.min(i as u32), i as u32 + 1);
                }
            }
        }
        ranges.retain(|r| r.0 < r.1);
        // (the larger first: a part selected beside what it is in has its own)
        ranges.sort_unstable_by_key(|r| (u32::MAX - (r.1 - r.0), r.0));
        ranges.dedup();
        Some(ranges.into())
    }

    /// The box round what is selected, as compiled (several: round those that
    /// have an end).
    pub(super) fn selected_bounds(&self) -> Option<Aabb> {
        let of = |(top, sub): &Place| {
            let objects = self.scene.objects.iter().filter(|o| o.doc_index == *top && o.path.iter().zip(sub).all(|(x, y)| x == y)).map(|o| o.aabb);
            let clouds = self.scene.volumes.iter().filter(|v| v.doc_index == *top).map(|v| v.aabb);
            objects.chain(clouds).reduce(|a, b| a.union(b))
        };
        let several = self.sel.several();
        self.sel.places().iter().filter_map(of).filter(|b| !several || b.is_finite()).reduce(|a, b| a.union(b))
    }

    /// What the handles have done to several since they were grabbed.
    pub(super) fn readout(&self) -> Option<String> {
        let (Hold::Several(was), _) = self.hold.as_ref()? else { return None };
        let now = several::Grip::of(self.doc.objects(), &was.places(), self.near())?;
        let (d, angle, f) = now.since(was)?;
        let name = several::said(self.doc.objects(), &was.places());
        Some(match self.gesture? {
            Gesture::Turn { .. } => format!("{name}   turned {angle:.1}°"),
            Gesture::Size { .. } => format!("{name}   × {f:.3}"),
            _ => format!("{name}   x {:+.2}   y {:+.2}   z {:+.2}", d.x, d.y, d.z),
        })
    }

    /// Why there are no handles, where their tools would be.
    pub(super) fn tool_note(&self, ui: &egui::Ui, why: &str) {
        let at = self.view_rect.left_top() + egui::vec2(10.0, 10.0);
        egui::Area::new(egui::Id::new("no handles")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            style::floating(ui).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
                ui.set_max_width((self.view_rect.width() - 40.0).clamp(120.0, 460.0));
                style::note(ui, why);
            });
        });
    }

    // --- lining up

    /// The whole objects selected that can be moved, compiled on their own.
    fn measured(&self, places: Vec<Place>) -> Option<Measured> {
        Measured::of(&self.doc.v, self.doc.objects(), places)
    }

    /// Whether the node at `at` is held in place.
    fn held(&self, at: &Place) -> bool {
        self.doc.node(at.0, &at.1).and_then(|n| n.get("locked")).and_then(Value::as_bool) == Some(true)
    }

    /// What `line` works on: what is selected and has handles, each once.
    pub(super) fn in_line(&self) -> Vec<Place> {
        let one = || several::Grip::of(self.doc.objects(), &self.sel.places(), None).map(std::rc::Rc::new);
        self.grip().or_else(one).map(|g| g.places()).unwrap_or_default()
    }

    pub(super) fn line_up(&mut self, line: Line) {
        let places = self.in_line();
        let (Line::Up(axis, _) | Line::Space(axis)) = line;
        if places.len() < line.least() {
            return self.say(line.why_not());
        }
        let Some(m) = self.measured(places) else { return self.say("these cannot be measured") };
        let spans: Vec<Option<(f32, f32)>> = (0..m.places.len()).into_par_iter().map(|k| m.reach(&self.settings, k, axis)).collect();
        let (places, spans): (Vec<Place>, Vec<(f64, f64)>) = m.places.into_iter().zip(spans).filter_map(|(p, s)| s.map(|s| (p, (s.0 as f64, s.1 as f64)))).unzip();
        let by = match line {
            Line::Up(_, side) => several::line_up(&spans, side),
            Line::Space(_) => several::space_out(&spans),
        };
        let mut left = 0;
        let mut moves = Vec::new();
        for (p, by) in places.iter().zip(by) {
            let mut d = [0.0; 3];
            // (to a hundredth of a millimetre: what is in line already stays)
            d[axis] = (by * 1e5).round() / 1e5;
            if d[axis] == 0.0 {
                continue;
            }
            // (what is locked is measured with the rest, and stays)
            if self.held(p) { left += 1 } else { moves.push((p.clone(), d)) }
        }
        let name = format!("{} {}", if matches!(line, Line::Up(..)) { "line up" } else { "space out" }, several::said(self.doc.objects(), &places));
        self.put_there(&moves, name, left, "in line already");
    }

    /// Moves each of `moves` as one step, and leaves it where it is put.
    fn put_there(&mut self, moves: &[(Place, [f64; 3])], name: String, left: usize, nothing: &str) {
        let mut done = several::moved(self.doc.objects(), &self.sel, moves, name);
        if let Some(d) = &mut done {
            d.left = left;
        }
        let nothing = if left > 0 { "it is locked (Ctrl+L unlocks it)" } else { nothing };
        if self.carry_out_and_say(done, nothing, "locked") {
            let tops: HashSet<usize> = moves.iter().map(|m| m.0.0).collect();
            self.world.bodies.retain(|b| !tops.contains(&b.top));
            self.placed.0.extend(tops);
        }
    }

    /// Edit > Arrange > Set down: each object selected straight down (or up, out of
    /// what it is sunk in) until it touches what is below it, as it stands:
    /// no falling over.
    pub(super) fn set_down(&mut self) {
        // (measured against the scene as it is now)
        self.compile();
        let objects = self.doc.objects();
        let whole = several::roots(self.sel.places().iter().map(|p| several::whole(objects, p)).filter(|p| several::movable(objects, p)).collect());
        if whole.is_empty() {
            return self.say("the ground is what things are set down on");
        }
        // (what is locked stays, and is something to stand on)
        let (still, whole): (Vec<Place>, Vec<Place>) = whole.into_iter().partition(|p| self.held(p));
        let Some(m) = self.measured(whole) else { return self.say("these cannot be measured") };
        // what they are now, and the emitters' copies in flight, is nothing
        // to stand on
        let own: Vec<u32> = (0..self.scene.objects.len())
            .filter(|&i| {
                let o = &self.scene.objects[i];
                o.doc_index >= emitter::BASE || m.places.iter().any(|(top, sub)| *top == o.doc_index && o.path.starts_with(sub))
            })
            .map(|i| i as u32)
            .collect();
        let gaps = settle(&m, &self.scene, &own, &self.settings);
        let moves: Vec<(Place, [f64; 3])> = m.places.iter().zip(&gaps).filter_map(|(p, g)| Some((p.clone(), [0.0, -(*g)? as f64, 0.0]))).filter(|m| m.1[1].abs() > 2e-5).collect();
        let name = format!("set down {}", several::said(self.doc.objects(), &m.places));
        let nothing = if gaps.iter().all(Option::is_none) { "there is nothing below to set it down on" } else { "it stands on something already" };
        self.put_there(&moves, name, still.len(), nothing);
    }

    /// The Repeat window as it opens: a few copies side by side along x.
    pub(super) fn repeat_of(&self) -> Repeat {
        let m = self.measured(self.in_line());
        let b = m.and_then(|m| (0..m.places.len()).filter_map(|k| m.bounds(k)).reduce(|a, b| a.union(b)));
        // (as wide as they are, to the next 10 cm and one more)
        let wide = b.map_or(1.0, |b| ((b.size().x as f64 * 10.0).ceil() + 1.0) / 10.0);
        Repeat { copies: 4, by: [wide, 0.0, 0.0] }
    }

    pub(super) fn repeat_window(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.repeat else { return };
        if self.sel == Selection::None {
            self.repeat = None;
            return;
        }
        let what = several::said(self.doc.objects(), &self.sel.places());
        let (mut open, mut go) = (true, false);
        egui::Window::new("Repeat").open(&mut open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(320.0);
            style::note(ui, format!("Copies of {what} in a row, each further than the last by the offset. They are objects of their own. (For endless ones that stay alike: Wrap in > repeat.)"));
            ui.add_space(4.0);
            style::props(ui, "repeat", |ui| {
                style::row(ui, "copies", "How many are added.", |ui| ui.add(egui::DragValue::new(&mut r.copies).range(1..=several::MOST_COPIES).speed(0.1)));
                style::row(ui, "offset", "How far each copy is from the one before, in metres along x, y and z.", |ui| {
                    ui.horizontal(|ui| {
                        for (v, name) in r.by.iter_mut().zip(["x ", "y ", "z "]) {
                            ui.add(egui::DragValue::new(v).speed(0.05).max_decimals(3).prefix(name));
                        }
                    });
                });
            });
            ui.add_space(4.0);
            let b = style::primary(ui, "Repeat");
            super::script::mark(ctx, "make the row", b.rect);
            go = b.clicked();
        });
        self.repeat = open.then_some(r);
        if go {
            let done = several::repeat(self.doc.objects(), &self.sel.places(), r.copies, r.by);
            if self.carry_out_and_say(done, "nothing here can stand beside a copy of itself", "what an emitter sends out") {
                self.repeat = None;
            }
        }
    }

    pub(super) fn line_up_menu(&mut self, ui: &mut egui::Ui) {
        let n = self.in_line().len();
        for (line, name, tip) in LINES {
            if matches!(line, Line::Up(1 | 2, -1) | Line::Space(0)) {
                ui.separator();
            }
            let r = ui.add_enabled(n >= line.least(), egui::Button::new(name)).on_hover_text(tip).on_disabled_hover_text(line.why_not());
            super::script::mark(ui.ctx(), name, r.rect);
            if r.clicked() {
                self.line_up(line);
                ui.close();
            }
        }
    }

    // --- the panel

    /// What the scene panel says of several: what they are, each with a way
    /// out of the selection, and what can be done to them together.
    pub(super) fn several_inspector(&mut self, ui: &mut egui::Ui) {
        let places = self.sel.places();
        let objects = self.doc.objects();
        let label = |at: &Place| {
            let n = self.doc.node(at.0, &at.1);
            let text = |k: &str| n.and_then(|n| n.get(k)).and_then(Value::as_str).unwrap_or("");
            let (name, ty) = (text("name"), text("type"));
            let of = at.1.split_last().and_then(|(_, up)| self.doc.node(at.0, up)).map(|w| format!("in {}", super::history::name_of(w)));
            let kind = [if name.is_empty() { "" } else { ty }, of.as_deref().unwrap_or("")].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
            (if name.is_empty() { ty } else { name }.to_string(), kind)
        };
        let title = several::said(objects, &places);
        let rows: Vec<(String, String)> = places.iter().rev().take(ROWS).map(label).collect();
        style::title(ui, &title, |ui| {
            ui.label(egui::RichText::new("selected").color(ui.visuals().weak_text_color()));
        });
        ui.add_space(2.0);
        let mut act = None;
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for a in [Act::Duplicate, Act::Delete, Act::Frame, Act::Group, Act::TakeApart, Act::Hide, Act::Lock, Act::Drop, Act::Library] {
                if a == Act::TakeApart && !self.can(a) {
                    continue;
                }
                let name = match a {
                    Act::Library => "Material…".to_string(),
                    _ => self.act_name(a).trim_end_matches(" selection").to_string(),
                };
                let keys = actions::keys_text(ui.ctx(), actions::get(a));
                let r = ui.button(&name).on_hover_text(format!("{}{}", actions::get(a).tip, if keys.is_empty() { String::new() } else { format!(" ({keys})") }));
                super::script::mark(ui.ctx(), &format!("{name} them"), r.rect);
                if r.clicked() {
                    act = Some(a);
                }
            }
        });
        ui.add_space(6.0);
        // the last picked first
        let mut to = None;
        for (at, (name, kind)) in places.iter().rev().zip(&rows) {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width() - 4.0, 22.0), egui::Sense::click());
            style::row_fill(ui, rect, false, resp.contains_pointer());
            style::row_text(ui, rect.with_min_x(rect.left() + 6.0).with_max_x(rect.right() - 26.0), name, kind, false, false);
            let out = egui::Rect::from_center_size(egui::pos2(rect.right() - 12.0, rect.center().y), egui::Vec2::splat(18.0));
            let x = ui.interact(out, resp.id.with("out"), egui::Sense::click());
            icons::paint(ui.painter(), out.shrink(4.0), Icon::Close, egui::Color32::from_gray(if x.hovered() { 0xf0 } else { 0x9a }));
            if x.on_hover_text("Take it out of the selection.").clicked() {
                to = Some(self.sel.toggled(at.clone()));
            } else if resp.on_hover_text("Select this one alone.").clicked() {
                to = Some(Selection::of(vec![at.clone()]));
            }
        }
        if places.len() > ROWS {
            style::note(ui, format!("and {} more", places.len() - ROWS));
        }
        ui.add_space(4.0);
        style::note(ui, "Shift + click in the view or in the list adds one or takes it away; Esc selects nothing.");
        if let Some(a) = act {
            self.run_act(a);
        }
        if let Some(sel) = to {
            self.sel = sel;
        }
    }
}

/// The panel lists this many of what is selected.
const ROWS: usize = 8;

/// The rows of the object list from the one picked last to `to`, for a click
/// that takes all between (Ctrl + Shift): `rows` as they show, without what
/// stands under another of them.
pub fn between(rows: &[Place], from: Option<&Place>, to: &Place) -> Vec<Place> {
    let at = |p: &Place| rows.iter().position(|r| r == p);
    let Some(b) = at(to) else { return vec![to.clone()] };
    let a = from.and_then(at).unwrap_or(b);
    several::roots(rows[a.min(b)..=a.max(b)].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(objects: Value) -> Measured {
        let v = json!({ "objects": objects });
        let o = v["objects"].as_array().unwrap();
        Measured::of(&v, o, (0..o.len()).map(|i| (i, vec![])).collect()).unwrap()
    }

    /// How far a turned shape reaches is how far it does, not its turned box.
    #[test]
    fn things_are_measured_as_they_are() {
        let s = Settings::default();
        let near = |a: Option<(f32, f32)>, b: (f32, f32)| {
            let a = a.unwrap();
            assert!((a.0 - b.0).abs() < 2e-4 && (a.1 - b.1).abs() < 2e-4, "{a:?}, not {b:?}");
        };
        let m = measured(json!([
            { "type": "sphere", "radius": 0.5, "position": [3, 1, 0], "rotation": [30, 45, 10] },
            { "type": "box", "size": [2, 1, 1], "position": [0, 1, 0], "rotation": [0, 0, 30] },
            { "type": "group", "rotation": [0, 0, 45], "children": [{ "type": "union", "children": [{ "type": "sphere", "radius": 1 }, { "type": "sphere", "radius": 0.5, "position": [2, 0, 0] }] }] },
            { "type": "cylinder", "radius": 0.5, "height": 2, "rotation": [0, 0, 90], "position": [0, 5, 0] },
            { "type": "cloud", "position": [0, 40, 0] },
        ]));
        for axis in 0..3 {
            let c = [3.0, 1.0, 0.0][axis];
            near(m.reach(&s, 0, axis), (c - 0.5, c + 0.5));
        }
        let h = 30f32.to_radians().sin() + 0.5 * 30f32.to_radians().cos();
        near(m.reach(&s, 1, 1), (1.0 - h, 1.0 + h));
        let d = 2.0 / 2f32.sqrt();
        near(m.reach(&s, 2, 0), (-1.0, d + 0.5));
        near(m.reach(&s, 3, 0), (-1.0, 1.0));
        near(m.reach(&s, 3, 1), (4.5, 5.5));
        assert!(m.reach(&s, 4, 1).is_some_and(|r| r.0 > 30.0 && r.1 < 60.0));
    }

    /// Set down: onto the ground, onto a table, onto one another in the order
    /// they stand, and up out of the ground.
    #[test]
    fn things_are_set_down_on_what_is_below() {
        let s = Settings::default();
        let below = json!([{ "type": "plane" }, { "type": "box", "size": [2, 0.2, 2], "position": [10, 1, 0] }, { "type": "sphere", "radius": 1, "position": [20, 1, 0] }]);
        let things = json!([
            { "type": "box", "position": [0, 3, 0] },
            { "type": "sphere", "radius": 0.25, "position": [10, 4, 0.3] },
            { "type": "box", "position": [0, 0.2, 5] },
            { "type": "box", "position": [0, 7, 0.2] },
            { "type": "sphere", "radius": 0.5, "position": [20, 6, 0] },
            { "type": "box", "position": [0, 9, 0] },
            { "type": "box", "position": [0, -3, 9] },
        ]);
        let scene = Scene::from_value(&json!({ "objects": below }), &mut TerrainCache::default()).unwrap();
        let got = settle(&measured(things), &scene, &[], &s);
        let want = [Some(2.5), Some(2.65), Some(-0.3), Some(5.5), Some(3.5), Some(6.5), Some(-3.5)];
        for (g, w) in got.iter().zip(want) {
            assert!(g.is_some() == w.is_some() && (g.unwrap_or(0.0) - w.unwrap_or(0.0)).abs() < 1e-3, "{got:?}, not {want:?}");
        }
        // nothing below: nowhere to go
        let empty = Scene::from_value(&json!({ "objects": [{ "type": "sphere", "position": [50, 0, 0] }] }), &mut TerrainCache::default()).unwrap();
        assert_eq!(settle(&measured(json!([{ "type": "box" }])), &empty, &[], &s), [None]);
    }

    #[test]
    fn all_between_two_rows() {
        let rows: Vec<Place> = vec![(0, vec![]), (1, vec![]), (1, vec![0]), (1, vec![1]), (2, vec![])];
        assert_eq!(between(&rows, Some(&(0, vec![])), &(2, vec![])), [(0, vec![]), (1, vec![]), (2, vec![])]);
        assert_eq!(between(&rows, Some(&(1, vec![1])), &(1, vec![0])), [(1, vec![0]), (1, vec![1])]);
        // (from nothing, or from a row that does not show: the one clicked)
        assert_eq!(between(&rows, None, &(1, vec![])), [(1, vec![])]);
        assert_eq!(between(&rows, Some(&(7, vec![])), &(2, vec![])), [(2, vec![])]);
    }
}

//! Several objects at once in the window: picking them (a click with Shift or
//! Ctrl, a box), what is done to them (several.rs works each edit out; here
//! it becomes a step of the document and the physics follows), lining them
//! up, and the panel that says what is selected.

use super::actions::{self, Act};
use super::doc::{self, Place, Selection};
use super::icons::{self, Icon};
use super::measure::{self, Found, Measured, Time};
use super::several::{self, Done};
use super::{App, Gesture, Hold, emitter, physics, style};
use crate::math::{Aabb, Vec3};
use crate::scene::Scene;
use eframe::egui;
use rayon::prelude::*;
use serde_json::Value;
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
        self.carry_out_saying(done, nothing, why_left, "")
    }

    /// `carry_out_and_say`, with a `note` of how it was done.
    fn carry_out_saying(&mut self, done: Option<Done>, nothing: &str, why_left: &str, note: &str) -> bool {
        let Some(done) = done else {
            self.say(nothing);
            return false;
        };
        let left = if done.left > 0 { format!("; {} stayed: {why_left}", done.left) } else { String::new() };
        let what = format!("{}{left}{note}", done.name);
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
        let done = match several::group(self.doc.objects(), &self.sel.places()) {
            Ok(done) => done,
            Err(why) => return self.say(format!("not grouped: {why}")),
        };
        // (what was falling falls on as the group, with the speed they had
        // between them; each on its own is no object any more, and the group
        // hung in the air)
        let (mut mass, mut speed) = (0.0, Vec3::ZERO);
        for b in self.world.bodies.iter().filter(|b| done.from.get(b.top) == Some(&None)) {
            (mass, speed) = (mass + b.mass, speed + b.v * b.mass);
        }
        if self.carry_out_and_say(Some(done), "", "")
            && mass > 0.0
            && let Selection::Node { top, .. } = self.sel
        {
            self.fall_on(top, speed / mass);
        }
    }

    pub(super) fn take_apart(&mut self) {
        let done = several::ungroup(self.doc.objects(), &self.sel.places());
        // (and the members of one that was falling fall on)
        let mut falling = Vec::new();
        if let Some(done) = &done {
            let mut next = 0;
            for (top, to) in done.from.iter().enumerate() {
                let n = if to.is_some() { 1 } else { self.doc.node(top, &[]).map_or(0, |n| doc::children(n).len()) };
                if to.is_none()
                    && let Some(i) = self.world.find(top)
                {
                    falling.extend((next..next + n).map(|t| (t, self.world.bodies[i].v)));
                }
                next += n;
            }
        }
        if self.carry_out_and_say(done, "no group is selected", "no groups") {
            for (top, v) in falling {
                self.fall_on(top, v);
            }
        }
    }

    /// Sets `top` falling, at the speed `v`.
    fn fall_on(&mut self, top: usize, v: Vec3) {
        self.refresh_body(top);
        if let Some(i) = self.world.find(top) {
            self.world.bodies[i].v = v;
        }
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
        let time = Time::from_now();
        let found: Vec<Option<Found<(f32, f32)>>> = (0..m.places.len()).into_par_iter().map(|k| m.reach(&self.settings, k, axis, &time)).collect();
        let about = found.iter().flatten().filter(|f| !f.known).count();
        // (nearer than they can be measured is in line)
        let least = (0..m.places.len()).map(|k| m.fine(k) * 4.0).fold(1e-5, f32::max) as f64;
        let (places, spans): (Vec<Place>, Vec<(f64, f64)>) = m.places.into_iter().zip(found).filter_map(|(p, f)| f.map(|f| (p, (f.is.0 as f64, f.is.1 as f64)))).unzip();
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
            if d[axis].abs() < least {
                continue;
            }
            // (what is locked is measured with the rest, and stays)
            if several::held(self.doc.objects(), p) { left += 1 } else { moves.push((p.clone(), d)) }
        }
        let name = format!("{} {}", if matches!(line, Line::Up(..)) { "line up" } else { "space out" }, several::said(self.doc.objects(), &places));
        self.put_there(&moves, name, left, "in line already", about);
    }

    /// Moves each of `moves` as one step, and leaves it where it is put.
    /// `about`: so many of them could not be measured in their time.
    fn put_there(&mut self, moves: &[(Place, [f64; 3])], name: String, left: usize, nothing: &str, about: usize) {
        let mut done = several::moved(self.doc.objects(), &self.sel, moves, name);
        if let Some(d) = &mut done {
            d.left = left;
        }
        let nothing = if left > 0 { "it is locked (Ctrl+L unlocks it)" } else { nothing };
        let note = match about {
            0 => String::new(),
            1 if moves.len() == 1 => "; only about there: it takes too long to measure".into(),
            n => format!("; {n} only about there: they take too long to measure"),
        };
        if self.carry_out_saying(done, nothing, "locked", &note) {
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
        let (still, whole): (Vec<Place>, Vec<Place>) = whole.into_iter().partition(|p| several::held(objects, p));
        let Some(m) = self.measured(whole) else { return self.say("these cannot be measured") };
        // what they are now, and the emitters' copies in flight, is nothing
        // to stand on
        let own: Vec<bool> = self.scene.objects.iter().map(|o| o.doc_index >= emitter::BASE || m.places.iter().any(|(top, sub)| *top == o.doc_index && o.path.starts_with(sub))).collect();
        let gaps = measure::settle(&m, &self.scene, objects, &own, &self.settings, &Time::from_now());
        // (what stands but for a hair is left as it is written)
        let least = |k: usize| m.bounds(k).map_or(0.0, |b| measure::still(b.size().max_comp()));
        let moves: Vec<(Place, [f64; 3])> = (0..gaps.len()).filter_map(|k| gaps[k].filter(|g| g.is.abs() > least(k)).map(|g| (m.places[k].clone(), [0.0, -g.is as f64, 0.0]))).collect();
        let about = gaps.iter().flatten().filter(|g| !g.known).count();
        let name = format!("set down {}", several::said(objects, &m.places));
        let nothing = if gaps.iter().all(Option::is_none) {
            "there is nothing below to set it down on"
        } else if about > 0 {
            "not set down: nowhere for it to stand was found in the time there is"
        } else {
            "it stands on something already"
        };
        self.put_there(&moves, name, still.len(), nothing, about);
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
        let most = several::most_copies(self.sel.places().len());
        r.copies = r.copies.min(most);
        let (mut open, mut go) = (true, false);
        egui::Window::new("Repeat").open(&mut open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(320.0);
            style::note(ui, format!("Copies of {what} in a row, each further than the last by the offset. They are objects of their own. (For endless ones that stay alike: Wrap in > repeat.)"));
            ui.add_space(4.0);
            style::props(ui, "repeat", |ui| {
                style::row(ui, "copies", &format!("How many are added of each: {most} at most (no more than {} objects at once).", several::MOST_MADE), |ui| ui.add(egui::DragValue::new(&mut r.copies).range(1..=most).speed(0.1)));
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
/// that takes all between (Ctrl + Shift): `rows` as they show, each with
/// whether it is one to take (one that a filter shows only for what is under
/// it is not), without what stands under another of them.
pub fn between(rows: &[(Place, bool)], from: Option<&Place>, to: &Place) -> Vec<Place> {
    let at = |p: &Place| rows.iter().position(|r| r.0 == *p);
    let Some(b) = at(to) else { return vec![to.clone()] };
    let a = from.and_then(at).unwrap_or(b);
    several::roots(rows[a.min(b)..=a.max(b)].iter().filter(|r| r.1 || r.0 == *to).map(|r| r.0.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::TerrainCache;
    use crate::settings::Settings;
    use serde_json::json;
    use std::time::{Duration, Instant};

    /// (all the time there is: what is measured here is where, not how fast)
    fn time() -> Time {
        Time { one: Duration::from_secs(60), all: Instant::now() + Duration::from_secs(600) }
    }

    fn known<T: std::fmt::Debug>(f: Found<T>) -> T {
        assert!(f.known, "{f:?}");
        f.is
    }

    fn reach(m: &Measured, k: usize, axis: usize) -> Option<(f32, f32)> {
        m.reach(&Settings::default(), k, axis, &time()).map(known)
    }

    fn settle(m: &Measured, scene: &Scene, below: &Value) -> Vec<Option<f32>> {
        measure::settle(m, scene, below.as_array().map_or(&[], Vec::as_slice), &[], &Settings::default(), &time()).into_iter().map(|f| f.map(known)).collect()
    }

    fn measured(objects: Value) -> Measured {
        let v = json!({ "objects": objects });
        let o = v["objects"].as_array().unwrap();
        Measured::of(&v, o, (0..o.len()).map(|i| (i, vec![])).collect()).unwrap()
    }

    /// How far a turned shape reaches is how far it does, not its turned box.
    #[test]
    fn things_are_measured_as_they_are() {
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
            near(reach(&m, 0, axis), (c - 0.5, c + 0.5));
        }
        let h = 30f32.to_radians().sin() + 0.5 * 30f32.to_radians().cos();
        near(reach(&m, 1, 1), (1.0 - h, 1.0 + h));
        let d = 2.0 / 2f32.sqrt();
        near(reach(&m, 2, 0), (-1.0, d + 0.5));
        near(reach(&m, 3, 0), (-1.0, 1.0));
        near(reach(&m, 3, 1), (4.5, 5.5));
        assert!(reach(&m, 4, 1).is_some_and(|r| r.0 > 30.0 && r.1 < 60.0));
    }

    /// Set down: onto the ground, onto a table, onto one another in the order
    /// they stand, and up out of the ground.
    #[test]
    fn things_are_set_down_on_what_is_below() {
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
        let got = settle(&measured(things), &scene, &below);
        let want = [Some(2.5), Some(2.65), Some(-0.3), Some(5.5), Some(3.5), Some(6.5), Some(-3.5)];
        for (g, w) in got.iter().zip(want) {
            assert!(g.is_some() == w.is_some() && (g.unwrap_or(0.0) - w.unwrap_or(0.0)).abs() < 1e-3, "{got:?}, not {want:?}");
        }
        // nothing below: nowhere to go
        let empty = Scene::from_value(&json!({ "objects": [{ "type": "sphere", "position": [50, 0, 0] }] }), &mut TerrainCache::default()).unwrap();
        assert_eq!(settle(&measured(json!([{ "type": "box" }])), &empty, &json!([{ "type": "sphere", "position": [50, 0, 0] }])), [None]);
    }

    /// How far down each of `things` goes to stand on `below` (whose list it
    /// is, as in a scene of both).
    fn set(things: Value, below: Value) -> Vec<Option<f32>> {
        let scene = Scene::from_value(&json!({ "objects": below }), &mut TerrainCache::default()).unwrap();
        settle(&measured(things), &scene, &below)
    }

    fn goes(what: &str, got: Vec<Option<f32>>, want: &[f32]) {
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            assert!(g.is_some_and(|g| (g - w).abs() < 5e-4), "{what}: {got:?}, not {want:?}");
        }
    }

    /// What stands in a thing or on a low part of it is not under it: a
    /// bookcase with a book on its low board, a slab with a post at one corner
    /// and a crate loose on it. (Looked for from half the height of the thing,
    /// they were: it went up onto them.)
    #[test]
    fn what_stands_in_a_thing_does_not_hold_it_up() {
        let bookcase = |y: f32| {
            json!([{ "type": "union", "position": [0, y, 0], "children": [
                { "type": "box", "size": [0.04, 2, 0.3], "position": [-0.5, 1, 0] },
                { "type": "box", "size": [0.04, 2, 0.3], "position": [0.5, 1, 0] },
                { "type": "box", "size": [1, 0.04, 0.3], "position": [0, 0.18, 0] },
                { "type": "box", "size": [1, 0.04, 0.3], "position": [0, 1.0, 0] },
                { "type": "box", "size": [1, 0.04, 0.3], "position": [0, 1.98, 0] },
            ]}])
        };
        let book = json!([{ "type": "plane" }, { "type": "box", "size": [0.05, 0.2, 0.15], "position": [0.1, 0.3, 0] }]);
        goes("a bookcase that stands", set(bookcase(0.0), book.clone()), &[0.0]);
        let slab = json!([{ "type": "union", "children": [
            { "type": "box", "size": [2, 0.1, 2], "position": [0, 0.05, 0] },
            { "type": "box", "size": [0.1, 1.5, 0.1], "position": [0.9, 0.75, 0.9] },
        ]}]);
        goes("a slab with a post", set(slab, json!([{ "type": "plane" }, { "type": "box", "size": [0.4, 0.4, 0.4], "position": [0, 0.3, 0] }])), &[0.0]);
        // of two in one another the lower is the floor: a car park does not
        // go up onto a car whose wheels are in it, nor a crate onto a smaller
        // one in it; and in the air they go down as if the other were not there
        for up in [0.0, 1.0] {
            let at = |y: f32| y + up;
            let asphalt = json!([{ "type": "box", "size": [6, 0.04, 6], "position": [0, at(0.02), 0] }]);
            for low in [0.0, -0.01] {
                let car = json!([{ "type": "plane" }, { "type": "box", "size": [1.6, 1.4, 4], "position": [0, at(0.7 + low), 0] }]);
                goes(&format!("a car park {up} up, a car {low} in it"), set(asphalt.clone(), car.clone()), &[up]);
                goes(&format!("a tile {up} up under it"), set(json!([{ "type": "box", "size": [1, 0.04, 1], "position": [0, at(0.02), 0] }]), car), &[up]);
            }
            let (big, small) = (json!({ "type": "box", "size": [0.5, 0.5, 0.5], "position": [0, at(0.25), 0] }), json!({ "type": "box", "size": [0.3, 0.3, 0.3], "position": [0, at(0.15), 0] }));
            goes(&format!("a crate {up} up, one in it"), set(json!([big]), json!([{ "type": "plane" }, small])), &[up]);
            goes(&format!("a crate {up} up in another"), set(json!([small]), json!([{ "type": "plane" }, big])), &[up]);
        }
        goes("a plate in the top of a block", set(json!([{ "type": "box", "size": [0.4, 0.02, 0.4], "position": [0, 0.95, 0] }]), json!([{ "type": "plane" }, { "type": "box", "position": [0, 0.5, 0] }])), &[-0.06]);
        // (the book itself comes down onto the board, not onto the ground)
        goes("the book", set(json!([{ "type": "box", "size": [0.05, 0.2, 0.15], "position": [0.1, 0.5, 0] }]), json!([{ "type": "plane" }, bookcase(0.0)[0]])), &[0.2]);
    }

    /// What a thing touches at its side does not hold it: a wall flush with
    /// it, a hair away, or a little way in it.
    #[test]
    fn a_wall_beside_a_thing_does_not_hold_it() {
        for by in [0.0, 1e-4, -1e-4, 0.003, -0.05] {
            let wall = json!({ "type": "box", "size": [0.2, 3, 3], "position": [0.6 + by, 1.5, 0] });
            for ground in [json!({ "type": "plane" }), json!({ "type": "box", "size": [20, 1, 20], "position": [0, -0.5, 0] })] {
                goes(&format!("a wall {by} away"), set(json!([{ "type": "box", "position": [0, 2, 0] }]), json!([ground, wall])), &[1.5]);
                // sunk in the ground as well: up out of that, not up the wall
                goes(&format!("sunk, a wall {by} away"), set(json!([{ "type": "box", "position": [0, 0.2, 0] }]), json!([ground, wall])), &[-0.3]);
            }
            // (the wall and the floor one shape)
            let room = json!([{ "type": "union", "children": [{ "type": "box", "size": [6, 0.2, 6], "position": [0, -0.1, 0] }, { "type": "box", "size": [0.2, 3, 3], "position": [0.6 + by, 1.5, 0] }] }]);
            goes(&format!("a room's wall {by} away"), set(json!([{ "type": "box", "position": [0, 2, 0] }]), room), &[1.5]);
        }
        // between two that touch it, as Line up and Repeat leave them
        let row = json!([{ "type": "plane" }, { "type": "box", "position": [-1, 0.5, 0] }, { "type": "box", "position": [1, 0.5, 0] }]);
        goes("one of a row", set(json!([{ "type": "box", "position": [0, 0.8, 0] }]), row.clone()), &[0.3]);
        goes("one above a row", set(json!([{ "type": "box", "position": [0, 5, 0] }]), row), &[4.5]);
    }

    /// Thin parts are found wherever they are: a table's legs, posts under a
    /// plate, an antenna's tip.
    #[test]
    fn thin_parts_are_not_missed() {
        for k in 0..20 {
            let at = 0.005 + k as f32 * 0.0137;
            let leg = |x: f32, z: f32| json!({ "type": "box", "size": [0.01, 0.7, 0.01], "position": [x * (1.0 - at), 0.35, z * (0.5 - at)] });
            let table = json!([{ "type": "union", "position": [0.3, 0.5, 0], "children": [{ "type": "box", "size": [2, 0.04, 1], "position": [0, 0.72, 0] }, leg(-1.0, -1.0), leg(1.0, -1.0), leg(-1.0, 1.0), leg(1.0, 1.0)] }]);
            goes(&format!("a table, its legs {at} in"), set(table.clone(), json!([{ "type": "plane" }])), &[0.5]);
            let post = |x: f32, z: f32| json!({ "type": "cylinder", "radius": 0.01, "height": 1, "position": [x * (0.5 - at), 0.5, z * (0.5 - at)] });
            goes(&format!("a plate, posts {at} in"), set(json!([{ "type": "box", "size": [1, 0.05, 1], "position": [0, 2.025, 0] }]), json!([{ "type": "plane" }, post(-1.0, -1.0), post(1.0, 1.0), post(1.0, -1.0)])), &[1.0]);
            // the posts one shape, repeated
            let row = json!([{ "type": "plane" }, { "type": "repeat", "period": [0.31, 0, 0], "count": [3, 0, 0], "position": [at, 0.5, 0], "child": { "type": "cylinder", "radius": 0.01, "height": 1 } }]);
            goes(&format!("a plate, a row of posts {at} on"), set(json!([{ "type": "box", "size": [0.6, 0.05, 1], "position": [0, 2.025, 0] }]), row), &[1.0]);
            let m = measured(json!([{ "type": "union", "children": [{ "type": "box", "size": [2, 1, 1] }, { "type": "cylinder", "radius": 0.005, "height": 1, "position": [1.0 - at * 3.0, 1, 0.3] }] }]));
            let top = reach(&m, 0, 1).unwrap().1;
            assert!((top - 1.5).abs() < 5e-4, "an antenna {at} in: its top at {top}");
            // a thin rod leaning, whose low end is the corner of its box
            let (s, c) = (20.0 + k as f32 * 2.0).to_radians().sin_cos();
            let rod = json!([{ "type": "cylinder", "radius": 0.005, "height": 1, "position": [0, 2, 0], "rotation": [0, 30, (20.0 + k as f32 * 2.0)] }]);
            goes(&format!("a rod leaning, {k}"), set(rod, json!([{ "type": "plane" }])), &[2.0 - 0.5 * c - 0.005 * s]);
        }
    }

    /// Up out of what a thing is sunk in, however thin the thing is.
    #[test]
    fn sunk_things_come_up() {
        let ground = json!([{ "type": "plane" }]);
        goes("a lamp post", set(json!([{ "type": "cylinder", "radius": 0.01, "height": 2, "position": [0, 0.95, 0] }]), ground.clone()), &[-0.05]);
        goes("a table", set(json!([{ "type": "union", "position": [0, -0.1, 0], "children": [{ "type": "box", "size": [1, 0.04, 1], "position": [0, 0.7, 0] }, { "type": "box", "size": [0.02, 0.7, 0.02], "position": [0.4, 0.35, 0.4] }, { "type": "box", "size": [0.02, 0.7, 0.02], "position": [-0.4, 0.35, -0.4] }] }]), ground.clone()), &[-0.1]);
        goes("a ball", set(json!([{ "type": "sphere", "radius": 0.5, "position": [3, 0.1, 2] }]), ground), &[-0.4]);
        // (a slab thinner than the way up is long, and a post under its middle)
        goes("in a board", set(json!([{ "type": "box", "position": [0, 0.65, 0] }]), json!([{ "type": "box", "size": [4, 0.2, 4], "position": [0, 0.2, 0] }])), &[-0.15]);
        goes("on a post", set(json!([{ "type": "box", "position": [0, 1.45, 0] }]), json!([{ "type": "plane" }, { "type": "cylinder", "radius": 0.01, "height": 1, "position": [0, 0.5, 0] }])), &[-0.05]);
    }

    /// A surface of revolution is measured in no time (its distance takes
    /// 0.1 ms to work out: a chess rook was 22 s of the processor's), and one
    /// that stands is left as it is.
    #[test]
    fn a_chess_piece_is_set_down_at_once() {
        let rook = |y: f32| json!([{ "type": "revolve", "position": [-1.05, y, 1.05], "degree": 2, "profile": [[0, 0], [0.105, 0], [0.11, 0.02], [0.1, 0.035], [0.08, 0.045], [0.06, 0.07], [0.055, 0.2], [0.075, 0.22], [0.075, 0.28], [0.06, 0.28], [0.055, 0.26], [0, 0.26]] }]);
        let mut board = json!([{ "type": "plane" }, { "type": "box", "size": [2.4, 0.03, 2.4], "position": [0, 0.765, 0] }, rook(0.78)[0]]);
        board[2]["position"][0] = json!(-0.75);
        let t = std::time::Instant::now();
        let got = set(rook(0.78), board.clone());
        assert!(got[0].is_some_and(|g| g.abs() < 2e-5), "it stood: {got:?}");
        goes("a rook", set(rook(1.0), board), &[0.22]);
        let m = measured(rook(1.0));
        let (lo, hi) = reach(&m, 0, 1).unwrap();
        assert!((lo - 1.0).abs() < 1e-3 && (hi - 1.28).abs() < 5e-3, "{lo} to {hi}");
        assert!(t.elapsed().as_secs_f32() < 6.0, "{:.1} s", t.elapsed().as_secs_f32());
    }

    /// Legs of any size at any height over blocks of any size: down by the
    /// least gap of any leg over any block, worked out by hand.
    #[test]
    fn many_legs_on_many_blocks() {
        let mut seed = 0x9e37_79b9u32;
        let mut rnd = |lo: f32, hi: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            lo + (hi - lo) * (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        for case in 0..60 {
            let mut boxes = |n: usize, y: (f32, f32)| -> Vec<([f32; 3], [f32; 3])> {
                (0..n)
                    .map(|_| {
                        let size = |r: &mut dyn FnMut(f32, f32) -> f32| if r(0.0, 1.0) < 0.5 { r(0.01, 0.04) } else { r(0.2, 1.2) };
                        ([rnd(-1.0, 1.0), rnd(y.0, y.1), rnd(-1.0, 1.0)], [size(&mut rnd), rnd(0.05, 0.3), size(&mut rnd)])
                    })
                    .collect()
            };
            let (legs, blocks) = (boxes(4, (3.0, 4.0)), boxes(5, (0.3, 1.5)));
            let part = |b: &([f32; 3], [f32; 3])| json!({ "type": "box", "position": b.0, "size": b.1 });
            // (one that a leg meets by a hair only is no case for this)
            let over = |a: &([f32; 3], [f32; 3]), b: &([f32; 3], [f32; 3]), i: usize| (a.1[i] + b.1[i]) * 0.5 - (a.0[i] - b.0[i]).abs();
            let pairs: Vec<(f32, f32)> = legs
                .iter()
                .flat_map(|a| blocks.iter().map(move |b| (a, b)))
                .map(|(a, b)| (over(a, b, 0).min(over(a, b, 2)), a.0[1] - a.1[1] * 0.5 - b.0[1] - b.1[1] * 0.5))
                .collect();
            if pairs.iter().any(|p| p.0.abs() < 0.006) {
                continue;
            }
            // (a leg under another is what the other stands on: the lowest
            // face at each place counts, and here all legs are above all blocks)
            let floor = legs.iter().map(|a| a.0[1] - a.1[1] * 0.5).fold(f32::INFINITY, f32::min);
            let want = pairs.iter().filter(|p| p.0 > 0.0).map(|p| p.1).fold(floor, f32::min);
            let scene: Vec<Value> = std::iter::once(json!({ "type": "plane" })).chain(blocks.iter().map(part)).collect();
            let got = set(json!([{ "type": "union", "children": legs.iter().map(part).collect::<Vec<_>>() }]), json!(scene));
            // (two legs one over the other: the upper's gap is the lower's to answer for)
            let shaded = legs.iter().enumerate().any(|(i, a)| legs.iter().skip(i + 1).any(|b| over(a, b, 0) > 0.0 && over(a, b, 2) > 0.0));
            assert!(got[0].is_some_and(|g| if shaded { g > want - 1e-3 } else { (g - want).abs() < 1e-3 }), "case {case}: {got:?}, not {want}: {legs:?} over {blocks:?}");
        }
    }

    /// What cannot be measured in its time is set down as far as its box says
    /// it can go at least, and that it is a guess is told.
    #[test]
    fn a_guess_is_called_one() {
        let below = json!([{ "type": "plane" }, { "type": "box", "size": [1, 1, 1], "position": [0, 0.5, 0] }]);
        let scene = Scene::from_value(&json!({ "objects": below }), &mut TerrainCache::default()).unwrap();
        let none = Time { one: Duration::ZERO, all: Instant::now() };
        let m = measured(json!([{ "type": "sphere", "radius": 0.5, "position": [0, 4, 0] }, { "type": "sphere", "radius": 0.5, "position": [9, 4, 0] }]));
        let got = measure::settle(&m, &scene, below.as_array().unwrap(), &[], &Settings::default(), &none);
        for (g, want) in got.iter().zip([2.5, 3.5]) {
            assert!(g.is_some_and(|g| !g.known && (g.is - want).abs() < 1e-3), "{got:?}");
        }
        let r = m.reach(&Settings::default(), 0, 1, &none).unwrap();
        assert!(!r.known && (r.is.0 - 3.5).abs() < 1e-3 && (r.is.1 - 4.5).abs() < 1e-3, "{r:?}");
    }

    /// Thousands one over the other are set down in the time there is, none
    /// of them into the next.
    #[test]
    fn a_tall_column_is_set_down_in_time() {
        let ground = json!([{ "type": "plane" }]);
        let scene = Scene::from_value(&json!({ "objects": ground }), &mut TerrainCache::default()).unwrap();
        let n = 4000;
        let m = measured((0..n).map(|i| json!({ "type": "box", "size": [1, 1, 1], "position": [0, 2.0 + 1.5 * i as f64, 0] })).collect());
        let t = Instant::now();
        let time = Time { one: Duration::from_millis(250), all: Instant::now() + Duration::from_millis(500) };
        let got = measure::settle(&m, &scene, ground.as_array().unwrap(), &[false], &Settings::default(), &time);
        let took = t.elapsed().as_secs_f32();
        println!("a column of {n}: {took:.2} s");
        assert!(took < 5.0, "{took} s");
        let mut top = 0.0;
        for (i, g) in got.iter().enumerate() {
            let low = 1.5 + 1.5 * i as f32 - g.unwrap().is;
            assert!((low - top).abs() < 0.02, "the {i}th stands at {low}, on {top}");
            top = low + 1.0;
        }
    }

    /// Each object of each scene in saves/ set down, one at a time: how long
    /// the window would stand still for it, and how many could not be
    /// measured in their time (those of the scenes named in RAY_SCENES, if any
    /// are).
    #[test]
    #[ignore = "a measurement"]
    fn what_setting_down_costs() {
        let only = std::env::var("RAY_SCENES").unwrap_or_default();
        let mut files: Vec<_> = std::fs::read_dir("saves").unwrap().filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        files.sort();
        for path in files {
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            if !only.is_empty() && !only.split(',').any(|n| n == name) {
                continue;
            }
            let Ok((v, _)) = crate::scene::read_doc(&path) else { continue };
            let Ok(scene) = Scene::from_value_least(&v, &mut TerrainCache::default()) else { continue };
            let objects = v["objects"].as_array().unwrap();
            let (mut worst, mut all, mut about, mut moved, mut n) = ((0.0f32, String::new()), 0.0, 0, 0, 0);
            for top in (0..objects.len()).filter(|&t| several::movable(objects, &(t, vec![]))) {
                let own: Vec<bool> = scene.objects.iter().map(|o| o.doc_index == top).collect();
                let t = Instant::now();
                let Some(m) = Measured::of(&v, objects, vec![(top, vec![])]) else { continue };
                let of = t.elapsed().as_secs_f32() * 1000.0;
                let got = measure::settle(&m, &scene, objects, &own, &Settings::default(), &Time::from_now());
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                n += 1;
                all += ms;
                about += got.iter().flatten().filter(|g| !g.known).count();
                moved += got.iter().flatten().filter(|g| g.is.abs() > 0.001).count();
                if ms > worst.0 {
                    worst = (ms, format!("{:.0} of it to compile it: {} {got:?}", of, doc::label(&objects[top])));
                }
            }
            println!("{name}: {n} objects, {:.1} ms each, {moved} would move, {about} only about; the longest {:.0} ms, {}", all / n.max(1) as f32, worst.0, worst.1);
            // (and all of them at once: Ctrl + A, then Set down or Line up)
            let places: Vec<Place> = (0..objects.len()).map(|t| (t, vec![])).filter(|p| several::movable(objects, p)).collect();
            let own: Vec<bool> = scene.objects.iter().map(|o| several::movable(objects, &(o.doc_index, vec![]))).collect();
            let t = Instant::now();
            let Some(m) = Measured::of(&v, objects, places) else { continue };
            let of = t.elapsed().as_secs_f32() * 1000.0;
            let t = Instant::now();
            let got = measure::settle(&m, &scene, objects, &own, &Settings::default(), &Time::from_now());
            let down = t.elapsed().as_secs_f32() * 1000.0;
            let (t, time) = (Instant::now(), Time::from_now());
            let ends: Vec<_> = (0..m.places.len()).into_par_iter().map(|k| m.reach(&Settings::default(), k, 1, &time)).collect();
            let up = t.elapsed().as_secs_f32() * 1000.0;
            let about = |n: usize| format!("{n} only about");
            println!("  at once: {of:.0} ms to compile them, set down {down:.0} ms, {}; lined up {up:.0} ms, {}", about(got.iter().flatten().filter(|g| !g.known).count()), about(ends.iter().flatten().filter(|f| !f.known).count()));
            // (how far one reaches, by itself)
            let mut most = (0.0f32, String::new());
            for k in 0..m.places.len().min(200) {
                let t = Instant::now();
                let r = m.reach(&Settings::default(), k, 1, &Time::from_now());
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                if ms > most.0 {
                    most = (ms, format!("{} {r:?}", doc::label(&objects[m.places[k].0])));
                }
            }
            println!("  the longest to line up {:.0} ms: {}", most.0, most.1);
        }
    }

    /// With a filter, a row that is there only to show what is in it is not
    /// taken with those between: Delete took a table no word had been said of.
    #[test]
    fn what_a_filter_did_not_find_is_not_taken() {
        let p = |top: usize, sub: &[usize]| (top, sub.to_vec());
        // (a table with a leg that matches, twice, and a lamp's)
        let rows = vec![(p(0, &[]), false), (p(0, &[1]), true), (p(3, &[]), false), (p(3, &[0]), true), (p(5, &[]), true)];
        assert_eq!(between(&rows, Some(&p(0, &[1])), &p(5, &[])), [p(0, &[1]), p(3, &[0]), p(5, &[])]);
        // (one clicked itself is meant)
        assert_eq!(between(&rows, Some(&p(5, &[])), &p(3, &[])), [p(3, &[]), p(5, &[])]);
    }

    #[test]
    fn all_between_two_rows() {
        let rows: Vec<(Place, bool)> = vec![((0, vec![]), true), ((1, vec![]), true), ((1, vec![0]), true), ((1, vec![1]), true), ((2, vec![]), true)];
        assert_eq!(between(&rows, Some(&(0, vec![])), &(2, vec![])), [(0, vec![]), (1, vec![]), (2, vec![])]);
        assert_eq!(between(&rows, Some(&(1, vec![1])), &(1, vec![0])), [(1, vec![0]), (1, vec![1])]);
        // (from nothing, or from a row that does not show: the one clicked)
        assert_eq!(between(&rows, None, &(1, vec![])), [(1, vec![])]);
        assert_eq!(between(&rows, Some(&(7, vec![])), &(2, vec![])), [(2, vec![])]);
    }
}

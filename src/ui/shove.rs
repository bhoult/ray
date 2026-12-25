//! Game mode's walker among loose things: what it walks into gives way,
//! light things at once, heavier ones the slower the heavier they are, and
//! what is too heavy for its size not at all; and what it stands on takes
//! it along.
//!
//! The walker is no body of the physics: it goes by the scene's distance
//! (game.rs) and stops at whatever is in its way, a loose thing too. The
//! bodies meet it as a post that pushes with a force of its own, a person's
//! weight's worth for a person and with the cube of its height for others
//! (`physics::Walker`). What is worked out here is which of the things at
//! rest are to be woken for that: only what the keys drive it into, what
//! that force can move with all that rests on it, and with it what rests on
//! it. The rest stands where it stood, asleep: a scene in which nothing
//! moves is not compiled anew at every frame, and its picture gathers
//! samples while one leans on a wall of it.

use super::game::{Game, HUMAN, Input, Probe, RADIUS, ledge};
use super::physics::{self, Body, GUN_SPEED, Walker, World};
use super::{App, emitter};
use crate::math::{Aabb, Mat3, Vec3};
use crate::render::Ctx;
use crate::render::trace::{dist_query_at, object_dist};
use crate::render::vm::Regs;
use crate::scene::{Object, Scene};
use crate::simd::{F8, M8, V8};
use serde_json::Value;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

type D3 = [f64; 3];

/// A person's weight (kg), all of which one can put behind a push.
const WEIGHT: f32 = 70.0;
/// Things are left alone that take more than this share of its push to keep
/// moving: they would creep.
const ENOUGH: f32 = 0.93;
/// What is low enough to step onto is stepped onto when it weighs more than
/// this share of the walker, and shoved when it weighs less.
const STEP_ON: f32 = 0.5;
/// Things as near as this rest on each other (metres).
const TOUCH: f32 = 0.012;
/// What did not budge is tried again when the walker has let go of it for
/// this long (seconds), or pushes another way.
const LET_GO: f64 = 0.3;

fn v3(p: D3) -> Vec3 {
    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
}

fn d3(p: Vec3) -> D3 {
    p.to_array().map(f64::from)
}

/// Something the walker leaned on.
struct Tried {
    /// which way, how hard, and when last
    push: Vec3,
    force: f32,
    last: f64,
    /// where it was when it was woken (None: it was too heavy to begin with)
    from: Option<Vec3>,
    /// it is not to be woken again for this
    no: bool,
    /// what it was (`what_it_is`)
    what: u64,
}

/// What the walker is about with the things around it.
#[derive(Default)]
pub struct Shove {
    /// how many objects the document had: one more or less, and the places
    /// below may be other things'
    count: usize,
    /// what it stands on (its place in the document), and where that was
    stands: Option<(usize, Vec3, Mat3)>,
    /// what things weigh, and what it takes to keep them moving (N), as they
    /// were then (`what_it_is`): to find out takes a body, a few hundred
    /// points sampled on its surface
    weighs: HashMap<usize, (u64, f32, f32)>,
    tried: HashMap<usize, Tried>,
    /// the bodies whose load has been woken with them
    eased: HashSet<usize>,
    /// an undo step was taken for what it shoves (one for all of it, from
    /// coming into game mode on: walking through a heap is one thing to
    /// take back)
    spoken: bool,
}

/// Where the document has its object `top`.
fn place_of(doc: &Value, top: usize) -> Option<(Vec3, Mat3)> {
    let n = doc.get("objects")?.get(top)?;
    let vec = |key| n.get(key).and_then(super::doc::as_vec3).map_or(Vec3::ZERO, v3);
    Some((vec("position"), Mat3::euler_deg(vec("rotation").to_array())))
}

/// What the document's object `top` is, in all that says what it weighs and
/// how it slides: another number when that has been edited, the same wherever
/// it has been moved to.
fn what_it_is(doc: &Value, top: usize, gravity: f32) -> u64 {
    let mut h = DefaultHasher::new();
    gravity.to_bits().hash(&mut h);
    if let Some(n) = doc.get("objects").and_then(|o| o.get(top)) {
        physics::density_of(doc, n).map(f32::to_bits).hash(&mut h);
        for kv in n.as_object().into_iter().flatten().filter(|(k, _)| !matches!(k.as_str(), "position" | "rotation")) {
            kv.hash(&mut h);
        }
    }
    h.finish()
}

/// Whether the document's object `top` leans: stands on an edge or a corner
/// of itself rather than on a side.
fn leans(doc: &Value, top: usize) -> bool {
    let turned = doc.get("objects").and_then(|o| o.get(top)).and_then(|n| n.get("rotation")).and_then(super::doc::as_vec3).unwrap_or_default();
    [turned[0], turned[2]].iter().any(|a| (a / 90.0 - (a / 90.0).round()).abs() > 0.02)
}

/// A rough guess at an object's weight (kg) that errs to the light side (its
/// box is larger than it is when it is turned), and at what it takes to keep
/// it moving (N): enough to tell what is out of the question.
fn at_least(doc: &Value, o: &Object, gravity: f32) -> (f32, f32) {
    let Some(n) = doc.get("objects").and_then(|v| v.get(o.doc_index)) else { return (0.0, 0.0) };
    let number = |key: &str| n.get(key).and_then(Value::as_f64).map(|v| v as f32);
    let s = o.aabb.size();
    let mass = number("mass").filter(|m| *m > 0.0).unwrap_or_else(|| match physics::density_of(doc, n) {
        Some(d) if d > 0.0 => 0.1 * d * s.x * s.y * s.z,
        _ => 0.3 * physics::auto_mass(s),
    });
    let rolls = if n.get("type").and_then(Value::as_str) == Some("sphere") { 0.1 } else { 0.8 };
    let falls = n.get("gravity").and_then(Value::as_bool) != Some(false);
    (mass, if falls { mass * number("friction").unwrap_or(0.5) * rolls * gravity.abs() } else { 0.0 })
}

/// How far a box reaches along `up` past `from`, its middle there, and how
/// large it is about that.
fn extent(b: &Aabb, from: Vec3, up: Vec3) -> (f32, f32, f32) {
    let half = b.size() * 0.5;
    let middle = (b.min + half - from).dot(up);
    (middle + half.x * up.x.abs() + half.y * up.y.abs() + half.z * up.z.abs(), middle, half.length())
}

/// Whether `o` rests on `b`, by their boxes: they touch, and `o` begins
/// higher up, or leans.
fn rests_on(doc: &Value, o: &Object, b: &Aabb) -> bool {
    let a = &o.aabb;
    let touch = |a0: f32, a1: f32, b0: f32, b1: f32| a0 <= b1 + TOUCH && b0 <= a1 + TOUCH;
    touch(a.min.x, a.max.x, b.min.x, b.max.x)
        && touch(a.min.y, a.max.y, b.min.y, b.max.y)
        && touch(a.min.z, a.max.z, b.min.z, b.max.z)
        && (a.min.y > b.min.y + 0.1 * b.size().y + TOUCH || (o.doc_index < emitter::BASE && leans(doc, o.doc_index)))
}

/// The box of all of the document's object `top` (a group: of its members).
fn box_of(scene: &Scene, top: usize) -> Aabb {
    scene.objects.iter().filter(|o| o.doc_index == top).fold(Aabb::EMPTY, |b, o| b.union(o.aabb))
}

/// What moves about by itself, as the walker's probe asks after it.
pub fn loose<'a>(scene: &'a Scene, world: &'a World) -> impl Fn(u32, D3) -> Option<(D3, bool)> + 'a {
    move |o, p| {
        let b = &world.bodies[world.find(scene.objects.get(o as usize)?.doc_index)?];
        (!b.held).then(|| (d3(b.velocity_of(v3(p))), b.yields()))
    }
}

/// The walker as the bodies meet it, on its way at `want` (world, m/s).
fn walker(g: &Game, want: D3) -> Walker {
    let s = (g.height / HUMAN) as f32;
    let want = v3(want);
    let fast = want.length();
    Walker {
        feet: v3(g.feet_world()),
        up: v3(g.up()),
        tall: g.height as f32,
        r: (RADIUS * g.height) as f32,
        // (a giant's stride would shoot things off like bullets)
        want: if fast > GUN_SPEED { want * (GUN_SPEED / fast) } else { want },
        force: WEIGHT * s * s * s * crate::scene::EARTH_GRAVITY * g.footing() as f32,
    }
}

/// Where the walker is off to, in the world: where the keys take it, or in
/// the air where it flies.
fn going(g: &Game, yaw: f32, input: &Input) -> D3 {
    if g.grounded {
        let (a, b) = (g.heading(yaw, input), g.carried);
        g.to_world([a[0] + b[0], a[1] + b[1], a[2] + b[2]])
    } else {
        g.to_world(g.vel)
    }
}

/// A body to be made of a compiled object (None: it cannot move).
pub type Make<'a> = &'a mut dyn FnMut(u32) -> Option<Body>;

impl Shove {
    /// Takes the walker along with what it stands on, if that has moved
    /// since it was last asked (`doc`: where things are now). Whether it has.
    pub fn ride(&mut self, g: &mut Game, doc: &Value) -> bool {
        let count = doc.get("objects").and_then(Value::as_array).map_or(0, Vec::len);
        if count != self.count {
            *self = Shove { count, spoken: self.spoken, ..Default::default() };
        }
        let Some((top, x0, r0)) = self.stands.take() else { return false };
        let Some((x1, r1)) = place_of(doc, top).filter(|_| g.grounded) else { return false };
        self.stands = Some((top, x1, r1));
        if x0 == x1 && r0 == r1 {
            return false;
        }
        let arm = v3(g.feet_world()) - x0;
        let by = (x1 - x0) + r1.apply(r0.transpose().apply(arm)) - arm;
        // (what shoots away from under it leaves it behind)
        let along = by.is_finite() && by.length() < 0.5 * (RADIUS * g.height) as f32;
        if along {
            g.carry(d3(by));
        } else {
            self.stands = None;
        }
        along
    }

    /// Wakes what the walker is about to walk into and can shove, with what
    /// rests on it. Whether anything was woken.
    #[allow(clippy::too_many_arguments)]
    pub fn press(&mut self, ctx: &Ctx, regs: &mut Regs, g: &Game, (yaw, input): (f32, &Input), doc: &Value, world: &mut World, (now, dt): (f64, f32), make: Make) -> bool {
        let scene = ctx.scene;
        let before = world.bodies.len();
        self.tried.retain(|_, t| now >= t.last && now - t.last < if t.no { LET_GO } else { 2.0 });
        if self.tried.is_empty() && !world.bodies.iter().any(Body::yields) {
            world.stubborn.clear();
        }
        self.eased.retain(|top| world.find(*top).is_some());
        // what the walker's push has set moving meanwhile takes along what
        // rests on it
        let shoved: Vec<usize> = world.bodies.iter().filter(|b| b.shoved && !self.eased.contains(&b.top)).map(|b| b.top).collect();
        for top in shoved {
            if let Some(load) = self.load(scene, doc, world, top, f32::INFINITY, &mut *make) {
                world.bodies.extend(load.1);
            }
            self.eased.insert(top);
        }
        let w = walker(g, going(g, yaw, input));
        let fast = w.want.length();
        if dt <= 0.0 || w.force <= 0.0 || fast < 0.02 * w.tall {
            return world.bodies.len() > before;
        }
        // (a frame may take longer than the last)
        let lead = 1.5 * dt;
        let points = w.axis8(lead);
        // what it presses on: the object, the push, the gap, and the bodies
        // to be made for that (none: it is to stay as it is)
        let mut pressed: Vec<(usize, Vec3, f32, Option<Vec<Body>>)> = Vec::new();
        let ends = [w.feet, w.feet + w.want * lead, w.feet + w.up * w.tall, w.feet + w.up * w.tall + w.want * lead];
        let near = ends.iter().fold(Aabb::EMPTY, |b, p| b.union(Aabb::new(*p, *p)));
        let reach = Vec3::splat(1.05 * w.r);
        let near = Aabb::new(near.min - reach, near.max + reach);
        let apart = |a: &Aabb| a.min.x > near.max.x || a.max.x < near.min.x || a.min.y > near.max.y || a.max.y < near.min.y || a.min.z > near.max.z || a.max.z < near.min.z;
        for (i, o) in scene.objects.iter().enumerate() {
            let top = o.doc_index;
            // (a group is one thing, whichever of its members it is met at)
            if o.locked || o.ghost || apart(&o.aabb) || world.find(top).is_some() || world.stubborn.contains(&top) || pressed.iter().any(|p| p.0 == top) {
                continue;
            }
            let anchor = V8::splat(ctx.anchor);
            let dist = |regs: &mut Regs, p: V8| object_dist(ctx, regs, i, p, p - anchor, F8::splat(1e9), M8::none_set(), false).to_array();
            let d = dist(regs, points);
            let whole = box_of(scene, top);
            let on = w.meets(lead, d, extent(&whole, w.feet + w.want * lead, w.up), &mut |p| gradient(p, (0.02 * w.r).max(1e-5), &mut |q| dist(regs, q)));
            let Some(on) = on.filter(|on| on.push.dot(w.want) > 0.2 * fast) else { continue };
            // (a wall in between, however thin: what is behind it is not in
            // its way)
            let other = |regs: &mut Regs, p: V8| {
                let (d, who) = dist_query_at(ctx, regs, p, p - anchor, 2.0 * w.r, M8::none_set(), &[]);
                (d.to_array(), who.to_array())
            };
            let (nearest, who) = other(regs, V8::splat(on.from));
            if who[0] >= 0
                && scene.objects[who[0] as usize].doc_index != top
                && nearest[0] < on.gap + w.r - 1e-3 * w.r
                && gradient(on.from, (0.02 * w.r).max(1e-5), &mut |q| other(regs, q).0).dot(on.push) < -0.7
            {
                continue;
            }
            // (leaned on already, and it stayed where it was)
            let at = place_of(doc, top).map_or((whole.min + whole.max) * 0.5, |p| p.0);
            // (edited since, it is another thing)
            let what = what_it_is(doc, top, scene.gravity);
            if let Some(t) = self.tried.get_mut(&top).filter(|t| t.what == what) {
                t.no |= t.from.is_some_and(|from| (at - from).length() < 0.01 * w.tall);
                if t.no && t.push.dot(on.push) > 0.85 && w.force <= 1.05 * t.force {
                    t.last = now;
                    pressed.push((top, on.push, on.gap, None));
                    continue;
                }
            }
            self.tried.insert(top, Tried { push: on.push, force: w.force, last: now, from: Some(at), no: false, what });
            pressed.push((top, on.push, on.gap, self.heave(ctx, regs, g, &w, doc, world, (i as u32, on.push), &mut *make)));
        }
        if pressed.iter().all(|p| p.3.is_none()) {
            for p in &pressed {
                self.refuse(p.0);
            }
            return world.bodies.len() > before;
        }
        // Beside something that stays (a wall, the heavy crates a light one
        // stands on) the walker gets no farther, and would only nudge what
        // is next to that.
        let (d, who) = dist_query_at(ctx, regs, points, points - V8::splat(ctx.anchor), 2.0 * w.r, M8::none_set(), &[]);
        let (d, who, axis) = (d.to_array(), who.to_array(), w.axis(lead));
        let mut fast: Vec<(Vec3, f32)> = pressed.iter().filter(|p| p.3.is_none()).map(|p| (p.1, p.2)).collect();
        for i in 0..8 {
            let gap = d[i] - w.r;
            if gap < 0.05 * w.r && usize::try_from(who[i]).is_ok_and(|o| scene.objects[o].locked) {
                let n = gradient(axis[i], (0.02 * w.r).max(1e-5), &mut |q| dist_query_at(ctx, regs, q, q - V8::splat(ctx.anchor), 2.0 * w.r, M8::none_set(), &[]).0.to_array());
                fast.push((-n, gap));
            }
        }
        for (top, push, gap, bodies) in pressed {
            match bodies.filter(|_| !fast.iter().any(|(p, g)| p.dot(push) > 0.7 && *g < gap + 0.1 * w.r)) {
                Some(bodies) => {
                    for b in bodies {
                        if world.find(b.top).is_none() {
                            self.eased.insert(b.top);
                            world.bodies.push(b);
                        }
                    }
                }
                None => self.refuse(top),
            }
        }
        world.bodies.len() > before
    }

    /// What object `top` is known to weigh, and to take to keep moving, if it
    /// is still what it was.
    fn weight(&self, doc: &Value, top: usize, gravity: f32) -> Option<(f32, f32)> {
        let (what, mass, drag) = *self.weighs.get(&top)?;
        (what == what_it_is(doc, top, gravity)).then_some((mass, drag))
    }

    /// It stays where it is, until the walker lets go of it.
    fn refuse(&mut self, top: usize) {
        if let Some(t) = self.tried.get_mut(&top) {
            (t.from, t.no) = (None, true);
        }
    }

    /// The bodies to be made to shove object `o` along `push`: it and what
    /// rests on it (None: it is to stay, too heavy, or a step to step onto).
    #[allow(clippy::too_many_arguments)]
    fn heave(&mut self, ctx: &Ctx, regs: &mut Regs, g: &Game, w: &Walker, doc: &Value, world: &World, (o, push): (u32, Vec3), make: Make) -> Option<Vec<Body>> {
        let scene = ctx.scene;
        let (ob, gravity) = (&scene.objects[o as usize], scene.gravity);
        let most = ENOUGH * w.force;
        let known = self.weight(doc, ob.doc_index, gravity);
        if known.unwrap_or_else(|| at_least(doc, ob, gravity)).1 > most {
            return None;
        }
        // (low and heavy: it steps onto it, as onto anything else)
        let step = |mass: f32, regs: &mut Regs| {
            mass > STEP_ON * w.force / crate::scene::EARTH_GRAVITY && g.grounded && ledge(&mut Probe::new(ctx, regs).framed(g.frame), g.feet, g.height, g.to_own(d3(push))).is_some()
        };
        if known.is_some_and(|k| step(k.0, regs)) {
            return None;
        }
        let mut b = make(o)?;
        b.obj = Some(o);
        let (mass, drag) = (b.mass, b.drag(gravity));
        self.weighs.insert(ob.doc_index, (what_it_is(doc, ob.doc_index, gravity), mass, drag));
        if drag > most || (known.is_none() && step(mass, regs)) {
            return None;
        }
        // (nothing holds it but itself: a push that would hardly show is not
        // worth the waking)
        if (w.force - drag) / mass < 0.05 * (g.height / HUMAN) as f32 * crate::scene::EARTH_GRAVITY {
            return None;
        }
        let (load, mut bodies) = self.load(scene, doc, world, ob.doc_index, most - drag, make)?;
        b.set_off(w.force - drag - load);
        bodies.push(b);
        Some(bodies)
    }

    /// What rests on object `top`, and on that, and so on, as bodies, and
    /// how much more push it takes to move `top` with all of that on it;
    /// None when that is more than `most`.
    fn load(&mut self, scene: &Scene, doc: &Value, world: &World, top: usize, most: f32, make: Make) -> Option<(f32, Vec<Body>)> {
        let friction = doc.get("objects").and_then(|o| o.get(top)).and_then(|n| n.get("friction")).and_then(Value::as_f64).unwrap_or(0.5) as f32;
        let share = friction * scene.gravity.abs();
        // (by the guess first: a pile far too heavy costs no body)
        let (mut under, mut seen, mut on, mut sum) = (vec![top], HashSet::from([top]), Vec::new(), 0.0);
        while let Some(t) = under.pop() {
            let b = box_of(scene, t);
            for (i, o) in scene.objects.iter().enumerate() {
                if o.locked || o.ghost || seen.contains(&o.doc_index) || world.find(o.doc_index).is_some() || !rests_on(doc, o, &b) {
                    continue;
                }
                seen.insert(o.doc_index);
                sum += share * self.weight(doc, o.doc_index, scene.gravity).unwrap_or_else(|| at_least(doc, o, scene.gravity)).0;
                if sum > most {
                    return None;
                }
                under.push(o.doc_index);
                on.push(i as u32);
            }
        }
        let mut bodies: Vec<Body> = Vec::new();
        for i in on {
            let Some(mut body) = make(i) else { continue };
            self.weighs.insert(body.top, (what_it_is(doc, body.top, scene.gravity), body.mass, body.drag(scene.gravity)));
            body.obj = Some(i);
            body.shoved = true;
            bodies.push(body);
        }
        let sum = share * bodies.iter().map(|b| b.mass).sum::<f32>();
        (sum <= most).then_some((sum, bodies))
    }

    /// After the walker's step: where the bodies meet it in the physics'
    /// next, and what it stands on.
    pub fn stand(&mut self, scene: &Scene, g: &Game, (yaw, input): (f32, &Input), doc: &Value, world: &mut World) {
        let mut w = walker(g, going(g, yaw, input));
        // (not on through what stopped it: the room it makes ahead of itself
        // would be made behind a wall)
        for _ in 0..2 {
            for (o, n) in &g.against {
                let fast = scene.objects.get(*o as usize).is_none_or(|o| world.find(o.doc_index).is_none());
                let n = v3(g.to_world(*n));
                let into = w.want.dot(n);
                if fast && into < 0.0 {
                    w.want = w.want - n * into;
                }
            }
        }
        world.walker = Some(w);
        self.stands = g.on.filter(|_| g.grounded).and_then(|o| {
            let o = scene.objects.get(o as usize).filter(|o| !o.locked)?;
            place_of(doc, o.doc_index).map(|(x, r)| (o.doc_index, x, r))
        });
    }
}

/// Which way a distance grows at `p`, from taps `eps` either side.
fn gradient(p: Vec3, eps: f32, dist: &mut dyn FnMut(V8) -> [f32; 8]) -> Vec3 {
    let tap = |axis: usize| F8::from_array(std::array::from_fn(|i| p.to_array()[axis] + if i / 2 == axis { [eps, -eps][i % 2] } else { 0.0 }));
    let d = dist(V8::new(tap(0), tap(1), tap(2)));
    Vec3::new(d[0] - d[1], d[2] - d[3], d[4] - d[5]).normalize()
}

impl App {
    /// The walker's step among what can move: before it, what it is about to
    /// walk into is woken
    /// (Edit > Physics on drop off: nothing is; what is moving is still
    /// met). The scene held still, nothing gives way.
    pub(super) fn before_walk(&mut self, yaw: f32, input: &Input, dt: f32) {
        let now = self.now();
        let cam = self.view_cam();
        let (shoving, still) = (self.physics && self.paused.is_none(), self.paused.is_some());
        let App { game: Some(g), shove, world, doc, scene, settings, placed, emitters, .. } = self else { return };
        if still {
            return;
        }
        shove.ride(g, &doc.v);
        if !shoving {
            return;
        }
        let scene = scene.clone();
        let woken = crate::render::view_query(&scene, &cam, settings, |ctx, regs| {
            shove.press(ctx, regs, g, (yaw, input), &doc.v, world, (now, dt), &mut |o| {
                let top = scene.objects.get(o as usize)?.doc_index;
                if top >= emitter::BASE {
                    return emitters.wake(&doc.v, top);
                }
                physics::body_of(&doc.v, top)
            })
        });
        for b in &world.bodies {
            placed.0.remove(&b.top);
        }
        if woken && !(shove.spoken && doc.can_undo()) {
            // (one undo step back to before anything was shoved)
            shove.spoken = true;
            doc.step("shove things");
            self.say("things give way as you walk into them (back in editing, Ctrl+Z puts them back)");
        }
    }

    /// And after it.
    pub(super) fn after_walk(&mut self, yaw: f32, input: &Input) {
        let App { game: Some(g), shove, world, doc, scene, .. } = self else { return };
        shove.stand(scene, g, (yaw, input), &doc.v, world);
    }

    /// After the physics' step: along with what it stands on, before the frame
    /// is drawn (carried at its own next step, it was a frame behind, by more
    /// or less as the frames came, and what it stood on shook under it).
    pub(super) fn ride_on(&mut self) {
        let App { game: Some(g), shove, doc, cam, game_eye, .. } = self else { return };
        if shove.ride(g, &doc.v) {
            cam.set_exact(g.eye());
            *game_eye = cam.exact();
        }
    }

    /// Nothing walks here any more, or what it shoved is not where it was
    /// (the document changed under it).
    pub(super) fn forget_walker(&mut self) {
        self.world.walker = None;
        self.world.stubborn.clear();
        self.shove = Shove::default();
    }
}

#[cfg(test)]
mod tests {
    use super::super::physics::{Heard, Other};
    use super::*;
    use crate::camera::Camera;
    use crate::render::view_query;
    use crate::scene::TerrainCache;
    use crate::settings::Settings;
    use serde_json::json;

    /// The viewer's frames without the viewer: the walker's step, the
    /// physics', and the scene compiled anew when something has moved.
    struct Play {
        doc: Value,
        scene: Scene,
        world: World,
        g: Game,
        shove: Shove,
        cache: TerrainCache,
        t: f64,
        yaw: f32,
        /// bodies made, and scenes compiled
        made: usize,
        compiled: usize,
        /// what the shoving took of each frame (ms)
        took: Vec<f64>,
    }

    const GO: Input = Input { forward: 1.0, right: 0.0, run: false, jet: false, jump: false, grow: 0.0, fast: false };
    const IDLE: Input = Input { forward: 0.0, ..GO };
    const DT: f32 = 1.0 / 60.0;

    impl Play {
        /// A walker `tall`, its feet at `feet`, among `objects` (looking
        /// along -z).
        fn new(objects: Value, feet: D3, tall: f64) -> Play {
            Play::framed(objects, feet, tall, None)
        }

        fn framed(objects: Value, feet: D3, tall: f64, frame: Option<super::super::game::M3>) -> Play {
            Play::of(json!({ "objects": objects }), feet, tall, frame)
        }

        fn of(doc: Value, feet: D3, tall: f64, frame: Option<super::super::game::M3>) -> Play {
            let mut cache = TerrainCache::default();
            let scene = Scene::from_value(&doc, &mut cache).unwrap();
            let g = view_query(&scene, &camera(feet), &Settings::default(), |c, r| Game::stand_in(&mut Probe::new(c, r), feet, tall, frame));
            Play { doc, scene, world: World::default(), g, shove: Shove::default(), cache, t: 0.0, yaw: 0.0, made: 0, compiled: 0, took: Vec::new() }
        }

        fn frame(&mut self, input: Input, dt: f32) {
            let s = Settings::default();
            let cam = camera(self.g.eye());
            let Play { doc, scene, world, g, shove, made, t, yaw, took, .. } = self;
            let began = std::time::Instant::now();
            shove.ride(g, doc);
            view_query(scene, &cam, &s, |c, r| {
                shove.press(c, r, g, (*yaw, &input), doc, world, (*t, dt), &mut |o| {
                    *made += 1;
                    physics::body_of(doc, scene.objects[o as usize].doc_index)
                })
            });
            let press = began.elapsed();
            {
                let loose = loose(scene, world);
                view_query(scene, &cam, &s, |c, r| g.step(&mut Probe::new(c, r).among(&loose), (*yaw, 0.0), &input, dt as f64, scene.gravity as f64, None));
            }
            let began = std::time::Instant::now();
            shove.stand(scene, g, (*yaw, &input), doc, world);
            took.push((press + began.elapsed()).as_secs_f64() * 1e3);
            for b in &mut world.bodies {
                b.obj = scene.objects.iter().position(|o| o.doc_index == b.top).map(|i| i as u32);
            }
            world.time = *t as f32;
            world.step(scene, &s, dt, &mut |o| {
                let o = scene.objects.get(o as usize).filter(|o| !o.locked)?;
                *made += 1;
                physics::body_of(doc, o.doc_index)
            });
            self.t += dt as f64;
            if self.world.bodies.is_empty() {
                return;
            }
            for b in &self.world.bodies {
                let (pos, rot) = b.placement();
                self.doc["objects"][b.top]["position"] = json!(pos);
                self.doc["objects"][b.top]["rotation"] = json!(rot);
            }
            self.world.bodies.retain(|b| !b.asleep());
            self.shove.ride(&mut self.g, &self.doc);
            self.scene = Scene::from_value(&self.doc, &mut self.cache).unwrap();
            self.compiled += 1;
            self.g.stir();
        }

        fn run(&mut self, input: Input, secs: f32) {
            for _ in 0..(secs / DT).round() as usize {
                self.frame(input, DT);
            }
        }

        /// Where object `top` is.
        fn at(&self, top: usize) -> Vec3 {
            place_of(&self.doc, top).unwrap().0
        }

        /// How deep the walker is in anything, of its radius (0: in nothing).
        fn inside(&self) -> f64 {
            let (h, r) = (self.g.height, RADIUS * self.g.height);
            let (f, up) = (self.g.feet_world(), self.g.up());
            let c = [r, 0.5 * h, h - r].map(|y| v3([0, 1, 2].map(|k| f[k] + up[k] * y)));
            view_query(&self.scene, &camera(self.g.eye()), &Settings::default(), |ctx, regs| {
                c.iter().map(|p| 1.0 - crate::render::trace::dist_query(ctx, regs, V8::splat(*p), 2.0 * r as f32, M8::none_set(), &[]).0.lane(0) as f64 / r).fold(0.0, f64::max)
            })
        }
    }

    fn camera(eye: D3) -> Camera {
        let mut c = Camera::new(Vec3::ZERO, 0.0, 0.0, 60.0);
        c.set_exact(eye);
        c.setup(640, 360);
        c
    }

    fn floor() -> Value {
        json!({ "type": "plane", "locked": true })
    }

    /// A crate of `size` (its place its middle) that weighs `mass`.
    fn crate_of(size: [f64; 3], at: [f64; 3], mass: f64) -> Value {
        json!({ "type": "box", "size": size, "position": at, "mass": mass })
    }

    /// What is walked into gives way, the slower the heavier; what is too
    /// heavy, or locked, stays asleep where it is. The walker goes no
    /// farther than what it shoves, and is never inside it.
    #[test]
    fn things_give_way_by_their_weight() {
        let push = |mass: f64, locked: bool| {
            let mut c = crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.2], mass);
            c["locked"] = json!(locked);
            let mut p = Play::new(json!([floor(), c]), [0.0; 3], 1.8);
            let mut deep = 0.0f64;
            for _ in 0..120 {
                p.frame(GO, DT);
                deep = deep.max(p.inside());
            }
            assert!(deep < 0.1, "{mass} kg: the walker was {deep:.2} of its radius inside something");
            let went = -1.2 - p.at(1).z;
            let gap = p.g.feet_world()[2] as f32 - 0.36 - (p.at(1).z + 0.3);
            assert!(gap > -0.02 && (gap < 0.08 || mass < 5.0), "{mass} kg: {gap} m between the walker and what it shoves");
            (went, p)
        };
        let far: Vec<f32> = [1.0, 20.0, 60.0, 100.0, 125.0].iter().map(|m| push(*m, false).0).collect();
        eprintln!("1, 20, 60, 100, 125 kg shoved for 2 s: {far:.2?} m");
        assert!(far.windows(2).all(|w| w[1] < w[0] - 0.1), "the heavier the less far: {far:?}");
        assert!(far[0] > 3.0 && far[4] < 1.0 && far[4] > 0.05, "{far:?}");
        for (mass, locked) in [(400.0, false), (1.0, true)] {
            let (went, p) = push(mass, locked);
            assert!(went == 0.0 && p.compiled == 0 && p.world.bodies.is_empty(), "{mass} kg, locked {locked}: went {went} m, {} scenes", p.compiled);
            assert!(p.made <= 1, "{} bodies made to find that out", p.made);
            assert!(p.g.feet_world()[2] < -0.5, "the walker should be at it");
        }
    }

    /// The same at any size: a walker a fifth as tall shoves a crate a
    /// fifth as large, of the same stuff, as far for its height; and one
    /// that is small beside it does not move a person's crate, nor wake it.
    #[test]
    fn it_shoves_what_its_size_allows() {
        let far = |s: f64| {
            let mut p = Play::new(json!([floor(), crate_of([0.6 * s, 1.2 * s, 0.6 * s], [0.0, 0.6 * s, -1.2 * s], 40.0 * s * s * s)]), [0.0; 3], 1.8 * s);
            p.run(GO, 2.0);
            assert!(p.inside() < 0.15, "{s}: inside by {}", p.inside());
            (-1.2 * s - p.at(1).z as f64) / s
        };
        let (person, giant, small) = (far(1.0), far(5.0), far(0.2));
        eprintln!("a crate of its own scale, 2 s: a person {person:.2}, 9 m tall {giant:.2}, 36 cm tall {small:.2} (person's metres)");
        assert!(person > 1.0 && (giant / person - 1.0).abs() < 0.35 && small > 0.3 * person, "{person} {giant} {small}");
        for tall in [0.3, 0.02, 1e-4, 1e-8] {
            let mut p = Play::new(json!([floor(), crate_of([0.6; 3], [0.0, 0.3, -0.3 - 0.4 * tall], 20.0)]), [0.0; 3], tall);
            p.run(GO, 0.5);
            assert!(p.compiled == 0 && p.made <= 1 && p.world.bodies.is_empty(), "{tall} m tall: {} bodies made", p.made);
            assert!(p.g.vel.iter().all(|v| v.is_finite()));
        }
    }

    /// Shoving goes evenly, however unevenly the frames come: the walker
    /// neither starts and stops behind what it shoves nor bounces off it.
    #[test]
    fn shoving_is_smooth() {
        for mass in [2.0, 20.0, 80.0] {
            for uneven in [false, true] {
                let mut p = Play::new(json!([floor(), crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.2], mass)]), [0.0; 3], 1.8);
                let mut speeds = Vec::new();
                for f in 0..180 {
                    let dt = if uneven { [0.012, 0.021, 0.016, 0.026, 0.014][f % 5] } else { DT };
                    let z = p.g.feet_world()[2];
                    p.frame(GO, dt);
                    if f >= 90 {
                        speeds.push((z - p.g.feet_world()[2]) as f32 / dt);
                    }
                }
                let mean = speeds.iter().sum::<f32>() / speeds.len() as f32;
                let off = speeds.iter().map(|v| (v - mean).abs()).fold(0.0, f32::max);
                eprintln!("{mass} kg, uneven frames {uneven}: {mean:.2} m/s, off by {off:.3} at most");
                assert!(mean > 0.3 && off < if uneven { 0.45 } else { 0.1 } * mean, "{mass} kg, uneven {uneven}: {mean} m/s, off by {off}: {speeds:.2?}");
            }
        }
    }

    /// A pile too heavy to shove is left asleep, whole, however long one
    /// leans on it, and the walker comes to rest there; one not too heavy
    /// goes with all that is on it, and nothing is left hanging in the air.
    #[test]
    fn a_pile_is_woken_for_something_or_not_at_all() {
        let pile = |mass: f64| {
            let mut all = vec![floor()];
            for k in 0..5 {
                all.push(crate_of([0.8, 0.4, 0.8], [0.0, 0.2 + 0.4 * k as f64, -1.3], mass));
            }
            Play::new(Value::Array(all), [0.0; 3], 1.8)
        };
        let mut p = pile(45.0);
        p.run(GO, 3.0);
        assert!(p.compiled == 0 && p.world.bodies.is_empty(), "{} scenes compiled for nothing", p.compiled);
        assert!(p.made <= 5, "{} bodies made to find that out", p.made);
        p.run(IDLE, 1.0);
        assert!(p.g.resting, "it should have come to rest");
        let mut p = pile(4.0);
        p.run(GO, 1.0);
        p.run(IDLE, 6.0);
        assert!(p.at(1).z < -1.6, "the pile should have moved: {:?}", p.at(1));
        assert!(p.world.bodies.is_empty(), "{} still moving", p.world.bodies.len());
        for k in 1..=5 {
            // (each on the floor or on another, whichever side it lies on)
            let b = box_of(&p.scene, k);
            let on = |o: Aabb| (b.min.y - o.max.y).abs() < 0.05 && b.min.x < o.max.x && o.min.x < b.max.x && b.min.z < o.max.z && o.min.z < b.max.z;
            let held = b.min.y < 0.05 || (1..=5).any(|j| j != k && on(box_of(&p.scene, j))) || leans(&p.doc, k);
            assert!(held, "crate {k} hangs: {b:?}");
        }
    }

    /// Beside something that stays, what could be shoved is left asleep: a
    /// box flush with a wall it runs into with half its breadth.
    #[test]
    fn nothing_is_nudged_beside_a_wall() {
        let wall = json!({ "type": "box", "size": [2, 3, 0.6], "position": [1.0, 1.5, -1.3], "locked": true });
        let mut p = Play::new(json!([floor(), wall, crate_of([0.6, 1.2, 0.6], [-0.305, 0.6, -1.3], 5.0)]), [0.0; 3], 1.8);
        p.run(GO, 2.0);
        assert!(p.compiled == 0 && p.world.bodies.is_empty(), "{} scenes compiled for nothing", p.compiled);
    }

    /// Something small on a crate, that none of the points the crate is
    /// felt out by touches, goes with it or falls off it.
    #[test]
    fn what_stands_on_it_does_not_stay_in_the_air() {
        let cup = json!({ "type": "sphere", "radius": 0.03, "position": [0.21, 1.23, -1.33], "friction": 0.9 });
        let mut p = Play::new(json!([floor(), crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.2], 15.0), cup]), [0.0; 3], 1.8);
        p.run(GO, 1.5);
        p.run(IDLE, 4.0);
        let (c, b) = (p.at(1), p.at(2));
        assert!(c.z < -2.0, "the crate went to {c:?}");
        assert!((b.x - c.x).abs() < 0.32 && (b.z - c.z).abs() < 0.32 || b.y < 0.05, "the ball hangs at {b:?}, the crate at {c:?}");
    }

    /// A row of crates goes as one when the push is enough for all of
    /// them; when it is not, none of them moves, and it is not tried for
    /// ever.
    #[test]
    fn a_row_goes_together_or_not_at_all() {
        let row = |mass: f64| {
            let mut all = vec![floor()];
            for k in 0..3 {
                all.push(crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.2 - 0.601 * k as f64], mass));
            }
            let mut p = Play::new(Value::Array(all), [0.0; 3], 1.8);
            p.run(GO, 3.0);
            p
        };
        let p = row(15.0);
        assert!((1..=3).all(|k| p.at(k).z < -1.7 - 0.6 * (k - 1) as f32), "{:?} {:?} {:?}", p.at(1), p.at(2), p.at(3));
        let mut p = row(90.0);
        assert!((1..=3).all(|k| (p.at(k).z + 1.2 + 0.601 * (k - 1) as f32).abs() < 0.03), "{:?} {:?} {:?}", p.at(1), p.at(2), p.at(3));
        let compiled = p.compiled;
        p.run(GO, 3.0);
        assert!(p.compiled == compiled, "{} scenes compiled leaning on it", p.compiled - compiled);
    }

    /// A group is shoved as the one thing it is, whichever of its members the
    /// walker meets, two at once too; a heavy one stays, asleep.
    #[test]
    fn a_group_goes_as_one() {
        let push = |mass: f64| {
            let part = |x: f64| json!({ "type": "box", "size": [0.4, 1.2, 0.5], "position": [x, 0.6, 0.0] });
            let mut p = Play::new(json!([floor(), { "type": "group", "position": [0.0, 0.0, -1.2], "mass": mass, "children": [part(-0.2), part(0.2)] }]), [0.0; 3], 1.8);
            assert_eq!(p.scene.objects.iter().filter(|o| o.doc_index == 1).count(), 2, "it should compile to two objects");
            p.run(GO, 2.0);
            (-1.2 - p.at(1).z, p.compiled, p.inside())
        };
        let (light, heavy) = (push(15.0), push(500.0));
        assert!(light.0 > 2.0 && light.2 < 0.1, "a light one went {} m, the walker {} inside", light.0, light.2);
        assert!(heavy.0 == 0.0 && heavy.1 == 0, "a heavy one went {} m", heavy.0);
    }

    /// What the shoving costs a frame, walking through the physics scene:
    /// cargo test --release what_shoving_costs -- --ignored --nocapture
    #[test]
    #[ignore = "a measurement"]
    fn what_shoving_costs() {
        let doc: Value = serde_json::from_slice(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/saves/physics.json")).unwrap()).unwrap();
        let at = doc["objects"].as_array().unwrap().iter().filter(|o| o["type"] == "box").filter_map(|o| super::super::doc::as_vec3(o.get("position")?)).next().unwrap();
        for back in [3.0, 6.0] {
            let mut p = Play::of(doc.clone(), [at[0], at[1] + 0.5, at[2] + back], 1.8, None);
            p.run(IDLE, 1.0);
            p.took.clear();
            p.run(GO, 5.0);
            let went = p.g.feet_world();
            p.took.sort_by(f64::total_cmp);
            let n = p.took.len();
            eprintln!("{} objects, to {went:.1?}, {} bodies made, {} frames of {n} with something moving: median {:.3} ms, 99% {:.3}, worst {:.3}", p.scene.objects.len(), p.made, p.compiled, p.took[n / 2], p.took[n * 99 / 100], p.took[n - 1]);
        }
    }

    /// Low things: a heavy one is a step up, a light one is kicked along; a
    /// ball is kicked and rolls on; a rug is walked over.
    #[test]
    fn steps_and_balls_and_rugs() {
        let walk = |o: Value| {
            let mut p = Play::new(json!([floor(), o]), [0.0; 3], 1.8);
            p.run(GO, 1.0);
            p
        };
        let p = walk(crate_of([2.0, 0.4, 3.0], [0.0, 0.2, -2.4], 300.0));
        assert!(p.at(1).z == -2.4f32 && (p.g.feet_world()[1] - 0.4).abs() < 0.03, "it should stand on it: {:?}", p.g.feet_world());
        let p = walk(crate_of([0.6, 0.4, 0.6], [0.0, 0.2, -1.2], 10.0));
        assert!(p.at(1).z < -1.8 && p.g.feet_world()[1] < 0.03, "it should be shoved: {:?}, the walker at {:?}", p.at(1), p.g.feet_world());
        let mut p = walk(json!({ "type": "sphere", "radius": 0.11, "position": [0.05, 0.11, -1.0], "mass": 0.4 }));
        assert!(p.g.feet_world()[1] < 0.01, "it should not climb the ball");
        let z = p.at(1).z;
        p.run(IDLE, 0.5);
        assert!(z < -2.2 && p.at(1).z < z - 0.2, "the ball should roll on: {z}, then {:?}", p.at(1));
        let p = walk(crate_of([1.5, 0.02, 1.5], [0.0, 0.01, -1.8], 3.0));
        assert!((p.at(1).z + 1.8).abs() < 1e-6 && p.compiled == 0, "the rug should lie still: {:?}", p.at(1));
    }

    /// What is behind a wall, however thin, is not shoved through it, nor
    /// what one stands on or beside by walking on top.
    #[test]
    fn only_what_is_in_the_way() {
        let wall = json!({ "type": "box", "size": [4, 3, 0.005], "position": [0, 1.5, -1.0], "locked": true });
        let mut p = Play::new(json!([floor(), wall, crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.304], 5.0)]), [0.0; 3], 1.8);
        p.run(GO, 1.5);
        assert!(p.compiled == 0 && p.g.feet_world()[2] < -0.6, "shoved through the wall: {:?}", p.at(2));
        // a floor of loose tiles
        let mut tiles = vec![floor()];
        for k in 0..16 {
            tiles.push(crate_of([0.7, 0.3, 0.7], [-0.36 + 0.72 * (k % 2) as f64, 0.15, -0.72 * (k / 2) as f64], 4.0));
        }
        let mut p = Play::new(Value::Array(tiles), [0.0, 0.3, 0.0], 1.8);
        p.run(GO, 1.5);
        assert!(p.compiled == 0 && p.g.feet_world()[2] < -2.5 && p.g.grounded, "the tiles moved: {} scenes, at {:?}", p.compiled, p.g.feet_world());
    }

    /// Standing on what moves, it is taken along: its feet stay on the same
    /// spot of it, to a hair, as it goes, turns and tips; and jumping off
    /// it, it goes on as fast.
    #[test]
    fn it_rides_what_it_stands_on() {
        let deck = json!({ "type": "box", "size": [3, 0.4, 3], "position": [0, 1.0, 0], "mass": 500, "gravity": false });
        let mut p = Play::new(json!([floor(), deck]), [0.5, 1.2, 0.4], 1.8);
        p.run(IDLE, 0.1);
        let mut b = physics::body_of(&p.doc, 1).unwrap();
        b.v = Vec3::new(1.5, 0.2, -0.5);
        b.w = Vec3::new(0.03, 0.5, 0.0);
        p.world.bodies.push(b);
        let spot = |p: &Play| {
            let (x, r) = place_of(&p.doc, 1).unwrap();
            r.transpose().apply(v3(p.g.feet_world()) - x)
        };
        // (on it as it is drawn, at the end of each frame)
        let mut last = spot(&p);
        let (start, mut worst) = (last, 0.0f32);
        for f in 0..90 {
            p.frame(IDLE, [0.012, 0.02, 0.016][f % 3]);
            let now = spot(&p);
            worst = worst.max((now - last).length());
            last = now;
            assert!(p.g.grounded, "it fell off at frame {f}");
        }
        eprintln!("on a deck: {worst:.5} m between frames at most, {:.4} m in all, the deck at {:?}", (last - start).length(), p.at(1));
        // (what floats is slowed by the air)
        assert!(p.at(1).x > 0.3, "the deck should have been under way: {:?}", p.at(1));
        assert!(worst < 2e-3 && (last - start).length() < 0.03, "{worst} m between frames, {} in all", (last - start).length());
        p.world.bodies[0].v = Vec3::new(1.2, 0.0, 0.0);
        p.frame(IDLE, DT);
        p.frame(IDLE, DT);
        let v = p.world.bodies[0].v;
        assert!(v.x > 0.8 && p.g.grounded);
        p.frame(Input { jump: true, ..IDLE }, DT);
        assert!((p.g.vel[0] as f32 - v.x).abs() < 0.3 * v.x, "jumping off, it goes on at {} m/s, not {}", p.g.vel[0], v.x);
    }

    /// An object deleted under it (over MCP, say) shifts the others' places in
    /// the document: it is not carried off by, nor weighs, what is there now.
    #[test]
    fn it_starts_over_when_things_are_deleted() {
        let mut p = Play::new(json!([floor(), crate_of([0.2; 3], [5.0, 0.1, 5.0], 1.0), crate_of([2.0, 0.4, 2.0], [0.0, 0.2, 0.0], 400.0), crate_of([0.4; 3], [-5.0, 0.2, 5.0], 1.0)]), [0.0, 0.4, 0.0], 1.8);
        p.run(IDLE, 0.2);
        assert_eq!(p.shove.stands.map(|s| s.0), Some(2));
        p.shove.weighs.insert(2, (0, 400.0, 2000.0));
        p.doc["objects"].as_array_mut().unwrap().remove(1);
        p.scene = Scene::from_value(&p.doc, &mut p.cache).unwrap();
        let from = p.g.feet_world();
        p.frame(IDLE, DT);
        assert_eq!(p.g.feet_world(), from);
        assert!(p.shove.weighs.is_empty() && p.shove.stands.map(|s| s.0) == Some(1));
    }

    /// What something weighs is looked at again when it has been edited: a
    /// crate it could not move goes once it is made light (its own mass, its
    /// material's density, less gravity), let go of meanwhile or not; and one
    /// made heavy stays.
    #[test]
    fn it_notices_what_was_made_lighter() {
        let make = |c: Value| {
            Play::of(json!({ "objects": [floor(), c], "materials": { "stuff": { "density": 2500 } }, "environment": {} }), [0.0; 3], 1.8, None)
        };
        let of = |mass: Option<f64>| {
            let mut c = crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.2], 0.0);
            match mass {
                Some(m) => c["mass"] = json!(m),
                None => {
                    c.as_object_mut().unwrap().remove("mass");
                    c["material"] = json!("stuff");
                }
            }
            c
        };
        type Edit = fn(&mut Value);
        let edits: [(&str, Option<f64>, Edit); 4] = [
            ("its mass", Some(400.0), |d| d["objects"][1]["mass"] = json!(20.0)),
            ("its friction", Some(200.0), |d| d["objects"][1]["friction"] = json!(0.05)),
            ("its material's density", None, |d| d["materials"]["stuff"]["density"] = json!(40.0)),
            ("the gravity", Some(200.0), |d| d["environment"]["gravity"] = json!(1.62)),
        ];
        let mut stays = Vec::new();
        for (name, mass, edit) in edits {
            for wait in [0.0, 1.0] {
                let mut p = make(of(mass));
                p.run(GO, 1.0);
                assert!(p.at(1).z == -1.2f32 && p.compiled == 0, "{name}: it should not go yet");
                p.run(IDLE, wait);
                edit(&mut p.doc);
                p.scene = Scene::from_value(&p.doc, &mut p.cache).unwrap();
                p.run(GO, 2.0);
                if p.at(1).z > -1.4 {
                    stays.push(format!("{name} made less, let go of for {wait} s"));
                }
            }
        }
        assert!(stays.is_empty(), "it still does not go:\n{}", stays.join("\n"));
        let mut p = make(of(Some(20.0)));
        p.run(GO, 1.0);
        p.run(IDLE, 2.0);
        assert!(p.world.bodies.is_empty() && p.at(1).z < -1.4);
        p.doc["objects"][1]["mass"] = json!(400.0);
        p.scene = Scene::from_value(&p.doc, &mut p.cache).unwrap();
        let (z, compiled) = (p.at(1).z, p.compiled);
        p.run(GO, 2.0);
        assert!(p.at(1).z == z && p.compiled == compiled, "made heavy, it goes on from {z} to {}", p.at(1).z);
    }

    /// Carried along by what it stands on it takes no steps; walking about
    /// on that, as many as on the ground.
    #[test]
    fn it_takes_no_steps_where_it_is_carried() {
        let count = |input: Input, fast: f32| {
            let deck = json!({ "type": "box", "size": [40, 0.4, 40], "position": [0, 1.0, 0], "mass": 500, "gravity": false });
            let mut p = Play::new(json!([floor(), deck]), [0.0, 1.2, 0.0], 1.8);
            p.run(IDLE, 0.1);
            let mut walk = super::super::sound::Walk::of(&p.g);
            let mut steps = 0;
            for _ in 0..180 {
                if fast > 0.0 {
                    if p.world.bodies.is_empty() {
                        p.world.bodies.push(physics::body_of(&p.doc, 1).unwrap());
                    }
                    p.world.bodies[0].v = Vec3::new(fast, 0.0, 0.0);
                }
                p.frame(input, DT);
                let (now, step) = walk.next(&p.g);
                walk = now;
                steps += step.is_some() as usize;
            }
            (steps, p.g.feet_world()[0])
        };
        let (idle, went) = count(IDLE, 2.0);
        assert!(went > 4.0, "it should have been carried: {went} m");
        assert_eq!(idle, 0, "steps, standing on what goes {went} m");
        let (ground, _) = count(GO, 0.0);
        let (deck, _) = count(GO, 2.0);
        assert!(ground >= 6 && ground.abs_diff(deck) <= 1, "{ground} steps on the ground, {deck} on the deck");
    }

    /// When game mode ends, what the walker was pushing is no longer being
    /// pushed: it slides to a stop like anything else.
    #[test]
    fn nothing_is_pushed_once_the_walker_has_gone() {
        let mut p = Play::new(json!([floor(), crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.2], 20.0)]), [0.0; 3], 1.8);
        p.run(GO, 0.7);
        assert!(p.world.bodies.iter().any(Body::yields), "it should be pushing it");
        p.world.walker = None;
        let Play { doc, scene, world, .. } = &mut p;
        world.step(scene, &Settings::default(), DT, &mut |_| None);
        assert!(!world.bodies.is_empty() && !world.bodies.iter().any(Body::yields), "still pushed, by nobody: {}", doc["objects"][1]["position"]);
    }

    /// What falls on its head or is thrown at it does not end up in it, nor
    /// fling it about; in a corner too.
    #[test]
    fn what_comes_at_it_stops() {
        let hit = |o: Value, v: Vec3, walls: bool| {
            let mut all = vec![floor(), o];
            if walls {
                all.push(json!({ "type": "box", "size": [6, 4, 0.5], "position": [0, 2, 0.62], "locked": true }));
                all.push(json!({ "type": "box", "size": [0.5, 4, 6], "position": [0.62, 2, 0], "locked": true }));
            }
            let mut p = Play::new(Value::Array(all), [0.0; 3], 1.8);
            let mut b = physics::body_of(&p.doc, 1).unwrap();
            b.v = v;
            p.world.bodies.push(b);
            let (mut far, mut fast) = (0.0f64, 0.0f64);
            for _ in 0..240 {
                let was = p.g.feet_world();
                p.frame(IDLE, DT);
                let f = p.g.feet_world();
                far = far.max(f[0].hypot(f[2]).max(f[1]));
                fast = fast.max((0..3).map(|k| (f[k] - was[k]).powi(2)).sum::<f64>().sqrt() / DT as f64);
            }
            (p, far, fast)
        };
        let box_at = |at: [f64; 3], mass: f64| crate_of([0.5; 3], at, mass);
        for (name, o, v, walls, most) in [
            ("falls on its head", box_at([0.05, 4.0, 0.0], 20.0), Vec3::ZERO, false, 0.4),
            ("thrown at it", box_at([0.0, 1.0, -3.0], 20.0), Vec3::new(0.0, 1.0, 9.0), false, 0.4),
            ("thrown at it in a corner", box_at([-1.5, 1.0, -1.5], 20.0), Vec3::new(5.0, 1.0, 5.0), true, 0.1),
            ("a heavy one", box_at([0.0, 0.5, -3.0], 300.0), Vec3::new(0.0, 1.0, 6.0), false, 1.5),
        ] {
            let (p, far, fast) = hit(o, v, walls);
            eprintln!("{name}: the walker went {far:.2} m, {fast:.1} m/s at most, ends {:.3} inside", p.inside());
            assert!(p.inside() < 0.1 && far < most && p.g.grounded, "{name}: went {far} m, {fast} m/s, {} inside, at {:?}", p.inside(), p.g.feet_world());
        }
    }

    /// On a floor of its own (a wall), it shoves what is in its way there.
    #[test]
    fn it_shoves_on_a_floor_of_its_own() {
        // (up is +z, forward is +y)
        let frame = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
        let wall = json!({ "type": "box", "size": [10, 10, 1], "position": [0, 5, -0.5], "locked": true });
        let mut o = crate_of([0.6; 3], [0.0, 3.5, 0.35], 10.0);
        o["gravity"] = json!(false);
        let mut p = Play::framed(json!([wall, o]), [0.0, 2.0, 0.0], 1.8, Some(frame));
        assert!(p.g.up()[2] > 0.99 && p.g.grounded);
        p.run(GO, 1.5);
        assert!(p.at(1).y > 4.5 && p.g.feet_world()[1] > 3.0 && p.inside() < 0.1, "the crate at {:?}, the walker at {:?}", p.at(1), p.g.feet_world());
    }

    /// A shove is heard: the touch once, then what slides sliding.
    #[test]
    fn a_shove_is_heard() {
        let mut p = Play::new(json!([floor(), crate_of([0.6, 1.2, 0.6], [0.0, 0.6, -1.2], 20.0)]), [0.0; 3], 1.8);
        p.world.heard = Some(Heard::default());
        let (mut touches, mut slides) = (0, 0);
        for _ in 0..90 {
            p.frame(GO, DT);
            let h = p.world.heard.as_ref().unwrap();
            touches += h.blows.iter().filter(|b| b.b == Other::Walker).count();
            slides += h.rubs.iter().any(|r| r.a == 1 && r.slide > 0.5) as usize;
        }
        assert!(touches == 1 && slides > 40, "{touches} touches, {slides} frames of sliding");
    }
}

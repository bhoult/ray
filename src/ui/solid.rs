//! The scene's objects as solids: where two of them touch, how deep one is in
//! another, and how far one can go before it meets another. An assistant that
//! builds over the control socket places things by it ("on the table", "against
//! the wall") and is told by it what floats and what has sunk in (check.rs).
//!
//! Everything is measured on the surfaces themselves, with the distances the
//! physics and the renderer use: a cart stands on the bridge's deck, not on
//! the box round its parapets.

use super::doc;
use crate::math::{Aabb, Vec3};
use crate::render::trace::object_dist;
use crate::render::vm::Regs;
use crate::render::{Ctx, query};
use crate::scene::{Scene, Shape, tex};
use crate::settings::Settings;
use crate::simd::{F8, M8, V8};
use serde_json::Value;
use std::time::Instant;

/// How near a march comes to a surface to have hit it, metres.
const HIT: f32 = 2e-5;
/// Columns each way over what two objects share, for a first look.
const GRID: usize = 12;
/// Rays each way over an object's box, for the points on its surface.
const POINTS: usize = 11;

pub struct Solids<'a> {
    pub scene: &'a Scene,
    /// per entry of the document's `objects`, what it was compiled to
    parts: Vec<Vec<u32>>,
    /// so many of them are the scene's; the rest are parts of these (whose:
    /// `owners`) by themselves, to be placed by, and in nobody's way
    whole: usize,
    owners: Vec<usize>,
    /// how far each has been moved since
    moved: Vec<Vec3>,
    s: Settings,
    /// when to stop measuring: what is asked for after it is not found (a
    /// tree of hundreds of surfaces takes seconds)
    pub until: Option<Instant>,
}

/// What an object is placed by: one of the others, or all of them (but
/// these).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Other<'a> {
    One(usize),
    AllBut(&'a [usize]),
}

/// How far an object goes until it touches: along the way asked for, less
/// than nothing where it has to come back. And which it then touches.
#[derive(Clone, Copy, Debug)]
pub struct Sweep {
    pub travel: f32,
    pub on: usize,
}

/// Two objects on their way to one another.
struct Pair {
    a: usize,
    b: usize,
    way: Way,
    /// how far `a` has been moved already
    off: Vec3,
    /// what they share, seen along the way
    lo: [f32; 2],
    hi: [f32; 2],
    /// along the way: `a` from its far side to the one that goes first, `b`
    /// from where it begins to its end
    rear: f32,
    front: f32,
    first: f32,
    last: f32,
    size: f32,
}

impl Pair {
    /// From outside `b`.
    fn outside(&self) -> Start {
        Start::At(if self.first.is_finite() { self.first.min(self.rear) - self.size * 0.1 } else { self.rear - 1e3 })
    }

    fn boxes_meet(&self) -> Sweep {
        Sweep { travel: self.first - self.front, on: self.b }
    }
}

/// From where in each column the other is looked for.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// from here on along the way
    At(f32),
    /// from a little behind the surface that comes to stand on it
    Own,
}

/// What some columns have (fewer than asked for: the time was up).
struct Seen {
    found: Vec<Option<Sweep>>,
    /// `a` is in one of them at all; one began inside `b`
    mine: bool,
    within: bool,
}

/// What is less than this at the edge of a thing so wide is beside it.
fn hair(wide: f32) -> f32 {
    (wide * 0.002).min(0.002)
}

/// A move shorter than this is none, of a thing so large: what stands a hair
/// off is left as it is written (as Set down leaves it).
pub fn still(size: f32) -> f32 {
    (size * 0.01).clamp(0.0, 0.0015)
}

/// Two objects, one beside the other: metres between them, less than nothing
/// where one is in the other (how deep). `buried`: all of the one's surface
/// is inside the other, or (the second) all of the other's inside the one.
#[derive(Clone, Copy, Debug)]
pub struct Meeting {
    pub apart: f32,
    pub buried: [bool; 2],
}

/// One of the six ways along the axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Way {
    pub axis: usize,
    pub sign: f32,
}

pub const DOWN: Way = Way { axis: 1, sign: -1.0 };
pub const UP: Way = Way { axis: 1, sign: 1.0 };

impl Way {
    pub fn all() -> [Way; 6] {
        std::array::from_fn(|i| Way { axis: i / 2, sign: if i % 2 == 0 { 1.0 } else { -1.0 } })
    }

    pub fn back(self) -> Way {
        Way { sign: -self.sign, ..self }
    }

    pub fn dir(self) -> Vec3 {
        let mut d = [0.0; 3];
        d[self.axis] = self.sign;
        Vec3::from_array(d)
    }

    /// The point this far along, and at `u`, `v` on the two other axes.
    fn point(self, along: f32, u: f32, v: f32) -> Vec3 {
        let mut p = [0.0; 3];
        p[self.axis] = along * self.sign;
        p[(self.axis + 1) % 3] = u;
        p[(self.axis + 2) % 3] = v;
        Vec3::from_array(p)
    }

    /// A box from first to last along this way.
    fn span(self, b: Aabb) -> (f32, f32) {
        let (lo, hi) = (b.min.get(self.axis), b.max.get(self.axis));
        if self.sign > 0.0 { (lo, hi) } else { (-hi, -lo) }
    }

    /// The box across it: least and greatest on the two other axes.
    fn across(self, b: Aabb) -> [(f32, f32); 2] {
        [1, 2].map(|k| (b.min.get((self.axis + k) % 3), b.max.get((self.axis + k) % 3)))
    }
}

/// Eight points as the lanes of one (the last again where there are fewer).
fn lanes(p: &[Vec3]) -> V8 {
    let p: [Vec3; 8] = std::array::from_fn(|i| p[i.min(p.len() - 1)]);
    V8::new(F8::from_array(p.map(|p| p.x)), F8::from_array(p.map(|p| p.y)), F8::from_array(p.map(|p| p.z)))
}

/// Eight rays at once from `o` along `d` to where `dist` is nothing: how far
/// each went (none: it met nothing within `far`), and which began inside.
/// `sure`: the distance is one, and no estimate; a ray that runs along the
/// side of a thing has then not come to it, and one that has to go on so to
/// the end meets nothing.
fn march(dist: &mut dyn FnMut(V8) -> F8, sure: bool, o: V8, d: V8, far: F8) -> ([Option<f32>; 8], M8) {
    let mut t = F8::zero();
    let mut hit = M8::none_set();
    let mut inside = M8::none_set();
    // (no step is shorter than what tells two such places apart)
    let least = o.abs().max_comp() * F8::splat(2.5e-7);
    // (up in a wall, a finger's breadth in from its side, that far at a time)
    for step in 0..if sure { 1000 } else { 200 } {
        let r = dist(V8::at(o, d, t));
        if step == 0 {
            inside = r.lt(F8::splat(-HIT));
        }
        let near = r.lt(F8::splat(HIT)).and_not(hit);
        let mut there = near;
        let mut least = least;
        if sure && near.any() {
            // (into it or, a sheet, through it: a little further on it is not
            // as near still)
            let mut leaves = M8::none_set();
            for on in [10.0, 50.0] {
                leaves |= dist(V8::at(o, d, t + F8::splat(HIT * on))).abs().gt(F8::splat(HIT * 1.5));
            }
            there = near & leaves;
            least = F8::select(near.and_not(leaves), F8::splat(HIT * 50.0), least);
        }
        hit |= there;
        t = F8::select(hit, t, t + r.max(F8::splat(HIT * 0.5)).max(least).max(t * 2.5e-7));
        // (written so that a NaN counts as past the end)
        if (hit | !t.lt(far)).all() {
            break;
        }
    }
    let there = hit & t.lt(far);
    (std::array::from_fn(|i| there.lane(i).then(|| t.lane(i))), inside)
}

impl<'a> Solids<'a> {
    /// The solids of `scene`, whose document has `count` objects.
    pub fn new(scene: &'a Scene, count: usize) -> Solids<'a> {
        let mut parts = vec![Vec::new(); count];
        for (i, o) in scene.objects.iter().enumerate() {
            let water = scene.materials.get(o.material as usize).is_some_and(|m| m.tex == tex::WATER);
            if let Some(p) = parts.get_mut(o.doc_index)
                && (!o.ghost || water)
            {
                p.push(i as u32);
            }
        }
        // (a surface's own iterations and no camera's detail: these answers
        // must not depend on where the user looks from)
        Solids { scene, parts, whole: count, owners: Vec::new(), moved: vec![Vec3::ZERO; count], s: Settings::default(), until: None }
    }

    /// `new`, where after the document's objects come parts of some by
    /// themselves (`parts_alone`), `owners` says of which.
    pub fn with_parts(scene: &'a Scene, count: usize, owners: Vec<usize>) -> Solids<'a> {
        let all = Solids::new(scene, count + owners.len());
        Solids { whole: count, owners, ..all }
    }

    /// The object of the document this is, or is a part of.
    pub fn owner(&self, i: usize) -> usize {
        i.checked_sub(self.whole).and_then(|k| self.owners.get(k)).copied().unwrap_or(i)
    }

    pub fn shift(&mut self, top: usize, by: Vec3) {
        for i in 0..self.moved.len() {
            if self.owner(i) == top {
                self.moved[i] += by;
            }
        }
    }

    pub fn moved(&self, top: usize) -> Vec3 {
        self.moved.get(top).copied().unwrap_or(Vec3::ZERO)
    }

    /// Whether there is anything solid of it (not a cloud, a flame, a hidden
    /// object or an emitter's nozzle).
    pub fn solid(&self, top: usize) -> bool {
        self.parts.get(top).is_some_and(|p| !p.is_empty())
    }

    pub fn water(&self, top: usize) -> bool {
        self.parts.get(top).is_some_and(|p| p.iter().any(|&i| self.scene.materials.get(self.scene.objects[i as usize].material as usize).is_some_and(|m| m.tex == tex::WATER)))
    }

    /// Ground: without an end, or a landscape.
    pub fn ground(&self, top: usize) -> bool {
        self.parts.get(top).is_some_and(|p| p.iter().any(|&i| {
            let o = &self.scene.objects[i as usize];
            !o.aabb.is_finite() || matches!(o.shape, Shape::Terrain(_) | Shape::Plane { .. })
        }))
    }

    /// A landscape: uneven, so that what stands on it is let into it.
    pub fn terrain(&self, top: usize) -> bool {
        self.parts.get(top).is_some_and(|p| p.iter().any(|&i| matches!(self.scene.objects[i as usize].shape, Shape::Terrain(_))))
    }

    /// Whether the time is up: what was measured then is only about that.
    pub fn late(&self) -> bool {
        self.until.is_some_and(|t| Instant::now() > t)
    }

    pub fn locked(&self, top: usize) -> bool {
        self.parts.get(top).is_some_and(|p| p.iter().any(|&i| self.scene.objects[i as usize].locked))
    }

    /// The box round it, as compiled (it may be roomier than the object).
    pub fn bounds(&self, top: usize) -> Option<Aabb> {
        let m = self.moved(top);
        let b = self.parts.get(top)?.iter().map(|&i| self.scene.objects[i as usize].aabb).reduce(Aabb::union)?;
        (!b.is_empty()).then(|| Aabb::new(b.min + m, b.max + m))
    }

    /// The boxes of its parts (the first `most` of them): a table's legs, a
    /// lamp's cord, which rays a hand apart pass by.
    fn leaves(&self, top: usize, most: usize) -> Vec<Aabb> {
        let m = self.moved(top);
        let mut out = Vec::new();
        for &i in self.parts.get(top).into_iter().flatten() {
            let o = &self.scene.objects[i as usize];
            match &o.shape {
                Shape::Sdf(p) => out.extend(p.leaf_bounds.iter().map(|l| l.1.intersect(o.aabb))),
                _ => out.push(o.aabb),
            }
            if out.len() >= most {
                break;
            }
        }
        out.truncate(most);
        out.retain(|b| b.is_finite() && !b.is_empty());
        out.into_iter().map(|b| Aabb::new(b.min + m, b.max + m)).collect()
    }

    /// Its distance at eight points.
    fn dist(&self, ctx: &Ctx, regs: &mut Regs, top: usize, p: V8) -> F8 {
        let q = p - V8::splat(self.moved(top));
        let mut best = F8::splat(1e9);
        let many = self.parts[top].len() > 2;
        for &i in &self.parts[top] {
            // (of a tree's hundreds of surfaces, those whose box is further
            // off than one already measured are passed over)
            let b = self.scene.objects[i as usize].aabb;
            if many && b.is_finite() {
                let far = ((q - V8::splat(b.center())).abs() - b.size() * 0.5).max_s(F8::zero()).length();
                if far.gt(best).all() {
                    continue;
                }
            }
            // (a shape whose estimate overshoots is marched in shorter steps)
            let step = self.scene.objects[i as usize].step.clamp(0.05, 1.0);
            let d = object_dist(ctx, regs, i as usize, q, q - V8::splat(ctx.anchor), best, M8::none_set(), false);
            // (the distance to an open sheet is one to a point near the nearest
            // of it, never nothing: a cloth is as thick as that is wrong)
            let d = if let Shape::Nurbs { surf, s, .. } = &self.scene.objects[i as usize].shape
                && !surf.solid
            {
                d - surf.size * s * 3e-4
            } else {
                d
            };
            best = best.min(F8::select(d.gt(F8::zero()), d * step, d));
        }
        best
    }

    /// Whether its distance is one everywhere (`march`).
    fn sure(&self, top: usize) -> bool {
        self.step(top) >= 1.0
    }

    /// How far `a` goes along `way` until it touches `other`. One object:
    /// from where it stands; if it stands in the other, or past it, as if it
    /// came from outside. All of them: `rest`. None where nothing of the
    /// other is in its way at all.
    pub fn sweep(&self, a: usize, other: Other, way: Way) -> Option<Sweep> {
        self.sweep_from(a, other, way, false)
    }

    /// `sweep`, as if it came from `outside` the other in any case.
    pub fn sweep_from(&self, a: usize, other: Other, way: Way, outside: bool) -> Option<Sweep> {
        let b = match other {
            Other::One(b) => b,
            Other::AllBut(but) => return self.rest(a, but, way),
        };
        let p = self.pair(a, b, way, Vec3::ZERO)?;
        query(self.scene, &self.s, |ctx, regs| {
            // (its far side first, so that what is a little in the floor is
            // not taken to be past it)
            let here = if outside { None } else { Some(self.seek(ctx, regs, &p, Start::At(p.rear))).filter(|x| !x.1).and_then(|x| x.0) };
            here.or_else(|| self.seek(ctx, regs, &p, p.outside()).0)
        })
        // (no time to find it: where their boxes meet)
        .or_else(|| (self.late() && p.first.is_finite()).then(|| p.boxes_meet()))
    }

    /// How far `a` goes along `way` to rest on what is there: to stand on
    /// what is below it (or, up, to hang under what is above). The rule is
    /// the one of Edit > Arrange > Set down (measure.rs): it is looked for
    /// from a little behind the surface that comes to stand, at every place of
    /// it, so what stands on the thing or in it is no floor of its. What that
    /// is in there it is sunk in, and comes back out of; but of two things in
    /// one another the lower is the floor, and what it is in only by its side
    /// does not hold it (`held_by`). Where the time is up first it is as far as
    /// is known by then, and never back: a guess lifts nothing.
    fn rest(&self, a: usize, but: &[usize], way: Way) -> Option<Sweep> {
        let mut last: Option<Sweep> = None;
        let mut out = vec![false; self.parts.len()];
        for &b in but {
            out[b] = true;
        }
        // (out of one it may be in the next: a carpet on the floor)
        for _ in 0..4 {
            let gone = last.map_or(0.0, |l| l.travel);
            let mut pairs: Vec<Pair> = (0..self.whole).filter(|&b| !out[b] && !self.water(b)).filter_map(|b| self.pair(a, b, way, way.dir() * gone)).filter(|p| p.last > p.rear).collect();
            // (the nearest first, as far as their boxes say: those further
            // than what is found already need no look)
            pairs.sort_by(|x, y| x.first.total_cmp(&y.first));
            let mut best: Option<Sweep> = None;
            query(self.scene, &self.s, |ctx, regs| {
                for p in &pairs {
                    if best.is_some_and(|b| p.first - p.front >= b.travel) {
                        break;
                    }
                    if let Some(s) = self.seek(ctx, regs, p, Start::Own).0
                        && best.is_none_or(|b| s.travel < b.travel)
                    {
                        best = Some(s);
                    }
                }
            });
            // (no time to find anything: as far as the boxes say it can go)
            if best.is_none() && last.is_none() && self.late() {
                last = pairs.first().map(Pair::boxes_meet);
                break;
            }
            match best {
                Some(b) if last.is_none() || b.travel < 0.0 => last = Some(Sweep { travel: gone + b.travel, ..b }),
                _ => break,
            }
            if best.is_none_or(|b| b.travel > -4.0 * HIT) {
                break;
            }
        }
        last.map(|l| if self.late() { Sweep { travel: l.travel.max(0.0), ..l } } else { l })
    }

    /// Whether `a` is level with the end of `b` along the way or past it: at
    /// its foot, on the way down.
    pub fn past(&self, a: usize, b: usize, way: Way) -> bool {
        self.bounds(a).zip(self.bounds(b)).is_some_and(|(a, b)| way.span(a).1 >= way.span(b).1 - 0.002)
    }

    /// The two on their way to one another, `a` moved by `off` already; none
    /// where they pass each other.
    fn pair(&self, a: usize, b: usize, way: Way, off: Vec3) -> Option<Pair> {
        if a == b || !self.solid(b) {
            return None;
        }
        let (ab, bb) = (self.bounds(a).filter(|b| b.is_finite())?, self.bounds(b)?);
        let ab = Aabb::new(ab.min + off, ab.max + off);
        let (mut lo, mut hi) = ([0.0f32; 2], [0.0f32; 2]);
        for (k, (x, y)) in way.across(ab).iter().zip(way.across(bb)).enumerate() {
            // (what is in the way of a hair of its edge only is beside it: a
            // chest that stands against a wall)
            let hair = hair(x.1 - x.0);
            (lo[k], hi[k]) = ((x.0 + hair).max(y.0), (x.1 - hair).min(y.1));
            if lo[k].partial_cmp(&hi[k]) != Some(std::cmp::Ordering::Less) {
                return None;
            }
        }
        let ((rear, front), (mut first, last)) = (way.span(ab), way.span(bb));
        // (a level ground has no box, but a height)
        if let [i] = self.parts[b][..]
            && let Shape::Plane { n, d } = &self.scene.objects[i as usize].shape
            && n.dot(way.dir()) < -0.999_999
        {
            first = -(d + n.dot(self.moved(b)));
        }
        Some(Pair { a, b, way, off, lo, hi, rear, front, first, last, size: ab.size().max_comp().max(1e-3) })
    }

    /// What each of these columns has: how far `a` can go there.
    fn columns(&self, ctx: &Ctx, regs: &mut Regs, p: &Pair, start: Start, most: &mut Option<f32>, at: &[[f32; 2]]) -> Seen {
        let mut seen = Seen { found: Vec::with_capacity(at.len()), mine: false, within: false };
        let (way, dir) = (p.way, V8::splat(p.way.dir()));
        let off = V8::splat(p.off);
        let room = p.size * 0.01 + 1e-4;
        let ground = self.ground(p.b) && way == DOWN;
        let step = self.step(p.b);
        for eight in at.chunks(8) {
            if self.late() {
                break;
            }
            let along = |x: &dyn Fn(usize) -> f32| lanes(&eight.iter().enumerate().map(|(i, c)| way.point(x(i), c[0], c[1])).collect::<Vec<_>>());
            let (hits, _) = march(&mut |q| self.dist(ctx, regs, p.a, q - off), self.sure(p.a), along(&|_| p.front + room), -dir, F8::splat(p.front - p.rear + room * 2.0));
            if hits.iter().take(eight.len()).all(Option::is_none) {
                seen.found.extend(eight.iter().map(|_| None));
                continue;
            }
            seen.mine = true;
            let mine = hits.map(|t| p.front + room - t.unwrap_or(0.0));
            // from where: the same for all, or behind each one's own surface
            let back = match start {
                Start::At(_) => 0.0,
                Start::Own => HIT * 4.0 + (p.size * 0.02).min(0.003).min((p.front - p.rear) * 0.25),
            };
            let from: [f32; 8] = std::array::from_fn(|i| if let Start::At(f) = start { f } else { mine[i] - back });
            let far = if p.last.is_finite() { (p.last - from.iter().copied().fold(f32::INFINITY, f32::min)).max(0.0) + p.size * 0.1 } else { 1e4 };
            let (theirs, inside) = march(&mut |q| self.dist(ctx, regs, p.b, q), self.sure(p.b), along(&|i| from[i]), dir, F8::splat(far));
            let mut on = theirs.map(|t| t.unwrap_or(f32::INFINITY));
            let within: [bool; 8] = std::array::from_fn(|i| i < eight.len() && hits[i].is_some() && inside.lane(i));
            if within.contains(&true) {
                seen.within = true;
                if let Start::Own = start {
                    // how far that goes from there, on and back
                    let mut out = |d: V8| march(&mut |q| self.dist(ctx, regs, p.b, q) * -step, self.sure(p.b), along(&|i| from[i]), d, F8::splat(1e4)).0.map(|t| t.unwrap_or(f32::INFINITY));
                    let (up, down) = (out(-dir), if ground { [f32::INFINITY; 8] } else { out(dir) });
                    let (tops, _) = march(&mut |q| self.dist(ctx, regs, p.a, q - off), self.sure(p.a), along(&|_| p.rear - room), dir, F8::splat(p.front - p.rear + room * 2.0));
                    let mut past = [false; 8];
                    let here: Vec<[f32; 2]> = (0..8).filter(|&i| within[i] && up[i].is_finite()).map(|i| eight[i]).collect();
                    for i in (0..8).filter(|&i| within[i]) {
                        let (its_first, its_last) = (from[i] - up[i], from[i] + down[i]);
                        let my_first = p.rear - room + tops[i].unwrap_or(room);
                        // (the ground is a floor in any case)
                        past[i] = !ground && (its_last < mine[i] + hair(p.size) || its_first + its_last < my_first + mine[i]);
                        let mut beside = || !ground && *most.get_or_insert_with(|| self.held_by(ctx, regs, p, back, &here)) < up[i];
                        on[i] = if past[i] || !up[i].is_finite() || beside() { f32::INFINITY } else { -up[i] };
                    }
                    if past.contains(&true) {
                        let next = std::array::from_fn::<f32, 8, _>(|i| if past[i] && down[i].is_finite() { down[i] + HIT * 4.0 } else { 0.0 });
                        let (theirs, _) = march(&mut |q| self.dist(ctx, regs, p.b, q), self.sure(p.b), along(&|i| from[i] + next[i]), dir, F8::splat(far));
                        for i in (0..8).filter(|&i| past[i] && next[i] > 0.0) {
                            on[i] = theirs[i].map_or(f32::INFINITY, |t| next[i] + t);
                        }
                    }
                }
            }
            seen.found.extend((0..eight.len()).map(|i| (hits[i].is_some() && on[i].is_finite()).then(|| Sweep { travel: from[i] + on[i] - mine[i], on: p.b })));
        }
        seen
    }

    /// How far back out of `b` it has to come at most, `a` being in it: where
    /// only its side is in it, that is out of it sooner sideways than over
    /// the top (a crate a little way in a wall), and by a wall and a floor of
    /// one shape it is held by the floor. Infinity: as far as it is in it
    /// anywhere. `here`: columns where it is in it, which a first look may have
    /// none of. (`beside` in Set down's measure.rs, for any of the six ways.)
    fn held_by(&self, ctx: &Ctx, regs: &mut Regs, p: &Pair, back: f32, here: &[[f32; 2]]) -> f32 {
        const FEW: usize = 96;
        let (way, dir, off, step) = (p.way, V8::splat(p.way.dir()), V8::splat(p.off), self.step(p.b));
        let few = |n: usize| n.div_ceil(FEW).max(1);
        let place = |some: &[(f32, [f32; 2])], along: f32, by: [f32; 2]| lanes(&some.iter().map(|(t, c)| way.point(t + along, c[0] + by[0], c[1] + by[1])).collect::<Vec<_>>());
        // where the surface that comes to stand is at some places, infinity
        // back where there is none of it
        let room = p.size * 0.01 + 1e-4;
        let front = |regs: &mut Regs, at: &[[f32; 2]]| -> Vec<f32> {
            let mut out = Vec::with_capacity(at.len());
            for eight in at.chunks(8) {
                let o = lanes(&eight.iter().map(|c| way.point(p.front + room, c[0], c[1])).collect::<Vec<_>>());
                let (hits, _) = march(&mut |q| self.dist(ctx, regs, p.a, q - off), self.sure(p.a), o, -dir, F8::splat(p.front - p.rear + room * 2.0));
                out.extend(hits.iter().take(eight.len()).map(|t| t.map_or(f32::NEG_INFINITY, |t| p.front + room - t)));
            }
            out
        };
        let at = [&self.first_look(p), here].concat();
        // (behind it, as it is looked for from)
        let under: Vec<(f32, [f32; 2])> = front(regs, &at).into_iter().zip(at).filter(|x| x.0.is_finite()).map(|(t, c)| (t - back, c)).collect();
        let mut deep: Vec<((f32, [f32; 2]), f32)> = Vec::new();
        for eight in under.chunks(8) {
            if self.late() {
                return f32::INFINITY;
            }
            let o = place(eight, 0.0, [0.0; 2]);
            let d = self.dist(ctx, regs, p.b, o);
            if d.lt(F8::zero()).any() {
                let (ups, _) = march(&mut |q| self.dist(ctx, regs, p.b, q) * -step, self.sure(p.b), o, -dir, F8::splat(1e4));
                deep.extend((0..eight.len()).filter(|&i| d.lane(i) < 0.0).map(|i| (eight[i], ups[i].unwrap_or(f32::INFINITY))));
            }
        }
        let highest = deep.iter().map(|d| d.1).filter(|u| u.is_finite()).fold(0.0, f32::max);
        // back by none, or by as much as frees some of it, a few of those
        let hair = HIT * 10.0 + p.size * 2e-4;
        let mut by_some: Vec<f32> = deep.iter().map(|d| d.1).filter(|u| u.is_finite()).collect();
        by_some.sort_by(f32::total_cmp);
        by_some.dedup_by(|a, b| *a - *b < hair);
        let every = by_some.len().div_ceil(8).max(1);
        by_some = by_some.into_iter().rev().step_by(every).collect();
        let some: Vec<(f32, [f32; 2])> = under.iter().copied().step_by(few(under.len())).chain(deep.iter().map(|d| d.0).step_by(few(deep.len()))).collect();
        for h in std::iter::once(0.0).chain(by_some.into_iter().rev()) {
            if highest - h <= hair {
                break;
            }
            // what of it would be in it still, so far back
            let held: Vec<(f32, [f32; 2])> = deep.iter().filter(|(_, u)| *u > h + hair).map(|d| d.0).collect();
            let held: Vec<(f32, [f32; 2])> = held.iter().copied().step_by(few(held.len())).collect();
            for k in 0..8 {
                let far = (highest - h) / (1u32 << (7 - k)) as f32;
                for turn in 0..8 {
                    if self.late() {
                        return f32::INFINITY;
                    }
                    let (y, x) = (turn as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                    let by = [x * far, y * far];
                    // moved so, is nothing of it in there (looked at from
                    // both: a thin post is missed by a wide thing's points)
                    if some.chunks(8).all(|e| !self.dist(ctx, regs, p.b, place(e, -h - hair, by)).lt(F8::zero()).any()) {
                        let its = front(regs, &held.iter().map(|(_, c)| [c[0] - by[0], c[1] - by[1]]).collect::<Vec<_>>());
                        if its.iter().zip(&held).all(|(t, h)| *t < h.0) {
                            return h + hair;
                        }
                    }
                }
            }
        }
        f32::INFINITY
    }

    /// In how short steps its estimate is to be marched.
    fn step(&self, top: usize) -> f32 {
        self.parts[top].iter().map(|&i| self.scene.objects[i as usize].step.clamp(0.05, 1.0)).fold(1.0, f32::min)
    }

    /// Columns over what the two share: a grid, and one through the middle of
    /// every part of either.
    fn first_look(&self, p: &Pair) -> Vec<[f32; 2]> {
        let mut at: Vec<[f32; 2]> = (0..GRID * GRID).map(|i| [i % GRID, i / GRID]).map(|c| [0, 1].map(|k| p.lo[k] + (p.hi[k] - p.lo[k]) * (c[k] as f32 + 0.5) / GRID as f32)).collect();
        let axis = |k: usize| (p.way.axis + 1 + k) % 3;
        for (top, off) in [(p.a, p.off), (p.b, Vec3::ZERO)] {
            at.extend(self.leaves(top, 96).iter().map(|b| b.center() + off).map(|c| [c.get(axis(0)), c.get(axis(1))]).filter(|c| (0..2).all(|k| c[k] > p.lo[k] && c[k] < p.hi[k])));
        }
        at
    }

    /// Where `a` first meets `b` along the way, over all the columns the two
    /// share; and whether it was looked for from inside `b` anywhere.
    fn seek(&self, ctx: &Ctx, regs: &mut Regs, p: &Pair, start: Start) -> (Option<Sweep>, bool) {
        let mut most = None;
        let mut within = false;
        let wide = [0, 1].map(|k| p.hi[k] - p.lo[k]);
        let mut at = self.first_look(p);
        let mut seen = self.columns(ctx, regs, p, start, &mut most, &at);
        within |= seen.within;
        // (what stands on it: nothing of that is before any of its surface)
        if matches!(start, Start::Own) && seen.mine && seen.found.iter().all(Option::is_none) {
            return (None, within);
        }
        // and where either reaches furthest towards the other, however thin
        // it is there
        let mut tips = Vec::new();
        if !self.plain(p.a) {
            tips.extend(self.tips(ctx, regs, p, true));
        }
        if !self.plain(p.b) {
            tips.extend(self.tips(ctx, regs, p, false));
        }
        let more = self.columns(ctx, regs, p, start, &mut most, &tips);
        within |= more.within;
        at.truncate(seen.found.len());
        at.extend(&tips[..more.found.len()]);
        seen.found.extend(more.found);
        let mut found: Vec<(Sweep, [f32; 2])> = seen.found.iter().zip(&at).filter_map(|(s, c)| Some(((*s)?, *c))).collect();
        found.sort_by(|x, y| x.0.travel.total_cmp(&y.0.travel));
        // closer round the best few, none beside another
        let mut starts: Vec<(Sweep, [f32; 2])> = Vec::new();
        for f in found {
            if starts.len() < 3 && !starts.iter().any(|s| (0..2).all(|k| (s.1[k] - f.1[k]).abs() < wide[k] / GRID as f32 * 1.5)) {
                starts.push(f);
            }
        }
        let mut best: Option<Sweep> = None;
        for (mut s, mut c) in starts {
            let mut step = wide.map(|w| w / GRID as f32 * 0.5);
            for _ in 0..60 {
                if step.iter().all(|s| *s < p.size * 1e-5) {
                    break;
                }
                let round: Vec<[f32; 2]> = (0..9).filter(|i| *i != 4).map(|i| [i % 3, i / 3]).map(|o| [0, 1].map(|k| (c[k] + step[k] * (o[k] as f32 - 1.0)).clamp(p.lo[k], p.hi[k]))).collect();
                let near = self.columns(ctx, regs, p, start, &mut most, &round);
                let better = near.found.iter().zip(&round).filter_map(|(s, c)| Some(((*s)?, *c))).min_by(|x, y| x.0.travel.total_cmp(&y.0.travel)).filter(|n| n.0.travel < s.travel - 1e-7);
                match better {
                    Some(n) => (s, c) = n,
                    None => step = step.map(|s| s * 0.5),
                }
                if near.found.len() < round.len() {
                    break;
                }
            }
            if best.is_none_or(|b| s.travel < b.travel) {
                best = Some(s);
            }
        }
        (best, within)
    }

    /// Whether a few columns find every part of it that sticks out: a ball, a
    /// box, one shape alone.
    fn plain(&self, top: usize) -> bool {
        self.parts[top].len() == 1
            && match &self.scene.objects[self.parts[top][0] as usize].shape {
                Shape::Sphere { .. } | Shape::Box { .. } | Shape::Plane { .. } => true,
                Shape::Sdf(p) => p.leaf_bounds.len() <= 1 && p.ops.len() <= 3,
                _ => false,
            }
    }

    /// The columns where `a` reaches furthest along the way (or `b` towards
    /// it): its feet. Looked for in cells, each with a march as wide as the
    /// cell, which meets whatever is in it however thin that is; those that
    /// reach furthest are cut in four, and so on.
    fn tips(&self, ctx: &Ctx, regs: &mut Regs, p: &Pair, mine: bool) -> Vec<[f32; 2]> {
        let (top, off) = if mine { (p.a, V8::splat(p.off)) } else { (p.b, V8::splat(Vec3::ZERO)) };
        // from where its furthest can be, back to the end of it
        let (from, to, dir) = if mine { (p.front, p.rear, -p.way.dir()) } else { (p.first.max(p.rear - p.size), p.last.min(p.front + 1e3), p.way.dir()) };
        let long = (to - from).abs();
        if !long.is_finite() {
            return Vec::new();
        }
        let mut half = [0, 1].map(|k| (p.hi[k] - p.lo[k]) / 16.0);
        let mut cells: Vec<[f32; 2]> = (0..64).map(|i| [i % 8, i / 8]).map(|c| [0, 1].map(|k| p.lo[k] + half[k] * (2 * c[k] + 1) as f32)).collect();
        for keep in [64, 256, 128, 64, 64, 32, 16] {
            let r = half[0].hypot(half[1]);
            let mut reach: Vec<(f32, [f32; 2])> = Vec::with_capacity(cells.len());
            for eight in cells.chunks(8) {
                if self.late() {
                    return Vec::new();
                }
                let start = if mine { from + r } else { from - r };
                let o = lanes(&eight.iter().map(|c| p.way.point(start, c[0], c[1])).collect::<Vec<_>>());
                let (mut t, mut hit) = (F8::zero(), M8::none_set());
                let end = F8::splat(long + r * 2.0);
                for _ in 0..48 {
                    let d = self.dist(ctx, regs, top, V8::at(o, V8::splat(dir), t) - off);
                    hit |= d.lt(F8::splat(r + HIT));
                    // (as far on as the disc as wide as the cell stays clear)
                    t = F8::select(hit, t, t + (d * d - F8::splat(r * r)).max(F8::splat(HIT * HIT)).sqrt());
                    if (hit | !t.lt(end)).all() {
                        break;
                    }
                }
                reach.extend(eight.iter().enumerate().filter(|(i, _)| t.lane(*i) < long + r * 2.0).map(|(i, c)| (t.lane(i), *c)));
            }
            reach.sort_by(|x, y| x.0.total_cmp(&y.0));
            reach.truncate(keep);
            half = half.map(|h| h * 0.5);
            cells = reach.iter().flat_map(|(_, c)| (0..4).map(|i| [c[0] + half[0] * if i & 1 == 0 { -1.0 } else { 1.0 }, c[1] + half[1] * if i & 2 == 0 { -1.0 } else { 1.0 }])).collect();
        }
        cells
    }

    /// Points on its surface: where rays from the six sides of its box meet
    /// it (its base, its top and its sides, a leg as thin as a cell of an
    /// eleventh of its size). None for what has no end.
    pub fn points(&self, top: usize) -> Vec<Vec3> {
        let Some(b) = self.bounds(top).filter(|b| b.is_finite() && !self.late()) else { return Vec::new() };
        let mut out = Vec::new();
        let leaves = self.leaves(top, 64);
        query(self.scene, &self.s, |ctx, regs| {
            for way in Way::all() {
                let (from, to) = way.span(b);
                let room = (to - from) * 0.01 + 1e-4;
                let across = way.across(b);
                let mut cells: Vec<Vec3> = (0..POINTS * POINTS)
                    .map(|i| {
                        let at = |k: usize, c: usize| across[k].0 + (across[k].1 - across[k].0) * (c as f32 + 0.5) / POINTS as f32;
                        way.point(from - room, at(0, i % POINTS), at(1, i / POINTS))
                    })
                    .collect();
                if leaves.len() > 1 {
                    cells.extend(leaves.iter().map(|l| l.center()).map(|c| way.point(from - room, c.get((way.axis + 1) % 3), c.get((way.axis + 2) % 3))));
                }
                for eight in cells.chunks(8) {
                    if self.late() {
                        out.clear();
                        return;
                    }
                    let (hits, _) = march(&mut |p| self.dist(ctx, regs, top, p), self.sure(top), lanes(eight), V8::splat(way.dir()), F8::splat(to - from + room * 2.0));
                    out.extend(eight.iter().zip(hits).filter_map(|(p, t)| Some(*p + way.dir() * t?)));
                }
            }
        });
        out
    }

    /// The least and the greatest of its points: a box that fits it.
    pub fn fitted(points: &[Vec3]) -> Option<Aabb> {
        points.iter().map(|&p| Aabb::new(p, p)).reduce(Aabb::union)
    }

    /// How `a` and `b` stand to one another, their surfaces' points given
    /// (`points`); none where they are further apart than `reach`.
    pub fn meeting(&self, a: usize, of_a: &[Vec3], b: usize, of_b: &[Vec3], reach: f32) -> Option<Meeting> {
        let (ab, bb) = (self.bounds(a)?.grow(reach), self.bounds(b)?.grow(reach));
        if ab.intersect(bb).is_empty() {
            return None;
        }
        query(self.scene, &self.s, |ctx, regs| {
            let mut least: Option<(f32, Vec3, bool)> = None;
            let mut buried = [!of_a.is_empty(), !of_b.is_empty()];
            let near = |p: &Vec3, b: Aabb| p.x >= b.min.x && p.y >= b.min.y && p.z >= b.min.z && p.x <= b.max.x && p.y <= b.max.y && p.z <= b.max.z;
            for (points, other, its, mine) in [(of_a, b, bb, true), (of_b, a, ab, false)] {
                let close: Vec<Vec3> = points.iter().filter(|p| near(p, its)).copied().collect();
                let whole = &mut buried[!mine as usize];
                *whole &= close.len() == points.len();
                for eight in close.chunks(8) {
                    if self.late() {
                        return None;
                    }
                    let d = self.dist(ctx, regs, other, lanes(eight));
                    for (i, p) in eight.iter().enumerate() {
                        *whole &= d.lane(i) < -HIT;
                        if d.lane(i).is_finite() && least.is_none_or(|l| d.lane(i) < l.0) {
                            least = Some((d.lane(i), *p, mine));
                        }
                    }
                }
            }
            let (mut apart, at, mine) = least?;
            // between two points of a round thing the surface is nearer: to
            // the one's nearest point on the other and back, a few times
            if apart > HIT {
                let (one, two) = if mine { (a, b) } else { (b, a) };
                let mut p = at;
                for _ in 0..12 {
                    let q = self.onto(ctx, regs, two, p);
                    let back = self.onto(ctx, regs, one, q);
                    let gap = (back - q).length();
                    if !gap.is_finite() || gap >= apart {
                        break;
                    }
                    (apart, p) = (gap, back);
                }
            }
            (apart <= reach).then_some(Meeting { apart, buried })
        })
    }

    /// The nearest point on `top`'s surface, about: `p` moved down its
    /// distance's slope.
    fn onto(&self, ctx: &Ctx, regs: &mut Regs, top: usize, p: Vec3) -> Vec3 {
        const E: f32 = 1e-3;
        const K: [[f32; 3]; 4] = [[1.0, -1.0, -1.0], [-1.0, -1.0, 1.0], [-1.0, 1.0, -1.0], [1.0, 1.0, 1.0]];
        let at: [Vec3; 8] = std::array::from_fn(|i| K.get(i).map_or(p, |k| p + Vec3::from_array(*k) * E));
        let d = self.dist(ctx, regs, top, lanes(&at));
        let n = K.iter().enumerate().fold(Vec3::ZERO, |n, (i, k)| n + Vec3::from_array(*k) * d.lane(i));
        if n.length_sq() < 1e-18 {
            return p;
        }
        p - n.normalize() * d.lane(7)
    }

    /// The way out of `b` for `a`: along which axis, and how far. The
    /// shortest, but rather back to the side most of it is on (a lamp whose
    /// cord goes through the ceiling comes down, not out on the roof).
    pub fn way_out(&self, a: usize, b: usize) -> Option<(Way, f32)> {
        let (ab, bb) = (self.bounds(a)?, self.bounds(b)?);
        // (of ground without an end: up)
        let off = if bb.is_finite() { ab.center() - bb.center() } else { UP.dir() };
        Way::all()
            .into_iter()
            .filter_map(|w| {
                let far = -self.sweep_from(a, Other::One(b), w.back(), true)?.travel;
                (far > 0.0).then_some((w, far, if off.dot(w.dir()) < 0.0 { far * 4.0 } else { far }))
            })
            .min_by(|x, y| x.2.total_cmp(&y.2))
            .map(|x| (x.0, x.1))
    }

    /// How high its upper side is at these places (x, z), whatever is over it;
    /// none where there is nothing of it. Fewer than asked for: the time was
    /// up (eight at least).
    pub fn heights(&self, top: usize, at: &[[f32; 2]]) -> Vec<Option<f32>> {
        let Some(b) = self.bounds(top) else { return vec![None; at.len()] };
        let end = |y: f32, none: f32| if y.is_finite() { y } else { none };
        let (from, to) = (end(b.max.y, 900.0) + 0.1, end(b.min.y, -1e4) - 0.1);
        let mut out = Vec::with_capacity(at.len());
        query(self.scene, &self.s, |ctx, regs| {
            for eight in at.chunks(8) {
                if !out.is_empty() && self.late() {
                    break;
                }
                let mut y = [Some(from); 8];
                // (again from just above it: from far up the numbers are coarse)
                for _ in 0..2 {
                    let start = y.map(|y| y.map_or(from, |y| (y + 0.5).min(from)));
                    let o = lanes(&eight.iter().zip(start).map(|(c, y)| Vec3::new(c[0], y, c[1])).collect::<Vec<_>>());
                    let (t, _) = march(&mut |q| self.dist(ctx, regs, top, q), self.sure(top), o, V8::splat(DOWN.dir()), F8::splat(from - to));
                    y = std::array::from_fn(|i| y[i].and(t[i]).map(|t| start[i] - t));
                }
                // (a landscape's distance goes on beyond its edge)
                out.extend(eight.iter().zip(y).map(|(c, y)| y.filter(|_| c[0] >= b.min.x && c[0] <= b.max.x && c[1] >= b.min.z && c[1] <= b.max.z)));
            }
        });
        out
    }

    /// How steep its surface is about here: metres up for every one along;
    /// without end where it is upright, or looked at from below.
    pub fn slope(&self, top: usize, at: Vec3) -> f32 {
        let by = [Vec3::new(0.01, 0.0, 0.0), Vec3::new(0.0, 0.01, 0.0), Vec3::new(0.0, 0.0, 0.01)];
        let d = query(self.scene, &self.s, |ctx, regs| self.dist(ctx, regs, top, lanes(&by.map(|b| [at + b, at - b]).concat())));
        let n = Vec3::new(d.lane(0) - d.lane(1), d.lane(2) - d.lane(3), d.lane(4) - d.lane(5));
        if n.y > 0.0 { n.x.hypot(n.z) / n.y } else { f32::INFINITY }
    }

    /// How many of `points` it hides from `eye`.
    pub fn hides(&self, top: usize, eye: Vec3, points: &[Vec3]) -> usize {
        let Some(b) = self.bounds(top) else { return 0 };
        // (only what looks through its box)
        let through = |p: &&Vec3| {
            let d = **p - eye;
            let (mut from, mut to) = (0.0f32, 0.999f32);
            for k in 0..3 {
                let (o, d) = (eye.get(k), if d.get(k).abs() < 1e-9 { 1e-9 } else { d.get(k) });
                let (x, y) = ((b.min.get(k) - o) / d, (b.max.get(k) - o) / d);
                (from, to) = (from.max(x.min(y)), to.min(x.max(y)));
            }
            from <= to
        };
        let near: Vec<Vec3> = points.iter().filter(through).copied().collect();
        query(self.scene, &self.s, |ctx, regs| {
            near.chunks(8)
                .take_while(|_| !self.late())
                .map(|eight| {
                    let to = lanes(eight) - V8::splat(eye);
                    let far = to.length();
                    let (hits, inside) = march(&mut |p| self.dist(ctx, regs, top, p), self.sure(top), V8::splat(eye), to * far.recip(), far * 0.995);
                    (0..eight.len()).filter(|&i| hits[i].is_some() || inside.lane(i)).count()
                })
                .sum()
        })
    }

    /// Whether light goes through all of it (wine stands in its glass).
    pub fn clear(&self, top: usize) -> bool {
        self.solid(top) && self.parts[top].iter().all(|&i| self.scene.materials.get(self.scene.objects[i as usize].material as usize).is_some_and(|m| m.transmission > 0.5))
    }
}

/// The object `node` with nothing of it but the parts at `paths`, each where
/// it is in the whole: "bookcase/middle shelf", to be measured or shown by
/// itself.
pub fn parts_alone(node: &Value, paths: &[&[usize]]) -> Value {
    fn keep(n: &mut Value, paths: &[&[usize]]) {
        if paths.iter().any(|p| p.is_empty()) {
            return;
        }
        for k in 0..doc::children(n).len() {
            let on: Vec<&[usize]> = paths.iter().filter(|p| p[0] == k).map(|p| &p[1..]).collect();
            let Some(c) = doc::child_mut(n, k) else { continue };
            if !on.is_empty() {
                keep(c, &on);
            } else if let Some(c) = c.as_object_mut() {
                c.insert("disabled".into(), true.into());
            }
        }
    }
    let mut out = node.clone();
    keep(&mut out, paths);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::TerrainCache;
    use serde_json::json;

    fn scene(objects: Value) -> (Scene, usize) {
        let n = objects.as_array().unwrap().len();
        let s = Scene::from_value(&json!({ "objects": objects }), &mut TerrainCache::default()).unwrap();
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        (s, n)
    }

    fn near(a: f32, b: f32, by: f32) -> bool {
        (a - b).abs() <= by
    }

    /// A cart between a bridge's parapets stands on the deck, not on the box
    /// round the bridge; the arch below it is not where it lands.
    #[test]
    fn on_a_bridge_is_on_its_deck() {
        let (s, n) = scene(json!([
            { "type": "difference", "children": [
                { "type": "union", "children": [
                    { "type": "box", "size": [8, 1.6, 2.6] },
                    { "type": "box", "size": [8, 0.5, 0.22], "position": [0, 1.05, 1.19] },
                    { "type": "box", "size": [8, 0.5, 0.22], "position": [0, 1.05, -1.19] }
                ] },
                { "type": "cylinder", "radius": 2.6, "height": 4, "rotation": [90, 0, 0], "position": [0, -2.1, 0] }
            ] },
            { "type": "union", "position": [0.5, 3, 0], "children": [
                { "type": "box", "size": [1.6, 0.4, 0.9] },
                { "type": "torus", "radius": 0.42, "thickness": 0.03, "rotation": [90, 0, 0], "position": [0, -0.2, 0.6] },
                { "type": "torus", "radius": 0.42, "thickness": 0.03, "rotation": [90, 0, 0], "position": [0, -0.2, -0.6] }
            ] }
        ]));
        let w = Solids::new(&s, n);
        // (the wheels' lowest point: 3 - 0.2 - 0.45 = 2.35, the deck 0.8)
        let t = w.sweep(1, Other::One(0), DOWN).unwrap();
        assert!(near(t.travel, 1.55, 1e-3), "{t:?}");
        // the same where it is everything below
        assert!(near(w.sweep(1, Other::AllBut(&[]), DOWN).unwrap().travel, 1.55, 1e-3));
        // sunk into the deck it is told to come up
        let mut w = w;
        w.shift(1, Vec3::new(0.0, -1.7, 0.0));
        assert!(near(w.sweep(1, Other::One(0), DOWN).unwrap().travel, -0.15, 1e-3));
        // and from right under the bridge it is put on top
        w.shift(1, Vec3::new(0.0, -3.0, 0.0));
        assert!(near(w.sweep(1, Other::One(0), DOWN).unwrap().travel, -3.15, 1e-3));
    }

    /// A round thing's lowest point lies between the columns: found all the
    /// same; and a shelf below the top is stood on from just above it.
    #[test]
    fn a_ball_and_a_shelf() {
        let (s, n) = scene(json!([
            { "type": "plane" },
            { "type": "sphere", "radius": 0.5, "position": [0.013, 2, 0.007] },
            { "type": "union", "position": [5, 0, 0], "children": [
                { "type": "box", "size": [1, 0.04, 0.4], "position": [0, 0.5, 0] },
                { "type": "box", "size": [1, 0.04, 0.4], "position": [0, 1.5, 0] }
            ] },
            { "type": "box", "size": [0.1, 0.2, 0.1], "position": [5, 1, 0] },
            { "type": "box", "size": [0.1, 0.2, 0.1], "position": [5, 0, 0] }
        ]));
        let w = Solids::new(&s, n);
        assert!(near(w.sweep(1, Other::One(0), DOWN).unwrap().travel, 1.5, 1e-4));
        assert!(near(w.sweep(3, Other::One(2), DOWN).unwrap().travel, 0.38, 1e-4), "the shelf under it");
        assert!(near(w.sweep(4, Other::One(2), DOWN).unwrap().travel, -1.62, 1e-4), "from below all of it: its top");
        // nothing of the shelf is under the ball
        assert!(w.sweep(1, Other::One(2), DOWN).is_none());
        // (the ground cannot be put on anything)
        assert!(w.sweep(0, Other::One(1), DOWN).is_none());
        assert!(near(w.meeting(1, &w.points(1), 0, &[], 2.0).unwrap().apart, 1.5, 1e-3));
    }

    /// Against a wall, from either side, and hung under a ceiling.
    #[test]
    fn against_and_under() {
        let (s, n) = scene(json!([
            { "type": "box", "size": [0.1, 2.7, 4], "position": [2.55, 1.35, 0] },
            { "type": "box", "size": [0.5, 0.8, 1.2], "position": [0, 0.4, 0] },
            { "type": "box", "size": [5, 0.1, 4], "position": [0, 2.75, 0] },
            { "type": "cone", "radius": 0.2, "height": 0.2, "position": [0, 1, 0] }
        ]));
        let mut w = Solids::new(&s, n);
        let right = Way { axis: 0, sign: 1.0 };
        assert!(near(w.sweep(1, Other::One(0), right).unwrap().travel, 2.25, 1e-3));
        assert!(near(w.sweep(3, Other::One(2), UP).unwrap().travel, 1.6, 1e-3));
        // half in the wall: back out on the side it is on
        w.shift(1, Vec3::new(2.4, 0.0, 0.0));
        assert!(near(w.sweep(1, Other::One(0), right).unwrap().travel, -0.15, 1e-3));
        let (way, far) = w.way_out(1, 0).unwrap();
        assert_eq!(way, right.back());
        assert!(near(far, 0.15, 1e-3), "{far}");
    }

    /// A lamp's cord, thinner than the columns are apart, is what meets the
    /// ceiling; and out of it the lamp comes down.
    #[test]
    fn a_thin_cord_is_met() {
        let (s, n) = scene(json!([
            { "type": "box", "size": [5.2, 0.1, 4.2], "position": [0, 2.75, 0] },
            { "type": "union", "position": [0.013, 1.2, 0.007], "children": [
                { "type": "cylinder", "radius": 0.006, "height": 0.8, "position": [0, 0.45, 0] },
                { "type": "cone", "radius": 0.2, "top_radius": 0.05, "height": 0.18 }
            ] }
        ]));
        let mut w = Solids::new(&s, n);
        assert!(near(w.sweep(1, Other::One(0), UP).unwrap().travel, 0.65, 1e-3));
        w.shift(1, Vec3::new(0.0, 0.9, 0.0));
        let (way, far) = w.way_out(1, 0).unwrap();
        assert!(way == DOWN && near(far, 0.25, 1e-3), "{way:?} {far}");
    }

    /// Touching, apart and in one another; and a ball by a ball, whose
    /// nearest points no ray from the sides hits.
    #[test]
    fn how_two_meet() {
        let (s, n) = scene(json!([
            { "type": "box", "size": [1, 1, 1], "position": [0, 0.5, 0] },
            { "type": "box", "size": [0.4, 0.4, 0.4], "position": [0, 1.2, 0] },
            { "type": "sphere", "radius": 0.3, "position": [1.0, 1.0, 0.9] },
            { "type": "sphere", "radius": 0.3, "position": [1.5, 1.4, 1.2] },
            { "type": "box", "size": [0.4, 0.4, 0.4], "position": [0, 0.75, 0] }
        ]));
        let w = Solids::new(&s, n);
        let p: Vec<Vec<Vec3>> = (0..n).map(|i| w.points(i)).collect();
        let m = |a: usize, b: usize| w.meeting(a, &p[a], b, &p[b], 1.0).unwrap().apart;
        assert!(near(m(1, 0), 0.0, 1e-4));
        assert!(near(m(4, 0), -0.45, 0.06), "{}", m(4, 0));
        let centres = Vec3::new(0.5, 0.4, 0.3).length() - 0.6;
        assert!(near(m(2, 3), centres, 1e-3), "{} for {centres}", m(2, 3));
        assert!(w.meeting(1, &p[1], 3, &p[3], 0.05).is_none(), "too far apart to say");
        // a fitted box is the object's own
        let b = Solids::fitted(&p[2]).unwrap();
        assert!(near(b.max.y, 1.3, 5e-3) && near(b.min.x, 0.7, 5e-3), "{b:?}");
    }

    /// How far `thing` goes down to stand on what is `below` it, by the words
    /// of Edit > Arrange > Set down: these cases are those of its tests
    /// (arrange.rs), with their numbers. What is below is the same to both.
    fn goes(what: &str, thing: Value, below: &Value, want: f32) {
        let mut l = below.as_array().unwrap().clone();
        l.push(thing);
        let (s, n) = scene(json!(l));
        let got = Solids::new(&s, n).sweep(n - 1, Other::AllBut(&[n - 1]), DOWN).map(|w| w.travel);
        assert!(got.is_some_and(|g| near(g, want, 5e-4)), "{what}: {got:?}, not {want}");
    }

    #[test]
    fn what_stands_in_a_thing_does_not_hold_it_up() {
        let bx = |size: [f32; 3], at: [f32; 3]| json!({ "type": "box", "size": size, "position": at });
        let plane = json!({ "type": "plane" });
        let bookcase = json!({ "type": "union", "children": [bx([0.04, 2.0, 0.3], [-0.5, 1.0, 0.0]), bx([0.04, 2.0, 0.3], [0.5, 1.0, 0.0]), bx([1.0, 0.04, 0.3], [0.0, 0.18, 0.0]), bx([1.0, 0.04, 0.3], [0.0, 1.0, 0.0]), bx([1.0, 0.04, 0.3], [0.0, 1.98, 0.0])] });
        goes("a bookcase that stands", bookcase.clone(), &json!([plane, bx([0.05, 0.2, 0.15], [0.1, 0.3, 0.0])]), 0.0);
        goes("the book", bx([0.05, 0.2, 0.15], [0.1, 0.5, 0.0]), &json!([plane, bookcase]), 0.2);
        let slab = json!({ "type": "union", "children": [bx([2.0, 0.1, 2.0], [0.0, 0.05, 0.0]), bx([0.1, 1.5, 0.1], [0.9, 0.75, 0.9])] });
        goes("a slab with a post", slab, &json!([plane, bx([0.4, 0.4, 0.4], [0.0, 0.3, 0.0])]), 0.0);
        for up in [0.0, 1.0] {
            let asphalt = bx([6.0, 0.04, 6.0], [0.0, 0.02 + up, 0.0]);
            for low in [0.0, -0.01] {
                let car = json!([plane, bx([1.6, 1.4, 4.0], [0.0, 0.7 + low + up, 0.0])]);
                goes(&format!("a car park {up} up, a car {low} in it"), asphalt.clone(), &car, up);
                goes(&format!("a tile {up} up under it"), bx([1.0, 0.04, 1.0], [0.0, 0.02 + up, 0.0]), &car, up);
            }
            let (big, small) = (bx([0.5, 0.5, 0.5], [0.0, 0.25 + up, 0.0]), bx([0.3, 0.3, 0.3], [0.0, 0.15 + up, 0.0]));
            goes(&format!("a crate {up} up, one in it"), big.clone(), &json!([plane, small]), up);
            goes(&format!("a crate {up} up in another"), small, &json!([plane, big]), up);
        }
        goes("a plate in the top of a block", bx([0.4, 0.02, 0.4], [0.0, 0.95, 0.0]), &json!([plane, bx([1.0, 1.0, 1.0], [0.0, 0.5, 0.0])]), -0.06);
    }

    #[test]
    fn a_wall_beside_a_thing_does_not_hold_it() {
        for by in [0.0, 1e-4, -1e-4, 0.003, -0.05, -0.0025, -0.01, -0.3] {
            let wall = json!({ "type": "box", "size": [0.2, 3, 3], "position": [0.6 + by, 1.5, 0] });
            for ground in [json!({ "type": "plane" }), json!({ "type": "box", "size": [20, 1, 20], "position": [0, -0.5, 0] })] {
                goes(&format!("a wall {by} away"), json!({ "type": "box", "position": [0, 2, 0] }), &json!([ground, wall]), 1.5);
                goes(&format!("sunk, a wall {by} away"), json!({ "type": "box", "position": [0, 0.2, 0] }), &json!([ground, wall]), -0.3);
            }
            let room = json!([{ "type": "union", "children": [{ "type": "box", "size": [6, 0.2, 6], "position": [0, -0.1, 0] }, wall] }]);
            goes(&format!("a room's wall {by} away"), json!({ "type": "box", "position": [0, 2, 0] }), &room, 1.5);
            // (and standing on the floor of it, or a little in that)
            goes(&format!("on a room's floor, its wall {by} away"), json!({ "type": "box", "position": [0, 0.5, 0] }), &room, 0.0);
            goes(&format!("in a room's floor, its wall {by} away"), json!({ "type": "box", "position": [0, 0.47, 0] }), &room, -0.03);
        }
        let row = json!([{ "type": "plane" }, { "type": "box", "position": [-1, 0.5, 0] }, { "type": "box", "position": [1, 0.5, 0] }]);
        goes("one of a row", json!({ "type": "box", "position": [0, 0.8, 0] }), &row, 0.3);
        goes("one above a row", json!({ "type": "box", "position": [0, 5, 0] }), &row, 4.5);
        // a table whose leg is flush with a lower block does not stand on that
        for by in [0.0, 1e-5, -1e-5, 1e-4] {
            let table = json!({ "type": "union", "position": [0, 0.5, 0], "children": [{ "type": "box", "size": [2, 0.04, 1], "position": [0, 0.72, 0] }, { "type": "box", "size": [0.05, 0.7, 0.05], "position": [0.4, 0.35, 0] }, { "type": "box", "size": [0.05, 0.7, 0.05], "position": [-0.4, 0.35, 0] }] });
            goes(&format!("a table, a block {by} from its leg"), table, &json!([{ "type": "plane" }, { "type": "box", "size": [0.2, 0.3, 0.2], "position": [0.525 + by, 0.15, 0] }]), 0.5);
        }
    }

    /// The ground's height under a roof and a tree, in the hollow of a land,
    /// on a plane from far up; and where there is none of it.
    #[test]
    fn heights_of_one_object() {
        let v = json!({ "objects": [
            { "type": "plane", "offset": 0.25 },
            { "type": "box", "size": [4, 0.2, 4], "position": [0, 3, 0] },
            { "type": "sphere", "radius": 0.5, "position": [0, 1, 0] },
            { "type": "terrain", "size": 64, "resolution": 128, "height": 6, "base": -20, "position": [200, 0, 0] }
        ] });
        let scene = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
        let s = Solids::new(&scene, 4);
        let near = |a: Option<f32>, b: f32| a.is_some_and(|a| (a - b).abs() < 1e-3);
        let at = [[0.0, 0.0], [0.4, 0.0], [3.0, 0.0], [1.0, 1.0], [-1.0, 0.5], [0.0, 1.9], [0.0, 0.0], [0.0, 0.3], [0.0, 0.5001]];
        assert!(s.heights(0, &at).into_iter().all(|h| near(h, 0.25)), "{:?}", s.heights(0, &at));
        let roof = s.heights(1, &at);
        assert!(near(roof[0], 3.1) && roof[2].is_none(), "{roof:?}");
        let ball = s.heights(2, &at);
        assert!(near(ball[0], 1.5) && near(ball[1], 1.3) && near(ball[7], 1.4) && ball[8].is_none() && ball[2].is_none(), "{ball:?}");
        let t = scene.objects.iter().find_map(|o| if let Shape::Terrain(t) = &o.shape { Some(t) } else { None }).unwrap();
        for (x, z) in [(190.0, 5.0), (200.0, 0.0), (221.0, -13.0)] {
            let h = s.heights(3, &[[x, z]])[0];
            assert!(h.is_some_and(|h| h >= t.min_h - 0.01 && h <= t.max_h + 0.01), "{h:?}");
        }
        assert_eq!(s.heights(3, &[[0.0, 0.0]]), [None]);
        // (the window waits for these: no longer than it is given)
        let s = Solids { until: Some(Instant::now() - std::time::Duration::from_millis(1)), ..s };
        assert_eq!((s.heights(0, &[[0.0, 0.0]; 20]).len(), s.heights(0, &[[0.0, 0.0]; 3]).len()), (8, 3));
    }

    /// Exact surfaces, on a board and on a cloth of no thickness: a ring
    /// stands on the lowest line of its round, 3 mm further down.
    #[test]
    fn a_ring_over_a_cloth() {
        let all: Value = serde_json::from_str(include_str!("../../saves/nurbs.json")).unwrap();
        let of = |name: &str| {
            let mut o = all["objects"].as_array().unwrap().iter().find(|o| o["name"] == name).unwrap().clone();
            o.as_object_mut().unwrap().remove("material");
            o
        };
        for (below, by) in [(json!({ "type": "box", "size": [3, 0.05, 2], "position": [0, 0.739, 0] }), 1e-5), (of("tablecloth"), 5e-4)] {
            let what = below["type"].to_string();
            let (scene, n) = scene(json!([below, of("napkin ring")]));
            let got = Solids::new(&scene, n).sweep(1, Other::AllBut(&[1]), DOWN);
            assert!(got.is_some_and(|g| near(g.travel, 0.003, by)), "{what}: {got:?}");
        }
    }

    #[test]
    fn thin_parts_are_not_missed() {
        let plane = json!([{ "type": "plane" }]);
        for k in 0..20 {
            let at = 0.005 + k as f32 * 0.0137;
            let leg = |x: f32, z: f32| json!({ "type": "box", "size": [0.01, 0.7, 0.01], "position": [x * (1.0 - at), 0.35, z * (0.5 - at)] });
            goes(&format!("a table, its legs {at} in"), json!({ "type": "union", "position": [0.3, 0.5, 0], "children": [{ "type": "box", "size": [2, 0.04, 1], "position": [0, 0.72, 0] }, leg(-1.0, -1.0), leg(1.0, -1.0), leg(-1.0, 1.0), leg(1.0, 1.0)] }), &plane, 0.5);
            let post = |x: f32, z: f32| json!({ "type": "cylinder", "radius": 0.01, "height": 1, "position": [x * (0.5 - at), 0.5, z * (0.5 - at)] });
            goes(&format!("a plate, posts {at} in"), json!({ "type": "box", "size": [1, 0.05, 1], "position": [0, 2.025, 0] }), &json!([plane[0], post(-1.0, -1.0), post(1.0, 1.0), post(1.0, -1.0)]), 1.0);
            let row = json!([plane[0], { "type": "repeat", "period": [0.31, 0, 0], "count": [3, 0, 0], "position": [at, 0.5, 0], "child": { "type": "cylinder", "radius": 0.01, "height": 1 } }]);
            goes(&format!("a plate, a row of posts {at} on"), json!({ "type": "box", "size": [0.6, 0.05, 1], "position": [0, 2.025, 0] }), &row, 1.0);
            let (s, c) = (20.0 + k as f32 * 2.0).to_radians().sin_cos();
            goes(&format!("a rod leaning, {k}"), json!({ "type": "cylinder", "radius": 0.005, "height": 1, "position": [0, 2, 0], "rotation": [0, 30, 20.0 + k as f32 * 2.0] }), &plane, 2.0 - 0.5 * c - 0.005 * s);
        }
    }

    #[test]
    fn sunk_things_come_up() {
        let plane = json!([{ "type": "plane" }]);
        goes("a lamp post", json!({ "type": "cylinder", "radius": 0.01, "height": 2, "position": [0, 0.95, 0] }), &plane, -0.05);
        goes("a table", json!({ "type": "union", "position": [0, -0.1, 0], "children": [{ "type": "box", "size": [1, 0.04, 1], "position": [0, 0.7, 0] }, { "type": "box", "size": [0.02, 0.7, 0.02], "position": [0.4, 0.35, 0.4] }, { "type": "box", "size": [0.02, 0.7, 0.02], "position": [-0.4, 0.35, -0.4] }] }), &plane, -0.1);
        goes("a ball", json!({ "type": "sphere", "radius": 0.5, "position": [3, 0.1, 2] }), &plane, -0.4);
        goes("in a board", json!({ "type": "box", "position": [0, 0.65, 0] }), &json!([{ "type": "box", "size": [4, 0.2, 4], "position": [0, 0.2, 0] }]), -0.15);
        goes("on a post", json!({ "type": "box", "position": [0, 1.45, 0] }), &json!([plane[0], { "type": "cylinder", "radius": 0.01, "height": 1, "position": [0, 0.5, 0] }]), -0.05);
    }

    /// Legs of any size over blocks of any size: down by the least gap of any
    /// leg over any block, worked out by hand.
    #[test]
    fn many_legs_on_many_blocks() {
        type Part = ([f32; 3], [f32; 3]);
        let mut seed = 0x9e37_79b9u32;
        let mut rnd = |lo: f32, hi: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            lo + (hi - lo) * (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let mut boxes = |n: usize, y: (f32, f32)| -> Vec<Part> {
            (0..n)
                .map(|_| {
                    let at = [rnd(-1.0, 1.0), rnd(y.0, y.1), rnd(-1.0, 1.0)];
                    let mut wide = || if rnd(0.0, 1.0) < 0.5 { rnd(0.01, 0.04) } else { rnd(0.2, 1.2) };
                    let (x, z) = (wide(), wide());
                    (at, [x, rnd(0.05, 0.3), z])
                })
                .collect()
        };
        let part = |b: &Part| json!({ "type": "box", "position": b.0, "size": b.1 });
        let over = |a: &Part, b: &Part, i: usize| (a.1[i] + b.1[i]) * 0.5 - (a.0[i] - b.0[i]).abs();
        let mut judged = 0;
        for case in 0..60 {
            let (legs, blocks) = (boxes(4, (3.0, 4.0)), boxes(5, (0.3, 1.5)));
            let pairs: Vec<(f32, f32)> = legs.iter().flat_map(|a| blocks.iter().map(move |b| (a, b))).map(|(a, b)| (over(a, b, 0).min(over(a, b, 2)), a.0[1] - a.1[1] * 0.5 - b.0[1] - b.1[1] * 0.5)).collect();
            // (one that a leg meets by a hair is no case for this, nor two
            // legs one over the other)
            let shaded = legs.iter().enumerate().any(|(i, a)| legs.iter().skip(i + 1).any(|b| over(a, b, 0) > 0.0 && over(a, b, 2) > 0.0));
            if shaded || pairs.iter().any(|p| p.0.abs() < 0.006) {
                continue;
            }
            judged += 1;
            let floor = legs.iter().map(|a| a.0[1] - a.1[1] * 0.5).fold(f32::INFINITY, f32::min);
            let want = pairs.iter().filter(|p| p.0 > 0.0).map(|p| p.1).fold(floor, f32::min);
            let below: Vec<Value> = std::iter::once(json!({ "type": "plane" })).chain(blocks.iter().map(part)).collect();
            goes(&format!("case {case}: {legs:?} over {blocks:?}"), json!({ "type": "union", "children": legs.iter().map(part).collect::<Vec<_>>() }), &json!(below), want);
        }
        assert!(judged > 10, "{judged}");
    }

    /// With no time a thing goes down as far as the boxes say, and never up.
    #[test]
    fn a_guess_lifts_nothing() {
        let (s, n) = scene(json!([
            { "type": "plane" },
            { "type": "box", "size": [1, 1, 1], "position": [0, 0.5, 0] },
            { "type": "sphere", "radius": 0.5, "position": [0, 4, 0] },
            { "type": "sphere", "radius": 0.5, "position": [9, 4, 0] },
            { "type": "sphere", "radius": 0.5, "position": [0, 1.2, 0] },
            { "type": "sphere", "radius": 0.5, "position": [20, 0.2, 0] }
        ]));
        let mut w = Solids::new(&s, n);
        w.until = Some(Instant::now());
        for (a, want) in [(3, 3.5), (4, 0.0), (5, 0.0)] {
            let got = w.sweep(a, Other::AllBut(&[a]), DOWN).unwrap();
            assert!(w.late() && near(got.travel, want, 1e-3), "{a}: {got:?}, not {want}");
        }
    }
}

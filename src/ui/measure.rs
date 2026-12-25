//! How far things reach, and how far each is from standing on what is below
//! it (Edit > Arrange). Both are looked for with rays, as the picture is
//! made: a ray meets a box, a ball or a NURBS surface where it is, in a
//! microsecond or so, where marching along their distance took 12 s for one
//! chess rook; and one that runs along a wall misses it.
//!
//! Where the rays go: through the own box of every part, turned as the part
//! is (`Cell`), so that a table's leg a centimetre thick has as many as its
//! top; then closer and closer round the best of them (`search`). Parts whose
//! boxes say that they cannot better what is found are left out, so a thing
//! that stands costs next to nothing. What cannot be measured in its time is
//! told as good as it is known then, and that it is.

use super::doc::Place;
use super::several;
use crate::math::{Aabb, Mat3, Vec3};
use crate::render::{self, Ctx, trace, vm::Regs};
use crate::scene::json::{MatRef, NodeDef, ShapeDef};
use crate::scene::nurbs::Nurbs;
use crate::scene::sdf::{Compiler, MaterialSource};
use crate::scene::{Object, Scene, Shape, TerrainCache, tex};
use crate::settings::Settings;
use crate::simd::{F8, I8, M8, V8};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// How far down something to stand on is looked for, metres.
const DOWN: f32 = 1000.0;

/// How long measuring may take (the window stands still meanwhile): one
/// thing, and until when all of them.
#[derive(Clone, Copy)]
pub struct Time {
    pub one: Duration,
    pub all: Instant,
}

impl Time {
    pub fn from_now() -> Time {
        Time { one: Duration::from_millis(250), all: Instant::now() + Duration::from_secs(2) }
    }

    fn until(&self) -> Instant {
        self.all.min(Instant::now() + self.one)
    }
}

/// The most parts of one thing (or copies in a repeat) that are looked at
/// each by itself; more count as one.
const PARTS: usize = 4096;

/// What was measured, and whether it is known or only about that (the time
/// was up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found<T> {
    pub is: T,
    pub known: bool,
}

/// A move shorter than this is none, of a thing this large: what stands a
/// hair off (the physics leaves up to two millimetres, a file's numbers are
/// rounded) is not written anew.
pub fn still(size: f32) -> f32 {
    (size * 0.01).clamp(0.0, 0.0015)
}

// --- the parts of a thing, each in a box of its own

/// A box, turned: its middle and half its three edges.
#[derive(Clone, Copy, Debug)]
struct Cell {
    c: Vec3,
    e: [Vec3; 3],
}

impl Cell {
    fn upright(b: Aabb) -> Option<Cell> {
        At::WORLD.cell(b, 0.0)
    }

    fn half(&self, axis: usize) -> f32 {
        self.e.iter().map(|e| e.get(axis).abs()).sum()
    }
    fn lo(&self, axis: usize) -> f32 {
        self.c.get(axis) - self.half(axis)
    }
    fn hi(&self, axis: usize) -> f32 {
        self.c.get(axis) + self.half(axis)
    }
}

/// Where the parts of a node stand: a place `p` of theirs is at `m p + t`.
#[derive(Clone, Copy)]
struct At {
    m: Mat3,
    t: Vec3,
}

impl At {
    const WORLD: At = At { m: Mat3::IDENTITY, t: Vec3::ZERO };

    fn within(&self, n: &NodeDef) -> At {
        let rot = n.rotation.map_or(Mat3::IDENTITY, Mat3::euler_deg);
        let t = n.position.map_or(Vec3::ZERO, Vec3::from_array);
        At { m: self.m.mul(rot.scale(n.scale.unwrap_or(1.0))), t: self.moved(t).t }
    }

    fn moved(&self, by: Vec3) -> At {
        At { m: self.m, t: self.m.apply(by) + self.t }
    }

    /// The box `b` of its, `grow` larger on every side.
    fn cell(&self, b: Aabb, grow: f32) -> Option<Cell> {
        let (half, ways) = (b.size() * 0.5 + Vec3::splat(grow), self.m.transpose().m);
        let cell = Cell { c: self.m.apply(b.center()) + self.t, e: [ways[0] * half.x, ways[1] * half.y, ways[2] * half.z] };
        (!b.is_empty() && cell.c.is_finite() && cell.e.iter().all(|e| e.is_finite())).then_some(cell)
    }

    /// The box round `b` (of the world) in its own metres.
    fn back(&self, b: &Aabb) -> Aabb {
        // (turned and evenly resized, mirrored too: the inverse is the
        // transpose over the square of the scale)
        let turned = self.m.transpose();
        Aabb::new(b.min - self.t, b.max - self.t).transform(turned, 1.0 / turned.m[0].length_sq().max(1e-30), Vec3::ZERO)
    }
}

struct NoMaterials;

impl MaterialSource for NoMaterials {
    fn resolve(&mut self, _: &MatRef) -> Result<u16, String> {
        Ok(0)
    }
}

/// The box round a node, in the metres of what it is in.
fn bound(n: &NodeDef) -> Option<Aabb> {
    if let Some(surf) = Nurbs::from_shape(&n.shape).ok()? {
        let at = At::WORLD.within(n);
        return Some(surf.aabb.transform(at.m, 1.0, at.t));
    }
    Compiler::new(&mut NoMaterials).node(n, 0, 0).ok().map(|r| r.1)
}

/// Adds the parts of `n` to `out`: of a repeat's copies those near `near`.
/// `grow`: by how much what it is in makes it larger (its own metres).
fn parts(n: &NodeDef, at: At, grow: f32, near: &Aabb, out: &mut Vec<Cell>) {
    use ShapeDef as S;
    if n.disabled || out.len() >= PARTS {
        return;
    }
    let up = at;
    let (at, grow) = (at.within(n), grow / n.scale.unwrap_or(1.0).max(1e-9));
    let mut into = |kids: &mut dyn Iterator<Item = &NodeDef>, more: f32| kids.for_each(|c| parts(c, at, grow + more.abs(), near, out));
    match &n.shape {
        S::Union { children, smooth } | S::Intersection { children, smooth } | S::Difference { children, smooth } => into(&mut children.iter(), smooth * 0.25),
        S::Group { children } => into(&mut children.iter(), 0.0),
        S::Round { radius: r, child } | S::Shell { thickness: r, child } | S::Displace { amplitude: r, child, .. } | S::Relief { depth: r, child, .. } => into(&mut std::iter::once(&**child), *r),
        S::Slice { child, .. } => into(&mut std::iter::once(&**child), 0.0),
        S::Mirror { axes, child } => {
            let flips = |c: char| if axes.to_ascii_lowercase().contains(c) { &[1.0f32, -1.0][..] } else { &[1.0][..] };
            for &x in flips('x') {
                for &y in flips('y') {
                    for &z in flips('z') {
                        let flip = Mat3 { m: [Vec3::new(x, 0.0, 0.0), Vec3::new(0.0, y, 0.0), Vec3::new(0.0, 0.0, z)] };
                        parts(child, At { m: at.m.mul(flip), t: at.t }, grow, near, out);
                    }
                }
            }
        }
        S::Repeat { period, count, child } => {
            let Some(b) = bound(child) else { return };
            let near = at.back(near);
            // the copies on each axis whose box can be near
            let on = |i: usize| -> (f32, f32) {
                let (per, most) = (period[i].abs(), count.map_or(f32::INFINITY, |c| c[i] as f32));
                if per == 0.0 {
                    return (0.0, 0.0);
                }
                (((near.min.get(i) - b.max.get(i) - grow) / per).ceil().max(-most), ((near.max.get(i) - b.min.get(i) + grow) / per).floor().min(most))
            };
            let k = [on(0), on(1), on(2)];
            let many: f32 = k.iter().map(|k| (k.1 - k.0 + 1.0).max(0.0)).product();
            if many.is_finite() && many <= (PARTS - out.len()) as f32 {
                let along = |i: usize| (0..=(k[i].1 - k[i].0) as i32).map(move |j| (k[i].0 + j as f32) * period[i].abs());
                if many > 0.0 {
                    for x in along(0) {
                        for y in along(1) {
                            for z in along(2) {
                                parts(child, at.moved(Vec3::new(x, y, z)), grow, &Aabb::INFINITE, out);
                            }
                        }
                    }
                }
            } else {
                out.extend(bound(n).and_then(|b| up.cell(b, grow)));
            }
        }
        // (and twisted or bent, as one)
        _ => {
            let own = NodeDef { position: None, rotation: None, scale: None, ..n.clone() };
            out.extend(bound(&own).and_then(|b| at.cell(b, grow)));
        }
    }
}

// --- rays

/// Settings and all for what is asked here: finer than a picture's.
fn ask<R>(scene: &Scene, s: &Settings, f: impl FnOnce(&Ctx, &mut Regs) -> R) -> R {
    let s = Settings { max_steps: 400, ..*s };
    render::query(scene, &s, f)
}

fn eights(points: &[Vec3]) -> impl Iterator<Item = (V8, usize)> + '_ {
    points.chunks(8).map(|c| {
        let of = |f: fn(&Vec3) -> f32| F8::from_array(std::array::from_fn(|i| f(&c[i.min(c.len() - 1)])));
        (V8::new(of(|p| p.x), of(|p| p.y), of(|p| p.z)), c.len())
    })
}

/// How far from each of `from` the first of the objects `keep` picks is
/// along `d`: infinity where there is none within `most`, and where a ray
/// that runs along a surface has not come to anything.
fn rays(ctx: &Ctx, regs: &mut Regs, from: &[Vec3], d: Vec3, most: f32, keep: &dyn Fn(u32) -> bool) -> Vec<f32> {
    let mut out = Vec::with_capacity(from.len());
    for (o, n) in eights(from) {
        let ray = trace::Ray::new(o, o - V8::splat(ctx.anchor), V8::splat(d), I8::splat(-1));
        let hit = trace::intersect_some(ctx, regs, &ray, F8::splat(most), M8::from_bits((1u32 << n) - 1), 1e-6, keep);
        out.extend((0..n).map(|i| if hit.obj.lane(i) >= 0 { hit.t.lane(i) } else { f32::INFINITY }));
    }
    out
}

/// How far each point is from the surface of object `i`: less than nothing
/// in it, infinity outside its box.
fn depth(ctx: &Ctx, regs: &mut Regs, i: usize, points: &[Vec3]) -> Vec<f32> {
    let b = ctx.scene.objects[i].aabb;
    let mut out = vec![f32::INFINITY; points.len()];
    // (below all of the ground is in it)
    let ground = matches!(ctx.scene.objects[i].shape, Shape::Terrain(_));
    let within: Vec<usize> = (0..points.len()).filter(|&k| (0..3).all(|a| (b.min.get(a)..=b.max.get(a)).contains(&points[k].get(a)) || (ground && a == 1 && points[k].y < b.min.y))).collect();
    let there: Vec<Vec3> = within.iter().map(|&k| points[k]).collect();
    for ((p, n), at) in eights(&there).zip(within.chunks(8)) {
        let d = trace::object_dist(ctx, regs, i, p, p - V8::splat(ctx.anchor), F8::splat(1e6), M8::from_bits(0), false);
        (0..n).for_each(|k| out[at[k]] = d.lane(k));
    }
    out
}

/// How far out of object `i` each of `from` is, which are in it, straight up
/// (`way` 1) or down (-1): infinity where that is not found.
fn exit(ctx: &Ctx, regs: &mut Regs, i: usize, from: &[Vec3], way: f32, fine: f32) -> Vec<f32> {
    let o = &ctx.scene.objects[i];
    // (a ray from inside an exact shape meets it where it ends)
    if matches!(o.shape, Shape::Nurbs { .. } | Shape::Box { .. } | Shape::Sphere { .. }) {
        return rays(ctx, regs, from, Vec3::Y * way, 1e7, &|k| k as usize == i);
    }
    let mut t = vec![0.0f32; from.len()];
    let mut left: Vec<usize> = (0..from.len()).collect();
    for _ in 0..400 {
        let at: Vec<Vec3> = left.iter().map(|&k| from[k] + Vec3::Y * (way * t[k])).collect();
        let d = depth(ctx, regs, i, &at);
        let mut on = Vec::new();
        for (&k, d) in left.iter().zip(d) {
            if d < -fine * 0.1 {
                t[k] += (-d * o.step.clamp(0.05, 1.0)).max(fine * 0.5);
                on.push(k);
            }
        }
        left = on;
        if left.is_empty() {
            return t;
        }
    }
    // (so deep, or so near a side of it: to the end of its box)
    for k in left {
        let end = if way > 0.0 { o.aabb.max.y - from[k].y } else { from[k].y - o.aabb.min.y };
        t[k] = if end.is_finite() { end.max(0.0) } else { t[k] };
    }
    t
}

/// Whether anything can stand on it.
fn solid(scene: &Scene, o: &Object) -> bool {
    !o.ghost && scene.materials.get(o.material as usize).is_none_or(|m| m.tex != tex::WATER)
}

// --- the search

/// Where to look: the least `f` can be there, the box, and what of it counts
/// (seen along the rays).
type Look = (f32, Cell, Aabb);

/// How rays go: along `axis`.
struct Across {
    axis: usize,
    /// as near as it is looked for
    fine: f32,
    until: Instant,
}

/// The points of a cell a first look is taken through: shares of its three
/// half edges, the way across counts (one along the rays looks at the same).
/// `more`: so many along each at least.
fn lattice(cell: &Cell, rect: &Aabb, a: &Across, more: usize) -> (Vec<([f32; 3], Vec3)>, [f32; 3]) {
    let (u, v) = ((a.axis + 1) % 3, (a.axis + 2) % 3);
    let wide = cell.e.map(|e| e.get(u).hypot(e.get(v)));
    let widest = wide[0].max(wide[1]).max(wide[2]);
    let ways = wide.map(|w| w > widest * 1e-3 && w > 0.0);
    let least = if ways.iter().filter(|w| **w).count() < 3 { 7.max(more) } else { 5.max(more / 2) };
    let room = |k: usize| (rect.max.get(k) - rect.min.get(k)).max(1e-9) * 0.25;
    let n: [usize; 3] = std::array::from_fn(|i| {
        if !ways[i] {
            return 1;
        }
        // (a long part under a small thing: a few within it all the same)
        let need = (2.0 * cell.e[i].get(u).abs() / room(u)).max(2.0 * cell.e[i].get(v).abs() / room(v));
        least.max(need.min(32.0) as usize + 1) | 1
    });
    let share = |k: usize, n: usize| if n == 1 { 0.0 } else { (2.0 * k as f32 / (n - 1) as f32 - 1.0) * EDGE };
    let mut out = Vec::new();
    for i in 0..n[0] {
        for j in 0..n[1] {
            for k in 0..n[2] {
                let s = [share(i, n[0]), share(j, n[1]), share(k, n[2])];
                let p = at(cell, s);
                if within(rect, a.axis, p) {
                    out.push((s, p));
                }
            }
        }
    }
    (out, n.map(|n| if n == 1 { 0.0 } else { 1.0 / (n - 1) as f32 }))
}

/// (a hair inside the edge: along the edge itself a ray may miss)
const EDGE: f32 = 0.9999;

fn at(cell: &Cell, s: [f32; 3]) -> Vec3 {
    cell.c + cell.e[0] * s[0] + cell.e[1] * s[1] + cell.e[2] * s[2]
}

fn within(rect: &Aabb, axis: usize, p: Vec3) -> bool {
    [(axis + 1) % 3, (axis + 2) % 3].iter().all(|&k| (rect.min.get(k)..=rect.max.get(k)).contains(&p.get(k)))
}

/// The least of `f` over the cells, each given with the least it can be
/// there: on a grid of each, then closer round the best few of it (a shape
/// that is rough, or has feet, has more than one low place). Infinity where
/// `f` has no answer anywhere; not known when the time was up first.
fn search(mut cells: Vec<Look>, a: &Across, f: &mut dyn FnMut(&[Vec3]) -> Vec<f32>) -> Found<f32> {
    cells.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut best = f32::INFINITY;
    // (of few parts each is looked at the closer: one may be a fractal)
    let more = if cells.len() <= 8 { 17 } else { 0 };
    for (least, cell, rect) in &cells {
        if *least >= best - a.fine {
            break;
        }
        let (points, first) = lattice(cell, rect, a, more);
        // looks at these, and adds what is found; false: the time is up
        let mut look = |points: &[([f32; 3], Vec3)], found: &mut Vec<(f32, [f32; 3])>| -> bool {
            for some in points.chunks(8) {
                if Instant::now() > a.until {
                    return false;
                }
                let v = f(&some.iter().map(|p| p.1).collect::<Vec<_>>());
                found.extend(v.into_iter().zip(some).filter(|v| v.0.is_finite()).map(|(v, p)| (v, p.0)));
            }
            true
        };
        let mut found = Vec::new();
        let known = look(&points, &mut found);
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        best = found.first().map_or(best, |f| best.min(f.0));
        if !known {
            return Found { is: best, known };
        }
        // the best few, none next to another
        let mut starts: Vec<(f32, [f32; 3])> = Vec::new();
        for f in found {
            if starts.len() < 3 && !starts.iter().any(|s| (0..3).all(|i| (s.1[i] - f.1[i]).abs() <= first[i] * 4.5)) {
                starts.push(f);
            }
        }
        let long = cell.e.map(|e| e.length());
        for mut here in starts {
            let mut step = first;
            for _ in 0..60 {
                if here.0 <= least + a.fine || (0..3).all(|i| step[i] * long[i] < a.fine) {
                    break;
                }
                let (was, c) = here;
                let mut round = Vec::new();
                for k in 0..27 {
                    let off = [k % 3, k / 3 % 3, k / 9];
                    if off == [1; 3] || (0..3).any(|i| step[i] == 0.0 && off[i] != 1) {
                        continue;
                    }
                    let s = std::array::from_fn(|i| (c[i] + step[i] * (off[i] as f32 - 1.0)).clamp(-EDGE, EDGE));
                    let p = at(cell, s);
                    if within(rect, a.axis, p) {
                        round.push((s, p));
                    }
                }
                let mut found = Vec::new();
                let known = look(&round, &mut found);
                here = found.into_iter().fold(here, |a, b| if b.0 < a.0 { b } else { a });
                best = best.min(here.0);
                if !known {
                    return Found { is: best, known };
                }
                // (nowhere better: closer)
                if here.0 >= was {
                    step = step.map(|s| s * 0.5);
                }
            }
        }
    }
    Found { is: best, known: true }
}

// --- what is measured

/// Things standing where they do, compiled on their own to be measured: each
/// by its place among the selection's.
pub struct Measured {
    scene: Scene,
    pub places: Vec<Place>,
    /// the parts of each
    cells: Vec<Vec<Cell>>,
}

/// What there may be to stand on: the objects of a scene but those `skip`
/// says (by their place in it), that have come down by `down` since.
struct Floor<'a> {
    scene: &'a Scene,
    skip: &'a (dyn Fn(usize) -> bool + Sync),
    down: f32,
    /// the parts of one of them, near a box
    parts: &'a (dyn Fn(usize, &Aabb) -> Vec<Cell> + Sync),
}

impl Measured {
    /// Those of `places`, unless one cannot be told from what it is in.
    pub fn of(d: &Value, objects: &[Value], places: Vec<Place>) -> Option<Measured> {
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
        let mut cells: Vec<Vec<Cell>> = nodes
            .iter()
            .map(|n| {
                let mut out = Vec::new();
                if let Ok(n) = serde_json::from_value::<NodeDef>(n.clone()) {
                    parts(&n, At::WORLD, 0.0, &Aabb::INFINITE, &mut out);
                }
                out
            })
            .collect();
        let v = json!({ "materials": d.get("materials").cloned().unwrap_or_else(|| json!({})), "objects": nodes });
        let scene = Scene::from_value_least(&v, &mut TerrainCache::default()).ok()?;
        // (and each whole: a fractal's box is not its shape's to say)
        for (k, b) in scene.objects.iter().map(|o| (o.doc_index, o.aabb)).chain(scene.volumes.iter().map(|v| (v.doc_index, v.aabb))) {
            if b.is_finite() && let Some(cells) = cells.get_mut(k) {
                cells.extend(Cell::upright(b));
            }
        }
        Some(Measured { scene, places, cells })
    }

    /// The compiled objects of the `k`th.
    fn is(&self, k: usize) -> impl Fn(u32) -> bool + '_ {
        move |i| self.scene.objects[i as usize].doc_index == k
    }

    fn clouds(&self, k: usize) -> impl Iterator<Item = &Aabb> {
        self.scene.volumes.iter().filter(move |v| v.doc_index == k).map(|v| &v.aabb)
    }

    /// How closely the `k`th is measured.
    pub fn fine(&self, k: usize) -> f32 {
        self.bounds(k).map_or(0.0, |b| fine(&b))
    }

    /// The box the `k`th is within.
    pub fn bounds(&self, k: usize) -> Option<Aabb> {
        let solid = self.scene.objects.iter().filter(|o| o.doc_index == k).map(|o| o.aabb);
        solid.chain(self.clouds(k).copied()).reduce(|a, b| a.union(b)).filter(|b| b.is_finite() && !b.is_empty())
    }

    /// From where to where the `k`th reaches along `axis`. (Looked for: the
    /// box of a ball in something turned is that of a turned box's corners.)
    pub fn reach(&self, s: &Settings, k: usize, axis: usize, time: &Time) -> Option<Found<(f32, f32)>> {
        let b = self.bounds(k)?;
        let (lo, hi) = (b.min.get(axis), b.max.get(axis));
        // (a cloud is its box)
        if self.clouds(k).next().is_some() {
            return Some(Found { is: (lo, hi), known: true });
        }
        let until = time.until();
        let away = b.size().max_comp() * 0.01 + 1e-6;
        let end = |plus: bool| -> Found<f32> {
            let (start, way) = if plus { (hi + away, -1.0) } else { (lo - away, 1.0) };
            let mut d = [0.0; 3];
            d[axis] = way;
            // (the least of the coordinate, or of what it is less than nothing)
            let cells = self.cells[k].iter().map(|c| (if plus { -c.hi(axis) } else { c.lo(axis) }, *c, b.grow(away))).collect();
            let found = ask(&self.scene, s, |ctx, regs| {
                search(cells, &Across { axis, fine: fine(&b), until }, &mut |points| {
                    let from: Vec<Vec3> = points
                        .iter()
                        .map(|p| {
                            let mut a = p.to_array();
                            a[axis] = start;
                            Vec3::from_array(a)
                        })
                        .collect();
                    rays(ctx, regs, &from, Vec3::from_array(d), hi - lo + 2.0 * away, &self.is(k)).into_iter().map(|t| way * start + t).collect()
                })
            });
            // (nothing met: its box)
            if found.is.is_finite() { Found { is: way * found.is, ..found } } else { Found { is: if plus { hi } else { lo }, known: false } }
        };
        let (a, b) = (end(false), end(true));
        Some(Found { is: (a.is, b.is), known: a.known && b.known })
    }

    /// Where the underside of the `k`th is at each of `points`: infinity
    /// where it has none.
    fn under(&self, ctx: &Ctx, regs: &mut Regs, k: usize, b: &Aabb, points: &[Vec3]) -> Vec<f32> {
        let start = b.min.y - (b.size().max_comp() * 0.01 + 1e-6);
        let from: Vec<Vec3> = points.iter().map(|p| Vec3::new(p.x, start, p.z)).collect();
        let mut y: Vec<f32> = rays(ctx, regs, &from, Vec3::Y, b.max.y - start + 1.0, &self.is(k)).into_iter().map(|t| start + t).collect();
        // (a cloud's underside is its box's)
        for c in self.clouds(k) {
            for (y, p) in y.iter_mut().zip(points) {
                if (c.min.x..=c.max.x).contains(&p.x) && (c.min.z..=c.max.z).contains(&p.z) {
                    *y = y.min(c.min.y);
                }
            }
        }
        y
    }

    /// And where its upper side is.
    fn over(&self, ctx: &Ctx, regs: &mut Regs, k: usize, b: &Aabb, points: &[Vec3]) -> Vec<f32> {
        let start = b.max.y + (b.size().max_comp() * 0.01 + 1e-6);
        let from: Vec<Vec3> = points.iter().map(|p| Vec3::new(p.x, start, p.z)).collect();
        let hits = rays(ctx, regs, &from, -Vec3::Y, start - b.min.y + 1.0, &self.is(k));
        hits.into_iter().map(|t| if t.is_finite() { start - t } else { b.max.y }).collect()
    }

    /// How far down the `k`th can go before its underside meets `floor`: less
    /// than nothing, up, where it is sunk in it. None: there is nothing below.
    fn gap(&self, s: &Settings, k: usize, floor: &Floor, until: Instant) -> Option<Found<f32>> {
        let b = self.bounds(k)?;
        let (fine, size) = (fine(&b), b.size());
        // what is below a hair of its edge only is beside it
        let hair = |w: f32| (w * 0.002).min(0.002);
        let most_of = Aabb::new(Vec3::new(b.min.x + hair(size.x), b.min.y, b.min.z + hair(size.z)), Vec3::new(b.max.x - hair(size.x), b.max.y, b.max.z - hair(size.z)));
        let over = |a: &Aabb, b: &Aabb| a.min.x <= b.max.x && b.min.x <= a.max.x && a.min.z <= b.max.z && b.min.z <= a.max.z;
        let near: Vec<usize> = (0..floor.scene.objects.len())
            .filter(|&i| {
                let o = &floor.scene.objects[i];
                over(&o.aabb, &most_of) && o.aabb.min.y - floor.down < b.max.y && solid(floor.scene, o) && !(floor.skip)(i)
            })
            .collect();
        if near.is_empty() {
            return None;
        }
        let kept: std::collections::HashSet<u32> = near.iter().map(|&i| i as u32).collect();
        // the highest there can be to stand on, in each of its parts' way
        let top = |i: usize| match &floor.scene.objects[i].shape {
            Shape::Plane { n, d } if n.y > 0.999_999 => d / n.y - floor.down,
            _ => floor.scene.objects[i].aabb.max.y - floor.down,
        };
        let flat = |c: &Cell| Aabb::new(Vec3::new(c.lo(0), c.lo(1), c.lo(2)), Vec3::new(c.hi(0), c.hi(1), c.hi(2)));
        let mine: Vec<(Aabb, Cell)> = self.cells[k].iter().map(|c| (flat(c), *c)).collect();
        let around = Aabb::new(Vec3::new(b.min.x, b.min.y - DOWN, b.min.z), b.max + Vec3::Y * floor.down.abs());
        let theirs: Vec<(Aabb, Cell)> = near
            .iter()
            .flat_map(|&i| (floor.parts)(i, &around))
            .map(|c| Cell { c: c.c - Vec3::Y * floor.down, ..c })
            .map(|c| (flat(&c), c))
            .filter(|(f, _)| over(f, &most_of) && f.min.y <= b.max.y)
            .collect();
        let mut cells: Vec<Look> = Vec::new();
        for (f, c) in &mine {
            let high = near.iter().filter(|&&i| over(&floor.scene.objects[i].aabb, f)).map(|&i| top(i)).fold(f32::NEG_INFINITY, f32::max);
            if high > f32::NEG_INFINITY {
                cells.push((f.min.y - high, *c, b));
            }
        }
        for (g, c) in &theirs {
            let low = mine.iter().filter(|(f, _)| over(f, g)).map(|(f, _)| f.min.y).fold(f32::INFINITY, f32::min);
            if low < f32::INFINITY {
                cells.push((low - g.max.y, *c, most_of));
            }
        }
        // (and where one of each cross, two thin rods say)
        if mine.len() * theirs.len() <= PARTS {
            for (f, _) in &mine {
                for (g, _) in theirs.iter().filter(|(g, _)| over(f, g)) {
                    // (not two that only touch at their sides)
                    let wide = |i: usize| f.max.get(i).min(g.max.get(i)) - f.min.get(i).max(g.min.get(i)) > hair(size.get(i)).min(f.size().get(i) * 0.5).min(g.size().get(i) * 0.5);
                    if wide(0) && wide(2) {
                        let both = Aabb::new(Vec3::new(f.min.x.max(g.min.x), 0.0, f.min.z.max(g.min.z)), Vec3::new(f.max.x.min(g.max.x), 0.0, f.max.z.min(g.max.z)));
                        cells.extend(Cell::upright(both).map(|c| (f.min.y - g.max.y, c, b)));
                    }
                }
            }
        }
        let could = cells.iter().map(|c| c.0).fold(f32::INFINITY, f32::min);
        let across = Across { axis: 1, fine, until };
        // it is looked down from a little above the underside: what that is
        // in there it is sunk in
        // (but not from above a sheet of paper)
        let start = fine * 4.0 + (still(size.max_comp()) * 2.0).min(size.y * 0.25);
        let found = ask(&self.scene, s, |mine, regs| {
            ask(floor.scene, s, |ctx, theirs| {
                let deep: Vec<usize> = near.iter().copied().filter(|&i| top(i) > b.min.y).collect();
                let up = |points: &[Vec3], y: &[f32]| -> Vec<(usize, Vec3)> { (0..points.len()).filter(|&i| y[i].is_finite()).map(|i| (i, Vec3::new(points[i].x, y[i] + start + floor.down, points[i].z))).collect() };
                let ground = |i: usize| matches!(floor.scene.objects[i].shape, Shape::Plane { .. } | Shape::Terrain(_));
                // how far up out of each it may have to come: further than
                // that is only its side in the other's (the ground has none)
                let mut most: Vec<f32> = vec![f32::INFINITY; deep.len()];
                if deep.iter().any(|&i| !ground(i)) {
                    let mut first: Vec<Vec3> = cells.iter().filter(|c| c.0 < 0.0).take(256).flat_map(|c| lattice(&c.1, &c.2, &across, 0).0).map(|p| p.1).collect();
                    let every = first.len() / 512 + 1;
                    first = first.into_iter().step_by(every).collect();
                    let mut y = Vec::new();
                    for some in first.chunks(8).take_while(|_| Instant::now() < until) {
                        y.extend(self.under(mine, regs, k, &b, some));
                    }
                    first.truncate(y.len());
                    let from: Vec<Vec3> = up(&first, &y).into_iter().map(|p| p.1).collect();
                    for (most, &i) in most.iter_mut().zip(&deep).filter(|(_, i)| !ground(**i)) {
                        if Instant::now() > until {
                            break;
                        }
                        let mut its = |at: &[Vec3]| self.under(mine, regs, k, &b, at).into_iter().map(|y| y + floor.down).collect();
                        *most = beside(ctx, theirs, i, &from, &mut its, fine, until);
                    }
                }
                search(cells, &across, &mut |points| {
                    let y = self.under(mine, regs, k, &b, points);
                    let from = up(points, &y);
                    let mut out = vec![f32::INFINITY; points.len()];
                    let at: Vec<Vec3> = from.iter().map(|p| p.1).collect();
                    let mut t = vec![0.0f32; at.len()];
                    let mut sunk = vec![false; at.len()];
                    // how far down what it is in goes that is no floor of its
                    let mut through = vec![0.0f32; at.len()];
                    let mut tops: Option<Vec<f32>> = None;
                    // (out of one it may be in the next: a carpet on the floor)
                    for _ in 0..4 {
                        let mut again = false;
                        for (&i, &most) in deep.iter().zip(&most) {
                            let now: Vec<Vec3> = at.iter().zip(&t).map(|(p, t)| if t.is_finite() { *p + Vec3::Y * *t } else { Vec3::splat(f32::NAN) }).collect();
                            let d = depth(ctx, theirs, i, &now);
                            let in_it: Vec<usize> = (0..at.len()).filter(|&c| d[c] < 0.0).collect();
                            if in_it.is_empty() {
                                continue;
                            }
                            let from: Vec<Vec3> = in_it.iter().map(|&c| now[c]).collect();
                            let ups = exit(ctx, theirs, i, &from, 1.0, fine);
                            // Of two in one another the lower is the floor, by
                            // the middles of what is of each at this place, if
                            // it goes further down as well. The ground always
                            // is. (A car park went up onto the cars in it, whose
                            // wheels are a little way in the asphalt.)
                            let ground = ground(i);
                            let downs = if ground { vec![f32::INFINITY; from.len()] } else { exit(ctx, theirs, i, &from, -1.0, fine) };
                            if !ground && tops.is_none() {
                                tops = Some(self.over(mine, regs, k, &b, &at));
                            }
                            for ((c, up), down) in in_it.into_iter().zip(ups).zip(downs) {
                                let (low, high) = (at[c].y - start + t[c], tops.as_ref().map_or(0.0, |y| y[c] + floor.down + t[c]));
                                let (its_low, its_high) = (now[c].y - down, now[c].y + up);
                                if !ground && (its_low > low - hair(size.max_comp()) || its_low + its_high > low + high) {
                                    through[c] = through[c].max(at[c].y - its_low + fine);
                                } else if up > most {
                                    // (it is only its side that is in it: what is below is not seen)
                                    (t[c], sunk[c]) = (f32::INFINITY, true);
                                } else {
                                    (t[c], sunk[c]) = (t[c] + up, true);
                                    again |= up > fine;
                                }
                            }
                        }
                        if !again {
                            break;
                        }
                    }
                    let free: Vec<usize> = (0..at.len()).filter(|&c| !sunk[c]).collect();
                    let from_there: Vec<Vec3> = free.iter().map(|&c| at[c] - Vec3::Y * through[c]).collect();
                    let mut down = rays(ctx, theirs, &from_there, -Vec3::Y, DOWN, &|i| kept.contains(&i));
                    // (that one reaches into another, the ground say: as far
                    // as the top of it)
                    let passed: Vec<usize> = (0..free.len()).filter(|&j| through[free[j]] > 0.0).collect();
                    let below: Vec<Vec3> = passed.iter().map(|&j| from_there[j]).collect();
                    for &i in near.iter().filter(|_| !passed.is_empty()) {
                        let d = depth(ctx, theirs, i, &below);
                        let in_it: Vec<usize> = (0..below.len()).filter(|&n| d[n] < 0.0).collect();
                        let ups = exit(ctx, theirs, i, &in_it.iter().map(|&n| below[n]).collect::<Vec<_>>(), 1.0, fine);
                        for (n, up) in in_it.into_iter().zip(ups) {
                            let j = passed[n];
                            if up <= through[free[j]] {
                                down[j] = down[j].min(-up);
                            }
                        }
                    }
                    for (c, d) in free.into_iter().zip(down) {
                        out[from[c].0] = through[c] + d - start;
                    }
                    for (c, (i, _)) in from.iter().enumerate() {
                        if sunk[c] && t[c].is_finite() {
                            out[*i] = -(start + t[c]);
                        }
                    }
                    out
                })
            })
        });
        match found {
            Found { is, known: true } if is == f32::INFINITY => None,
            // (the time was up before anything was found: down to where the
            // boxes meet; one in the other's box, on a hillside say, stays)
            Found { is, known: false } if is == f32::INFINITY => (could < f32::INFINITY).then_some(Found { is: could.max(0.0), known: false }),
            f => Some(f),
        }
    }
}

/// How closely what is in `b` is measured: a hundred thousandth of its size,
/// and no closer than its numbers are told apart that far out.
fn fine(b: &Aabb) -> f32 {
    b.size().max_comp().max(1e-9) * 1e-5 + b.min.abs().max(b.max.abs()).max_comp() * 5e-7
}

/// How far up out of object `i` a thing has to come, points of whose
/// underside are `under` (`its` gives the height of that anywhere), where some
/// of it is in it only by its side: a crate a little way in a wall is out of
/// the wall sooner sideways than over its top, and by a wall and floor of one
/// shape it is held by the floor. Infinity: as far as it is in it anywhere.
fn beside(ctx: &Ctx, regs: &mut Regs, i: usize, under: &[Vec3], its: &mut dyn FnMut(&[Vec3]) -> Vec<f32>, fine: f32, until: Instant) -> f32 {
    let d = depth(ctx, regs, i, under);
    let deep: Vec<Vec3> = under.iter().zip(&d).filter(|(_, d)| **d < 0.0).map(|(p, _)| *p).collect();
    if deep.is_empty() {
        return f32::INFINITY;
    }
    let ups = exit(ctx, regs, i, &deep, 1.0, fine);
    let highest = ups.iter().copied().filter(|u| u.is_finite()).fold(0.0, f32::max);
    // up by none, or by as much as frees some of it, a few of the ways there are
    let mut by_some = ups.clone();
    by_some.sort_by(f32::total_cmp);
    by_some.dedup_by(|a, b| *a - *b < fine * 20.0);
    let every = by_some.len().div_ceil(8);
    by_some.reverse();
    let some: Vec<Vec3> = under.iter().copied().step_by(under.len().div_ceil(96)).collect();
    let hair = fine * 20.0;
    for h in std::iter::once(0.0).chain(by_some.into_iter().step_by(every).collect::<Vec<_>>().into_iter().rev()) {
        if highest - h <= hair {
            break;
        }
        // what of it would be in it still, so far up
        let held: Vec<Vec3> = deep.iter().zip(&ups).filter(|(_, u)| **u > h + hair).map(|(p, _)| *p).collect();
        let held: Vec<Vec3> = held.iter().copied().step_by(held.len().div_ceil(96)).collect();
        for k in 0..8 {
            if Instant::now() > until {
                return f32::INFINITY;
            }
            let far = (highest - h) / (1u32 << (7 - k)) as f32;
            for way in 0..8 {
                let (z, x) = (way as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                let by = Vec3::new(x * far, 0.0, z * far);
                // moved so, is nothing of it in there (looked at from both:
                // a thin post is missed by the points of a wide thing)
                let out = some.chunks(32).all(|c| depth(ctx, regs, i, &c.iter().map(|p| *p + by + Vec3::Y * (h + hair)).collect::<Vec<_>>()).iter().all(|d| *d >= 0.0));
                if out && its(&held.iter().map(|p| *p - by).collect::<Vec<_>>()).iter().zip(&held).all(|(y, p)| *y > p.y) {
                    return h + hair;
                }
            }
        }
    }
    f32::INFINITY
}

/// How far down each of `m` goes to stand on what is below it in `scene`
/// (the compiled objects of the list `objects`, of which those `own` are the
/// selection's and count for nothing), or on one of the others set down
/// before it: less than nothing, up, for what is sunk in the ground. None:
/// there is nothing below it.
pub fn settle(m: &Measured, scene: &Scene, objects: &[Value], own: &[bool], s: &Settings, time: &Time) -> Vec<Option<Found<f32>>> {
    let skip = |i: usize| own.get(i) == Some(&true);
    // (each read once, however many stand over it)
    let nodes: Vec<std::sync::OnceLock<Option<NodeDef>>> = scene.objects.iter().map(|_| Default::default()).collect();
    let their = |i: usize, near: &Aabb| -> Vec<Cell> {
        let o = &scene.objects[i];
        let mut out = Vec::new();
        // (the ground is no part of a part's size)
        if matches!(o.shape, Shape::Plane { .. } | Shape::Terrain(_)) {
            return out;
        }
        let at: Place = (o.doc_index, o.path.clone());
        if let Some(n) = nodes[i].get_or_init(|| several::node(objects, &at).and_then(|n| serde_json::from_value(n.clone()).ok())) {
            let f = several::frame_of(objects, &at);
            parts(n, At { m: f.turned().scale(f.scale()), t: f.point(Vec3::ZERO) }, 0.0, near, &mut out);
        }
        if o.aabb.is_finite() {
            out.extend(Cell::upright(o.aabb));
        }
        out
    };
    let ground = Floor { scene, skip: &skip, down: 0.0, parts: &their };
    let mut out: Vec<Option<Found<f32>>> = (0..m.places.len()).into_par_iter().map(|k| m.gap(s, k, &ground, time.until())).collect();
    // the lowest first: what stands on it comes down onto it
    let bounds: Vec<Option<Aabb>> = (0..m.places.len()).map(|k| m.bounds(k)).collect();
    let mut order: Vec<usize> = (0..m.places.len()).filter(|&k| bounds[k].is_some()).collect();
    let low = |k: usize| bounds[k].map_or(0.0, |b| b.min.y);
    order.sort_by(|&a, &b| low(a).total_cmp(&low(b)));
    for n in 1..order.len() {
        let k = order[n];
        let Some(b) = bounds[k] else { continue };
        for &j in &order[..n] {
            let below = bounds[j].is_some_and(|c| b.min.x < c.max.x && c.min.x < b.max.x && b.min.z < c.max.z && c.min.z < b.max.z);
            if !below {
                continue;
            }
            let down = out[j].map_or(0.0, |f| f.is);
            // (the time for all is up, and there are as many pairs as there
            // are of them times as many: by their boxes, into nothing)
            if Instant::now() > time.all {
                let room = bounds[j].map_or(0.0, |c| (b.min.y - (c.max.y - down)).max(0.0));
                out[k] = Some(Found { is: out[k].map_or(room, |f| f.is.min(room)), known: false });
                continue;
            }
            // (one of them below it, by where that is now)
            let skip = |i: usize| m.scene.objects[i].doc_index != j;
            let parts = |i: usize, _: &Aabb| if m.scene.objects[..i].iter().any(|o| o.doc_index == j) { Vec::new() } else { m.cells[j].clone() };
            let g = m.gap(s, k, &Floor { scene: &m.scene, skip: &skip, down, parts: &parts }, time.until());
            out[k] = match (out[k], g) {
                (Some(a), Some(b)) => Some(Found { is: a.is.min(b.is), known: a.known && b.known }),
                (a, b) => a.or(b),
            };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rough underside, or one with feet, is found as low as it is: as a
    /// look at sixty thousand places finds it, to a few thousandths of its
    /// size (a fractal's has no lowest place to be come to).
    #[test]
    fn rough_undersides_are_found() {
        let s = Settings::default();
        let ground = json!({ "objects": [{ "type": "plane" }] });
        let scene = Scene::from_value(&ground, &mut TerrainCache::default()).unwrap();
        for shape in [
            json!({ "type": "mandelbulb", "position": [0, 5, 0], "rotation": [10, 20, 30] }),
            json!({ "type": "displace", "position": [0, 5, 0], "amplitude": 0.08, "frequency": 3, "child": { "type": "sphere", "radius": 0.7 } }),
            json!({ "type": "relief", "position": [0, 5, 0], "depth": 0.05, "child": { "type": "box" } }),
            json!({ "type": "bend", "position": [0, 5, 0], "rotation": [0, 0, 20], "amount": 0.7, "child": { "type": "box", "size": [2, 0.2, 0.4] } }),
            json!({ "type": "revolve", "position": [0, 5, 0], "rotation": [25, 0, 0] }),
            json!({ "type": "intersection", "position": [0, 5, 0], "children": [{ "type": "gyroid" }, { "type": "box", "size": [1.5, 1.5, 1.5] }] }),
        ] {
            let v = json!({ "objects": [shape] });
            let m = Measured::of(&v, v["objects"].as_array().unwrap(), vec![(0, vec![])]).unwrap();
            let b = m.bounds(0).unwrap();
            let n = 245;
            let share = |k: usize| (k as f32 + 0.5) / n as f32;
            let low = ask(&m.scene, &s, |ctx, regs| {
                let mut low = f32::INFINITY;
                for x in 0..n {
                    let row: Vec<Vec3> = (0..n).map(|z| Vec3::new(b.min.x + b.size().x * share(x), 0.0, b.min.z + b.size().z * share(z))).collect();
                    low = m.under(ctx, regs, 0, &b, &row).into_iter().fold(low, f32::min);
                }
                low
            });
            let long = Time { one: Duration::from_secs(60), all: Instant::now() + Duration::from_secs(60) };
            let t = Instant::now();
            let got = settle(&m, &scene, ground["objects"].as_array().unwrap(), &[false], &s, &long)[0].unwrap();
            println!("{}: {:.4} above the lowest seen ({low:.4}), {:.1} ms", shape["type"], got.is - low, t.elapsed().as_secs_f32() * 1000.0);
            assert!(got.known && got.is - low < 0.004 * b.size().max_comp(), "{shape}: {got:?}, and it reaches down to {low}");
        }
        // (and what has no end has nothing to stand on)
        let v = json!({ "objects": [{ "type": "gyroid", "position": [0, 5, 0] }] });
        let m = Measured::of(&v, v["objects"].as_array().unwrap(), vec![(0, vec![])]).unwrap();
        assert!(settle(&m, &scene, ground["objects"].as_array().unwrap(), &[false], &s, &Time::from_now())[0].is_none());
    }
}

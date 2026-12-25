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

/// The places looked at evenly before something goes down past others.
const EVENLY: usize = 12_000;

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
    /// what is taken out of something: the edge of the hole is outside it
    cut: bool,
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
        let cell = Cell { c: self.m.apply(b.center()) + self.t, e: [ways[0] * half.x, ways[1] * half.y, ways[2] * half.z], cut: false };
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
        S::Union { children, smooth } | S::Intersection { children, smooth } => into(&mut children.iter(), smooth * 0.25),
        S::Difference { children, smooth } => {
            into(&mut children.iter().take(1), smooth * 0.25);
            let of = out.len();
            children.iter().skip(1).for_each(|c| parts(c, at, grow + smooth.abs() * 0.25, near, out));
            out[of..].iter_mut().for_each(|c| c.cut = true);
        }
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
    // (half of all there is: by its slope, and up along a wall there is no end)
    if let Shape::Plane { n, .. } = o.shape {
        let up = n.y * way;
        return depth(ctx, regs, i, from).into_iter().map(|d| if up > 1e-3 { -d / up } else { f32::INFINITY }).collect();
    }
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
        t[k] = end.max(0.0);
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
    let edge = edges(cell, a.fine);
    let share = |i: usize, k: usize| if n[i] == 1 { 0.0 } else { (2.0 * k as f32 / (n[i] - 1) as f32 - 1.0) * edge[i] };
    let mut out = Vec::new();
    for i in 0..n[0] {
        for j in 0..n[1] {
            for k in 0..n[2] {
                let s = [share(0, i), share(1, j), share(2, k)];
                let p = at(cell, s);
                if within(rect, a.axis, p) {
                    out.push((s, p));
                }
            }
        }
    }
    (out, n.map(|n| if n == 1 { 0.0 } else { 1.0 / (n - 1) as f32 }))
}

/// How far out along its half edges a cell is looked at: a hair inside the
/// edge (along the edge itself a ray may miss), and by more than a surface is
/// told apart: a crate against a wall has its edge on the wall's face, and a
/// ray that starts there has met the wall at once.
fn edges(cell: &Cell, fine: f32) -> [f32; 3] {
    cell.e.map(|e| {
        let hair = 4.0 * fine / e.length().max(1e-12);
        if cell.cut { (1.0 + hair).clamp(1.0001, 1.5) } else { (1.0 - hair).clamp(0.5, 0.9999) }
    })
}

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
    // (of few parts each is looked at the closer: one may be a fractal, or
    // meet another by two centimetres of its rim)
    let more = if cells.len() <= 20 { 17 } else { (5800.0 / cells.len() as f32).sqrt() as usize };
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
        let (long, edge) = (cell.e.map(|e| e.length()), edges(cell, a.fine));
        for mut here in starts {
            let mut step = first;
            // (it does not go down by more than twice as far as the next
            // place looked at was: of a palm's leaves most cannot be lowest)
            if here.0 - 4.0 * (0..3).map(|i| first[i] * long[i]).fold(0.0, f32::max) > best {
                continue;
            }
            for n in 0..80 {
                if here.0 <= least + a.fine || (0..3).all(|i| step[i] * long[i] < a.fine) {
                    break;
                }
                let (was, c) = here;
                // to all sides of it; and where none is better, between these,
                // turned further each time (along the rim of a wheel the way
                // on is a narrow one: it stopped a tenth of the wheel short)
                let coarse = (0..3).any(|i| step[i] * long[i] > a.fine * 64.0);
                for more in [false, true].into_iter().take(1 + coarse as usize) {
                    let mut round = Vec::new();
                    let mut add = |by: [f32; 3]| {
                        if (0..3).any(|i| step[i] == 0.0 && by[i] != 0.0) {
                            return;
                        }
                        let s = std::array::from_fn(|i| (c[i] + step[i] * by[i]).clamp(-edge[i], edge[i]));
                        let p = at(cell, s);
                        if within(rect, a.axis, p) {
                            round.push((s, p));
                        }
                    };
                    if more {
                        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
                            for k in 0..8 {
                                let (y, x) = ((k as f32 + (n as f32 * 0.618).fract()) * std::f32::consts::FRAC_PI_4).sin_cos();
                                let mut by = [0.0; 3];
                                (by[i], by[j]) = (x, y);
                                add(by);
                            }
                        }
                    } else {
                        (0..27).filter(|k| *k != 13).for_each(|k| add([k % 3, k / 3 % 3, k / 9].map(|o| o as f32 - 1.0)));
                    }
                    let mut found = Vec::new();
                    let known = look(&round, &mut found);
                    here = found.into_iter().fold(here, |a, b| if b.0 < a.0 { b } else { a });
                    best = best.min(here.0);
                    if !known {
                        return Found { is: best, known };
                    }
                    if here.0 < was {
                        break;
                    }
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
        // The ground: all below it is in it, however far down. (A plane on its
        // side is a wall, and one that looks down a ceiling.)
        let ground = |i: usize| match floor.scene.objects[i].shape {
            Shape::Plane { n, .. } => n.y > 0.1,
            Shape::Terrain(_) => true,
            _ => false,
        };
        let near: Vec<usize> = (0..floor.scene.objects.len())
            .filter(|&i| {
                let o = &floor.scene.objects[i];
                over(&o.aabb, &most_of) && (o.aabb.min.y - floor.down < b.max.y || ground(i)) && solid(floor.scene, o) && !(floor.skip)(i)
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
        let around = Aabb::new(b.min - Vec3::Y * (DOWN + floor.down.abs()), b.max + Vec3::Y * floor.down.abs());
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
        // It is looked down from a hair above the underside: what that is in
        // there it is sunk in. (From three millimetres above, what was in the
        // side of a ball by less was not asked whether it is a side, and went
        // up it by three millimetres a look. But not from above a sheet of
        // paper.)
        let start = fine * 4.0 + (fine * 20.0).min(size.y * 0.25);
        let found = ask(&self.scene, s, |mine, regs| {
            ask(floor.scene, s, |ctx, theirs| {
                let deep: Vec<usize> = near.iter().copied().filter(|&i| top(i) > b.min.y).collect();
                let raised = |points: &[Vec3], y: &[f32]| -> Vec<(usize, Vec3)> { (0..points.len()).filter(|&i| y[i].is_finite()).map(|i| (i, Vec3::new(points[i].x, y[i] + start + floor.down, points[i].z))).collect() };
                // how far up out of each is out of a floor of its, by some
                // places of the underside
                let mut some: Vec<Vec3> = Vec::new();
                if deep.iter().any(|&i| !ground(i)) {
                    let first: Vec<Vec3> = cells.iter().filter(|c| c.0 < 0.0).take(256).flat_map(|c| lattice(&c.1, &c.2, &across, 0).0).map(|p| p.1).collect();
                    let first: Vec<Vec3> = first.iter().copied().step_by(first.len() / 512 + 1).collect();
                    for points in first.chunks(8).take_while(|_| Instant::now() < until) {
                        let y = self.under(mine, regs, k, &b, points);
                        some.extend(raised(points, &y).into_iter().map(|p| p.1));
                    }
                }
                let mut ways: Vec<Way> = Vec::new();
                for &i in &deep {
                    let mut its = |at: &[Vec3]| self.under(mine, regs, k, &b, at).into_iter().map(|y| y + floor.down).collect();
                    ways.push(if ground(i) { Way::default() } else { beside(ctx, theirs, i, Vec::new(), &some, &b, &mut its, fine, until) });
                }
                let mut look = |points: &[Vec3]| {
                    let y = self.under(mine, regs, k, &b, points);
                    let from = raised(points, &y);
                    let mut out = vec![f32::INFINITY; points.len()];
                    let at: Vec<Vec3> = from.iter().map(|p| p.1).collect();
                    // how far up it has to come, of all it is in there the most
                    let mut t = vec![0.0f32; at.len()];
                    // how far down what it is in goes that is no floor of its,
                    // and which of that has no end (a wall that is a plane).
                    // It is looked past these: one half in a wall stands on
                    // the ground with the other half.
                    let mut through = vec![0.0f32; at.len()];
                    let mut past: Vec<Vec<u32>> = vec![Vec::new(); at.len()];
                    let mut tops: Option<Vec<f32>> = None;
                    for (&i, way) in deep.iter().zip(&mut ways) {
                        let d = depth(ctx, theirs, i, &at);
                        let in_it: Vec<usize> = (0..at.len()).filter(|&c| d[c] < 0.0).collect();
                        if in_it.is_empty() {
                            continue;
                        }
                        let from: Vec<Vec3> = in_it.iter().map(|&c| at[c]).collect();
                        let ups = exit(ctx, theirs, i, &from, 1.0, fine);
                        if ground(i) {
                            for (c, up) in in_it.into_iter().zip(ups) {
                                t[c] = t[c].max(up);
                            }
                            continue;
                        }
                        // Of two in one another the lower is the floor, by
                        // the middles of what is of each at this place, if
                        // it goes further down as well. (A car park went up
                        // onto the cars in it, whose wheels are a little way
                        // in the asphalt.)
                        let downs = exit(ctx, theirs, i, &from, -1.0, fine);
                        let tops = tops.get_or_insert_with(|| self.over(mine, regs, k, &b, &at));
                        for ((c, up), down) in in_it.into_iter().zip(ups).zip(downs) {
                            let (low, high) = (at[c].y - start, tops[c] + floor.down);
                            let (its_low, its_high) = (at[c].y - down, at[c].y + up);
                            let lower = its_low <= low - hair(size.max_comp()) && its_low + its_high <= low + high;
                            if lower && way.unsure(up) {
                                let mut its = |at: &[Vec3]| self.under(mine, regs, k, &b, at).into_iter().map(|y| y + floor.down).collect();
                                let mut seen = std::mem::take(&mut way.seen);
                                seen.push(at[c]);
                                *way = beside(ctx, theirs, i, seen, &some, &b, &mut its, fine, until);
                            }
                            if lower && way.held(up) {
                                // (up out of all of it where it has no side to be in by)
                                t[c] = t[c].max(if way.side.is_finite() { up } else { up.max(way.floor) });
                            } else if down.is_finite() {
                                through[c] = through[c].max(down + fine);
                            } else {
                                past[c].push(i as u32);
                            }
                        }
                    }
                    let free: Vec<usize> = (0..at.len()).filter(|&c| t[c] == 0.0).collect();
                    let from_there: Vec<Vec3> = free.iter().map(|&c| at[c] - Vec3::Y * through[c]).collect();
                    let mut down = rays(ctx, theirs, &from_there, -Vec3::Y, DOWN, &|i| kept.contains(&i));
                    for (j, past) in free.iter().map(|&c| &past[c]).enumerate().filter(|(_, p)| !p.is_empty()) {
                        down[j] = rays(ctx, theirs, &from_there[j..=j], -Vec3::Y, DOWN, &|i| kept.contains(&i) && !past.contains(&i))[0];
                    }
                    // (what is met this near its underside is a floor only if
                    // it looks up: a ray along a wall's face has met that)
                    let near_it: Vec<usize> = (0..free.len()).filter(|&j| down[j] < start - fine * 4.0).collect();
                    let above: Vec<Vec3> = near_it.iter().map(|&j| from_there[j] - Vec3::Y * (down[j] - fine * 16.0)).collect();
                    for &i in near.iter().filter(|_| !near_it.is_empty()) {
                        for (&j, d) in near_it.iter().zip(depth(ctx, theirs, i, &above)) {
                            if d < fine * 1.6 && !past[free[j]].contains(&(i as u32)) {
                                down[j] = f32::INFINITY;
                            }
                        }
                    }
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
                        if t[c] > 0.0 && t[c].is_finite() {
                            out[*i] = -(start + t[c]);
                        }
                    }
                    out
                };
                let mut found = search(cells.clone(), &across, &mut look);
                // Before it goes down past the top of anything, that is looked
                // at once more, evenly: where a turned box's corner is over a
                // rim by two centimetres, the grids of both may miss it, and it
                // fell through. (What is found there stops it, and lifts it
                // not. And no more than a quarter of the time goes into it.)
                let past: Vec<usize> = near.iter().copied().filter(|&i| !ground(i) && !matches!(floor.scene.objects[i].shape, Shape::Plane { .. }) && top(i) > b.min.y - found.is + still(size.max_comp())).collect();
                if found.known && found.is > still(size.max_comp()) && !past.is_empty() {
                    let now = Instant::now();
                    let enough = now + until.saturating_duration_since(now) / 4;
                    let each = (EVENLY / past.len()).max(64);
                    let mut first: Option<(f32, Vec3, Vec3)> = None;
                    'all: for &i in &past {
                        let a = floor.scene.objects[i].aabb;
                        let (lo, hi) = (a.min.max(most_of.min), a.max.min(most_of.max));
                        // (a sequence that fills a square evenly, in no rows)
                        let share = |n: usize, by: f64| (0.5 + n as f64 * by).fract() as f32;
                        let places: Vec<Vec3> = (0..each).map(|n| Vec3::new(lo.x + (hi.x - lo.x) * share(n, 0.754_877_666_2), 0.0, lo.z + (hi.z - lo.z) * share(n, 0.569_840_291))).collect();
                        for some in places.chunks(8) {
                            if Instant::now() > enough {
                                break 'all;
                            }
                            for (v, p) in look(some).into_iter().zip(some) {
                                if v < first.map_or(found.is - still(size.max_comp()), |f| f.0) {
                                    first = Some((v, *p, (hi - lo) * (2.0 / (each as f32).sqrt())));
                                }
                            }
                        }
                    }
                    // (and round that place, closer)
                    if let Some((v, p, r)) = first {
                        let round = Cell::upright(Aabb::new(Vec3::new(p.x - r.x, b.min.y, p.z - r.z), Vec3::new(p.x + r.x, b.max.y, p.z + r.z)));
                        let closer = search(round.map(|c| (f32::NEG_INFINITY, c, most_of)).into_iter().collect(), &across, &mut look);
                        found = Found { is: v.min(closer.is).max(0.0), known: closer.known };
                    }
                }
                found
            })
        });
        match found {
            Found { is, known: true } if is == f32::INFINITY => None,
            // (the time was up before anything was found: down to where the
            // boxes meet; one in the other's box, on a hillside say, stays)
            Found { is, known: false } if is == f32::INFINITY => (could < f32::INFINITY).then_some(Found { is: could.max(0.0), known: false }),
            // (and nothing is lifted by half a look)
            Found { is, known } => Some(Found { is: if known { is } else { is.max(0.0) }, known }),
        }
    }
}

/// How closely what is in `b` is measured: a hundred thousandth of its size,
/// and no closer than its numbers are told apart that far out.
fn fine(b: &Aabb) -> f32 {
    b.size().max_comp().max(1e-9) * 1e-5 + b.min.abs().max(b.max.abs()).max_comp() * 5e-7
}

/// How far up out of an object is out of a floor of its: places of the
/// underside that are deeper in it than that are in it by their side.
#[derive(Default)]
struct Way {
    /// as far as this it is a floor (all of it is out of it there)
    floor: f32,
    /// and from here on a side: infinity where it is in it by none
    side: f32,
    /// places it was asked for again for
    seen: Vec<Vec3>,
}

impl Way {
    /// (What a sample of its underside has found is a little less than there
    /// is.)
    fn held(&self, up: f32) -> bool {
        up <= self.floor * 1.25
    }

    /// Whether so deep a place is something new. (Of two walls the thinner
    /// may have been missed; but it is not asked for ever.)
    fn unsure(&self, up: f32) -> bool {
        !self.held(up) && up < self.side && self.seen.len() < 12
    }
}

/// How far up out of object `i` a thing within `b` has to come, and from what
/// depth on it is only its side that is in there. The shortest way out says
/// it, up and then aside: a crate a little way in a wall is out of the wall
/// sooner sideways than over its top, and one a centimetre in the floor and a
/// millimetre in the wall of one room comes up by a centimetre, not out of the
/// door. `seen` and `some` are places on its underside, `its` gives the height
/// of that anywhere.
#[allow(clippy::too_many_arguments)]
fn beside(ctx: &Ctx, regs: &mut Regs, i: usize, seen: Vec<Vec3>, some: &[Vec3], b: &Aabb, its: &mut dyn FnMut(&[Vec3]) -> Vec<f32>, fine: f32, until: Instant) -> Way {
    let hair = fine * 20.0;
    let every: Vec<Vec3> = seen.iter().chain(some).copied().collect();
    let d = depth(ctx, regs, i, &every);
    let deep: Vec<Vec3> = every.iter().zip(&d).filter(|(_, d)| **d < 0.0).map(|(p, _)| *p).collect();
    if deep.is_empty() {
        return Way { floor: 0.0, side: f32::INFINITY, seen };
    }
    let (mid, half) = (b.center(), b.size() * 0.5);
    let ups = exit(ctx, regs, i, &deep, 1.0, fine);
    let mut sorted = ups.clone();
    sorted.sort_by(f32::total_cmp);
    sorted.dedup_by(|a, b| *a - *b < hair);
    let some: Vec<Vec3> = seen.iter().chain(some.iter().step_by(some.len().div_ceil(96).max(1))).copied().collect();
    // up alone: until it is all out, of what it comes into on the way too
    // (a little further each time: along a steep side it is out of never)
    let mut out = sorted.last().copied().unwrap_or(0.0);
    let mut free = !out.is_finite();
    for n in 0..10 {
        if free || Instant::now() > until {
            break;
        }
        let at: Vec<Vec3> = some.iter().map(|p| *p + Vec3::Y * (out + hair)).collect();
        let d = depth(ctx, regs, i, &at);
        let more: Vec<Vec3> = at.into_iter().zip(d).filter(|(_, d)| *d < 0.0).map(|(p, _)| p).collect();
        free = more.is_empty();
        if !free {
            out += exit(ctx, regs, i, &more, 1.0, fine).into_iter().fold(0.0, f32::max) * (1.0 + n as f32 * 0.1);
        }
    }
    // (One in the other all the way up, as the crowns of two palms are: what
    // stands on the ground is not to climb the next one's leaves.)
    if !free {
        return Way { floor: 0.0, side: 0.0, seen };
    }
    // (it only touches it: on however steep a side, that is where it came
    // down to. It fell off a post it had just been set down on.)
    if out <= still(half.max_comp() * 2.0) * 2.0 {
        return Way { floor: out, side: f32::INFINITY, seen };
    }
    // up by none, or by as much as frees some of it: where the next needs
    // much more, and a few between
    let next = |h: f32| sorted.iter().copied().find(|u| *u > h + hair).unwrap_or(f32::INFINITY);
    let mut by: Vec<f32> = sorted.iter().copied().filter(|u| u.is_finite()).collect();
    by.sort_by(|a, b| (next(*b) - b).total_cmp(&(next(*a) - a)));
    by.truncate(5);
    by.extend(sorted.iter().copied().filter(|u| u.is_finite()).step_by(sorted.len().div_ceil(4).max(1)));
    by.push(0.0);
    by.sort_by(f32::total_cmp);
    by.dedup();
    let mut best = (out, (sorted.iter().copied().chain([out]).filter(|u| u.is_finite()).fold(0.0, f32::max), f32::INFINITY));
    for h in by {
        if best.0 - h <= hair {
            break;
        }
        // what of it would be in it still, so far up
        let held: Vec<Vec3> = deep.iter().zip(&ups).filter(|(_, u)| **u > h + hair).map(|(p, _)| *p).collect();
        let held: Vec<Vec3> = held.iter().copied().step_by(held.len().div_ceil(96).max(1)).collect();
        let most = (out - h).min(half.max_comp() * 2.0);
        'far: for k in 0..8 {
            let far = most / (1u32 << (7 - k)) as f32;
            // (up and aside only where that is much the shorter: by a little
            // at a time it would go up the side of a ball for ever)
            if h + far >= best.0 * if h > hair { 0.7 } else { 1.0 } {
                break;
            }
            for way in 0..9 {
                if Instant::now() > until {
                    return Way { floor: best.1.0, side: best.1.1, seen };
                }
                // eight ways aside; or narrower by as much on every side, as
                // what is between two walls a hair too near for it
                let (z, x) = (way as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                let by = if way < 8 { Vec3::new(x * far, 0.0, z * far) } else { Vec3::ZERO };
                let less = |half: f32| if way < 8 { 1.0 } else { 1.0 - far / half.max(1e-9) };
                let (lx, lz) = (less(half.x), less(half.z));
                if lx < 0.5 || lz < 0.5 {
                    continue;
                }
                let to = |p: &Vec3| Vec3::new(mid.x + (p.x - mid.x) * lx, p.y + h + hair, mid.z + (p.z - mid.z) * lz) + by;
                let back = |p: &Vec3| Vec3::new(mid.x + (p.x - by.x - mid.x) / lx, p.y, mid.z + (p.z - by.z - mid.z) / lz);
                // moved so, is nothing of it in there (looked at from both:
                // a thin post is missed by the points of a wide thing)
                let out = some.chunks(32).all(|c| depth(ctx, regs, i, &c.iter().map(to).collect::<Vec<_>>()).iter().all(|d| *d >= 0.0));
                if out && its(&held.iter().map(back).collect::<Vec<_>>()).iter().zip(&held).all(|(y, p)| *y > p.y) {
                    best = (h + far, (h + hair, next(h)));
                    break 'far;
                }
            }
        }
    }
    Way { floor: best.1.0, side: best.1.1, seen }
}

/// The nearer of two that something may come down to.
fn nearer(a: Option<Found<f32>>, b: Option<Found<f32>>) -> Option<Found<f32>> {
    let (Some(a), Some(b)) = (a, b) else { return a.or(b) };
    let (is, known) = (a.is.min(b.is), a.known && b.known);
    // (and nothing is lifted by half a look)
    Some(Found { is: if known { is } else { is.max(0.0) }, known })
}

/// The most times it is looked at anew where something would stand.
const LOOKS: usize = 8;

/// `first`, how far down something goes, and `look`ed at again from there
/// until it stays: up out of the ground it may be in the edge of a carpet,
/// which was higher than it before. (It took three presses to bring up a ramp.)
/// What comes to no rest is not known, and is not lifted. And what it has come
/// down to once holds it: a look from there may put it right, but sends it no
/// further down. (It touched a thing at its rim, called that a side when it
/// looked again, and fell past it.)
fn at_rest(first: Option<Found<f32>>, still: f32, look: &dyn Fn(f32) -> Option<Found<f32>>) -> Option<Found<f32>> {
    let mut at = first?;
    if !at.known || at.is.abs() <= still {
        return first;
    }
    let lowest = at.is.max(0.0) + still;
    for _ in 0..LOOKS {
        match look(at.is) {
            Some(g) if g.known && g.is.abs() > still && at.is + g.is <= lowest => at.is += g.is,
            // (or there was no time to look again: as it was found)
            _ => return Some(at),
        }
    }
    Some(Found { is: at.is.max(0.0), known: false })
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
    // (`k` itself `d` further down: all else is so much higher)
    let ground = |k: usize, d: f32, until: Instant| m.gap(s, k, &Floor { scene, skip: &skip, down: -d, parts: &their }, until);
    let bounds: Vec<Option<Aabb>> = (0..m.places.len()).map(|k| m.bounds(k)).collect();
    let least = |k: usize| bounds[k].map_or(0.0, |b| still(b.size().max_comp()));
    let mut out: Vec<Option<Found<f32>>> = (0..m.places.len())
        .into_par_iter()
        .map(|k| {
            let until = time.until();
            at_rest(ground(k, 0.0, until), least(k), &|d| ground(k, d, until))
        })
        .collect();
    // the lowest first: what stands on it comes down onto it
    let mut order: Vec<usize> = (0..m.places.len()).filter(|&k| bounds[k].is_some()).collect();
    let low = |k: usize| bounds[k].map_or(0.0, |b| b.min.y);
    order.sort_by(|&a, &b| low(a).total_cmp(&low(b)));
    for n in 1..order.len() {
        let k = order[n];
        let Some(b) = bounds[k] else { continue };
        let below: Vec<usize> = order[..n].iter().copied().filter(|&j| bounds[j].is_some_and(|c| b.min.x < c.max.x && c.min.x < b.max.x && b.min.z < c.max.z && c.min.z < b.max.z)).collect();
        if below.is_empty() {
            continue;
        }
        let down = |j: usize| out[j].map_or(0.0, |f| f.is);
        let until = time.until();
        // (one of them below it, by where that is now)
        let on = |j: usize, d: f32| {
            // (the time for all is up, and there are as many pairs as there
            // are of them times as many: by their boxes, into nothing)
            if Instant::now() > time.all {
                let room = bounds[j].map_or(0.0, |c| (b.min.y - d - (c.max.y - down(j))).max(0.0));
                return Some(Found { is: room, known: false });
            }
            let skip = |i: usize| m.scene.objects[i].doc_index != j;
            let parts = |i: usize, _: &Aabb| if m.scene.objects[..i].iter().any(|o| o.doc_index == j) { Vec::new() } else { m.cells[j].clone() };
            m.gap(s, k, &Floor { scene: &m.scene, skip: &skip, down: down(j) - d, parts: &parts }, until)
        };
        let all = |d: f32, first: Option<Found<f32>>| below.iter().fold(first, |a, &j| nearer(a, on(j, d)));
        out[k] = at_rest(all(0.0, out[k]), least(k), &|d| all(d, ground(k, d, until)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(size: [f64; 3], position: [f64; 3]) -> Value {
        json!({ "type": "box", "size": size, "position": position })
    }

    fn shifted(n: &Value, by: [f64; 3]) -> Value {
        let mut n = n.clone();
        let at = |i: usize| n["position"][i].as_f64().unwrap_or(0.0);
        n["position"] = json!([at(0) + by[0], at(1) + by[1], at(2) + by[2]]);
        n
    }

    /// Down onto `below`: by how much, and how far it is from there.
    fn twice(thing: &Value, below: &[Value], time: &dyn Fn() -> Time) -> (Option<Found<f32>>, f32) {
        let scene = Scene::from_value(&json!({ "objects": below }), &mut TerrainCache::default()).unwrap();
        let go = |thing: &Value| {
            let v = json!({ "objects": [thing] });
            let m = Measured::of(&v, v["objects"].as_array().unwrap(), vec![(0, vec![])]).unwrap();
            settle(&m, &scene, below, &[], &Settings::default(), &time())[0]
        };
        let first = go(thing);
        let then = first.and_then(|f| go(&shifted(thing, [0.0, -f.is as f64, 0.0])));
        (first, then.map_or(0.0, |f| f.is))
    }

    fn long() -> Time {
        Time { one: Duration::from_secs(60), all: Instant::now() + Duration::from_secs(60) }
    }

    /// Whether it goes down by `want` (within 2 mm), and stays there.
    fn lands(bad: &mut Vec<String>, what: String, thing: &Value, below: &[Value], want: f32) {
        let (got, then) = twice(thing, below, &long);
        if !got.is_some_and(|g| g.known && (g.is - want).abs() < 2e-3) || then.abs() > 1.6e-3 {
            bad.push(format!("{what}: {got:?} and then {then}, not {want}"));
        }
    }

    fn none_of(bad: Vec<String>) {
        assert!(bad.is_empty(), "{} of them:\n{}", bad.len(), bad.join("\n"));
    }

    /// A little in the floor and a little in the side of one shape: it is the
    /// floor that holds it. (It fell through the floor of a room, the shortest
    /// way it knew out of the room being through the door.)
    #[test]
    fn a_floor_and_wall_of_one_shape_are_told_apart() {
        let mut bad = Vec::new();
        for (what, floor, x, top) in [
            ("a slab with a wall", json!({ "type": "union", "position": [0, 1, 0], "children": [bx([4.0, 0.4, 4.0], [0.0; 3]), bx([0.2, 3.0, 4.0], [2.0, 1.5, 0.0])] }), 1.9, 1.2),
            ("a truck's bed", json!({ "type": "union", "position": [0, 1, 0], "children": [bx([2.0, 0.1, 4.0], [0.0; 3]), bx([0.05, 0.5, 4.0], [0.975, 0.25, 0.0]), bx([0.05, 0.5, 4.0], [-0.975, 0.25, 0.0]), bx([2.0, 1.5, 0.05], [0.0, 0.75, -2.0])] }), 0.95, 1.05),
            ("a stage with a post", json!({ "type": "union", "position": [0, 1, 0], "children": [bx([4.0, 0.4, 4.0], [0.0; 3]), { "type": "cylinder", "radius": 0.1, "height": 3, "position": [1.0, 1.5, 0.0] }] }), 0.9, 1.2),
            ("a room cut out of a box", json!({ "type": "difference", "position": [0, 2.5, 0], "children": [bx([5.0, 3.0, 5.0], [0.0; 3]), bx([4.6, 2.6, 4.6], [0.0; 3])] }), 2.3, 1.2),
            // (as wide as the crate, but for what the crate is in both its sides)
            ("a channel", json!({ "type": "union", "position": [0, 1, 0], "children": [bx([2.0, 0.4, 4.0], [0.0; 3]), bx([0.2, 2.0, 4.0], [0.39, 1.0, 0.0]), bx([0.2, 2.0, 4.0], [-0.39, 1.0, 0.0])] }), 0.3, 1.2),
        ] {
            for aside in [0.0f64, 1e-5, 0.002, 0.01, 0.05] {
                for down in [-0.5f64, 0.0, 0.01, 0.03] {
                    if what == "a channel" && aside > 0.0 {
                        continue;
                    }
                    let crate_ = bx([0.6; 3], [x - 0.3 + aside, top + 0.3 - down, 0.0]);
                    // (at the height of the bed's sides it is they that it comes down on, if they are floor enough)
                    let want = if what == "a truck's bed" && down < 0.0 && aside > 0.0011 { 0.05 } else { -down as f32 };
                    lands(&mut bad, format!("{what}, {aside} in its side and {down} in its floor"), &crate_, &[json!({ "type": "plane" }), floor.clone()], want);
                }
            }
        }
        // (a floor that is not level: up by what the low side of it is in, and
        // not over the wall)
        let tilted = json!({ "type": "union", "position": [0, 1, 0], "children": [{ "type": "box", "size": [4, 0.4, 4], "rotation": [0, 0, 3] }, bx([0.2, 3.0, 4.4], [2.0, 1.0, 0.0])] });
        let crate_ = bx([0.6; 3], [1.605, 2.0, 0.0]);
        let (down, _) = twice(&shifted(&crate_, [-0.05, 0.0, 0.0]), &[json!({ "type": "plane" }), tilted.clone()], &long);
        let (up, then) = twice(&shifted(&crate_, [0.0, -down.unwrap().is as f64 - 0.02, 0.0]), &[json!({ "type": "plane" }), tilted], &long);
        assert!(up.is_some_and(|u| u.is < -0.015 && u.is > -0.03) && then.abs() < 1.6e-3, "on a sloping floor: {down:?}, {up:?} and then {then}");
        none_of(bad);
    }

    /// What hangs beside something comes down by its side, however exactly it
    /// is at it, and does not go up by a hair with every press.
    #[test]
    fn a_side_is_no_floor() {
        let mut bad = Vec::new();
        let plane = json!({ "type": "plane" });
        for turn in [[90, 0, 0], [0, 0, 90], [-90, 0, 0], [0, 0, -90], [90, 30, 0]] {
            let wall = json!({ "type": "plane", "rotation": turn });
            let n = Mat3::euler_deg([turn[0] as f32, turn[1] as f32, turn[2] as f32]).apply(Vec3::Y);
            let far = 0.5 * (n.x.abs() + n.z.abs());
            // (its middle on the wall, a crate exactly half in it)
            for in_it in [0.0, 1e-5, 0.001, 0.01, 0.1, far * 0.9, far] {
                let at = n * (far - in_it);
                lands(&mut bad, format!("{in_it} in a wall that is a plane turned by {turn:?}"), &bx([1.0; 3], [at.x as f64, 2.0, at.z as f64]), &[plane.clone(), wall.clone()], 1.5);
            }
        }
        let ceiling = json!({ "type": "plane", "rotation": [180, 0, 0], "position": [0, 3, 0] });
        for y in [2.5f32, 2.51] {
            lands(&mut bad, format!("{} in a ceiling", y - 2.5), &bx([1.0; 3], [0.0, y as f64, 0.0]), &[plane.clone(), ceiling.clone()], y - 0.5);
        }
        let table = json!({ "type": "union", "children": [bx([2.0, 0.04, 1.0], [0.0, 0.72, 0.0]), bx([0.05, 0.7, 0.05], [0.9, 0.35, 0.4]), bx([0.05, 0.7, 0.05], [-0.9, 0.35, 0.4]), bx([0.05, 0.7, 0.05], [0.9, 0.35, -0.4]), bx([0.05, 0.7, 0.05], [-0.9, 0.35, -0.4])] });
        for size in [3.0, 2.0, 1.85, 1.75] {
            lands(&mut bad, format!("a rug {size} long under a table"), &bx([size, 0.02, size * 0.5], [0.0, 0.01, 0.0]), &[plane.clone(), table.clone()], 0.0);
        }
        none_of(bad);
    }

    /// Out of the ground, from however deep: below the lowest of a terrain too.
    #[test]
    fn it_comes_up_out_of_the_ground() {
        let mut bad = Vec::new();
        let hills = json!({ "type": "terrain", "size": 60, "height": 6 });
        for ground in [json!({ "type": "plane" }), json!({ "type": "plane", "rotation": [10, 0, 5] }), hills] {
            let up = bx([1.0; 3], [7.0, 40.0, -4.0]);
            let (from, _) = twice(&up, std::slice::from_ref(&ground), &long);
            let from = from.unwrap().is;
            for deep in [0.3f32, 2.0, 9.0, 60.0] {
                lands(&mut bad, format!("{deep} in {ground}"), &shifted(&up, [0.0, -(from + deep) as f64, 0.0]), std::slice::from_ref(&ground), -deep);
            }
        }
        none_of(bad);
    }

    /// With too little time for them, what is sunk stays: half a look has not
    /// seen what it would be lifted by.
    #[test]
    fn half_a_look_lifts_nothing() {
        let rock = json!({ "type": "displace", "position": [0, 0.3, 0], "amplitude": 0.08, "frequency": 3, "child": { "type": "sphere", "radius": 0.7 } });
        let leaves: Vec<Value> = (0..60).map(|i| json!({ "type": "sphere", "radius": 0.1, "position": [(i % 8) as f64 * 0.1, 0.03 * i as f64, (i / 8) as f64 * 0.1] })).collect();
        let below = [json!({ "type": "plane" }), json!({ "type": "displace", "position": [0.3, 0, 0.1], "amplitude": 0.1, "frequency": 2, "child": { "type": "sphere", "radius": 1 } })];
        let mut some = 0;
        for thing in [rock, json!({ "type": "union", "smooth": 0.05, "children": leaves })] {
            for us in [0u64, 30, 100, 300, 1000, 3000, 10_000, 30_000] {
                let (got, _) = twice(&thing, &below, &|| Time { one: Duration::from_micros(us), all: Instant::now() + Duration::from_secs(9) });
                let got = got.unwrap();
                some += !got.known as usize;
                assert!(got.known || got.is >= 0.0, "in {us} us: {got:?}");
            }
        }
        assert!(some > 2);
    }

    /// The things of scenes there are: a second press moves none of them.
    #[test]
    fn once_is_enough() {
        let mut bad = Vec::new();
        for file in ["vehicles", "night-city", "sunbeams", "island", "playground", "nurbs"] {
            let (v, _) = crate::scene::read_doc(std::path::Path::new(&format!("saves/{file}.json"))).unwrap();
            let objects = v["objects"].as_array().unwrap();
            let scene = Scene::from_value_least(&v, &mut TerrainCache::default()).unwrap();
            let found: Vec<String> = (0..objects.len())
                .into_par_iter()
                .filter(|&i| several::movable(objects, &(i, vec![])))
                .filter_map(|i| {
                    let own: Vec<bool> = scene.objects.iter().map(|o| o.doc_index == i).collect();
                    let go = |v: &Value| {
                        let m = Measured::of(v, v["objects"].as_array().unwrap(), vec![(i, vec![])])?;
                        let time = Time { one: Duration::from_secs(5), all: Instant::now() + Duration::from_secs(5) };
                        settle(&m, &scene, objects, &own, &Settings::default(), &time)[0]
                    };
                    let t = Instant::now();
                    let first = go(&v)?;
                    let ms = t.elapsed().as_millis();
                    let mut w = v.clone();
                    w["objects"][i] = shifted(&objects[i], [0.0, -first.is as f64, 0.0]);
                    let then = go(&w)?;
                    let what = format!("{file}, {}: {first:?} and then {then:?}", objects[i]["name"]);
                    if first.is < -0.3 || !first.known || ms > 200 {
                        println!("{what}, {ms} ms");
                    }
                    (first.known && then.known && then.is.abs() > 1.6e-3).then_some(what)
                })
                .collect();
            bad.extend(found);
        }
        none_of(bad);
    }

    struct Dice(u64);

    impl Dice {
        fn from(&mut self, a: f64, b: f64) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            a + (b - a) * (self.0 >> 33) as f64 / (1u64 << 31) as f64
        }
        fn of(&mut self, n: usize) -> usize {
            self.from(0.0, n as f64) as usize
        }

        fn shape(&mut self, deep: bool) -> Value {
            let mut v = match self.of(if deep { 8 } else { 5 }) {
                0..=2 => bx([self.from(0.05, 1.4), self.from(0.02, 1.0), self.from(0.05, 1.4)], [0.0; 3]),
                3 => json!({ "type": "sphere", "radius": self.from(0.05, 0.6) }),
                4 => json!({ "type": "cylinder", "radius": self.from(0.03, 0.4), "height": self.from(0.05, 1.5) }),
                n => {
                    let parts: Vec<Value> = (0..2 + self.of(3)).map(|_| self.shape(false)).collect();
                    json!({ "type": if n == 5 { "group" } else { "union" }, "children": parts })
                }
            };
            v["position"] = json!([self.from(-0.8, 0.8), self.from(-0.5, 0.5), self.from(-0.8, 0.8)]);
            match self.of(4) {
                0 => v["rotation"] = json!([self.from(-180.0, 180.0), self.from(-180.0, 180.0), self.from(-180.0, 180.0)]),
                1 => v["rotation"] = json!([0, self.from(-180.0, 180.0), 0]),
                _ => {}
            }
            v
        }

        /// The ground, and on it a room, a wall that is a plane, or things.
        fn place(&mut self) -> Vec<Value> {
            let mut all = vec![match self.of(3) {
                0 => {
                    let hills = json!({ "type": "terrain", "size": 20, "height": 1.5 });
                    let top = Scene::from_value(&json!({ "objects": [&hills] }), &mut TerrainCache::default()).unwrap().objects[0].aabb.max.y;
                    shifted(&hills, [0.0, -1.5 - top as f64, 0.0])
                }
                1 => json!({ "type": "plane", "position": [0, -2, 0], "rotation": [self.from(-8.0, 8.0), 0, self.from(-8.0, 8.0)] }),
                _ => json!({ "type": "plane", "position": [0, -2, 0] }),
            }];
            match self.of(4) {
                0 => all.push(json!({ "type": "difference", "rotation": [0, self.from(0.0, 90.0), 0], "children": [bx([3.0, 2.4, 3.0], [0.0; 3]), bx([self.from(1.6, 2.6), 2.0, self.from(1.6, 2.6)], [0.0, 0.3, 0.0])] })),
                1 => all.push(json!({ "type": "plane", "position": [self.from(-0.5, 0.5), 0, 0], "rotation": [0, self.from(-180.0, 180.0), 90] })),
                _ => {}
            }
            all.extend((0..self.of(4)).map(|_| self.shape(true)));
            all
        }
    }

    /// Any things, over and in any others (150 scenes, or RAY_CASES). Never:
    /// that it goes through what is below it, by a look down at each of 97 x 97
    /// places; that pushed a little into its floor, and into what is at its
    /// side, it falls, or comes up by more than that little. And but for one in
    /// two hundred, of those with sharp things in one another: that a second
    /// press moves it, or that some of it is left in the floor.
    #[test]
    fn any_things_come_to_rest() {
        let s = Settings::default();
        let cases: u64 = std::env::var("RAY_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(150);
        let bad: Vec<(bool, String)> = (0..cases)
            .into_par_iter()
            .flat_map_iter(|seed| {
                let mut dice = Dice(seed * 7919 + 5);
                let bad = std::cell::RefCell::new(Vec::new());
                let say = |what: String| bad.borrow_mut().push((true, format!("{seed}, {what}")));
                let now_and_then = |what: String| bad.borrow_mut().push((false, format!("{seed}, {what}")));
                let (thing, below) = (shifted(&dice.shape(true), [0.0, 8.0, 0.0]), dice.place());
                let scene = Scene::from_value(&json!({ "objects": below }), &mut TerrainCache::default()).unwrap();
                // (down by how much, and by how much the look down has it
                // free to go, of the places that are in nothing)
                let go = |thing: &Value, what: &str| -> Option<(f32, f32)> {
                    let v = json!({ "objects": [thing] });
                    let m = Measured::of(&v, v["objects"].as_array().unwrap(), vec![(0, vec![])]).unwrap();
                    let b = m.bounds(0).unwrap();
                    let got = settle(&m, &scene, &below, &[], &s, &long())[0];
                    let n = 97;
                    let share = |k: usize| (k as f32 + 0.5) / n as f32;
                    let mut free = f32::INFINITY;
                    ask(&m.scene, &s, |mine, regs| {
                        ask(&scene, &s, |ctx, theirs| {
                            for x in 0..n {
                                let row: Vec<Vec3> = (0..n).map(|z| Vec3::new(b.min.x + b.size().x * share(x), 0.0, b.min.z + b.size().z * share(z))).collect();
                                let y = m.under(mine, regs, 0, &b, &row);
                                // (what it is in there already is another
                                // question: that may be its side)
                                let from: Vec<Vec3> = row.iter().zip(&y).filter(|p| p.1.is_finite()).map(|(p, y)| Vec3::new(p.x, y + 0.0005, p.z)).collect();
                                let mut out = vec![true; from.len()];
                                for i in 0..scene.objects.len() {
                                    depth(ctx, theirs, i, &from).iter().zip(&mut out).for_each(|(d, out)| *out &= *d > 0.0);
                                }
                                let down = rays(ctx, theirs, &from, -Vec3::Y, DOWN, &|_| true);
                                free = down.into_iter().zip(out).filter(|d| d.1).fold(free, |a, d| a.min(d.0 - 0.0005));
                            }
                        })
                    });
                    let Some(got) = got else {
                        if free < f32::INFINITY {
                            say(format!("{what}: it has nothing below it, but for {free}"));
                        }
                        return None;
                    };
                    if !got.known {
                        now_and_then(format!("{what}: not known, {got:?}"));
                    }
                    if got.is > free + 0.004 {
                        say(format!("{what}: down by {} through what is {free} below", got.is));
                    }
                    Some((got.is, free))
                };
                let Some((down, _)) = go(&thing, "from above") else { return bad.take() };
                let there = shifted(&thing, [0.0, -down as f64, 0.0]);
                let Some((then, _)) = go(&there, "where it stands") else { return bad.take() };
                if then.abs() > 1.6e-3 {
                    now_and_then(format!("down by {down}, and a second time by {then}"));
                }
                // pushed: so far down, and so far aside
                let (push, aside) = ([0.0, 0.001, 0.01, 0.05][dice.of(4)], [0.0, 0.0, 0.002, 0.007][dice.of(4)]);
                let (z, x) = dice.from(0.0, std::f64::consts::TAU).sin_cos();
                let by = [x * aside, 0.0, z * aside];
                let level = go(&shifted(&there, by), "aside").map_or(0.0, |g| g.0);
                if let Some((up, _)) = go(&shifted(&there, [by[0], -push, by[2]]), "pushed") {
                    let push = push as f32;
                    if up < level.min(0.0) - push - aside as f32 - 0.004 {
                        say(format!("up by {} where it was pushed down by {push} and aside by {aside} ({level} without the push)", -up));
                    }
                    // (over an edge by less than it is pushed in there, it is out of it sooner aside)
                    let slips = |up: f32| {
                        (0..16).any(|k| {
                            let (z, x) = (k as f64 * std::f64::consts::TAU / 16.0).sin_cos();
                            let far = push as f64 * 1.3 + 0.002;
                            go(&shifted(&there, [by[0] + x * far, -push as f64, by[2] + z * far]), "slipped").is_none_or(|g| g.0 > up - 0.02)
                        })
                    };
                    if up > level - push + 0.004 && !slips(up) {
                        let what = format!("down by {up} where it was pushed down by {push} and aside by {aside} ({level} without the push)");
                        if up > level.max(0.0) + 0.004 { say(what) } else { now_and_then(what) }
                    }
                    let (again, _) = go(&shifted(&there, [by[0], -push as f64 - up as f64, by[2]]), "and there").unwrap_or((0.0, 0.0));
                    // (less than that is not moved at all)
                    if up.abs() > 1.5e-3 && again.abs() > 1.6e-3 {
                        now_and_then(format!("pushed: moves by {up} and then by {again}"));
                    }
                }
                bad.take()
            })
            .collect();
        let (never, seldom): (Vec<_>, Vec<_>) = bad.into_iter().partition(|b| b.0);
        let scenes: std::collections::BTreeSet<&str> = seldom.iter().filter_map(|b| b.1.split(',').next()).collect();
        println!("of {cases} scenes {} not quite: {seldom:#?}", scenes.len());
        none_of(never.into_iter().map(|b| b.1).collect());
        assert!(scenes.len() as u64 <= cases.div_ceil(200), "{} of {cases} scenes are not quite right", scenes.len());
    }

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

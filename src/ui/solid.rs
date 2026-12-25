//! The scene's objects as solids: where two of them touch, how deep one is in
//! another, and how far one can go before it meets another. An assistant that
//! builds over the control socket places things by it ("on the table", "against
//! the wall") and is told by it what floats and what has sunk in (check.rs).
//!
//! Everything is measured on the surfaces themselves, with the distances the
//! physics and the renderer use: a cart stands on the bridge's deck, not on
//! the box round its parapets.

use crate::math::{Aabb, Vec3};
use crate::render::trace::object_dist;
use crate::render::vm::Regs;
use crate::render::{Ctx, query};
use crate::scene::{Scene, Shape, tex};
use crate::settings::Settings;
use crate::simd::{F8, M8, V8};
use std::time::Instant;

/// How near a march comes to a surface to have hit it, metres.
const HIT: f32 = 2e-5;
/// Columns each way over what two objects share, and how often the one that
/// decides is looked at closer (each time at a quarter of the spacing).
const COLUMNS: usize = 20;
const CLOSER: usize = 5;
/// Rays each way over an object's box, for the points on its surface.
const POINTS: usize = 11;

pub struct Solids<'a> {
    pub scene: &'a Scene,
    /// per entry of the document's `objects`, what it was compiled to
    parts: Vec<Vec<u32>>,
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
/// than nothing where it has to come back. And where they then touch, on the
/// other's surface.
#[derive(Clone, Copy, Debug)]
pub struct Sweep {
    pub travel: f32,
    pub at: Vec3,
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
fn march(dist: &mut dyn FnMut(V8) -> F8, o: V8, d: V8, far: F8) -> ([Option<f32>; 8], M8) {
    let mut t = F8::zero();
    let mut hit = M8::none_set();
    let mut inside = M8::none_set();
    for step in 0..200 {
        let r = dist(V8::at(o, d, t));
        if step == 0 {
            inside = r.lt(F8::splat(-HIT));
        }
        hit |= r.lt(F8::splat(HIT));
        t = F8::select(hit, t, t + r.max(F8::splat(HIT * 0.5)));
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
        Solids { scene, parts, moved: vec![Vec3::ZERO; count], s: Settings::default(), until: None }
    }

    pub fn shift(&mut self, top: usize, by: Vec3) {
        if let Some(m) = self.moved.get_mut(top) {
            *m += by;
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

    fn late(&self) -> bool {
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
            best = best.min(F8::select(d.gt(F8::zero()), d * step, d));
        }
        best
    }

    /// How far `a` goes along `way` until it touches `other`. From where it
    /// stands; if it stands in the other, or past it, as if it came from
    /// outside. None where nothing of the other is in its way at all.
    pub fn sweep(&self, a: usize, other: Other, way: Way) -> Option<Sweep> {
        self.sweep_from(a, other, way, false)
    }

    /// `sweep`, as if it came from `outside` the other in any case.
    pub fn sweep_from(&self, a: usize, other: Other, way: Way, outside: bool) -> Option<Sweep> {
        let ab = self.bounds(a).filter(|b| b.is_finite())?;
        let others: Vec<usize> = match other {
            Other::One(b) => (b != a && self.solid(b)).then_some(b).into_iter().collect(),
            Other::AllBut(but) => {
                // (only what stands in the way, however far on)
                let across = way.across(ab);
                (0..self.parts.len())
                    .filter(|&b| b != a && !but.contains(&b) && !self.water(b))
                    .filter(|&b| self.bounds(b).is_some_and(|bb| way.across(bb).iter().zip(across).all(|(x, y)| x.0 < y.1 && x.1 > y.0) && way.span(bb).1 > way.span(ab).0))
                    .collect()
            }
        };
        let bb = others.iter().filter_map(|&b| self.bounds(b)).reduce(Aabb::union)?;
        // what the two share, seen along the way
        let (mut lo, mut hi) = ([0.0f32; 2], [0.0f32; 2]);
        for (k, (x, y)) in way.across(ab).iter().zip(way.across(bb)).enumerate() {
            (lo[k], hi[k]) = (x.0.max(y.0), x.1.min(y.1));
            if lo[k] >= hi[k] {
                return None;
            }
            // (not its very sides: one that stands against a wall already
            // is not in the way of the wall)
            let edge = ((hi[k] - lo[k]) * 0.005).max(1e-4).min((hi[k] - lo[k]) * 0.1);
            (lo[k], hi[k]) = (lo[k] + edge, hi[k] - edge);
        }
        let size = ab.size().max_comp().max(1e-3);
        let (rear, front) = way.span(ab);
        let (first, last) = way.span(bb);
        let far = |from: f32| if last.is_finite() { last - from + size * 0.1 } else { 1e4 };
        let begin = if first.is_finite() { first.min(rear) - size * 0.1 } else { rear - 1e3 };
        query(self.scene, &self.s, |ctx, regs| {
            // the columns' travels, from `from` on along the way; whether any
            // began inside the other
            let mut columns = |at: &[[f32; 2]], from: f32| -> (Vec<Option<Sweep>>, bool) {
                let (mut out, mut within) = (Vec::with_capacity(at.len()), false);
                for eight in at.chunks(8) {
                    let origin = |along: f32| lanes(&eight.iter().map(|c| way.point(along, c[0], c[1])).collect::<Vec<_>>());
                    let start = front + size * 0.01;
                    let (mine, _) = march(&mut |p| self.dist(ctx, regs, a, p), origin(start), V8::splat(way.back().dir()), F8::splat(front - rear + size * 0.02));
                    let (theirs, inside) = march(&mut |p| others.iter().fold(F8::splat(1e9), |d, &b| d.min(self.dist(ctx, regs, b, p))), origin(from), V8::splat(way.dir()), F8::splat(far(from)));
                    for i in 0..eight.len() {
                        within |= inside.lane(i) && mine[i].is_some();
                        out.push(mine[i].zip(theirs[i]).map(|(m, t)| Sweep { travel: from + t - (start - m), at: way.point(from + t, eight[i][0], eight[i][1]) }));
                    }
                }
                (out, within)
            };
            let grid = |mid: [f32; 2], half: [f32; 2], n: usize| -> Vec<[f32; 2]> {
                (0..n * n)
                    .map(|i| {
                        let at = |k: usize, c: usize| (mid[k] + half[k] * ((c as f32 + 0.5) / n as f32 * 2.0 - 1.0)).clamp(lo[k], hi[k]);
                        [at(0, i % n), at(1, i / n)]
                    })
                    .collect()
            };
            let least = |s: Vec<Option<Sweep>>, at: &[[f32; 2]]| s.into_iter().zip(at).filter_map(|(s, c)| Some((s?, *c))).min_by(|x, y| x.0.travel.total_cmp(&y.0.travel));
            let (mid, mut half) = ([0, 1].map(|k| (lo[k] + hi[k]) * 0.5), [0, 1].map(|k| (hi[k] - lo[k]) * 0.5));
            let mut all = grid(mid, half, COLUMNS);
            // (and one through the middle of every part: a lamp's cord is
            // thinner than the columns are apart, and the shade under it
            // went up to the ceiling)
            for b in others.iter().take(8).chain([&a]).flat_map(|&t| self.leaves(t, 96)) {
                let c = b.center();
                let c = [1, 2].map(|k| c.get((way.axis + k) % 3));
                if (0..2).all(|k| c[k] > lo[k] && c[k] < hi[k]) {
                    all.push(c);
                }
            }
            // from where it stands, its far side first (so that what is a
            // little in the floor is not taken to be past it)
            let mut from = rear;
            let mut found = None;
            if !outside {
                let (s, within) = columns(&all, from);
                found = least(s, &all).filter(|_| !within);
            }
            if found.is_none() {
                if matches!(other, Other::AllBut(_)) {
                    return None;
                }
                from = begin;
                found = least(columns(&all, from).0, &all);
            }
            let (mut best, mut column) = found?;
            let mut cells = COLUMNS;
            for _ in 0..CLOSER {
                // (the cell of the one that decides, and those round it)
                half = half.map(|h| h / cells as f32 * 2.0);
                cells = 8;
                let near = grid(column, half, cells);
                if let Some((s, c)) = least(columns(&near, from).0, &near)
                    && s.travel < best.travel
                {
                    (best, column) = (s, c);
                }
            }
            Some(best)
        })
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
                if self.late() {
                    out.clear();
                    return;
                }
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
                    let (hits, _) = march(&mut |p| self.dist(ctx, regs, top, p), lanes(eight), V8::splat(way.dir()), F8::splat(to - from + room * 2.0));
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
                .map(|eight| {
                    let to = lanes(eight) - V8::splat(eye);
                    let far = to.length();
                    let (hits, inside) = march(&mut |p| self.dist(ctx, regs, top, p), V8::splat(eye), to * far.recip(), far * 0.995);
                    (0..eight.len()).filter(|&i| hits[i].is_some() || inside.lane(i)).count()
                })
                .sum()
        })
    }

    /// Whether light goes through all of it (wine stands in its glass).
    pub fn clear(&self, top: usize) -> bool {
        self.solid(top) && self.parts[top].iter().all(|&i| self.scene.materials.get(self.scene.objects[i as usize].material as usize).is_some_and(|m| m.transmission > 0.5))
    }

    /// The object whose surface is nearest to `p` (not `but`).
    pub fn at(&self, p: Vec3, but: usize) -> Option<usize> {
        query(self.scene, &self.s, |ctx, regs| {
            (0..self.parts.len())
                .filter(|&b| b != but && !self.water(b))
                .filter(|&b| self.bounds(b).is_some_and(|bb| !bb.grow(0.01).intersect(Aabb::new(p, p)).is_empty()))
                .map(|b| (b, self.dist(ctx, regs, b, V8::splat(p)).lane(0).abs()))
                .min_by(|x, y| x.1.total_cmp(&y.1))
                .map(|(b, _)| b)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::TerrainCache;
    use serde_json::{Value, json};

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
        assert!(near(t.at.y, 0.8, 1e-3));
        // the same where it is everything below
        assert!(near(w.sweep(1, Other::AllBut(&[]), DOWN).unwrap().travel, 1.55, 1e-3));
        // sunk into the deck it is told to come up
        let mut w = w;
        w.shift(1, Vec3::new(0.0, -1.7, 0.0));
        assert!(near(w.sweep(1, Other::One(0), DOWN).unwrap().travel, -0.15, 1e-3));
        // and from right under the bridge it is put on top
        w.shift(1, Vec3::new(0.0, -3.0, 0.0));
        assert!(near(w.sweep(1, Other::One(0), DOWN).unwrap().at.y, 0.8, 1e-3));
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
        assert!(near(w.sweep(3, Other::One(2), DOWN).unwrap().at.y, 0.52, 1e-4), "the shelf under it");
        assert!(near(w.sweep(4, Other::One(2), DOWN).unwrap().at.y, 1.52, 1e-4), "from below all of it: its top");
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
        assert_eq!(w.at(Vec3::new(1.0, 1.3, 0.9), 0), Some(2));
        assert!(w.meeting(1, &p[1], 3, &p[3], 0.05).is_none(), "too far apart to say");
        // a fitted box is the object's own
        let b = Solids::fitted(&p[2]).unwrap();
        assert!(near(b.max.y, 1.3, 5e-3) && near(b.min.x, 0.7, 5e-3), "{b:?}");
    }
}

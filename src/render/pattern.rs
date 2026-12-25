//! Procedural patterns, eight points at a time. A pattern returns a blend
//! factor t in [0, 1] between a material's two sets of values (colour,
//! roughness, metal, glow) and a brightness variation; its gradient bumps the
//! normal.
//!
//! `eval` is the pattern at a point; shapes carved by a pattern use it.
//! Surfaces are coloured with `seen`: the same pattern as a pixel sees it
//! that covers more of the surface than a point (`Foot`). Up close the two
//! are the same to the bit. Farther off a point tells nothing of what is
//! around it in the pixel, and a floor of points turned to noise toward the
//! horizon, which crawled as the view moved; there each pattern goes over to
//! its average as its features shrink below a pixel.

use super::shade::{lowbias, unit};
use crate::math::{Mat3, Vec3};
use crate::noise::{fbm3, perlin3};
use crate::scene::tex;
use crate::simd::{F8, I8, V8};
use std::collections::BTreeMap;
use std::sync::Mutex;

const K1: i32 = 0x8DA6_B343u32 as i32;
const K2: i32 = 0xD816_3841u32 as i32;
const K3: i32 = 0xCB1A_B31Fu32 as i32;

#[inline(always)]
fn smoothstep(a: f32, b: f32, x: F8) -> F8 {
    F8::smoothstep(a, b, x)
}

/// Distances to the nearest and second-nearest Voronoi feature points, and a
/// random number of the nearest cell.
#[inline(always)]
fn voronoi(q: V8) -> (F8, F8, F8) {
    let c = V8::new(q.x.floor(), q.y.floor(), q.z.floor());
    let f = q - c;
    let (ix, iy, iz) = (c.x.to_i8(), c.y.to_i8(), c.z.to_i8());
    let mut f1 = F8::splat(9.0);
    let mut f2 = F8::splat(9.0);
    let mut id = F8::zero();
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let h = lowbias((ix + dx).mul_lo(I8::splat(K1)) ^ (iy + dy).mul_lo(I8::splat(K2)) ^ (iz + dz).mul_lo(I8::splat(K3)));
                let h2 = lowbias(h ^ 0x5bd1_e995);
                let h3 = lowbias(h2 ^ 0x27d4_eb2f);
                let px = unit(h) + (dx as f32) - f.x;
                let py = unit(h2) + (dy as f32) - f.y;
                let pz = unit(h3) + (dz as f32) - f.z;
                let d = pz.mul_add(pz, py.mul_add(py, px * px));
                let nearer = d.lt(f1);
                f2 = F8::select(nearer, f1, f2.min(d));
                id = F8::select(nearer, unit(lowbias(h3)), id);
                f1 = f1.min(d);
            }
        }
    }
    (f1.sqrt(), f2.sqrt(), id)
}

/// Distorts the points by vector noise (for the cellular patterns).
#[inline(always)]
fn warped(q: V8, warp: F8) -> V8 {
    let seed = I8::splat(0x1234_5678);
    let n = V8::new(fbm3(q, 3, seed), fbm3(q + Vec3::new(5.2, 1.3, 7.7), 3, seed), fbm3(q + Vec3::new(9.1, 4.7, 2.3), 3, seed));
    // (below 0 a warp is none, as on the GPU)
    n.mul_add(warp.max(F8::zero()) * 0.8, q)
}

/// Pattern `kind` at points `q` (in pattern units) on surfaces with normal
/// `n` (same frame): (blend t, brightness).
#[inline]
pub fn eval(kind: i32, q: V8, n: V8, warp: F8, sharp: F8) -> (F8, F8) {
    let one = F8::one();
    let seed = I8::splat(0x3c6e_f372);
    match kind {
        tex::CHECKER => {
            // sampled a quarter cell inside, so faces on cell borders do not flicker
            let p = n.mul_add(F8::splat(-0.25), q);
            let c = p.x.floor() + p.y.floor() + p.z.floor();
            let odd = (c * 0.5).fract().gt(F8::splat(0.25));
            (one.and(odd), one)
        }
        tex::GRID => {
            let line = |c: F8, nc: F8| {
                let f = c.fract();
                F8::select(nc.abs().lt(F8::splat(0.7)), f.min(one - f), one)
            };
            let d = line(q.x, n.x).min(line(q.y, n.y)).min(line(q.z, n.z));
            (one - smoothstep(0.02, 0.035, d * sharp), one)
        }
        tex::NOISE => {
            let p = if warp.hmax() > 0.0 { warped(q, warp) } else { q };
            let f = fbm3(p, 5, seed);
            ((f * (1.6 * 1.0)).mul_add(sharp, F8::splat(0.5)).saturate(), one)
        }
        tex::MARBLE => {
            let w = fbm3(q * 0.5, 5, seed);
            let v = (q.x * 1.5 + q.y * 0.5 + w * (warp * 6.0 + 2.0)).sin();
            let t = (one - v.abs()).max(F8::splat(1e-6)).powf(sharp * 6.0);
            (t, one)
        }
        tex::WOOD => {
            let w = fbm3(q * 0.7, 3, seed);
            let r = len2(q.x, q.z) * 3.0 + w * (warp * 2.0 + 0.3) + q.y * 0.05;
            let f = r.fract();
            let rings = f.max(F8::splat(1e-6)).powf(sharp * 3.0);
            // fine grain along the length
            let grain = perlin3(V8::new(q.x * 30.0, q.y * 1.5, q.z * 30.0), seed) * 0.08 + 1.0;
            (rings, grain)
        }
        tex::CELLS => {
            let p = if warp.hmax() > 0.0 { warped(q, warp) } else { q };
            let (f1, f2, id) = voronoi(p);
            let gap = one - smoothstep(0.0, 0.08, (f2 - f1) * sharp);
            (gap, id * 0.5 + 0.75)
        }
        tex::CRACKS => {
            let p = warped(q, warp + 0.3);
            let (f1, f2, _) = voronoi(p);
            let crack = one - smoothstep(0.0, 0.04, (f2 - f1) * sharp);
            (crack, one)
        }
        tex::SPOTS => {
            let p = if warp.hmax() > 0.0 { warped(q, warp) } else { q };
            let (f1, _, id) = voronoi(p);
            let r = id * 0.15 + 0.2;
            let edge = F8::splat(0.03) / sharp;
            let t = (one - ((f1 - r + edge) / (edge + edge))).saturate();
            (t * t * (F8::splat(3.0) - t - t), one)
        }
        tex::STRIPES => {
            let w = if warp.hmax() > 0.0 { fbm3(q, 3, seed) * (warp * 4.0) } else { F8::zero() };
            let v = (q.y * core::f32::consts::TAU + w).sin();
            ((v * sharp * 2.0 + 0.5).saturate(), one)
        }
        tex::BRICKS => {
            // project along the surface's main axis
            let (ax, ay, az) = (n.x.abs(), n.y.abs(), n.z.abs());
            let top = ay.ge(ax) & ay.ge(az);
            let side = ax.ge(az).and_not(top);
            let u = F8::select(top, q.x, F8::select(side, q.z, q.x));
            let v = F8::select(top, q.z, q.y) * 2.0;
            let row = v.floor();
            let ub = u * 0.5 + row * 0.5;
            let (fu, fv) = (ub.fract(), v.fract());
            let edge = (fu.min(one - fu) * 2.0).min(fv.min(one - fv));
            let mortar = one - smoothstep(0.04, 0.08, edge * sharp);
            let shade = unit(lowbias((ub.floor().to_i8()).mul_lo(I8::splat(K1)) ^ row.to_i8().mul_lo(I8::splat(K2)))) * 0.3 + 0.85;
            (mortar, shade)
        }
        tex::HEXAGONS => {
            let (u, v) = plane_uv(q, n);
            let (gx, gy) = hex_cell(u, v);
            let hex = gx.abs().max(gx.abs().mul_add(F8::splat(0.5), gy.abs() * 0.866_025_4));
            let grout = one - smoothstep(0.03, 0.06, (F8::splat(0.5) - hex) * sharp);
            let (cx, cy) = (((u - gx) * 2.0).round(), ((v - gy) * (1.0 / 0.866_025_4)).round());
            let shade = unit(lowbias(cx.to_i8().mul_lo(I8::splat(K1)) ^ cy.to_i8().mul_lo(I8::splat(K2)))) * 0.3 + 0.85;
            (grout, shade)
        }
        tex::WAVES => {
            let mut w = (q.x * core::f32::consts::PI).sin() * 0.3 + (q.z * (core::f32::consts::PI * 1.3)).sin() * 0.2;
            if warp.hmax() > 0.0 {
                w = fbm3(q, 3, seed).mul_add(warp * 2.0, w);
            }
            let v = ((q.y + w) * core::f32::consts::TAU).sin();
            ((v * sharp).mul_add(F8::splat(0.5), F8::splat(0.5)).saturate(), one)
        }
        tex::RIPPLES => {
            let mut r = len2(q.x, q.z);
            if warp.hmax() > 0.0 {
                r = fbm3(q, 3, seed).mul_add(warp * 0.5, r);
            }
            let v = (r * core::f32::consts::TAU).sin();
            ((v * sharp).mul_add(F8::splat(0.5), F8::splat(0.5)).saturate(), one)
        }
        tex::SCALES => {
            let (u, v) = plane_uv(q, n);
            let row = v.floor();
            let uu = row.mul_add(F8::splat(0.5), u);
            // each scale is a disc hanging from the middle of its cell's lower edge
            let (fu, fv) = (uu.fract() - 0.5, v.fract());
            let d = fu.mul_add(fu, fv * fv).sqrt();
            let rim = smoothstep(0.45, 0.72, d * sharp);
            let shade = unit(lowbias(uu.floor().to_i8().mul_lo(I8::splat(K1)) ^ row.to_i8().mul_lo(I8::splat(K2)))) * 0.25 + 0.88;
            (rim, shade)
        }
        tex::WEAVE => {
            let (u, v) = plane_uv(q, n);
            let (u, v) = (u * 2.0, v * 2.0);
            let along_u = ((u.floor() + v.floor()) * 0.5).fract().lt(F8::splat(0.25));
            let across = F8::select(along_u, v.fract(), u.fract());
            let along = F8::select(along_u, u.fract(), v.fract());
            let thread = (across * core::f32::consts::PI).sin();
            // the gaps, and a little of the second colour on the strands one way
            let gap = (one - smoothstep(0.0, 0.35, thread * sharp)).max(F8::select(along_u, F8::zero(), F8::splat(0.3)));
            let shade = thread.mul_add(F8::splat(0.4), F8::splat(0.6)) * (along * core::f32::consts::PI).sin().mul_add(F8::splat(0.2), F8::splat(0.8));
            (gap, shade)
        }
        tex::WINDOWS => {
            // a facade: a window in each cell (1 wide, 1.4 tall: storeys), a
            // share of them lit, more on some floors than others; roofs plain
            let (ax, ay, az) = (n.x.abs(), n.y.abs(), n.z.abs());
            let top = ay.ge(ax) & ay.ge(az);
            let side = ax.ge(az).and_not(top);
            let u = F8::select(side, q.z, q.x);
            let v = q.y * (1.0 / 1.4);
            let (fu, fv) = (u - u.floor(), v - v.floor());
            let inside = (F8::splat(0.36) - (fu - 0.5).abs()).min(fv - 0.2).min(F8::splat(0.86) - fv);
            // a mullion down the middle
            let mullion = smoothstep(0.0, 0.02, ((fu - 0.5).abs() - 0.012) * sharp);
            let win = (smoothstep(0.0, 0.04, inside * sharp) * mullion).and(!top);
            let ((light, dark), _) = window_light(q, n);
            let t = win * light;
            let shade = win.neg_mul_add(dark, one);
            (t, shade)
        }
        _ => (F8::zero(), one),
    }
}

/// (u, v) from the middle of the hexagon it is in: of two offset lattices of
/// centres the nearer one's.
#[inline(always)]
fn hex_cell(u: F8, v: F8) -> (F8, F8) {
    let (rx, ry) = (1.0f32, 1.732_050_8f32);
    let cell = |u: F8, v: F8| (u - (u * (1.0 / rx)).floor() * rx - rx * 0.5, v - (v * (1.0 / ry)).floor() * ry - ry * 0.5);
    let (ax, ay) = cell(u, v);
    let (bx, by) = cell(u - rx * 0.5, v - ry * 0.5);
    let near_a = ax.mul_add(ax, ay * ay).lt(bx.mul_add(bx, by * by));
    (F8::select(near_a, ax, bx), F8::select(near_a, ay, by))
}

/// The light of the window at `q` (0 in a dark one), brighter up top, where
/// the lamps are; and how much darker than the wall a dark one is. Then the
/// same of the windows of its floor, on average.
#[inline(always)]
fn window_light(q: V8, n: V8) -> ((F8, F8), (F8, F8)) {
    let side = n.x.abs().ge(n.z.abs()).and_not(n.y.abs().ge(n.x.abs()) & n.y.abs().ge(n.z.abs()));
    let u = F8::select(side, q.z, q.x);
    let v = q.y * (1.0 / 1.4);
    // the face's own coordinate, a quarter cell inside (steady on cell borders)
    let inner = n.mul_add(F8::splat(-0.25), q);
    let w = F8::select(side, inner.x, inner.z);
    let (cu, cv) = (u.floor(), v.floor());
    let up = ((v - cv - 0.2) * (1.0 / 0.66)).saturate().mul_add(F8::splat(0.35), F8::splat(0.65));
    let (iu, iv, iw) = (cu.to_i8().mul_lo(I8::splat(K1)), cv.to_i8().mul_lo(I8::splat(K2)), w.floor().to_i8().mul_lo(I8::splat(K3)));
    let floor = unit(lowbias(iv ^ iw ^ I8::splat(0x2545_f491)));
    let h = lowbias(iu ^ iv ^ iw);
    let share = floor.mul_add(F8::splat(0.6), F8::splat(0.15));
    let lit = unit(h).lt(share);
    let glow = unit(lowbias(h ^ 0x1b87_3593)).mul_add(F8::splat(0.45), F8::splat(0.55));
    ((F8::select(lit, glow * up, F8::zero()), F8::select(lit, F8::zero(), F8::splat(0.7))), (share * up * 0.775, share.neg_mul_add(F8::splat(0.7), F8::splat(0.7))))
}

/// What a pixel covers of a surface, in the units of the pattern on it: a
/// spot as wide as the pixel across the view, and longer the way the surface
/// runs from the eye (a floor by the horizon: twenty times and more). The
/// patterns are filtered by its reach along each of their own directions: a
/// spot as wide as it is long would grey a floor long before it has to be.
#[derive(Clone, Copy)]
pub struct Foot {
    /// across the view
    s: F8,
    /// the longest way
    long: F8,
    /// between the two: for patterns that run the same in every direction
    round: F8,
    /// the surface's normal, and its slope along the ray (d / (d . n) - n)
    n: V8,
    g: V8,
}

impl Foot {
    /// Of a pixel `s` units wide where rays along `d` meet a surface of
    /// normal `n` (both unit, in the pattern's frame).
    #[inline(always)]
    pub fn new(s: F8, n: V8, d: V8) -> Foot {
        let dn = d.dot(n);
        let g = d * (F8::one() / dn.abs().max(F8::splat(0.01)).copysign(dn)) - n;
        let stretch = (g.length_sq() + 1.0).sqrt();
        Foot { s, long: s * stretch, round: s * stretch.sqrt(), n, g }
    }

    /// The same on a pattern `k` times as fine.
    #[inline(always)]
    pub fn scaled(&self, k: F8) -> Foot {
        let k = k.abs();
        Foot { s: self.s * k, long: self.long * k, round: self.round * k, ..*self }
    }

    /// How far it reaches along `u` (times the length of `u`): the width of
    /// the box that spreads as much as the spot does.
    #[inline(always)]
    fn along(&self, u: V8) -> F8 {
        let (a, b) = (u.dot(self.n), u.dot(self.g));
        self.s * (u.length_sq() - a * a + b * b).max(F8::zero()).sqrt()
    }

    /// The same along the three axes.
    #[inline(always)]
    fn axes(&self) -> V8 {
        let w = |n: F8, g: F8| self.s * (g.mul_add(g, F8::one() - n * n)).max(F8::zero()).sqrt();
        V8::new(w(self.n.x, self.g.x), w(self.n.y, self.g.y), w(self.n.z, self.g.z))
    }
}

/// Its reach along (u, v) of the surface's main plane (`plane_uv`, of the
/// normal `n`).
#[inline(always)]
fn across(foot: &Foot, n: V8, u: F8, v: F8) -> F8 {
    let ((nu, nv), (gu, gv)) = (plane_uv(foot.n, n), plane_uv(foot.g, n));
    let (a, b) = (u.mul_add(nu, v * nv), u.mul_add(gu, v * gv));
    foot.s * (u.mul_add(u, v * v) - a * a + b * b).max(F8::zero()).sqrt()
}

/// How much shows of what repeats `f` times a unit where a pixel is `w` units
/// wide: all of it down to 6 pixels a cycle, nothing from 2 on.
#[inline(always)]
fn shown(w: F8, f: f32) -> F8 {
    (F8::splat(1.5) - w * (3.0 * f)).clamp(0.0, 1.0)
}

/// 0 up to `a`, 1 from `b` on.
#[inline(always)]
fn ramp(w: F8, a: f32, b: f32) -> F8 {
    ((w - a) * (1.0 / (b - a))).clamp(0.0, 1.0)
}

/// `a` where `k` is 0 (to the bit), over to `b` at 1.
#[inline(always)]
fn over(a: F8, b: F8, k: F8) -> F8 {
    F8::select(k.gt(F8::zero()), F8::lerp(a, b, k), a)
}

/// The share of a stretch `w` wide about `x` that lies on lines `2 c` wide at
/// every whole number.
#[inline(always)]
fn lines(x: F8, c: F8, w: F8) -> F8 {
    // (the lines each end is past counted apart from where it is on its own: a
    // thousand lines from the origin the two sums differed by more rounding
    // than line, and the share left [0, 1])
    let end = |x: F8| {
        let r = (x + 0.5).floor();
        (r, (x - r).max(-c).min(c))
    };
    let w = w.max(F8::splat(1e-4));
    let ((ra, a), (rb, b)) = (end(w.mul_add(F8::splat(0.5), x)), end(w.neg_mul_add(F8::splat(0.5), x)));
    (((ra - rb) * 2.0).mul_add(c, a - b) / w).min(F8::one())
}

/// The same of one line, `d` off its middle.
#[inline(always)]
fn line(d: F8, c: F8, w: F8) -> F8 {
    let h = w * 0.5;
    ((d + h).min(c) - (d - h).max(-c)).max(F8::zero()) / w.max(F8::splat(1e-4))
}

/// fBm (noise.rs fbm3) without the octaves a pixel `w` wide does not show;
/// the first is left whole (its pattern as a whole fades with it).
#[inline(always)]
fn fbm_seen(p: V8, octaves: u32, seed: I8, w: F8) -> F8 {
    let mut sum = F8::zero();
    let (mut amp, mut f) = (0.5, 1.0);
    let mut q = p;
    for i in 0..octaves {
        let k = if i == 0 { F8::one() } else { shown(w, f) };
        if !k.gt(F8::zero()).any() {
            break;
        }
        sum = perlin3(q, seed).mul_add(k * amp, sum);
        q = V8::new(q.x * 1.6 + q.z * 1.2, q.y * 2.0, q.z * 1.6 - q.x * 1.2);
        amp *= 0.5;
        f *= 2.0;
    }
    sum
}

/// How much steeper than its own the slope of fBm is that warps a pattern:
/// `warp` times this is how many units its points move over a unit.
const WARP_SLOPE: f32 = 0.5;

/// How wide a pixel is among the points `warp` moves about (none below 0).
#[inline(always)]
fn warped_foot(foot: &Foot, warp: F8) -> F8 {
    foot.round * (warp.max(F8::zero()) * WARP_SLOPE + 1.0)
}

/// The mean of marble's (1 - |sin|)^k over a turn (within 0.3%).
#[inline(always)]
fn vein_mean(k: F8) -> F8 {
    F8::one() / (k * 1.571 + 1.0 + k * 0.571 / (k + 2.2))
}

/// The widest pixel `kind` is seen whole by, at sharpness 1 without a warp:
/// `seen` is `eval` up to it.
fn whole(kind: i32) -> f32 {
    match kind {
        tex::CHECKER | tex::STRIPES | tex::WAVES | tex::RIPPLES | tex::SCALES | tex::WEAVE => 0.1,
        tex::CRACKS => 0.004,
        tex::WOOD => 0.007,
        _ => 0.01,
    }
}

/// Pattern `kind` as a pixel sees it that covers `foot` of the surface: as
/// `eval`, of which the arguments are, filtered. `mean`: the pattern's
/// averages (`average`), which it goes over to.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn seen(kind: i32, q: V8, n: V8, warp: F8, sharp: F8, foot: &Foot, mean: (F8, F8)) -> (F8, F8) {
    let one = F8::one();
    let seed = I8::splat(0x3c6e_f372);
    if !(foot.long * sharp.max(one) * (warp.abs() + 1.0)).gt(F8::splat(whole(kind))).any() {
        return eval(kind, q, n, warp, sharp);
    }
    let w = foot.axes();
    // a wide pixel sees the averages of the patterns made of cells: `gone`
    // for what is random from one to the next
    let to_mean = |t: F8, k: F8| over(mean.0, t, k);
    let gone = |w: F8| ramp(w, 0.5, 1.5);
    match kind {
        tex::CHECKER => {
            // each axis alone, a wave of -1 and 1 averaged over the pixel;
            // the colour is their product
            let p = n.mul_add(F8::splat(-0.25), q);
            let wave = |x: F8, w: F8| {
                let up = |x: F8| one - ((x * 0.5).fract() * 2.0 - 1.0).abs();
                let at = one - ((x.floor() * 0.5).fract() * 4.0);
                let v = w.max(F8::splat(1e-3));
                let mean = (up(v.mul_add(F8::splat(0.5), x)) - up(v.neg_mul_add(F8::splat(0.5), x))) / v;
                over(at, mean, ramp(w, 0.125, 0.25))
            };
            let (ax, ay, az) = (n.x.abs(), n.y.abs(), n.z.abs());
            let top = ay.ge(ax) & ay.ge(az);
            let side = ax.ge(az).and_not(top);
            let (sx, sy, sz) = (wave(p.x, w.x), wave(p.y, w.y), wave(p.z, w.z));
            let near = sx * sy * sz;
            // far off the squares are a wave down either diagonal, and each
            // stays as long as the pixel is narrow across it: seen along a
            // diagonal the squares line up, and show long after the axes'
            // own waves are gone
            let far = ramp(w.x.max(w.y).max(w.z), 0.6, 1.2);
            let s = if far.gt(F8::zero()).any() {
                let (u, v) = plane_uv(p, n);
                let up = F8::select(top, sy, F8::select(side, sx, sz));
                let wave = |u: F8, w: F8| (u * core::f32::consts::PI).cos() * (F8::splat(1.5) - w).clamp(0.0, 1.0);
                let a = wave(u - v, across(foot, n, one, -one));
                let b = wave(u + v, across(foot, n, one, one));
                over(near, (a - b) * up * (8.0 / (core::f32::consts::PI * core::f32::consts::PI)), far)
            } else {
                near
            };
            // (the two diagonals' waves add up to more than the squares do
            // where a pixel is long one way and narrow the other)
            (s.neg_mul_add(F8::splat(0.5), F8::splat(0.5)).saturate(), one)
        }
        tex::GRID => {
            let c = (F8::splat(0.0275) / sharp).min(F8::splat(0.5));
            let (at, _) = eval(kind, q, n, warp, sharp);
            let mut bare = one;
            let mut far = F8::zero();
            for (x, nx, w) in [(q.x, n.x, w.x), (q.y, n.y, w.y), (q.z, n.z, w.z)] {
                let on = nx.abs().lt(F8::splat(0.7));
                let part = over(lines(x, c, w), c * 2.0, gone(w));
                bare *= one - part.and(on);
                far = far.max((w / c - 0.5).and(on));
            }
            (over(at, one - bare, far.clamp(0.0, 1.0)), one)
        }
        tex::NOISE => {
            let w = warped_foot(foot, warp);
            let k = shown(w, 0.7);
            if !k.gt(F8::zero()).any() {
                return (F8::splat(0.5), one);
            }
            let p = if warp.hmax() > 0.0 { warped(q, warp) } else { q };
            let f = fbm_seen(p, 5, seed, w);
            (to_mean((f * (1.6 * 1.0)).mul_add(sharp, F8::splat(0.5)).saturate(), k), one)
        }
        tex::MARBLE => {
            // the veins widen and pale, their average kept
            let turb = warp * 6.0 + 2.0;
            let bend = foot.round * turb * 0.45;
            let along = foot.along(V8::new(F8::splat(1.5), F8::splat(0.5), F8::zero()));
            let v = bend.mul_add(bend, along * along).sqrt();
            let k = sharp * 6.0;
            let soft = k / (k * 0.5).mul_add((v - F8::splat(0.1) / sharp).max(F8::zero()), one);
            let mean = vein_mean(k);
            let far = ramp(v, 2.0, 5.0);
            if far.ge(one).all() {
                return (mean, one);
            }
            let f = fbm_seen(q * 0.5, 5, seed, foot.round * 0.5);
            let v = (q.x * 1.5 + q.y * 0.5 + f * turb).sin();
            let t = (one - v.abs()).max(F8::splat(1e-6)).powf(soft) * (mean / vein_mean(soft));
            (over(t, mean, far), one)
        }
        tex::WOOD => {
            let turb = warp * 2.0 + 0.3;
            let r = len2(q.x, q.z);
            let out = F8::splat(3.0) / r.max(F8::splat(1e-6));
            let along = foot.along(V8::new(q.x * out, F8::splat(0.05), q.z * out));
            let bend = foot.round * turb * 0.5;
            let wide = bend.mul_add(bend, along * along).sqrt();
            let k = sharp * 3.0;
            let mean = one / (k + 1.0);
            let far = ramp(wide, 0.75, 1.5);
            let fine = shown(w.x.max(w.z), 21.0);
            let grain = if fine.gt(F8::zero()).any() { perlin3(V8::new(q.x * 30.0, q.y * 1.5, q.z * 30.0), seed) * 0.08 * fine + 1.0 } else { one };
            if far.ge(one).all() {
                return (mean, grain);
            }
            let f = fbm_seen(q * 0.7, 3, seed, foot.round * 0.7);
            let x = r * 3.0 + f * turb + q.y * 0.05;
            let at = x.fract().max(F8::splat(1e-6)).powf(k);
            // the rings' average over the pixel, end to end
            let v = wide.max(F8::splat(1e-3));
            let upto = |x: F8| {
                let r = x.floor();
                (x - r).max(F8::splat(1e-6)).powf(k + 1.0) + r
            };
            let rings = (upto(v.mul_add(F8::splat(0.5), x)) - upto(v.neg_mul_add(F8::splat(0.5), x))) * mean / v;
            (over(over(at, rings, ramp(wide, 0.08, 0.2)), mean, far), grain)
        }
        tex::CELLS | tex::CRACKS => {
            let warp = if kind == tex::CRACKS { warp + 0.3 } else { warp };
            let w = warped_foot(foot, warp);
            let k = shown(w, 0.7);
            if !k.gt(F8::zero()).any() {
                return mean;
            }
            let p = if warp.hmax() > 0.0 { warped(q, warp) } else { q };
            let (f1, f2, id) = voronoi(p);
            let gap = if kind == tex::CRACKS { 0.04 } else { 0.08 };
            let c = F8::splat(gap * 0.5) / sharp;
            let at = one - smoothstep(0.0, gap, (f2 - f1) * sharp);
            // (the difference of the two distances changes faster than the point moves)
            let v = w * 1.5;
            // (not for lines so soft that they fill the cells: a wide pixel
            // reaches over a cell's middle to the next one, which `line` knows
            // nothing of, and points do for what is as smooth as that)
            let t = over(at, line(f2 - f1, c, v), (v / c - 0.5).clamp(0.0, 1.0) * (one - ramp(c, 0.05, 0.15)));
            (to_mean(t, k), if kind == tex::CRACKS { one } else { over(mean.1, id * 0.5 + 0.75, k) })
        }
        tex::SPOTS => {
            let w = warped_foot(foot, warp);
            let k = shown(w, 0.7);
            if !k.gt(F8::zero()).any() {
                return mean;
            }
            let p = if warp.hmax() > 0.0 { warped(q, warp) } else { q };
            let (f1, _, id) = voronoi(p);
            let r = id * 0.15 + 0.2;
            let edge = (F8::splat(0.03) / sharp).max(w * 0.5);
            let t = (one - ((f1 - r + edge) / (edge + edge))).saturate();
            (to_mean(t * t * (F8::splat(3.0) - t - t), k), one)
        }
        tex::STRIPES | tex::WAVES | tex::RIPPLES => {
            // A sine: how many cycles of it a pixel spans, by its own run and
            // by what bends it (noise, and the waves' two gentle ones).
            // `turn`: where in its cycle it is by what of that a pixel shows.
            // `lost`: how far the rest swings it, a variance in radians.
            let sq = |x: F8| x * x;
            let warp = warp.max(F8::zero());
            let gain = sharp * if kind == tex::STRIPES { 2.0 } else { 0.5 };
            let (turn, cycles, bend, lost) = match kind {
                tex::STRIPES => (q.y, w.y, warp * 0.5 * foot.round, sq(warp * 0.62)),
                tex::WAVES => {
                    let (kx, kz) = (shown(w.x, 0.5), shown(w.z, 0.65));
                    let turn = q.y + (q.x * core::f32::consts::PI).sin() * kx * 0.3 + (q.z * (core::f32::consts::PI * 1.3)).sin() * kz * 0.2;
                    let bend = (sq(warp * 0.8 * foot.round) + w.x * w.x * 0.45 + w.z * w.z * 0.33).sqrt();
                    (turn, w.y, bend, sq(warp * 1.95) + (one - kx * kx) * 2.47 + (one - kz * kz) * 0.89)
                }
                _ => {
                    let r = len2(q.x, q.z);
                    let out = one / r.max(F8::splat(1e-6));
                    (r, foot.along(V8::new(q.x * out, F8::zero(), q.z * out)), warp * 0.4 * foot.round, sq(warp * 0.49))
                }
            };
            let k = shown(bend.mul_add(bend, cycles * cycles).sqrt(), 1.0);
            if k.ge(one).all() {
                return eval(kind, q, n, warp, sharp);
            }
            // What bends the sine only swings it so far, and a face it does
            // not run along (a box's top, a post about its axis) has its mean
            // at that place in the cycle: the same sine, clamped less steeply
            // the farther it swings (within 0.06 of its points). To 0.5
            // only where the pixel spans its own cycles.
            let still = shown(cycles, 1.0);
            let tau = core::f32::consts::TAU;
            let slope = one / ((one / (gain * gain) + lost.min(one) * tau) * (lost - 1.0).max(F8::zero()).exp()).sqrt();
            let mean = (turn * tau).sin().mul_add(slope, F8::splat(0.5)).saturate() - 0.5;
            if !k.gt(F8::zero()).any() {
                return (mean.mul_add(still, F8::splat(0.5)), one);
            }
            // (of what `still` leaves, `k` is the points' and the rest the
            // mean's: a sine nothing bends pales by `still` alone)
            let t = eval(kind, q, n, warp, sharp).0;
            let both = (t - 0.5).mul_add(k, mean.mul_add(still - k, F8::splat(0.5)));
            (F8::select(k.ge(one), t, both), one)
        }
        tex::BRICKS => {
            let (u, v) = plane_uv(q, n);
            let (wu, wv) = plane_uv(w, n);
            let (v, wu, wv) = (v * 2.0, wu * 0.5, wv * 2.0);
            let row = v.floor();
            let ub = u * 0.5 + row * 0.5;
            let c = (F8::splat(0.06) / sharp).min(F8::splat(0.5));
            let (at, shade) = eval(kind, q, n, warp, sharp);
            // (the upright joints alternate from row to row)
            let upright = over(lines(ub, c * 0.5, wu), c, gone(wu.max(wv)));
            let level = over(lines(v, c, wv), c * 2.0, gone(wv));
            let mortar = one - (one - upright) * (one - level);
            let wide = (wu * 2.0).max(wv);
            (over(at, mortar, (wide / c - 0.5).clamp(0.0, 1.0)), over(shade, mean.1, gone(wide)))
        }
        tex::HEXAGONS => {
            let (at, shade) = eval(kind, q, n, warp, sharp);
            let c = (F8::splat(0.045) / sharp).min(F8::splat(0.5));
            // from the nearest side, and the pixel's reach across that one
            let (u, v) = plane_uv(q, n);
            let (gx, gy) = hex_cell(u, v);
            let (a, b) = (gx.abs(), gx.abs().mul_add(F8::splat(0.5), gy.abs() * 0.866_025_4));
            let (du, dv) = (F8::select(a.ge(b), one, F8::splat(0.5).copysign(gx)), F8::splat(0.866_025_4).copysign(gy).and(a.lt(b)));
            let v = across(foot, n, du, dv);
            let t = over(at, line(F8::splat(0.5) - a.max(b), c, v), (v / c - 0.5).clamp(0.0, 1.0));
            let (wu, wv) = plane_uv(w, n);
            // (a wide pixel reaches the other sides too: sooner than the rest)
            let far = ramp(wu.max(wv), 0.25, 0.8);
            (over(t, mean.0, far), over(shade, mean.1, far))
        }
        tex::SCALES | tex::WEAVE => {
            let (wu, wv) = plane_uv(w, n);
            let k = shown(wu.max(wv), if kind == tex::SCALES { 0.7 } else { 1.4 });
            if !k.gt(F8::zero()).any() {
                return mean;
            }
            let (t, shade) = eval(kind, q, n, warp, sharp);
            (to_mean(t, k), over(mean.1, shade, k))
        }
        tex::WINDOWS => {
            let (at, shade) = eval(kind, q, n, warp, sharp);
            let (ay, side) = (n.y.abs(), n.x.abs().ge(n.z.abs()));
            let top = ay.ge(n.x.abs()) & ay.ge(n.z.abs());
            let (u, wu) = (F8::select(side, q.z, q.x), F8::select(side, w.z, w.x));
            let (v, wv) = (q.y * (1.0 / 1.4), w.y * (1.0 / 1.4));
            // the glass of the cell's window, without the bar down its middle
            let soft = F8::splat(0.02) / sharp;
            let bar = F8::splat(0.012) + soft * 0.5;
            let glass = (lines(u - 0.5, (F8::splat(0.36) - soft).max(F8::zero()), wu) - lines(u - 0.5, bar, wu)).max(F8::zero()) * lines(v - 0.53, (F8::splat(0.33) - soft).max(F8::zero()), wv);
            // a wall seen along itself shows its floors long after the windows
            // on each have run together
            let ((light, dark), (row_light, row_dark)) = window_light(q, n);
            let row = gone(wu * 1.3);
            let (light, dark) = (over(light, row_light, row), over(dark, row_dark, row));
            // (soft edges are wide ones: a point does for them the longer)
            let part = ramp(wu.max(wv) * sharp, 0.01, 0.04).and(!top);
            let far = gone(wv * 1.3).and(!top);
            (over(over(at, glass * light, part), mean.0, far), over(over(shade, glass.neg_mul_add(dark, one), part), mean.1, far))
        }
        _ => eval(kind, q, n, warp, sharp),
    }
}

/// The roughness of the finishes `a` and `b` that pattern `kind` blends, `t` of
/// the second, as a pixel sees them that covers `foot` of it. Of a pattern
/// that is one or the other, a pixel far off shows some of both, and what it
/// reflects comes from the smoother part: their mean by what each reflects.
/// (The mean of a shiny tile and its rough joints is a dull tile, whose
/// reflections scatter wide enough to find a lamp or the sun: specks of light
/// all over a floor.)
#[inline(always)]
pub fn finish(kind: i32, a: F8, b: F8, t: F8, sharp: F8, foot: &Foot) -> F8 {
    let blend = F8::lerp(a, b, t);
    let either = matches!(kind, tex::CHECKER | tex::GRID | tex::CELLS | tex::CRACKS | tex::SPOTS | tex::BRICKS | tex::HEXAGONS);
    let k = ramp(foot.long * sharp.max(F8::one()), 0.02, 0.1);
    if !either || !k.gt(F8::zero()).any() {
        return blend;
    }
    let gloss = |r: F8| ((F8::one() - r) * (F8::one() - r)).max(F8::splat(1e-4));
    let (ga, gb) = (gloss(a), gloss(b));
    // (a rounding below 0 is enough to divide by nothing where one of the two
    // reflects next to nothing)
    let t = t.saturate();
    let both = F8::lerp(ga * a * a, gb * b * b, t) / F8::lerp(ga, gb, t);
    over(blend, both.max(F8::zero()).sqrt(), k)
}

/// The surface's main plane: (u, v) of `q` seen along the axis nearest the
/// normal (top: x and z; sides: z or x, and y).
#[inline(always)]
fn plane_uv(q: V8, n: V8) -> (F8, F8) {
    let (ax, ay, az) = (n.x.abs(), n.y.abs(), n.z.abs());
    let top = ay.ge(ax) & ay.ge(az);
    let side = ax.ge(az).and_not(top);
    (F8::select(top, q.x, F8::select(side, q.z, q.x)), F8::select(top, q.z, q.y))
}

#[inline(always)]
fn len2(a: F8, b: F8) -> F8 {
    b.mul_add(b, a * a).sqrt()
}

/// `m` times eight vectors.
#[inline(always)]
pub fn mat_apply(m: &Mat3, v: V8) -> V8 {
    V8::new(v.dot3(m.m[0]), v.dot3(m.m[1]), v.dot3(m.m[2]))
}

/// The transpose of `m` times eight vectors.
#[inline(always)]
pub fn mat_apply_t(m: &Mat3, v: V8) -> V8 {
    let r = &m.m;
    V8::new(
        v.z.mul_add(F8::splat(r[2].x), v.y.mul_add(F8::splat(r[1].x), v.x * r[0].x)),
        v.z.mul_add(F8::splat(r[2].y), v.y.mul_add(F8::splat(r[1].y), v.x * r[0].y)),
        v.z.mul_add(F8::splat(r[2].z), v.y.mul_add(F8::splat(r[1].z), v.x * r[0].z)),
    )
}

/// How wide the slopes of `kind` are, at sharpness 1: half a line, or the edge
/// of a cell. (None for those whose slopes are as wide as the pattern: they
/// pale with it.)
fn steep(kind: i32) -> Option<f32> {
    match kind {
        tex::CHECKER | tex::CRACKS => Some(0.02),
        tex::GRID | tex::WINDOWS => Some(0.03),
        tex::BRICKS | tex::HEXAGONS | tex::CELLS => Some(0.045),
        _ => None,
    }
}

/// The gradient of the pattern as a pixel sees it (`seen`), in pattern units
/// (central differences), for bump: none where the pixel is too wide for it.
/// A thin line's slopes stay those of its points and go as the pixel outgrows
/// them, which is soon: it is flat then but for a sliver. (Leaning as a whole
/// by the sliver's share, polished bricks caught the sun a row at a time,
/// brighter than all their samples together.)
#[inline]
pub fn gradient(kind: i32, q: V8, n: V8, warp: F8, sharp: F8, foot: &Foot) -> V8 {
    let e = 0.01;
    // (what the pattern fades to has no slope, whatever it is)
    let mean = (F8::splat(0.5), F8::one());
    let thin = steep(kind);
    let at = |dx: f32, dy: f32, dz: f32| {
        let q = q + Vec3::new(dx, dy, dz);
        if thin.is_some() { eval(kind, q, n, warp, sharp).0 } else { seen(kind, q, n, warp, sharp, foot, mean).0 }
    };
    let gx = at(e, 0.0, 0.0) - at(-e, 0.0, 0.0);
    let gy = at(0.0, e, 0.0) - at(0.0, -e, 0.0);
    let gz = at(0.0, 0.0, e) - at(0.0, 0.0, -e);
    let g = V8::new(gx, gy, gz) * (0.5 / e);
    let Some(c) = thin else { return g };
    let w = foot.axes();
    let flat = |g: F8, w: F8| g * (F8::splat(4.0 / 3.0) - w * sharp * (1.0 / (1.5 * c))).clamp(0.0, 1.0);
    V8::new(flat(g.x, w.x), flat(g.y, w.y), flat(g.z, w.z))
}

/// The averages of pattern `kind` over a surface: of its blend and of its
/// brightness (on the walls, for windows, which roofs have none of).
pub fn average(kind: i32, sharp: f32) -> [f32; 2] {
    // (looked up again with every edit of a scene: sampled once)
    static KNOWN: Mutex<BTreeMap<(i32, u32), [f32; 2]>> = Mutex::new(BTreeMap::new());
    if !matches!(kind, tex::CELLS | tex::CRACKS | tex::SPOTS | tex::BRICKS | tex::HEXAGONS | tex::SCALES | tex::WEAVE | tex::WINDOWS) {
        // (`seen` knows the others')
        return [0.5, 1.0];
    }
    // (a warp moves the cells about, and leaves the averages)
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    *known.entry((kind, sharp.to_bits())).or_insert_with(|| sampled(kind, 0.0, sharp, 4096))
}

/// The averages of pattern `kind` at 8 `n` points strewn over 64 units each
/// way: evenly over the surface's plane, by the R2 sequence (of the R3
/// sequence's three axes, two alone can fall in step with a pattern: the
/// points on a floor saw 0.52 of its rings' 0.5).
fn sampled(kind: i32, warp: f32, sharp: f32, n: usize) -> [f32; 2] {
    let wall = kind == tex::WINDOWS;
    let normal = V8::splat(if wall { Vec3::new(0.0, 0.0, 1.0) } else { Vec3::new(0.0, 1.0, 0.0) });
    let (mut t, mut shade) = (0.0f64, 0.0f64);
    for i in 0..n {
        let at = |k: f64| F8::from_array(std::array::from_fn(|l| (((i * 8 + l) as f64 * k).fract() * 64.0) as f32));
        let (u, v, off) = (at(0.754_877_666_246_692_7), at(0.569_840_290_998_053_2), at(0.618_033_988_749_894_9));
        let q = if wall { V8::new(u, v, off) } else { V8::new(u, off, v) };
        let (a, b) = eval(kind, q, normal, F8::splat(warp), F8::splat(sharp));
        t += a.hsum() as f64;
        shade += b.hsum() as f64;
    }
    [(t / (8 * n) as f64) as f32, (shade / (8 * n) as f64) as f32]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;
    use crate::gpu::Gpu;
    use crate::render::{Renderer, View, Waves};
    use crate::scene::{Scene, TerrainCache};
    use crate::settings::{Device, Mode, Settings};

    const UP: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    /// Every pattern `eval` draws, with a warp and a sharpness that suit it.
    const ALL: [(i32, f32, f32); 17] = [
        (tex::CHECKER, 0.0, 1.0),
        (tex::GRID, 0.0, 1.0),
        (tex::NOISE, 0.0, 2.0),
        (tex::MARBLE, 0.5, 1.2),
        (tex::WOOD, 0.5, 1.0),
        (tex::CELLS, 0.3, 1.0),
        (tex::CRACKS, 0.0, 0.7),
        (tex::SPOTS, 0.0, 2.0),
        (tex::STRIPES, 0.5, 1.0),
        (tex::BRICKS, 0.0, 1.0),
        (tex::HEXAGONS, 0.0, 1.0),
        (tex::WAVES, 0.3, 1.0),
        (tex::RIPPLES, 0.3, 1.0),
        (tex::SCALES, 0.0, 1.0),
        (tex::WEAVE, 0.0, 1.0),
        (tex::WINDOWS, 0.0, 1.0),
        (tex::NOISE, 1.0, 4.0),
    ];

    fn name(kind: i32) -> &'static str {
        tex::PATTERNS.iter().find(|p| p.1 == kind).unwrap().0
    }

    /// The face pattern `kind` is tried on: windows are on walls, stripes and
    /// waves run up them.
    fn face(kind: i32) -> Vec3 {
        if matches!(kind, tex::WINDOWS | tex::STRIPES | tex::WAVES) { Vec3::new(0.0, 0.0, 1.0) } else { UP }
    }

    /// (at random: points of a sequence of their own would show nothing of
    /// what `average`'s got wrong)
    fn strewn(n: usize) -> impl Iterator<Item = V8> {
        (0..n).map(|i| {
            let at = |axis: i32| unit(lowbias(lowbias(I8::splat((i * 8) as i32) + I8::iota()) ^ I8::splat(axis * 0x2c1b_3c6d))) * 64.0;
            V8::new(at(1), at(2), at(3))
        })
    }

    fn averages(kind: i32, sharp: f32) -> (F8, F8) {
        let m = average(kind, sharp);
        (F8::splat(m[0]), F8::splat(m[1]))
    }

    /// The mean and the spread of `kind` seen by pixels `size` units wide
    /// that look straight at it; at 0, of its points.
    fn seen_by(kind: i32, warp: f32, sharp: f32, size: f32) -> [f64; 3] {
        let n = V8::splat(face(kind));
        let foot = Foot::new(F8::splat(size), n, -n);
        let (mut t, mut t2, mut shade, mut count) = (0.0, 0.0, 0.0, 0.0);
        for q in strewn(6000) {
            let (a, b) = if size > 0.0 { seen(kind, q, n, F8::splat(warp), F8::splat(sharp), &foot, averages(kind, sharp)) } else { eval(kind, q, n, F8::splat(warp), F8::splat(sharp)) };
            for (a, b) in a.to_array().into_iter().zip(b.to_array()) {
                assert!(a.is_finite() && b.is_finite() && (-1e-3..=1.001).contains(&a), "{}: {a}, {b} at a pixel of {size}", name(kind));
                (t, t2, shade, count) = (t + a as f64, t2 + (a * a) as f64, shade + b as f64, count + 1.0);
            }
        }
        [t / count, (t2 / count - (t / count).powi(2)).max(0.0).sqrt(), shade / count]
    }

    /// A pixel that covers many of a pattern's features sees its average, and
    /// every pixel the same; and one that covers a part of them, a third of a
    /// feature or a whole one, sees no more and no less of it on the whole
    /// than its points hold.
    #[test]
    fn a_wide_pixel_sees_the_average() {
        for (kind, warp, sharp) in ALL {
            let points = seen_by(kind, warp, sharp, 0.0);
            let wide = seen_by(kind, warp, sharp, 40.0);
            println!("{:9} points {points:.3?} wide {wide:.3?}", name(kind));
            assert!((wide[0] - points[0]).abs() < 0.015, "{}: a wide pixel sees {:.3}, its average is {:.3}", name(kind), wide[0], points[0]);
            assert!((wide[2] - points[2]).abs() < 0.01, "{}: a wide pixel's brightness is {:.3}, the average {:.3}", name(kind), wide[2], points[2]);
            assert!(wide[1] < 0.01, "{}: wide pixels differ by {:.3}", name(kind), wide[1]);
            for size in [0.03, 0.1, 0.3, 0.6, 1.0] {
                let part = seen_by(kind, warp, sharp, size);
                println!("    {size:4} {part:.3?}");
                assert!((part[0] - points[0]).abs() < 0.04, "{}: a pixel {size} wide sees {:.3}, its points {:.3}", name(kind), part[0], points[0]);
                assert!((part[2] - points[2]).abs() < 0.03, "{}: a pixel {size} wide sees a brightness of {:.3}, its points {:.3}", name(kind), part[2], points[2]);
                assert!(part[1] < points[1] + 0.01, "{}: pixels {size} wide differ more ({:.3}) than points ({:.3})", name(kind), part[1], points[1]);
            }
        }
    }

    /// A floor of shiny tiles with rough joints, far off, is as shiny as its
    /// tiles; and of one finish all over, it has that one.
    #[test]
    fn far_tiles_keep_their_finish() {
        let n = V8::splat(UP);
        let foot = Foot::new(F8::splat(1.0), n, -n);
        let at = |a: f32, b: f32, t: f32| finish(tex::GRID, F8::splat(a), F8::splat(b), F8::splat(t), F8::one(), &foot).lane(0);
        assert!((0.2..0.21).contains(&at(0.2, 0.9, 0.107)), "{}", at(0.2, 0.9, 0.107));
        assert!((at(0.4, 0.4, 0.5) - 0.4).abs() < 1e-3 && (at(0.2, 0.9, 1.0) - 0.9).abs() < 1e-3);
        let near = Foot::new(F8::splat(0.01), n, -n);
        assert_eq!(finish(tex::GRID, F8::splat(0.2), F8::splat(0.9), F8::splat(0.5), F8::one(), &near).lane(0), F8::lerp(F8::splat(0.2), F8::splat(0.9), F8::splat(0.5)).lane(0));
    }

    /// The relief of thin lines is there while a pixel is narrower than they
    /// are, and gone where it is several times as wide.
    #[test]
    fn thin_relief_goes_flat_far_off() {
        let n = V8::splat(UP);
        let steepest = |kind: i32, size: f32| {
            let foot = Foot::new(F8::splat(size), n, -n);
            // (along the floor: what leans out of it is dropped)
            strewn(3000).map(|q| gradient(kind, q, n, F8::zero(), F8::one(), &foot)).map(|g| len2(g.x, g.z).hmax()).fold(0.0, f32::max)
        };
        for kind in [tex::CHECKER, tex::GRID, tex::CELLS, tex::CRACKS, tex::BRICKS, tex::HEXAGONS] {
            let (points, near, far) = (steepest(kind, 0.0), steepest(kind, 0.004), steepest(kind, 0.25));
            assert!(near > points * 0.6 && far == 0.0, "{}: slopes up to {points}, {near} seen near, {far} far", name(kind));
        }
        assert!(steepest(tex::NOISE, 0.05) > 0.1);
    }

    /// What a pixel sees is between the material's two sets of values, however
    /// long it is one way and narrow the other, however far off: a checker's
    /// far wave overshot where it was mixed in, and the roughness, a mean by
    /// gloss, was divided by next to nothing there (21 where it should have
    /// been between 0.05 and 0.9).
    #[test]
    fn a_blend_stays_between_its_two() {
        let tilt = Vec3::new(0.45, 0.8, 0.4).normalize();
        let mut wrong = Vec::new();
        for (kind, warp, _) in ALL {
            // (the furthest off, below and above: of the blend and of the
            // roughness of each pair)
            let mut off = [0.0f32; 2];
            for (n, sharp) in [UP, Vec3::new(0.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 0.0), tilt].into_iter().flat_map(|n| [0.1, 0.4, 1.0, 4.0, 10.0].map(|s| (n, s))) {
                let (n, mean) = (V8::splat(n), averages(kind, sharp));
                for (i, q) in strewn(1500).enumerate() {
                    // (from straight on to nearly along the surface, near the
                    // origin and a few thousand units from it)
                    let r = |k: usize| unit(lowbias(I8::splat((i * 8 + k * 0x9e37) as i32) + I8::iota()));
                    let q = if i % 2 == 0 { q } else { q * 60.0 };
                    let side = V8::new(r(1) - 0.5, r(2) - 0.5, r(3) - 0.5).normalize();
                    let d = (side - n * (r(4) * r(4) + 0.03)).normalize();
                    let d = V8::select(d.dot(n).lt(F8::zero()), d, d - n * (d.dot(n) * 2.0));
                    let foot = Foot::new((r(5) * 9.0 - 7.0).exp(), n, d);
                    let (t, _) = seen(kind, q, n, F8::splat(warp), F8::splat(sharp), &foot, mean);
                    off[0] = off[0].max((-t).max(t - 1.0).hmax());
                    for (a, b) in [(0.9, 0.05), (0.05, 0.9), (1.0, 0.0), (0.0, 1.0)] {
                        let r = finish(kind, F8::splat(a), F8::splat(b), t, F8::splat(sharp), &foot);
                        assert!(r.to_array().iter().all(|r| r.is_finite()));
                        off[1] = off[1].max((-r + a.min(b)).max(r - a.max(b)).hmax());
                    }
                }
            }
            println!("{:9} past its two values by {:.4}, their roughness by {:.4}", name(kind), off[0], off[1]);
            if off[0] > 0.002 || off[1] > 0.002 {
                wrong.push(format!("{}: past its two values by {:.4}, their roughness by {:.4}", name(kind), off[0], off[1]));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// The mean of `kind` over a face, seen by pixels `size` wide (0: of its
    /// points): of a level one at a height of `at`, or, for patterns around
    /// the y axis, of a cylinder that wide (`round`).
    fn face_mean(kind: i32, warp: f32, sharp: f32, at: f32, round: bool, size: f32) -> f32 {
        let (mut sum, mut count) = (0.0f64, 0.0);
        for p in strewn(3000) {
            let (n, q) = if round {
                let a = p.x * (core::f32::consts::TAU / 64.0);
                let n = V8::new((a + core::f32::consts::FRAC_PI_2).sin(), F8::zero(), a.sin());
                (n, V8::new(n.x * at, p.y, n.z * at))
            } else {
                (V8::splat(UP), V8::new(p.x, F8::splat(at), p.z))
            };
            let (warp, sharp_) = (F8::splat(warp), F8::splat(sharp));
            let t = if size > 0.0 { seen(kind, q, n, warp, sharp_, &Foot::new(F8::splat(size), n, -n), averages(kind, sharp)).0 } else { eval(kind, q, n, warp, sharp_).0 };
            (sum, count) = (sum + t.hsum() as f64, count + 8.0);
        }
        (sum / count) as f32
    }

    /// A face a pattern does not run through whole keeps the mean it has from
    /// near by: stripes and waves on a level one, rings on a cylinder about
    /// their axis. (They went to the pattern's own, 0.5: the top of a box
    /// changed colour with the distance.)
    #[test]
    fn a_face_keeps_its_own_average() {
        let mut wrong = Vec::new();
        for (kind, round) in [(tex::STRIPES, false), (tex::WAVES, false), (tex::RIPPLES, true)] {
            for (warp, sharp) in [(0.0, 1.0), (0.15, 1.0), (0.5, 0.4), (0.5, 1.0), (0.5, 4.0), (1.0, 1.0), (2.0, 1.0)] {
                for at in [0.05, 0.25, 0.33, 0.5, 0.6, 1.4, 5.25] {
                    let points = face_mean(kind, warp, sharp, at, round, 0.0);
                    let far = [0.3, 1.0, 5.0, 40.0].map(|size| face_mean(kind, warp, sharp, at, round, size));
                    println!("{:9} warp {warp} sharp {sharp} at {at}: {points:.3}, by pixels {far:.3?}", name(kind));
                    if far.iter().any(|f| (f - points).abs() > 0.06) {
                        wrong.push(format!("{} warp {warp} sharp {sharp} at {at}: {points:.3}, by pixels of 0.3 to 40 {far:.3?}", name(kind)));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} faces: {wrong:#?}", wrong.len());
    }

    /// The mean of `kind`'s points over a pixel `size` wide on its `face`: of
    /// its blend and of its brightness.
    fn covered(kind: i32, q: V8, warp: f32, sharp: f32, size: f32) -> (F8, F8) {
        let n = face(kind);
        let (mut t, mut shade) = (F8::zero(), F8::zero());
        for i in 0..64 {
            let at = |k: i32| ((k as f32 + 0.5) / 8.0 - 0.5) * size;
            let off = if n == UP { Vec3::new(at(i % 8), 0.0, at(i / 8)) } else { Vec3::new(at(i % 8), at(i / 8), 0.0) };
            let (a, b) = eval(kind, q + off, V8::splat(n), F8::splat(warp), F8::splat(sharp));
            (t, shade) = (t + a * (1.0 / 64.0), shade + b * (1.0 / 64.0));
        }
        (t, shade)
    }

    /// A sine that nothing bends, on a face it runs along, pales by the cycles
    /// a pixel spans: half gone at a third of one, all of it at a half.
    #[test]
    fn stripes_pale_on_a_wall() {
        for kind in [tex::STRIPES, tex::RIPPLES] {
            let n = V8::splat(face(kind));
            for (size, share) in [(0.25, 0.75), (1.0 / 3.0, 0.5), (0.4, 0.3), (0.5, 0.0)] {
                for q in strewn(200) {
                    let point = eval(kind, q, n, F8::zero(), F8::one()).0 - 0.5;
                    let pixel = seen(kind, q, n, F8::zero(), F8::one(), &Foot::new(F8::splat(size), n, -n), averages(kind, 1.0)).0 - 0.5;
                    let off = (pixel - point * share).abs().hmax();
                    assert!(off < 0.002, "{}: a pixel of {size} cycles is off by {off:.3} from {share} of the contrast", name(kind));
                }
            }
        }
    }

    /// What pixels of a wall of windows see is near the mean of the points
    /// they cover, with soft edges as with hard ones: glass of a low sharpness
    /// went hard-edged while a window was still 25 pixels wide.
    #[test]
    fn soft_windows_stay_soft() {
        let n = V8::splat(face(tex::WINDOWS));
        let mut wrong = Vec::new();
        for sharp in [0.1, 0.2, 0.4, 1.0, 3.0] {
            for size in [0.01, 0.02, 0.04, 0.08, 0.2] {
                let (mut worst, mut worst_dim) = (0.0f32, 0.0f32);
                let (mut sum, mut sum_dim, mut points) = (0.0, 0.0, 0.0);
                for q in strewn(1500) {
                    let (t, dim) = covered(tex::WINDOWS, q, 0.0, sharp, size);
                    let point = eval(tex::WINDOWS, q, n, F8::zero(), F8::splat(sharp)).0;
                    let (a, b) = seen(tex::WINDOWS, q, n, F8::zero(), F8::splat(sharp), &Foot::new(F8::splat(size), n, -n), averages(tex::WINDOWS, sharp));
                    worst = worst.max((a - t).abs().hmax());
                    worst_dim = worst_dim.max((b - dim).abs().hmax());
                    (sum, sum_dim) = (sum + ((a - t) * (a - t)).hsum(), sum_dim + ((b - dim) * (b - dim)).hsum());
                    points += ((point - t) * (point - t)).hsum();
                }
                let rms = |s: f32| (s / 12000.0).sqrt();
                println!("sharpness {sharp} pixel {size}: light off by {:.3} (rms), {worst:.2} at most (a point's by {:.3}); brightness by {:.3}, {worst_dim:.2}", rms(sum), rms(points), rms(sum_dim));
                if rms(sum).max(rms(sum_dim)) > 0.03 || worst.max(worst_dim) > 0.2 {
                    wrong.push(format!("sharpness {sharp} pixel {size}: light off by {:.3}, {worst:.2} at most, brightness by {:.3}, {worst_dim:.2}", rms(sum), rms(sum_dim)));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Soft cells and cracks keep their mean at every distance between, each
    /// pixel near the mean of what it covers (not by going flat), and a warp
    /// below 0 (which none of these patterns shows) does not keep them
    /// from being filtered.
    #[test]
    fn soft_cells_and_odd_warps_are_filtered_too() {
        let mut wrong = Vec::new();
        for (kind, warp, sharp) in [(tex::CELLS, 0.0, 0.4), (tex::CELLS, 1.0, 0.4), (tex::CELLS, 0.0, 0.2), (tex::CRACKS, 0.0, 0.1), (tex::CRACKS, 1.0, 0.1), (tex::CRACKS, 0.0, 0.3)] {
            let points = seen_by(kind, warp, sharp, 0.0);
            for size in [0.05, 0.1, 0.2, 0.3, 0.4, 0.6] {
                let part = seen_by(kind, warp, sharp, size);
                println!("{:9} warp {warp} sharp {sharp}: {points:.3?}, by a pixel of {size} {part:.3?}", name(kind));
                if (part[0] - points[0]).abs() > 0.04 {
                    wrong.push(format!("{} warp {warp} sharp {sharp}: {:.3}, by a pixel of {size} {:.3}", name(kind), points[0], part[0]));
                }
                if warp > 0.0 || !(0.1..0.5).contains(&size) {
                    continue;
                }
                let n = V8::splat(UP);
                let off = strewn(800).fold(0.0, |sum, q| {
                    let d = seen(kind, q, n, F8::zero(), F8::splat(sharp), &Foot::new(F8::splat(size), n, -n), averages(kind, sharp)).0 - covered(kind, q, 0.0, sharp, size).0;
                    sum + (d * d).hsum()
                });
                let off = (off / 6400.0).sqrt();
                println!("{:9} sharp {sharp}: a pixel of {size} is off by {off:.3} from what it covers", name(kind));
                if off > 0.155 {
                    wrong.push(format!("{} sharp {sharp}: a pixel of {size} is off by {off:.3} from what it covers", name(kind)));
                }
            }
        }
        for kind in [tex::NOISE, tex::CELLS, tex::CRACKS, tex::SPOTS, tex::STRIPES, tex::WAVES, tex::RIPPLES] {
            for warp in [-0.5, -2.0, -3.0] {
                let wide = seen_by(kind, warp, 1.0, 40.0);
                if wide[1] > 0.01 {
                    wrong.push(format!("{} warp {warp}: wide pixels differ by {:.3}", name(kind), wide[1]));
                }
                let n = V8::splat(face(kind));
                let (points, near) = strewn(500).fold((0.0f32, 0.0f32), |(a, b), q| {
                    let still = eval(kind, q, n, F8::splat(if kind == tex::CRACKS { -0.3 } else { 0.0 }), F8::one()).0;
                    let point = eval(kind, q, n, F8::splat(warp), F8::one()).0;
                    let pixel = seen(kind, q, n, F8::splat(warp), F8::one(), &Foot::new(F8::splat(0.02), n, -n), averages(kind, 1.0)).0;
                    (a.max(if warp < -0.3 { (point - still).abs().hmax() } else { 0.0 }), b + (pixel - point).abs().hsum() / 4000.0)
                });
                if points > 0.0 || near > 0.1 {
                    wrong.push(format!("{} warp {warp}: its points differ from the unwarped by {points:.3}, a small pixel from them by {near:.3}", name(kind)));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Up close a pattern is what it was, to the bit: its points.
    #[test]
    fn a_narrow_pixel_sees_the_points() {
        let near = F8::splat(1.0 / 400.0);
        for (kind, warp, sharp) in ALL {
            let n = V8::splat(face(kind));
            let d = V8::splat(Vec3::new(0.3, -0.8, -0.5).normalize());
            let foot = Foot::new(near / (sharp.max(1.0) * (1.0 + warp)), n, d);
            for q in strewn(500) {
                let a = seen(kind, q, n, F8::splat(warp), F8::splat(sharp), &foot, averages(kind, sharp));
                let b = eval(kind, q, n, F8::splat(warp), F8::splat(sharp));
                assert!(a.0.to_array() == b.0.to_array() && a.1.to_array() == b.1.to_array(), "{}: {a:?} for {b:?}", name(kind));
            }
        }
    }

    /// A floor of `kind` seen from 3 m up, to the horizon: rows of pixels
    /// from 25 m on, `turn` pixels to the side.
    fn floor(kind: i32, warp: f32, sharp: f32, turn: f32, filtered: bool) -> Vec<f32> {
        let (w, cone) = (320, 2.0 * (27.5f32).to_radians().tan() / 180.0);
        let mut out = Vec::new();
        for row in 1..22 {
            for x in (0..w).step_by(8) {
                let px = F8::from_array(std::array::from_fn(|l| ((x + l) as f32 - w as f32 * 0.5 + turn) * cone));
                let d = V8::new(px, F8::splat(-(row as f32 + 0.5) * cone), F8::splat(-1.0));
                // (off the axes: a checker's rows line up along them)
                let (s, c) = 0.4f32.sin_cos();
                let d = V8::new(d.x * c + d.z * s, d.y, d.z * c - d.x * s).normalize();
                let t = F8::splat(-3.0) / d.y;
                let q = V8::new(d.x * t, F8::zero(), d.z * t);
                let n = V8::splat(UP);
                let foot = Foot::new(t * cone, n, d);
                let (warp, k) = (F8::splat(warp), F8::splat(sharp));
                let v = if filtered { seen(kind, q, n, warp, k, &foot, averages(kind, sharp)).0 } else { eval(kind, q, n, warp, k).0 };
                out.extend(v.to_array());
            }
        }
        out
    }

    /// A far floor holds still as the view turns by a part of a pixel: its
    /// points changed all over from one frame to the next.
    #[test]
    fn a_distant_floor_holds_still() {
        // (all but the windows, which a floor has none of)
        for (kind, warp, sharp) in ALL.into_iter().filter(|p| p.0 != tex::WINDOWS) {
            let change = |filtered: bool| {
                let (a, b) = (floor(kind, warp, sharp, 0.0, filtered), floor(kind, warp, sharp, 0.4, filtered));
                a.iter().zip(&b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32
            };
            let (points, pixels) = (change(false), change(true));
            println!("{:9} changes by {points:.4} as points, {pixels:.4} as pixels", name(kind));
            assert!(pixels < points * 0.4, "{}: a far floor changes by {pixels:.4} from frame to frame, its points by {points:.4}", name(kind));
        }
    }

    /// Lanes of the patterns `of`, each from the camera's feet to the horizon,
    /// some of them bumped; and `more`.
    fn lanes(of: &[(i32, f32, f32)], more: &[serde_json::Value]) -> Scene {
        let lane = |(i, &(kind, warp, sharp)): (usize, &(i32, f32, f32))| {
            serde_json::json!({ "type": "box", "size": [2, 0.2, 400], "position": [i as f32 * 2.0 + 1.0 - of.len() as f32, -0.1, -190], "material": {
                "color": [0.85, 0.8, 0.7], "color2": [0.1, 0.15, 0.3], "texture": name(kind), "warp": warp, "sharpness": sharp, "bump": if i % 3 == 0 { 0.4 } else { 0.0 } } })
        };
        let mut objects: Vec<serde_json::Value> = of.iter().enumerate().map(lane).chain(more.iter().cloned()).collect();
        // (and a mirror ball that shows them small)
        objects.push(serde_json::json!({ "type": "sphere", "radius": 1.5, "position": [2, 1.5, -6], "material": { "metallic": 1, "roughness": 0.05, "color": [0.9, 0.9, 0.9] } }));
        let doc = serde_json::json!({ "environment": { "preset": "golden", "clouds": 0 }, "objects": objects });
        Scene::from_value(&doc, &mut TerrainCache::default()).unwrap()
    }

    /// The GPU's patterns are the CPU's, near and far, in the first picture
    /// of a moving view and as a still one gathers; soft ones, those of a warp
    /// below 0, and those of walls and posts too.
    #[test]
    fn the_gpu_sees_the_same_patterns() {
        let g = match Gpu::headless() {
            Ok(g) => g,
            Err(e) => return eprintln!("no GPU ({e}): the GPU's patterns are not compared"),
        };
        let soft = [(tex::CELLS, 0.0, 0.4), (tex::CELLS, 1.0, 0.2), (tex::CRACKS, 0.0, 0.1), (tex::CRACKS, -2.0, 1.0), (tex::NOISE, -2.0, 2.0), (tex::SPOTS, -3.0, 1.0), (tex::STRIPES, 1.0, 1.0), (tex::WAVES, 0.0, 4.0)];
        let coat = |kind: i32, warp: f32, sharp: f32| serde_json::json!({ "color": [0.85, 0.8, 0.7], "color2": [0.1, 0.15, 0.3], "texture": name(kind), "warp": warp, "sharpness": sharp });
        // (not 0.5 thick: a quarter of a cell inside such a face, where the
        // windows' numbers are taken, is the border of two)
        let walls = [
            serde_json::json!({ "type": "box", "size": [0.8, 14, 400], "position": [-9, 7, -190], "material": coat(tex::WINDOWS, 0.0, 0.1) }),
            serde_json::json!({ "type": "box", "size": [0.8, 14, 400], "position": [9, 7, -190], "material": coat(tex::WINDOWS, 0.0, 0.3) }),
            serde_json::json!({ "type": "cylinder", "radius": 1.25, "height": 5, "position": [-4, 2.5, -9], "material": coat(tex::RIPPLES, 0.5, 1.0) }),
            serde_json::json!({ "type": "cylinder", "radius": 1.25, "height": 5, "position": [5, 2.5, -60], "material": coat(tex::RIPPLES, 1.0, 2.0) }),
        ];
        let scenes = [lanes(&ALL, &[]), lanes(&soft, &walls)];
        let mut gpu = Renderer::new();
        gpu.gpu = Some(g);
        let mut cpu = Renderer::new();
        let cam = Camera::new(Vec3::new(0.0, 3.0, 4.0), 0.1, -0.2, 60.0);
        for (i, sc, frames) in [(0, &scenes[0], 1), (1, &scenes[0], 3), (2, &scenes[1], 1), (3, &scenes[1], 3)] {
            assert!(sc.problems.is_empty(), "{:?}", sc.problems);
            let image = |r: &mut Renderer, device: Device, id: u64| {
                let s = Settings { device, mode: Mode::Direct, ..Settings::default() };
                for _ in 0..frames {
                    r.render(sc, &cam, &s, 320, 180, id, &View::default(), &Waves::default());
                }
                r.frame.as_ref().unwrap().rgba()
            };
            let (a, b) = (image(&mut cpu, Device::Cpu, i + 1), image(&mut gpu, Device::Gpu, i + 1));
            assert!(gpu.stats.gpu_share > 0.99, "the GPU drew {:.0}% of the rows", gpu.stats.gpu_share * 100.0);
            let off = |i: usize| (0..3).any(|c| (a[i * 4 + c] as i32 - b[i * 4 + c] as i32).abs() > 25);
            let differ = (0..320 * 180).filter(|&i| off(i)).count();
            println!("scene {}, {frames} frames: {differ} of {} pixels differ visibly", i / 2, 320 * 180);
            assert!(differ * 400 <= 320 * 180, "{differ} of {} pixels differ visibly between CPU and GPU", 320 * 180);
        }
    }
}

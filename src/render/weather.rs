//! Weather (Env.wet, Env.rain). Ground open to the sky darkens and turns
//! glossy when it is wet, with puddles where it lies low (`soak`); drops fall
//! between the camera and what it sees (`falling`), and leave rings on the
//! puddles and on open water (`rings`). lib.wgsl has the twins of all three;
//! what rain does to the sky and the air is in the environment's colours
//! (scene/mod.rs overcast).
//!
//! None of it draws a random number: a frame of one sample a pixel is as free
//! of grain as the ground it falls on, and a frame drawn again at the same
//! time is the same frame.

use super::Ctx;
use super::shade::{AMBIENT, lowbias, unit};
use super::trace::{self, BIG, Ray};
use super::vm::Regs;
use super::volume::hg;
use crate::math::Vec3;
use crate::noise::noised8;
use crate::scene::Sky;
use crate::simd::{F8, I8, M8, V8};

const PUDDLE_SEED: i32 = 0x4f6c_dd1d;
const RING_SEED: i32 = 0x1b56_c4e9;
const DROP_SEED: i32 = 0x7ed5_5d16;

/// How far a drop drifts along x and z for each metre it falls.
const SLANT: (f32, f32) = (0.07, 0.03);
/// How fast drops fall, and how long a streak one draws (an eye's or a
/// shutter's sixtieth of a second), metres.
const FALL: f32 = 8.0;
const STREAK: f32 = 0.17;

/// The way up the drops come down.
pub const UP: Vec3 = Vec3::new(-SLANT.0, 1.0, -SLANT.1);

/// Seconds in a round of the rain's clock: every grid's drops fall a whole
/// number of their lines' lengths in it (GRIDS).
const ROUND: f64 = 3060.0;

/// The rain's clock: seconds into a round, and which round. An f32 of
/// seconds steps by 8 ms (6 cm of a drop's fall) after a day and by 60 ms
/// after a week; this one by a quarter of a millisecond at the most, and
/// neither a drop nor a ring jumps from one round to the next (`falling`,
/// `rings`: what they draw by chance goes by the drops counted over all the
/// rounds).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Clock {
    pub t: f32,
    pub round: i32,
}

impl Clock {
    pub fn at(seconds: f64) -> Clock {
        let round = (seconds / ROUND).floor().max(0.0);
        Clock { t: (seconds - round * ROUND) as f32, round: round as i32 }
    }
}

/// Cycles a metre of the film's coarsest unevenness.
const FILM: f32 = 2.0;

/// Smoothstep of `x` from 0 to 1.
#[inline(always)]
fn ease(x: F8) -> F8 {
    let t = x.saturate();
    t * t * (F8::splat(3.0) - t - t)
}

/// A point of the ground as `soak` takes it: where it is (and its offset
/// from the frame's anchor), its normal without the relief of its pattern,
/// how far the ray came and which way, the metres a pixel covers there, how
/// hollow it lies (1: not at all, terrain's baked occlusion).
pub struct Ground {
    pub p: V8,
    pub dp: V8,
    pub up: V8,
    pub t: F8,
    pub d: V8,
    pub foot: F8,
    pub hollow: F8,
    pub terrain: M8,
    pub metal: F8,
}

/// Wets the lanes in `lanes` of a surface: its colour, roughness and normal.
///
/// - What faces up and has nothing overhead is wet, by a ray sent up the way
///   the drops came down; the ray leans a little this way and that from place
///   to place, so that a shelter's edge is ragged, as wind and splashes leave
///   it, and is the same in every frame.
/// - Porous stuff (what is rough and no metal) darkens: the water on it
///   keeps some of the light it scatters inside (Lekner and Dorf 1988), so
///   dark stuff turns twice as dark, and colours deepen.
/// - The film on it reflects, broken up by its own unevenness: slopes along
///   the world, not a random scatter, so lamps are drawn out in streaks of
///   glints without a sample's grain.
/// - Where a slow noise (and terrain's hollows) say the ground lies low,
///   water stands: a mirror, but for the rings the rain makes in it.
#[allow(clippy::too_many_arguments)]
pub fn soak(ctx: &Ctx, regs: &mut Regs, lanes: M8, g: &Ground, albedo: &mut V8, rough: &mut F8, n: &mut V8) {
    let env = ctx.env;
    let up = ease((g.up.y - 0.15) * 2.2);
    let mut lanes = lanes & up.gt(F8::zero());
    if let Some((level, _)) = ctx.scene.water {
        lanes &= g.p.y.gt(F8::splat(level));
    }
    if lanes.none() {
        return;
    }
    let (x, z) = (g.p.x, g.p.z);
    let seed = I8::splat(PUDDLE_SEED);
    // ---- the shelter
    let (_, ax, az) = noised8(x * 1.9, z * 1.9, seed);
    let (_, bx, bz) = noised8(x * 11.0 + 0.5, z * 11.0 + 0.5, seed);
    let to = V8::new(ax * 0.05 + bx * 0.035 - SLANT.0, F8::one(), az * 0.05 + bz * 0.035 - SLANT.1).normalize();
    let off = F8::select(g.terrain, F8::splat(0.02), g.t.mul_add(F8::splat(2.0e-5), F8::splat(1.0e-3)));
    let open = trace::solid_shadow(ctx, regs, g.up.mul_add(off, g.p), g.up.mul_add(off, g.dp), to, F8::splat(BIG), lanes, false, 1.0, -1, true);
    let lanes = lanes & open.gt(F8::zero());
    if lanes.none() {
        return;
    }
    let w = up * open * env.wet;

    // ---- where the water stands: a slow noise, each octave turned against
    // the last, and on terrain what its cavities say
    let (n1, _, _) = noised8(x * 0.23, z * 0.23, seed);
    let (n2, _, _) = noised8((x + z * 0.6) * 0.61 + 3.1, (z - x * 0.6) * 0.61 + 7.7, seed);
    let (n3, _, _) = noised8((x - z * 0.4) * 2.3 + 1.7, (z + x * 0.4) * 2.3 + 5.3, seed);
    let low = n1 * 0.52 + n2 * 0.32 + n3 * 0.16 + (F8::one() - g.hollow) * 0.5;
    let depth = low - (0.95 - env.wet * 0.42);
    let level = ease((g.up.y - 0.965) * 40.0);
    // (at its edge the ground's grain stands out of it)
    let shown = (F8::splat(1.5) - g.foot * 48.0).clamp(0.0, 1.0);
    let mut grit = F8::zero();
    if (shown.gt(F8::zero()) & depth.abs().lt(F8::splat(0.1)) & lanes).any() {
        let (v, _, _) = noised8(x * 16.0, z * 16.0, seed);
        let (u, _, _) = noised8((x + z) * 41.0, (z - x) * 41.0, seed);
        grit = (v + u - 1.0) * shown * 0.45;
    }
    let pool = ease(depth * 16.0 + grit) * level * w;

    // ---- the colour
    let dull = F8::one() - g.metal;
    let porous = dull * ((*rough - 0.05) * 2.6).saturate();
    // (wetter toward the water, and unevenly; under it all is soaked)
    let damp = w * ((depth * 2.2).clamp(-0.45, 0.0) + 1.0);
    let kept = (porous * damp * 0.62).max(dull * pool * 0.62);
    let of = |a: F8| a * (F8::one() - kept) / a.neg_mul_add(kept, F8::one());
    *albedo = V8::select(lanes, V8::new(of(albedo.x), of(albedo.y), of(albedo.z)), *albedo);

    // ---- the film: its unevenness is as big as a few pixels are, near or
    // far, two octaves of a noise about that size faded over into the next
    // (finer slopes would be a scatter of dots, coarser ones a mirror)
    let across = g.d.dot(g.up).abs().max(F8::splat(0.02)).sqrt();
    let octave = (across / (g.foot.max(F8::splat(1e-5)) * (FILM * 3.0))).log2().clamp(0.0, 6.0);
    let whole = octave.floor();
    let slopes = |n: F8| {
        let f = n.exp2() * FILM;
        let (_, a, b) = noised8((x * 0.8 + z * 0.6) * f + n * 5.3, (z * 0.8 - x * 0.6) * f + n * 2.9, seed);
        (a * 0.8 - b * 0.6, a * 0.6 + b * 0.8)
    };
    let ((fx, fz), (hx, hz)) = (slopes(whole), slopes(whole + 1.0));
    let (near, far) = (octave - whole, F8::one() - (octave - whole));
    // (as steep between two octaves as on one)
    let even = (near * near + far * far).rsqrt();
    let (fx, fz) = ((fx * far + hx * near) * even, (fz * far + hz * near) * even);
    // (seen low over the ground only its flat tops show: a sea otherwise)
    let uneven = (*rough * 0.05 + 0.015).min(F8::splat(0.042)) * (across * 1.6).min(F8::one()) * w;
    let mut sx = (ax * 0.006 + bx * 0.010) * w + fx * uneven;
    let mut sz = (az * 0.006 + bz * 0.010) * w + fz * uneven;
    // (smoother the wetter, never as smooth on what is very rough: earth,
    // grass; what is smoother than the film stays as it is)
    let film = F8::splat(0.26) - damp * 0.14 + ((*rough - 0.75) * 0.8).max(F8::zero());
    let wet_rough = rough.min(F8::lerp(*rough, film, w));
    let mut standing = F8::zero();
    let mut flat = V8::new(F8::zero(), F8::one(), F8::zero());
    if env.rain > 0.0 {
        let (rx, rz, lost) = rings(ctx.waves.rain, env.rain, x, z, g.foot, lanes);
        (sx, sz) = (sx - rx * damp * 0.35, sz - rz * damp * 0.35);
        flat = V8::new(-rx, F8::one(), -rz);
        // (rings too small to see: a mirror no more)
        standing = lost * (0.16 * env.rain.sqrt());
    }
    let nw = V8::new(n.x - sx, n.y, n.z - sz);
    let nw = V8::lerp(nw, flat, pool).normalize();
    // (a slope that sent the ray into the ground sends it over it)
    let r = g.d.reflect(nw);
    let under = r.dot(g.up) - 0.01;
    let over = g.up.mul_add(under * -2.0, r) - g.d;
    let nw = V8::select(under.lt(F8::zero()), over.normalize(), nw);
    *n = V8::select(lanes, nw, *n);
    *rough = F8::select(lanes, F8::lerp(wet_rough, standing, pool), *rough);
}

/// The slope (dh/dx, dh/dz) of the rings drops leave at (x, z) on standing
/// water at a time, by how hard it rains; and how much of them is too small
/// for a pixel of `foot` metres (0 to 1). Two layers of cells, a drop in each
/// now and then; a ring is gone before it is wider than the four cells about
/// a point show.
pub fn rings(time: Clock, rain: f32, x: F8, z: F8, foot: F8, lanes: M8) -> (F8, F8, F8) {
    let shown = (F8::splat(1.6) - foot * 70.0).clamp(0.0, 1.0);
    let lost = F8::one() - shown;
    let (mut sx, mut sz) = (F8::zero(), F8::zero());
    if (shown.gt(F8::zero()) & lanes).none() {
        return (sx, sz, lost);
    }
    const LIFE: f32 = 0.42;
    const SPEED: f32 = 0.30;
    const WAVE: f32 = 240.0;
    for (layer, size) in [0.34f32, 0.25].into_iter().enumerate() {
        let (qx, qz) = (x * (1.0 / size) + 0.37 * layer as f32, z * (1.0 / size) + 0.71 * layer as f32);
        let (bx, bz) = ((qx - 0.5).floor(), (qz - 0.5).floor());
        for k in 0..4 {
            let (cx, cz) = (bx + (k & 1) as f32, bz + (k >> 1) as f32);
            let h = cell(cx, cz, RING_SEED + layer as i32);
            let period = unit(h).mul_add(F8::splat(0.5), F8::splat(0.5));
            // (the rounds before this one: the drops that fell in them, and
            // the part of the next one's time they ended in)
            let each = F8::splat(ROUND as f32) / period;
            let over = (each - each.floor()) * time.round as f32;
            let before = each.floor().to_i8().mul_lo(I8::splat(time.round)) + over.floor().to_i8();
            let at = F8::splat(time.t) / period + (unit(lowbias(h ^ I8::splat(1))) + (over - over.floor()));
            let nth = at.floor();
            let age = (at - nth) * period;
            let h = lowbias(h ^ (nth.to_i8() + before).mul_lo(I8::splat(0x2c1b_3c6d)));
            let (h1, h2) = (lowbias(h ^ I8::splat(2)), lowbias(h ^ I8::splat(3)));
            let falls = unit(h).lt(F8::splat(0.12 + 0.88 * rain)) & age.lt(F8::splat(LIFE));
            if falls.none() {
                continue;
            }
            let dx = (qx - cx - unit(h1).mul_add(F8::splat(0.6), F8::splat(0.2))) * size;
            let dz = (qz - cz - unit(h2).mul_add(F8::splat(0.6), F8::splat(0.2))) * size;
            let far = dx.mul_add(dx, dz * dz).sqrt().max(F8::splat(1e-4));
            let off = far - age * SPEED;
            let u = off * (1.0 / 0.017);
            let left = F8::one() - age * (1.0 / LIFE);
            let a = (u * u * -core::f32::consts::LOG2_E).exp2() * (left * left * 0.8);
            let slope = ((off * WAVE).sin() * a / far).and(falls);
            sx = dx.mul_add(slope, sx);
            sz = dz.mul_add(slope, sz);
        }
    }
    (sx * shown, sz * shown, lost)
}

/// 32 bits for the cell (x, z).
#[inline(always)]
fn cell(x: F8, z: F8, seed: i32) -> I8 {
    lowbias(x.to_i8().mul_lo(I8::splat(0x8DA6_B343u32 as i32)) ^ z.to_i8().mul_lo(I8::splat(0xD816_3841u32 as i32)) ^ I8::splat(seed))
}

/// The drops are found on grids of upright lines, a drop at most to a cell
/// and a length of its line: a cell's width, the length, the distance the
/// grid is walked from and to, and the drops' radius (metres). The farther
/// ones stand for several each, a haze of them by the last.
const GRIDS: [(f32, f32, f32, f32, f32); 4] = [(0.24, 0.6, 0.7, 2.6, 0.0010), (0.62, 0.8, 2.6, 8.0, 0.0017), (1.7, 1.0, 8.0, 24.0, 0.0036), (4.6, 1.7, 24.0, 70.0, 0.009)];
/// The most cells of a grid a ray walks through.
const CELLS: usize = 16;

/// The rain between the ray's origin and what it met after `t` metres (lanes
/// `lanes`): the light the drops send this way, and how much of what lies
/// behind shows through them.
///
/// Each drop is a line as long as it falls in a sixtieth of a second, in the
/// world: it hangs there, near ones pass faster than far ones, and it is
/// hidden by what is nearer. It is never thinner than a pixel, only fainter,
/// so one sample a pixel draws whole lines. Under a roof there are none: a
/// ray up from the strongest streak a pixel shows of each grid, so those
/// under a porch go and leave the ones beyond it.
///
/// The ray may be one that glass or water let through: `Ray::run` is how far
/// the path came before it, and the grids go by the whole way, so each of
/// its parts has its own stretch of them.
pub fn falling(ctx: &Ctx, regs: &mut Regs, ray: &Ray, t: F8, lanes: M8, cone: f32) -> (V8, F8) {
    let env = ctx.env;
    let time = ctx.waves.rain;
    // in coordinates that lean with the rain, the drops fall upright
    let (ox, oz) = (ray.o.y.mul_add(F8::splat(SLANT.0), ray.o.x), ray.o.y.mul_add(F8::splat(SLANT.1), ray.o.z));
    let (dx, dz) = (ray.d.y.mul_add(F8::splat(SLANT.0), ray.d.x), ray.d.y.mul_add(F8::splat(SLANT.1), ray.d.z));
    let flat2 = dx.mul_add(dx, dz * dz).max(F8::splat(1e-6));
    let inv2 = F8::one() / flat2;
    let across = inv2.sqrt();
    let tiny = F8::splat(1e-6);
    let (idx, idz) = (F8::one() / F8::select(dx.abs().lt(tiny), tiny, dx), F8::one() / F8::select(dz.abs().lt(tiny), tiny, dz));
    let (px, pz) = (dx.ge(F8::zero()), dz.ge(F8::zero()));
    let often = env.rain.sqrt() * 0.9;
    // of each grid: how much its streaks hide, the strongest and where it is
    let mut bands = [(F8::zero(), F8::zero(), F8::zero()); GRIDS.len()];
    for (g, (size, length, from, to, radius)) in GRIDS.into_iter().enumerate() {
        let (hidden, most, most_at) = &mut bands[g];
        let fallen = (FALL as f64 * ROUND / length as f64).round() as i32;
        let before = I8::splat(fallen.wrapping_mul(time.round));
        let a = (F8::splat(from) - ray.run).max(F8::zero());
        let b = (F8::splat(to) - ray.run).min(t);
        let mut on = lanes & b.gt(a);
        if on.none() {
            continue;
        }
        let k = 1.0 / size;
        let mut cx = (dx.mul_add(a, ox) * k).floor();
        let mut cz = (dz.mul_add(a, oz) * k).floor();
        let one = F8::one();
        let zero = F8::zero();
        // where the ray leaves the cell each way, and how far apart that is
        let mut tx = ((cx + F8::select(px, one, zero)) * size - ox) * idx;
        let mut tz = ((cz + F8::select(pz, one, zero)) * size - oz) * idz;
        let (stx, stz) = ((idx * size).abs(), (idz * size).abs());
        let mut enter = a;
        for _ in 0..CELLS {
            let leave = tx.min(tz).min(b);
            let h = cell(cx, cz, DROP_SEED + g as i32);
            let h0 = unit(h);
            // which of the line's drops: the one the ray is level with in the
            // middle of the cell, then where it passes that one's line
            let line = |t: F8| (ray.d.y.mul_add(t, ray.o.y) + FALL * time.t) * (1.0 / length) + h0 * 64.0;
            let pass = |nth: F8| {
                let h = lowbias(h ^ (nth.to_i8() + before).mul_lo(I8::splat(0x2c1b_3c6d)));
                let x = (cx + unit(lowbias(h ^ I8::splat(1)))) * size - ox;
                let z = (cz + unit(lowbias(h ^ I8::splat(2)))) * size - oz;
                (h, x, z, x.mul_add(dx, z * dz) * inv2)
            };
            let first = line((enter + leave) * 0.5).floor();
            let mut drop = pass(first);
            let nth = line(drop.3).floor();
            if !nth.eq(first).all() {
                drop = pass(nth);
            }
            let (h, x, z, at) = drop;
            // (a pixel's width there, along the ray's way so far too)
            let wide = (((ray.run + at) * cone + ray.wide * at) * 0.62).max(F8::splat(radius));
            let u = (x * dz - z * dx).abs() * across / wide;
            let falls = on & unit(h).lt(F8::splat(often)) & at.gt(a) & at.lt(b) & u.lt(F8::splat(3.4));
            if falls.any() {
                let streak = STREAK * if g == 0 { 1.0 } else { 1.15 + 0.35 * g as f32 };
                let along = (line(at) - nth - 0.5) * (length / streak);
                let ends = (F8::splat(1.0) - (along * 2.0).abs()).max(F8::zero());
                let near = ease((ray.run + at - from) * (3.0 / from)) * if g == GRIDS.len() - 1 { ease((F8::splat(to) - ray.run - at) * (2.0 / to)) } else { F8::one() };
                let v = (u * u * -1.2).exp2() * if g == 0 { 0.6 } else { 1.0 } * (F8::splat(radius) / wide) * (ends * 2.2).min(F8::one()) * near;
                let v = v.and(falls);
                *hidden = *hidden + v * (F8::one() - *hidden);
                let more = v.gt(*most);
                *most = F8::select(more, v, *most);
                *most_at = F8::select(more, at, *most_at);
            }
            // on to the next cell
            on &= leave.lt(b);
            if on.none() {
                break;
            }
            let by_x = tx.le(tz);
            enter = leave;
            cx = F8::select(by_x, cx + F8::select(px, one, -one), cx);
            cz = F8::select(by_x, cz, cz + F8::select(pz, one, -one));
            tx = F8::select(by_x, tx + stx, tx);
            tz = F8::select(by_x, tz, tz + stz);
        }
    }
    let up = V8::splat(UP.normalize());
    let mut hidden = F8::zero();
    let (mut most, mut most_at) = (F8::zero(), F8::zero());
    for (hides, strongest, at) in bands {
        let some = lanes & strongest.gt(F8::splat(0.004));
        if some.none() {
            continue;
        }
        let open = trace::solid_shadow(ctx, regs, V8::at(ray.o, ray.d, at), V8::at(ray.od, ray.d, at), up, F8::splat(BIG), some, false, 1.0, -1, true);
        let some = some & open.gt(F8::zero());
        hidden += hides.and(some) * (F8::one() - hidden);
        let more = some & strongest.gt(most);
        most = F8::select(more, strongest, most);
        most_at = F8::select(more, at, most_at);
    }
    let some = most.gt(F8::zero());
    if some.none() {
        return (V8::zero(), F8::one());
    }
    let q = V8::at(ray.o, ray.d, most_at);
    // a drop shows what is about it, bent: the sky mostly; the sun and
    // lamps bright when they are behind it
    let sky = match env.sky {
        Sky::Day => env.sky_hor * 0.65 + env.sky_zen * 0.35,
        _ => env.amb_col * (AMBIENT * env.ambient * 0.1),
    };
    // (lamps are far brighter than a picture has them: thrice as much shows)
    let lobe = |c: F8| (hg(0.6, c) * 0.7 + hg(-0.3, c) * 0.3) * 0.75;
    let mut light = V8::splat(sky) + V8::splat(env.sun_col) * (lobe(ray.d.dot3(env.sun_dir)) * 0.04);
    if ctx.s.lights {
        let mut lamp = |pos: Vec3, color: Vec3, r2: f32, range: f32, point: bool| {
            let to = V8::splat(pos) - q;
            let d2 = to.length_sq();
            let window = (F8::one() - d2 * (1.0 / (range * range))).max(F8::zero());
            if (window.gt(F8::zero()) & some).none() {
                return;
            }
            let c = (to.dot(ray.d) * d2.max(F8::splat(1e-8)).rsqrt()).clamp(-1.0, 1.0);
            let solid = if point { F8::one() / d2.mul_add(F8::splat(0.2), F8::one()) } else { F8::splat(r2) / d2.max(F8::splat(r2)) };
            light += V8::splat(color) * (window * window * solid * lobe(c));
        };
        for l in &ctx.scene.lights {
            lamp(l.pos, l.color, 0.0, l.range, true);
        }
        for e in &ctx.scene.emitters {
            lamp(e.pos, e.color, e.radius * e.radius, e.range, false);
        }
    }
    let hidden = (hidden * 0.45).and(some);
    (light * hidden, F8::one() - hidden)
}

#[cfg(test)]
mod tests {
    use super::Clock;
    use crate::camera::Camera;
    use crate::gpu::Gpu;
    use crate::math::Vec3;
    use crate::render::{Renderer, View, Waves};
    use crate::scene::{Scene, TerrainCache};
    use crate::settings::{Device, Mode, Settings};
    use crate::simd::{F8, M8};
    use serde_json::{Value, json};

    const W: usize = 192;
    const H: usize = 108;

    fn compiled(doc: Value) -> Scene {
        let sc = Scene::from_value(&doc, &mut TerrainCache::default()).unwrap();
        assert!(sc.problems.is_empty(), "{:?}", sc.problems);
        sc
    }

    /// A yard: rough dark ground, a roof over its left half, a metal and a
    /// white slab, a lamp, and a pond on the right.
    fn yard(env: Value) -> Scene {
        compiled(json!({ "environment": env, "objects": [
            { "type": "box", "size": [40, 1, 40], "position": [0, -0.5, 0], "material": { "color": [0.2, 0.15, 0.1], "roughness": 0.9 } },
            { "type": "box", "size": [6, 0.2, 9], "position": [-4, 3, 0], "material": { "color": [0.5, 0.5, 0.5] } },
            { "type": "box", "size": [1, 0.2, 1], "position": [1, 0.1, 1], "material": { "color": [0.6, 0.6, 0.6], "metallic": 1, "roughness": 0.3 } },
            { "type": "box", "size": [1, 0.2, 1], "position": [2.5, 0.1, 1], "material": { "color": [0.9, 0.9, 0.9], "roughness": 0.9 } },
            { "type": "sphere", "radius": 0.2, "position": [1, 2.5, -4], "material": { "color": [1, 0.8, 0.5], "emission": [8, 6, 3] } }
        ] }))
    }

    /// A room with an open doorway (x from -3 to -1) and a window beside it
    /// (1 to 3), the yard before them, and a mirror on the wall behind.
    fn room(env: Value) -> Scene {
        let wall = |x: f32, w: f32, y: f32, h: f32| json!({ "type": "box", "size": [w, h, 0.2], "position": [x, y, 0], "material": { "color": [0.5, 0.5, 0.5] } });
        compiled(json!({ "environment": env, "objects": [
            { "type": "box", "size": [60, 1, 60], "position": [0, -0.5, 0], "material": { "color": [0.2, 0.15, 0.1], "roughness": 0.9 } },
            { "type": "box", "size": [10, 0.2, 9], "position": [0, 3.1, 4], "material": { "color": [0.5, 0.5, 0.5] } },
            { "type": "box", "size": [0.2, 3, 9], "position": [-5, 1.5, 4], "material": { "color": [0.5, 0.5, 0.5] } },
            { "type": "box", "size": [0.2, 3, 9], "position": [5, 1.5, 4], "material": { "color": [0.5, 0.5, 0.5] } },
            wall(-4.0, 2.0, 1.5, 3.0), wall(0.0, 2.0, 1.5, 3.0), wall(4.0, 2.0, 1.5, 3.0), wall(2.0, 2.0, 0.3, 0.6), wall(0.0, 6.0, 2.8, 0.4),
            { "type": "box", "size": [2, 2, 0.03], "position": [2, 1.6, 0], "material": { "color": [1, 1, 1], "transmission": 1, "ior": 1.5, "roughness": 0 } },
            { "type": "box", "size": [10, 3, 0.1], "position": [0, 1.5, 8.5], "material": { "color": [0.9, 0.9, 0.9], "metallic": 1, "roughness": 0 } }
        ] }))
    }

    fn eye() -> Camera {
        Camera::new(Vec3::new(0.0, 2.0, 7.0), 0.0, -0.2, 60.0)
    }

    fn draw(sc: &Scene, cam: &Camera, mode: Mode, time: f32, frames: usize) -> Vec<u8> {
        drawn((W, H), sc, cam, mode, time, frames)
    }

    fn drawn((w, h): (usize, usize), sc: &Scene, cam: &Camera, mode: Mode, time: f32, frames: usize) -> Vec<u8> {
        let mut r = Renderer::new();
        let s = Settings { device: Device::Cpu, mode, ..Settings::default() };
        for _ in 0..frames {
            r.render(sc, cam, &s, w, h, 1, &View::default(), &Waves { rain: Clock::at(time as f64), ..Waves::default() });
        }
        r.frame.as_ref().unwrap().rgba()
    }

    /// The mean of the pixels about where the camera sees `p`.
    fn at(cam: &Camera, img: &[u8], p: Vec3) -> [f32; 3] {
        let mut cam = *cam;
        cam.setup(W as u32, H as u32);
        let mut best = (f32::MAX, 0, 0);
        for y in 0..H {
            for x in 0..W {
                let d = cam.ray(x as f32 + 0.5, y as f32 + 0.5).normalize();
                let far = (p - cam.pos).normalize().dot(d);
                if 1.0 - far < best.0 {
                    best = (1.0 - far, x, y);
                }
            }
        }
        let mut sum = [0.0; 3];
        for y in best.2 - 1..=best.2 + 1 {
            for x in best.1 - 1..=best.1 + 1 {
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += img[(y * W + x) * 4 + c] as f32 / 9.0;
                }
            }
        }
        sum
    }

    /// Wet, what is porous and open to the sky darkens, the darker the more,
    /// and nothing under the roof changes; metal is as it was.
    #[test]
    fn what_is_open_to_the_sky_gets_wet() {
        let cam = eye();
        let of = |env: Value| draw(&yard(env), &cam, Mode::Albedo, 0.0, 1);
        let (dry, wet) = (of(json!({ "preset": "golden" })), of(json!({ "preset": "golden", "wetness": 0.9 })));
        let ratio = |p: Vec3| at(&cam, &wet, p)[0] / at(&cam, &dry, p)[0];
        let (ground, white, metal, sheltered) = (ratio(Vec3::new(0.5, 0.0, 3.0)), ratio(Vec3::new(2.5, 0.2, 1.0)), ratio(Vec3::new(1.0, 0.2, 1.0)), ratio(Vec3::new(-3.0, 0.0, 1.0)));
        // (of the shown values: the light itself falls further)
        assert!(ground < 0.9 && white > ground + 0.05 && white < 0.99, "ground {ground}, white {white}");
        assert!(metal > 0.98 && sheltered == 1.0, "metal {metal}, under the roof {sheltered}");
    }

    /// `wetness` and `rain` of 0 are a scene without them, to the bit.
    #[test]
    fn none_is_as_it_was() {
        let of = |env: Value| draw(&yard(env), &eye(), Mode::Direct, 3.0, 2);
        assert!(of(json!({ "preset": "golden" })) == of(json!({ "preset": "golden", "wetness": 0, "rain": 0.0 })));
    }

    /// Rain wets the ground by itself, unless the scene says how wet it is;
    /// and it shuts the sky: more cloud, less sun, a greyer sky, thicker air.
    #[test]
    fn rain_alone_wets_the_ground_and_shuts_the_sky() {
        let of = |env: Value| yard(env).env;
        let dry = of(json!({ "preset": "golden" }));
        let (few, some, hard) = (of(json!({ "preset": "golden", "rain": 0.05 })), of(json!({ "preset": "golden", "rain": 0.4 })), of(json!({ "preset": "golden", "rain": 1 })));
        assert!(dry.wet == 0.0 && dry.rain == 0.0);
        assert!((few.wet - 0.2).abs() < 1e-6 && (some.wet - 0.7).abs() < 1e-6 && hard.wet == 1.0, "{} {} {}", few.wet, some.wet, hard.wet);
        assert_eq!(of(json!({ "preset": "golden", "rain": 0.4, "wetness": 0.1 })).wet, 0.1);
        let grey = |c: Vec3| c.x.min(c.y).min(c.z) / c.x.max(c.y).max(c.z);
        for (a, b) in [(&dry, &few), (&few, &some), (&some, &hard)] {
            assert!(b.clouds > a.clouds && b.fog > a.fog && b.sun_col.x < a.sun_col.x, "{} {}", a.rain, b.rain);
            assert!(grey(b.sky_hor) > grey(a.sky_hor), "{} {}", a.rain, b.rain);
        }
        assert!(hard.clouds == 1.0 && hard.sun_col.x < 0.06 * dry.sun_col.x);
        // (after rain the sky is as it was)
        let after = of(json!({ "preset": "golden", "wetness": 1 }));
        assert!(after.wet == 1.0 && after.clouds == dry.clouds && after.fog == dry.fog && after.sun_col == dry.sun_col);
    }

    /// The rain of a moment is that moment's whenever it is drawn (a still
    /// view gathers its samples), and it falls from one to the next. It is
    /// drawn as upright streaks, not as dots; and there is none under a roof.
    #[test]
    fn rain_falls_in_streaks_and_not_under_a_roof() {
        let rainy = || yard(json!({ "preset": "golden", "rain": 0.7, "wetness": 0 }));
        // (the same air and sky, but no drops)
        let (sc, mut none) = (rainy(), rainy());
        none.env.rain = 0.0;
        // level, over the ground: the drops alone tell the two apart
        let out = Camera::new(Vec3::new(4.0, 2.0, 9.0), 0.0, 0.15, 60.0);
        let (a, again, later) = (draw(&sc, &out, Mode::Direct, 1.0, 1), draw(&sc, &out, Mode::Direct, 1.0, 1), draw(&sc, &out, Mode::Direct, 1.1, 1));
        assert!(a == again && a != later);
        let clear = draw(&none, &out, Mode::Direct, 1.0, 1);
        let d: Vec<f32> = (0..W * H).map(|i| a[i * 4 + 1] as f32 - clear[i * 4 + 1] as f32).collect();
        let mean = d.iter().sum::<f32>() / d.len() as f32;
        let alike = |dx: usize, dy: usize| {
            let (mut s, mut n) = (0.0, 0.0);
            for y in 0..H - 4 {
                for x in 0..W - 4 {
                    let (p, q) = (d[y * W + x] - mean, d[(y + dy) * W + x + dx] - mean);
                    (s, n) = (s + p * q, n + p * p);
                }
            }
            s / n
        };
        let (down, across) = (alike(0, 3), alike(3, 0));
        println!("three pixels down {down:.2} alike, three across {across:.2}");
        assert!(down > 0.3 && down > across + 0.2, "streaks: {down} down, {across} across");
        // under the roof, looking at the ground under it
        let under = Camera::new(Vec3::new(-4.0, 1.5, 2.0), 0.0, -0.9, 40.0);
        assert!(draw(&sc, &under, Mode::Direct, 1.0, 1) == draw(&none, &under, Mode::Direct, 1.0, 1), "it rains through the roof");
    }

    /// From inside a house the rain is seen through the window as through
    /// the open door beside it; none falls in the room, nor in the mirror.
    #[test]
    fn rain_is_seen_through_a_window() {
        let sc = room(json!({ "preset": "golden", "rain": 0.8, "wetness": 0 }));
        for mode in [Mode::Direct, Mode::PathTrace] {
            // (what changes from one moment to another is the rain; the path
            // tracer's grain is the same in both)
            let (w, h) = (640, 240);
            let falls = |yaw: f32| {
                let mut cam = Camera::new(Vec3::new(0.0, 1.6, 5.0), yaw, 0.0, 36.0);
                let [a, b] = [1.0, 1.1].map(|t| drawn((w, h), &sc, &cam, mode, t, 1));
                cam.setup(w as u32, h as u32);
                let mut n = [(0, 0); 3];
                for i in 0..w * h {
                    let d = cam.ray((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
                    let p = d * (5.0 / d.z.abs().max(1e-6));
                    let (x, y) = (p.x, 1.6 + p.y);
                    // (the doorway, the window, the wall between them)
                    let at = match x {
                        _ if !(0.7..2.5).contains(&y) => continue,
                        -2.9..=-1.1 => 0,
                        1.1..=2.9 => 1,
                        -0.8..=0.8 => 2,
                        _ => continue,
                    };
                    let changed = (0..3).any(|c| a[i * 4 + c].abs_diff(b[i * 4 + c]) > 1);
                    n[at] = (n[at].0 + changed as usize, n[at].1 + 1);
                }
                n.map(|(k, of)| k as f32 / of as f32)
            };
            let [door, window, inside] = falls(0.0);
            println!("{mode:?}: rain in {:.1}% of the doorway, {:.1}% of the window, {:.1}% of the room", door * 100.0, window * 100.0, inside * 100.0);
            assert!(door > 0.02 && window > 0.5 * door && window < 1.6 * door, "{mode:?}: {door} of the doorway, {window} of the window");
            if mode == Mode::Direct {
                assert_eq!(inside, 0.0);
                assert_eq!(falls(std::f32::consts::PI), [0.0; 3], "rain in the mirror");
            }
        }
    }

    /// The rain goes on over the end of a round of its clock as at any other
    /// time, and moves at every frame of a view that has run for a week.
    #[test]
    fn the_rains_clock_has_no_seam() {
        assert_eq!(Clock::at(12.3f32 as f64), Clock { t: 12.3, round: 0 });
        let sc = yard(json!({ "preset": "golden", "rain": 1, "wetness": 1 }));
        let cam = Camera::new(Vec3::new(3.0, 1.0, 6.0), 0.0, -0.35, 50.0);
        let mut r = Renderer::new();
        let s = Settings { device: Device::Cpu, ..Settings::default() };
        let mut shot = |t: f64| r.render(&sc, &cam, &s, W, H, 1, &View::default(), &Waves { rain: Clock::at(t), ..Waves::default() }).rgba();
        let differ = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(a, b)| a != b).count();
        let mut step = |t: f64, by: f64| differ(&shot(t - by * 0.5), &shot(t + by * 0.5));
        for round in [1.0, 2.0, 200.0] {
            let (seam, before) = (step(super::ROUND * round, 1e-3), step(super::ROUND * round - 77.0, 1e-3));
            let frame = step(super::ROUND * round - 77.0, 1.0 / 60.0);
            println!("round {round}: {seam} of {} values change in a millisecond over its end, {before} at another time, {frame} in a frame", W * H * 4);
            assert!(seam < before * 3 / 2 && seam * 3 < frame * 2, "{seam} {before} {frame}");
        }
        for k in 0..6 {
            assert!(step(7.0 * 86400.0 + 3.0 + k as f64 / 60.0, 1.0 / 60.0) > 500, "it stands still after a week");
        }
    }

    /// The stars go behind the rain's clouds as the rest of the sky does.
    #[test]
    fn no_rain_falls_from_a_starry_sky() {
        let up = Camera::new(Vec3::new(3.0, 2.0, 7.0), 0.0, 0.9, 60.0);
        let bright = |rain: f32| draw(&compiled(json!({ "environment": { "sky": "stars", "rain": rain }, "objects": [{ "type": "plane" }] })), &up, Mode::Direct, 1.0, 1).chunks(4).filter(|p| p[..3].iter().any(|c| *c > 60)).count();
        let (clear, few, shut) = (bright(0.0), bright(0.05), bright(0.7));
        println!("{clear} bright pixels in a clear sky, {few} in a few drops, {shut} in rain");
        assert!(clear > 20 && few > clear / 2 && shut == 0, "{clear} {few} {shut}");
    }

    /// What is solid keeps rain off, glass and what casts no shadow too;
    /// terrain, water and an emitter's marker do not.
    #[test]
    fn a_glass_roof_is_a_roof() {
        let sc = compiled(json!({ "environment": { "preset": "golden", "rain": 0.7 }, "objects": [
            { "type": "box", "size": [60, 1, 60], "position": [0, -0.5, 0], "material": { "color": [0.2, 0.15, 0.1], "roughness": 0.9 } },
            { "type": "box", "size": [12, 0.1, 12], "position": [0, 3, 0], "material": { "color": [1, 1, 1], "transmission": 1, "ior": 1.5, "roughness": 0 } },
            { "type": "sphere", "radius": 0.5, "position": [0, 9, 0], "shadow": false },
            { "type": "terrain", "size": 20, "resolution": 16, "position": [100, 0, 0] },
            { "type": "emitter", "position": [0, 12, 0] },
            { "type": "water", "level": -5 }
        ] }));
        let of = |name: &str| sc.objects.iter().enumerate().filter(|(_, o)| o.kind_name() == name).map(|(i, _)| sc.shelters(i)).collect::<Vec<_>>();
        assert_eq!((of("box"), of("sphere"), of("terrain")), (vec![true, true], vec![true], vec![false]));
        assert!(sc.objects.iter().enumerate().all(|(i, o)| !(o.ghost && sc.shelters(i))));
        assert_eq!(sc.water_mat.map(|m| sc.objects.iter().enumerate().any(|(i, o)| o.material == m && sc.shelters(i))), Some(false));
        let cam = Camera::new(Vec3::new(0.0, 1.5, 2.0), 0.0, -0.9, 40.0);
        let a = draw(&sc, &cam, Mode::Direct, 1.0, 1);
        let mut sc = sc;
        (sc.env.rain, sc.env.wet) = (0.0, 0.0);
        assert!(a == draw(&sc, &cam, Mode::Direct, 1.0, 1), "it rains through a glass roof");
    }

    /// A file that says it wrongly is told so; `null` says nothing.
    #[test]
    fn weather_of_the_wrong_kind_is_refused() {
        for (key, v) in [("rain", json!("hard")), ("rain", json!([1])), ("wetness", json!({ "a": 1 })), ("wetness", json!(true))] {
            let doc = json!({ "environment": { key: v.clone() }, "objects": [{ "type": "plane" }] });
            let e = Scene::from_value(&doc, &mut TerrainCache::default()).err();
            println!("{key} {v}: {e:?}");
            assert!(e.is_some(), "{key} {v} was taken");
        }
        let env = yard(json!({ "preset": "golden", "rain": null, "wetness": null })).env;
        assert_eq!((env.rain, env.wet), (0.0, 0.0));
    }

    /// A moving view gathered over frames (temporal.rs) is nearer the truth
    /// in the rain too than a frame stretched, and the streaks of a while
    /// ago are gone from it. (Those of the moment are faint in it: a frame
    /// is little beside the ones before, and they are elsewhere in each.)
    #[test]
    fn gathered_rain_leaves_no_trail() {
        let sc = yard(json!({ "preset": "golden", "rain": 0.8, "wetness": 0 }));
        let mut none = yard(json!({ "preset": "golden", "rain": 0.8, "wetness": 0 }));
        none.env.rain = 0.0;
        let s = Settings { device: Device::Cpu, ..Settings::default() };
        let (cw, ch) = (W * 5 / 8, H * 5 / 8);
        for moves in [0.0, 0.02] {
            let cam = |f: i32| Camera::new(Vec3::new(4.0 + f as f32 * moves, 2.0, 9.0), 0.0, 0.1, 60.0);
            let waves = |f: i32| Waves { rain: Clock::at(1.0 + f as f64 / 60.0), ..Waves::default() };
            let (mut live, mut lone, mut still) = (Renderer::new(), Renderer::new(), Renderer::new());
            for f in 0..24 {
                live.view_kind(true, cw, ch);
                live.gather = Some((W, H));
                live.render(&sc, &cam(f), &s, cw, ch, 1, &View::default(), &waves(f));
            }
            lone.render(&sc, &cam(23), &s, cw, ch, 1, &View::default(), &waves(23));
            let mut truth = |sc: &Scene, f: i32, id: u64| still.render(sc, &cam(23), &Settings { spp: 32, ..s }, W, H, id, &View::default(), &waves(f)).rgba();
            let (base, now) = (truth(&none, 23, 900), truth(&sc, 23, 1));
            let (many, small) = (live.picture().unwrap().rgba(), lone.frame.as_ref().unwrap().rgba());
            let one: Vec<u8> = (0..W * H * 4).map(|k| small[((k / 4 / W) * ch / H * cw + (k / 4 % W) * cw / W) * 4 + k % 4]).collect();
            let far = |a: &[u8]| (a.iter().zip(&now).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum::<f64>() / a.len() as f64).sqrt();
            // (against the pixels to both sides: the streaks, not the haze
            // the far ones add up to)
            let streaks = |a: &[u8]| {
                let d = |i: usize| a[i * 4 + 1] as f64 - base[i * 4 + 1] as f64;
                (0..W * H).map(|i| if (3..W - 3).contains(&(i % W)) { d(i) - (d(i - 3) + d(i - 2) + d(i + 2) + d(i + 3)) * 0.25 } else { 0.0 }).collect::<Vec<_>>()
            };
            let (seen, clear) = (streaks(&many), streaks(&now));
            // of the plainest streaks of a moment (where there is none now,
            // of those a while ago): how much of their strength is there
            let part = |of: &[f64], gone: bool| {
                let mut at: Vec<usize> = (0..W * H).filter(|&i| !gone || clear[i].abs() < 0.7).collect();
                at.sort_by(|&a, &b| of[b].total_cmp(&of[a]));
                at.truncate(150);
                let rest = |i: usize| if gone { seen[i] - clear[i] } else { seen[i] };
                at.iter().map(|&i| rest(i)).sum::<f64>() / at.iter().map(|&i| of[i]).sum::<f64>()
            };
            let shown = part(&clear, false);
            let left = [1, 2, 4, 8].map(|ago| part(&streaks(&truth(&sc, 23 - ago, 100 + ago as u64)), true));
            println!("the view moving {moves} m a frame: {:.2} from the truth, a frame alone {:.2}; {shown:.2} of the streaks shows, and {left:.2?} of those 1, 2, 4 and 8 frames ago", far(&many), far(&one));
            assert!(far(&many) < 0.7 * far(&one) && shown > 0.2 && left[3] < 0.5 * shown, "{shown} {left:?}");
        }
    }

    /// What a click finds stands as it does dry: something set down on wet
    /// ground stands straight.
    #[test]
    fn wet_ground_is_picked_as_level() {
        let sc = yard(json!({ "preset": "golden", "rain": 1 }));
        let cam = eye();
        for x in 0..40 {
            let d = Vec3::new(x as f32 * 0.02, -0.5, -1.0).normalize();
            let pick = crate::render::pick_ray(&sc, &cam, &Settings::default(), cam.pos, d).unwrap();
            assert!(pick.object != 0 || pick.normal == Vec3::new(0.0, 1.0, 0.0), "{pick:?}");
        }
    }

    /// Rings are no walls, only as many as it rains,
    /// and none where a pixel is wider than they are.
    #[test]
    fn rings_come_and_go() {
        let all = M8::from_bits(255);
        let steep = |rain: f32, foot: f32| {
            let mut sum = 0.0;
            for k in 0..4000 {
                let x = F8::from_array(std::array::from_fn(|l| (k * 8 + l) as f32 * 0.0137));
                let (sx, sz, lost) = super::rings(Clock::at(k as f64 * 0.01), rain, x, x * 0.37, F8::splat(foot), all);
                let s = (sx * sx + sz * sz).sqrt().to_array();
                assert!(s.iter().all(|v| v.is_finite() && *v < 4.0), "{s:?}");
                assert!(lost.to_array().iter().all(|v| (0.0..=1.0).contains(v)));
                sum += s.iter().sum::<f32>();
            }
            sum / 32000.0
        };
        let (light, hard) = (steep(0.1, 0.001), steep(1.0, 0.001));
        assert!(light > 0.0 && hard > 2.0 * light, "{light} {hard}");
        assert_eq!(steep(1.0, 0.05), 0.0);
    }

    /// Whatever a file says, however late and far away: a picture, soon.
    #[test]
    fn any_weather_is_drawn() {
        for (rain, wetness) in [(1e30, 1e30), (-5.0, -1e30), (1.0, 1e-30), (1e-30, 1.0)] {
            let sc = yard(json!({ "preset": "golden", "rain": rain, "wetness": wetness }));
            let env = &sc.env;
            assert!((0.0..=1.0).contains(&env.rain) && (0.0..=1.0).contains(&env.wet) && env.fog.is_finite() && (0.0..=1.0).contains(&env.clouds));
            for (time, pos) in [(0.0, Vec3::new(0.0, 2.0, 7.0)), (1e9, Vec3::new(1e7, 2.0, -1e7)), (-1e9, Vec3::new(0.0, 1e7, 0.0)), (f32::MAX, Vec3::splat(1e30))] {
                for pitch in [0.0, -std::f32::consts::FRAC_PI_2] {
                    draw(&sc, &Camera::new(pos, 0.0, pitch, 60.0), Mode::Direct, time, 1);
                }
            }
        }
    }

    /// Rain with no light is as black as anything without any.
    #[test]
    fn rain_in_the_dark_is_black() {
        let sc = compiled(json!({ "environment": { "preset": "golden", "sky": "off", "sun_level": 0, "ambient_level": 0, "rain": 0.8 }, "objects": [{ "type": "plane" }] }));
        let cam = Camera::new(Vec3::new(4.0, 1.0, 7.0), 0.0, -0.4, 40.0);
        assert!(draw(&sc, &cam, Mode::Direct, 2.0, 1).chunks(4).all(|p| p[..3] == [0, 0, 0]));
    }

    /// The GPU's weather is the CPU's: a yard with a roof and a lamp, a
    /// shore, by day and by night, in one sample and gathered.
    #[test]
    fn the_gpu_draws_the_same_weather() {
        let g = match Gpu::headless() {
            Ok(g) => g,
            Err(e) => return eprintln!("no GPU ({e}): the GPU's weather is not compared"),
        };
        let mut gpu = Renderer::new();
        gpu.gpu = Some(g);
        let mut cpu = Renderer::new();
        let shore = |env: Value| {
            compiled(json!({ "environment": env, "objects": [{ "type": "terrain", "size": 60, "resolution": 64, "height": 3, "base": 2.0 }, { "type": "water", "level": 3.1, "waves": 0.4 }] }))
        };
        let steep = compiled(json!({ "environment": { "preset": "golden", "rain": 0.7 }, "objects": [{ "type": "terrain", "size": 40, "resolution": 64, "height": 14, "base": 0.0 }] }));
        let cases = [
            ("a yard", yard(json!({ "preset": "golden", "rain": 0.7 })), eye()),
            ("a yard after rain", yard(json!({ "preset": "golden", "wetness": 1 })), eye()),
            ("a yard at night", yard(json!({ "preset": "golden", "time_of_day": 23, "rain": 0.4 })), eye()),
            ("a room with a window", room(json!({ "preset": "golden", "rain": 0.8 })), Camera::new(Vec3::new(0.0, 1.6, 5.0), 0.0, 0.0, 70.0)),
            ("a porch", yard(json!({ "preset": "golden", "rain": 1 })), Camera::new(Vec3::new(-4.0, 1.5, 3.5), 0.0, 0.0, 60.0)),
            ("under stars", yard(json!({ "sky": "stars", "rain": 0.3 })), Camera::new(Vec3::new(4.0, 2.0, 9.0), 0.0, 0.4, 60.0)),
            ("steep ground", steep, Camera::new(Vec3::new(0.0, 9.0, 24.0), 0.0, -0.4, 60.0)),
            ("a shore", shore(json!({ "preset": "golden", "rain": 0.6 })), Camera::new(Vec3::new(0.0, 5.0, 12.0), 0.0, -0.5, 55.0)),
        ];
        for (id, (name, sc, cam)) in cases.iter().enumerate() {
            for frames in [1, 4] {
                let image = |r: &mut Renderer, device: Device| {
                    let s = Settings { device, ..Settings::default() };
                    for _ in 0..frames {
                        r.render(sc, cam, &s, W, H, (id * 10 + frames) as u64, &View::default(), &Waves { rain: Clock::at(7.3), ..Waves::default() });
                    }
                    r.frame.as_ref().unwrap().rgba()
                };
                let (a, b) = (image(&mut cpu, Device::Cpu), image(&mut gpu, Device::Gpu));
                assert!(gpu.stats.gpu_share > 0.99, "{name}: the GPU drew {:.0}% of the rows", gpu.stats.gpu_share * 100.0);
                let differ = (0..W * H).filter(|&i| (0..3).any(|c| (a[i * 4 + c] as i32 - b[i * 4 + c] as i32).abs() > 25)).count();
                println!("{name}, {frames} frames: {differ} of {} pixels differ visibly", W * H);
                assert!(differ * 200 <= W * H, "{name}: {differ} of {} pixels differ visibly between CPU and GPU", W * H);
            }
        }
    }
}

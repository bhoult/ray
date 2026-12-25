//! Sky and fog (after fraktal256's atm_sky): the horizon-to-zenith gradient,
//! haze below the horizon, a layer of clouds lit by the sun, the sun's glow
//! and disk; or a night sky of stars; or none.

use super::Ctx;
use super::shade::{lowbias, unit};
use crate::math::Vec3;
use crate::noise::{noised8, perlin3};
use crate::scene::Sky;
use crate::simd::{F8, I8, M8, V8};

const CLOUD_SEED: i32 = 0x5bd1_e995;
/// Cycles of the clouds' broadest noise in a unit of their plane.
const CLOUD_SCALE: f32 = 1.5;

/// The night sky: its glow at the zenith and the horizon, the band where the
/// stars crowd (the plane it lies in, by its normal) and the band's glow.
const NIGHT_ZEN: Vec3 = Vec3::new(0.0012, 0.0016, 0.0040);
const NIGHT_HOR: Vec3 = Vec3::new(0.0035, 0.0042, 0.0075);
const BAND: Vec3 = Vec3::new(0.36, 0.62, 0.70);
const BAND_COL: Vec3 = Vec3::new(0.0200, 0.0235, 0.0370);
/// The band's middle, where the most stars are.
const BAND_WARM: Vec3 = Vec3::new(0.0480, 0.0390, 0.0350);
/// Cells per unit of direction: at most one star in each (coarse enough that
/// a star's glow never reaches the edge of its cell).
const STAR_GRID: f32 = 45.0;
/// The same of the faintest stars.
const DUST_GRID: f32 = 110.0;

/// The clouds' thickness at (x, y) on their plane, about -0.6 to 0.6: value
/// noise in `n` octaves (whole ones and a part), each turned against the last.
/// Where it cannot come over `bare` any more the rest is left out (it is
/// under it then, by how much is not told).
fn cloud_field(x: F8, y: F8, n: F8, bare: f32) -> F8 {
    let seed = I8::splat(CLOUD_SEED);
    let mut sum = F8::zero();
    let mut amp = 0.5;
    let (mut x, mut y) = (x, y);
    for i in 0..6 {
        let w = (n - i as f32).clamp(0.0, 1.0);
        if !w.gt(F8::zero()).any() {
            break;
        }
        sum += (noised8(x, y, seed).0 - 0.5) * (w * amp);
        (x, y) = (x * 1.68 + y * 1.26 + 3.7, y * 1.68 - x * 1.26 + 1.9);
        amp *= 0.52;
        // (the octaves left add at most half of amp * (1 + 0.52 + ...))
        if !(sum + amp * 1.042).gt(F8::splat(bare)).any() {
            break;
        }
    }
    sum
}

/// The day sky's cloud layer along `d`: where on its plane that is, the
/// octaves of noise a pixel shows there, how thick it is, its edge (0 to 1),
/// and how much it hides.
struct Cover {
    x: F8,
    y: F8,
    n: F8,
    dens: F8,
    edge: F8,
    hides: F8,
}

/// The least of the noise that is cloud.
fn cloud_bare(env: &crate::scene::Env) -> f32 {
    0.18 - env.clouds * 0.68
}

fn cloud_cover(env: &crate::scene::Env, cone: f32, d: V8) -> Cover {
    let k = F8::one() / (d.y.max(F8::zero()) + 0.16);
    let (x, y) = (d.x * k * CLOUD_SCALE, d.z * k * CLOUD_SCALE);
    let foot = k * k * (cone.max(1e-5) * CLOUD_SCALE);
    let n = (foot.log2() * -0.93 - 1.1).clamp(2.0, 6.0);
    // pushed about by a slow noise: puffs and tears, no lattice
    let (_, wx, wy) = noised8(x * 0.55 + 7.3, y * 0.55 + 2.1, I8::splat(CLOUD_SEED));
    let (x, y) = (x + wx * 0.22, y + wy * 0.22);
    let bare = cloud_bare(env);
    let dens = cloud_field(x, y, n, bare) - bare;
    let a = (dens * 5.0).clamp(0.0, 1.0);
    let hides = (a * a * (F8::splat(3.0) - a * 2.0) * 0.94 * (d.y * 9.0).clamp(0.0, 1.0)).and(d.y.gt(F8::zero()));
    Cover { x, y, n, dens, edge: a, hides }
}

/// The cloud layer's colour, and how much it hides. Lit through what lies
/// toward the light (a second look at the noise, a step that way), brighter
/// near the sun and at the edges there; its finest octaves fade as they shrink below a couple of pixels,
/// so the far ones by the horizon do not crawl. `hor`: the horizon's colour.
fn flat_clouds(env: &crate::scene::Env, cone: f32, d: V8, hor: V8) -> (V8, F8) {
    let Cover { x, y, n, dens, edge: a, hides } = cloud_cover(env, cone, d);
    if !hides.gt(F8::zero()).any() {
        return (V8::zero(), F8::zero());
    }
    let bare = cloud_bare(env);
    // how thick it is on the way to the light
    let l = env.sun_dir;
    let step = 0.16 / (l.x * l.x + l.z * l.z).sqrt().max(0.35);
    let d1 = cloud_field(x + l.x * step, y + l.z * step, n.min(F8::splat(4.0)), bare) - bare;
    let shade = ((d1.max(F8::zero()) * 3.5 + dens * 1.8) * -1.0).exp2();
    let c = d.dot3(l).max(F8::zero());
    let c4 = (c * c) * (c * c);
    let c16 = (c4 * c4) * (c4 * c4);
    let body = V8::lerp(hor, V8::splat(env.sky_zen), F8::splat(0.3)) * 0.7 + hor * (shade * 0.8);
    let sun = V8::splat(env.sun_col) * (shade * (c4 * 0.45 + 0.11 + c16 * (F8::one() - a) * 0.9));
    (body + sun, hides)
}

/// The sky along unit directions `d`. Lanes in `disk` include the sun's disk
/// (the path tracer leaves it out where it samples the sun directly).
pub fn sky(ctx: &Ctx, d: V8, disk: M8) -> V8 {
    let env = &ctx.env;
    match env.sky {
        Sky::Off => return V8::zero(),
        // (behind the rain's clouds: the night's glow alone)
        Sky::Stars if env.rain > 0.0 => return V8::lerp(stars(ctx, d), V8::splat(NIGHT_HOR), F8::splat(env.shut())),
        Sky::Stars => return stars(ctx, d),
        Sky::Day => {}
    }
    // with the sun low, the horizon keeps its colour on the sun's side and
    // goes over toward the zenith's on the other
    let low = (1.0 - env.glow_dir.y.abs() * 3.0).clamp(0.0, 1.0);
    let away = d.dot3(env.glow_dir).neg_mul_add(F8::splat(0.5), F8::splat(0.5));
    let hor = V8::lerp(V8::splat(env.sky_hor), V8::splat(env.sky_hor + (env.sky_zen - env.sky_hor) * 0.6), away * (low * 0.45));
    let g = d.y.max(F8::zero()).sqrt();
    let col = V8::lerp(hor, V8::splat(env.sky_zen), g);
    let haze = (d.y * -8.0).clamp(0.0, 1.0);
    let mut col = V8::lerp(col, V8::splat(env.fog_col), haze);

    // clouds, where the ray climbs; alpha also hides the sun
    let mut alpha = F8::zero();
    if ctx.s.clouds && env.clouds > 0.0 && d.y.gt(F8::zero()).any() {
        let (cloud, a) = flat_clouds(env, ctx.cone, d, hor);
        alpha = a;
        col = V8::lerp(col, cloud, alpha);
    }

    // the sun's glow and disk (where the sun is, also after it set, while
    // the glow lingers)
    let s = d.dot3(env.glow_dir).max(F8::zero());
    let sq = |v: F8| v * v;
    let s8 = sq(sq(sq(s)));
    let s64 = sq(sq(sq(s8)));
    let s256 = sq(sq(s64));
    let glow = (s8 * 0.25 + s64 * 0.55 + s256 * 0.8) * (F8::one() - alpha * 0.55);
    let above = d.y.gt(F8::splat(-0.01));
    let s1024 = sq(sq(s256));
    let s4096 = sq(sq(s1024));
    let glow = glow + ((s1024 * 4.0 + s4096 * 24.0) * (F8::one() - alpha)).and(disk & above);
    let mut col = col + V8::splat(env.glow_col) * glow;
    if env.moon > 0.0 {
        col += moon(env, d, disk & above, alpha);
    }
    if env.night > 0.0 {
        let shows = (F8::one() - alpha) * env.night * (d.y * 20.0 + 0.2).clamp(0.0, 1.0);
        if shows.gt(F8::zero()).any() {
            col += stars(ctx, d) * shows;
        }
    }
    col
}

/// The moon's angular radius (0.8 degrees: three times the real one, so it
/// reads at a normal field of view), as 1 - cos.
const MOON_R: f32 = 9.75e-5;

/// The moon: a disk with darker seas and a soft edge, and a faint halo.
fn moon(env: &crate::scene::Env, d: V8, disk: M8, alpha: F8) -> V8 {
    let m = d.dot3(env.moon_dir);
    let off = F8::one() - m;
    let inside = ((F8::one() - off * (1.0 / MOON_R)) * 6.0).clamp(0.0, 1.0);
    let mut out = V8::zero();
    if inside.and(disk).gt(F8::zero()).any() {
        let seed = I8::splat(0x2c1b_3c6d);
        let (n, _, _) = noised8((d.x - env.moon_dir.x) * 900.0, (d.y - env.moon_dir.y) * 900.0 + (d.z - env.moon_dir.z) * 900.0, seed);
        let face = F8::splat(1.0) - n * 0.3;
        out = V8::new(F8::splat(4.0), F8::splat(3.9), F8::splat(3.6)) * (face * inside).and(disk);
    }
    let h = m.max(F8::zero());
    let h4 = (h * h) * (h * h);
    let h16 = h4 * h4 * (h4 * h4);
    let halo = h16 * h16 * 0.02;
    (out + V8::new(halo * 0.8, halo * 0.9, halo)) * ((F8::one() - alpha) * env.moon)
}

/// The second layer of stars sees the sky turned by this (orthonormal rows),
/// so that the two grids' cells never line up into rows of stars.
const TURN: [Vec3; 3] = [Vec3::new(0.36, 0.48, -0.80), Vec3::new(-0.80, 0.60, 0.0), Vec3::new(0.48, 0.64, 0.60)];

/// The night sky: its glow, the band (clouds of far stars and the dust
/// before them), two layers of stars on grids of different sizes, one turned
/// against the other, and one of faint ones.
fn stars(ctx: &Ctx, d: V8) -> V8 {
    let up = d.y.max(F8::zero()).sqrt();
    let b = d.dot3(BAND);
    let b2 = b * b;
    let band = (b2 * -40.0).exp2();
    let mut col = V8::lerp(V8::splat(NIGHT_HOR), V8::splat(NIGHT_ZEN), up);
    let near = band.gt(F8::splat(0.02));
    if near.any() {
        let seed = I8::splat(0x3c6e_f372);
        let (n1, n2, n3) = (perlin3(d * 3.1, seed), perlin3(d * 7.3, seed), perlin3(d * 17.0, seed));
        let puff = n1 * 0.5 + n2 * 0.35 + n3 * 0.2;
        // the dust: along the band's middle, torn by the same noise
        let off = b + n1 * 0.07 + n3 * 0.02;
        let dust = (off * off * -700.0).exp2() * (n2 * 1.2 + 0.75).clamp(0.0, 1.0);
        let core = (b2 * -150.0).exp2();
        let glow = (band * 0.7 + core * 1.3 + puff * (band + core) * 1.3).max(F8::zero()) * (F8::one() - dust * 0.75) * (band * 10.0 - 0.2).clamp(0.0, 1.0);
        col += V8::lerp(V8::splat(BAND_COL), V8::splat(BAND_WARM), core * (F8::one() - dust)) * glow.and(near);
    }
    let turned = V8::new(d.dot3(TURN[0]), d.dot3(TURN[1]), d.dot3(TURN[2]));
    col + star_layer(ctx.cone, d, STAR_GRID, 0, band, None) + star_layer(ctx.cone, turned, STAR_GRID * 0.83, 0x5f35_6495, band, None) + star_dust(ctx.cone, d, band)
}

/// The faintest stars: a finer grid, crowded along the band, gone where a
/// pixel is too wide for its cells. (They do not twinkle: `twinkle` is what
/// changes of the two brighter layers.)
fn star_dust(cone: f32, d: V8, band: F8) -> V8 {
    let cone = cone.max(1e-5);
    let show = (3.0 - cone * (DUST_GRID * 10.0)).clamp(0.0, 1.0);
    if show <= 0.0 {
        return V8::zero();
    }
    let q = d * DUST_GRID;
    let (fx, fy, fz) = (q.x.floor(), q.y.floor(), q.z.floor());
    let h = lowbias(
        fx.to_i8().mul_lo(I8::splat(0x8DA6_B343u32 as i32))
            ^ fy.to_i8().mul_lo(I8::splat(0xD816_3841u32 as i32))
            ^ fz.to_i8().mul_lo(I8::splat(0xCB1A_B31Fu32 as i32))
            ^ I8::splat(0x2545_f491),
    );
    let present = unit(h).lt(band.mul_add(F8::splat(0.45), F8::splat(0.2)));
    if present.none() {
        return V8::zero();
    }
    let h2 = lowbias(h ^ I8::splat(1));
    let at = |f: F8, h: I8| unit(h).mul_add(F8::splat(0.3), f + 0.35);
    let sd = V8::new(at(fx, h2), at(fy, lowbias(h ^ I8::splat(2))), at(fz, lowbias(h ^ I8::splat(3)))).normalize();
    let qs = sd * DUST_GRID;
    let inner = |q: F8, f: F8| {
        let r = q - f;
        r.ge(F8::splat(0.3)) & r.le(F8::splat(0.7))
    };
    let present = present & inner(qs.x, fx) & inner(qs.y, fy) & inner(qs.z, fz);
    let u = unit(lowbias(h ^ I8::splat(4)));
    let glow = ((d - sd).length_sq() * (-core::f32::consts::LOG2_E / (cone * cone * 0.3))).exp2();
    let tint = V8::lerp(V8::splat(Vec3::new(1.0, 0.88, 0.76)), V8::splat(Vec3::new(0.80, 0.90, 1.0)), unit(h2));
    tint * (glow * ((u * u).mul_add(F8::splat(0.16), F8::splat(0.03)) * show)).and(present)
}

/// How much brighter or dimmer than in the traced image the stars along `d`
/// are at time `t` (seconds): each star swells and fades a little at its
/// own pace. The post pass adds this to the sky it shows, so the traced image
/// can keep accumulating while they twinkle. `clouds`: the day sky has its
/// clouds, which hide stars and their twinkling alike.
pub fn twinkle(env: &crate::scene::Env, clouds: bool, cone: f32, d: V8, t: f32) -> V8 {
    let weight = match env.sky {
        Sky::Stars => F8::one(),
        Sky::Day if env.night > 0.0 => (d.y * 20.0 + 0.2).clamp(0.0, 1.0) * env.night,
        _ => return V8::zero(),
    };
    let b = d.dot3(BAND);
    let band = (b * b * -40.0).exp2();
    let turned = V8::new(d.dot3(TURN[0]), d.dot3(TURN[1]), d.dot3(TURN[2]));
    let change = (star_layer(cone, d, STAR_GRID, 0, band, Some(t)) + star_layer(cone, turned, STAR_GRID * 0.83, 0x5f35_6495, band, Some(t))) * weight;
    // (the clouds are looked up only where a star is)
    if clouds && env.sky == Sky::Day && env.clouds > 0.0 && change.abs().max_comp().gt(F8::zero()).any() {
        return change * (F8::one() - cloud_cover(env, cone, d).hides);
    }
    change
}

/// One layer of stars: a cell of a grid over directions holds one star or
/// none (more along the band), placed well inside the cell's patch of sky.
/// Each is a round glow about a pixel and a half across (a smaller one would
/// show as a square pixel, and flicker), the bright ones a little bigger;
/// most are faint.
/// With `twinkle` (a time), only the change twinkling makes then.
fn star_layer(cone: f32, d: V8, grid: f32, seed: i32, band: F8, twinkle: Option<f32>) -> V8 {
    let q = d * grid;
    let (fx, fy, fz) = (q.x.floor(), q.y.floor(), q.z.floor());
    let h = lowbias(
        fx.to_i8().mul_lo(I8::splat(0x8DA6_B343u32 as i32))
            ^ fy.to_i8().mul_lo(I8::splat(0xD816_3841u32 as i32))
            ^ fz.to_i8().mul_lo(I8::splat(0xCB1A_B31Fu32 as i32))
            ^ I8::splat(seed),
    );
    let (h2, h3, h4) = (lowbias(h ^ I8::splat(1)), lowbias(h ^ I8::splat(2)), lowbias(h ^ I8::splat(3)));
    let h5 = lowbias(h ^ I8::splat(4));
    let at = |f: F8, h: I8| unit(h).mul_add(F8::splat(0.3), f + 0.35);
    let sd = V8::new(at(fx, h2), at(fy, h3), at(fz, h4)).normalize();
    let qs = sd * grid;
    let inner = |q: F8, f: F8| {
        let r = q - f;
        r.ge(F8::splat(0.3)) & r.le(F8::splat(0.7))
    };
    let present = unit(h).lt(band.mul_add(F8::splat(0.3), F8::splat(0.25))) & inner(qs.x, fx) & inner(qs.y, fy) & inner(qs.z, fz);
    let u = unit(h5);
    let u2 = u * u;
    let u4 = u2 * u2;
    let bright = (u4 * u4).mul_add(F8::splat(6.0), u2.mul_add(F8::splat(0.15), F8::splat(0.02)));
    let sigma = u4.mul_add(F8::splat(0.6), F8::splat(0.62)) * cone.max(1e-5);
    let glow = ((d - sd).length_sq() / (sigma * sigma) * -core::f32::consts::LOG2_E).exp2();
    let tint = V8::lerp(V8::new(F8::one(), F8::splat(0.92), F8::splat(0.82)), V8::new(F8::splat(0.85), F8::splat(0.92), F8::one()), unit(h2));
    let amount = match twinkle {
        // up to 45% either way, at 0.25 to 1 swell a second
        Some(t) => (unit(lowbias(h ^ I8::splat(5))).mul_add(F8::splat(4.7), F8::splat(1.6)) * t + unit(lowbias(h ^ I8::splat(6))) * core::f32::consts::TAU).sin() * 0.45,
        None => F8::one(),
    };
    tint * (glow * bright * amount).and(present)
}

/// Fog over a segment of `dist` metres along `dir`: the transmittance and the
/// in-scattered light (the fog colour plus a sun-coloured lobe).
pub fn fog(ctx: &Ctx, dist: F8, dir: V8) -> (F8, V8) {
    let env = &ctx.env;
    let density = env.fog * ctx.s.fog_strength.max(0.0);
    if !ctx.s.fog || density <= 0.0 {
        return (F8::one(), V8::zero());
    }
    let trans = (dist * -density).exp2();
    let lobe = dir.dot3(env.sun_dir).max(F8::zero());
    let lobe = lobe * lobe;
    let lobe = lobe * lobe;
    let lobe = lobe * lobe * 0.4;
    let haze = V8::splat(env.fog_col) + V8::splat(env.sun_col) * lobe;
    (trans, haze * (F8::one() - trans))
}

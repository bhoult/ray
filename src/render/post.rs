//! Post-processing (from fraktal256's bloom and composite): a thresholded
//! bloom from 1/4 of the resolution down to 1/64 (separable 9-tap blurs, each
//! level added to the finer one above it, so that a lamp's glow is bright
//! close by and thins out over a good part of the picture), then the
//! composite: edge anti-aliasing on the HDR image, the bloom stretched
//! bilinearly, exposure and vignette, ACES, gamma and dither into the 8-bit
//! output. The frame's padded size (width a multiple of 64, height of 16) is
//! what the bloom's first downsample needs.

use super::Frame;
use crate::pool::Shared;
use crate::settings::Settings;
use crate::simd::{F8, I8, V8};
use rayon::prelude::*;

/// Floats on both sides of every bloom row (the blurs and the upsamples
/// read past the row ends: they see the row's last value, `Level::edges`).
const PAD: usize = 8;
/// 9-tap gaussian, centre first.
const G: [f32; 5] = [0.2270, 0.1945, 0.1216, 0.0540, 0.0162];
/// The bloom levels' shares of the light that glows, finest first (times
/// the settings' bloom_strength): together as much as the two there were
/// (0.10 and 0.16, at a quarter and an eighth), spread wider.
const BLOOM_WEIGHT: [f32; 5] = [0.085, 0.065, 0.050, 0.035, 0.025];
/// How soon bright light pales to white, by how far past 1 it is
/// (`highlight_hue`): half way at 1 + 1 / PALE.
const PALE: f32 = 0.2;
const VIGNETTE: f32 = 0.55;
/// How far `warmth` 1 moves the red and the blue, in stops (the red up by
/// this, the blue down by it).
const WARMTH: f32 = 0.4;
const AA_THRESHOLD: f32 = 0.18;
/// fraktal256's base exposure.
const EXPOSURE: f32 = 0.5;

/// One bloom level: three colour planes (r, g, b) of `w` x `h` values with
/// `PAD` floats and more around every row (rows are worked on in eights).
struct Level {
    w: usize,
    h: usize,
    stride: usize,
    c: [Vec<f32>; 3],
    tmp: [Vec<f32>; 3],
}

impl Level {
    fn new(w: usize, h: usize) -> Level {
        let (w, h) = (w.max(1), h.max(1));
        let stride = w.next_multiple_of(8) + 2 * PAD;
        let plane = || vec![0.0f32; stride * h];
        Level { w, h, stride, c: [plane(), plane(), plane()], tmp: [plane(), plane(), plane()] }
    }

    /// Every row's ends carried on past them (black there took half the
    /// glow off along the picture's sides).
    fn edges(&mut self) {
        let (w, stride) = (self.w, self.stride);
        for p in self.c.iter_mut() {
            for row in p.chunks_exact_mut(stride) {
                let (first, last) = (row[PAD], row[PAD + w - 1]);
                row[..PAD].fill(first);
                row[PAD + w..].fill(last);
            }
        }
    }
}

pub(crate) struct Bloom {
    levels: Vec<Level>,
}

impl Bloom {
    pub fn new(w: usize, h: usize) -> Bloom {
        Bloom { levels: (0..BLOOM_WEIGHT.len()).map(|k| Level::new((w / 4).div_ceil(1 << k), (h / 4).div_ceil(1 << k))).collect() }
    }

    /// The light brighter than `threshold`, blurred at every level and
    /// gathered in the finest.
    fn make(&mut self, sums: &[&[f32]; 3], inv: f32, w: usize, threshold: f32) {
        let l = &mut self.levels;
        downsample4(sums, inv, w, threshold, &mut l[0]);
        blur(&mut l[0]);
        for k in 1..l.len() {
            let (a, b) = l.split_at_mut(k);
            downsample2(&a[k - 1], &mut b[0]);
            blur(&mut b[0]);
        }
        for k in (0..l.len()).rev() {
            let (a, b) = l.split_at_mut(k + 1);
            add_up(&mut a[k], BLOOM_WEIGHT[k], b.first());
        }
    }
}

/// Bloom, then the composite into `frame.out`. `edge_aa` is off once enough
/// samples have accumulated.
/// What twinkling stars need: the camera (set up for the frame), the sky, the
/// stars' size and the time.
pub(crate) struct Twinkle<'a> {
    pub cam: &'a crate::camera::Camera,
    pub env: &'a crate::scene::Env,
    pub cone: f32,
    pub time: f32,
}

pub(crate) fn run(s: &Settings, frame: &mut Frame, edge_aa: bool, tw: Option<&Twinkle>) {
    let (w, h) = (frame.pw, frame.ph);
    // (a pixel's colour is its samples' sum times `inv`: multiplied where
    // it is read, here, instead of kept in planes of its own; or the
    // filtered picture's, where there is one)
    let Frame { acc, inv, out, bloom, ids, denoiser, calm, .. } = frame;
    let (sums, inv) = if *calm > 0 { (denoiser.planes(), 1.0) } else { ([&acc[0][..], &acc[1][..], &acc[2][..]], *inv) };
    if s.bloom {
        bloom.make(&sums, inv, w, s.bloom_threshold.max(0.0));
    }
    composite(s, &sums, inv, bloom, w, h, out, edge_aa, ids, tw);
}

/// The debug views: the HDR values straight to 8 bits (`gamma`: square root).
pub(crate) fn plain(frame: &mut Frame, gamma: bool) {
    let w = frame.pw;
    let Frame { acc, inv, out, .. } = frame;
    let inv = *inv;
    out.par_chunks_mut(w).enumerate().for_each(|(row, dst)| {
        for (x, d) in dst.iter_mut().enumerate() {
            let i = row * w + x;
            let f = |sum: f32| {
                let v = (sum * inv).clamp(0.0, 1.0);
                ((if gamma { v.sqrt() } else { v }) * 255.0 + 0.5) as u32
            };
            *d = 0xff00_0000 | f(acc[0][i]) << 16 | f(acc[1][i]) << 8 | f(acc[2][i]);
        }
    });
}

/// Level 0: the 4 x 4 average of the HDR image, soft-thresholded: what is
/// brighter than `threshold` (HDR luminance) blooms.
fn downsample4(sums: &[&[f32]; 3], inv: f32, w: usize, threshold: f32, l: &mut Level) {
    let (stride, lw) = (l.stride, l.w);
    let [c0, c1, c2] = &mut l.c;
    let out = [Shared::new(c0), Shared::new(c1), Shared::new(c2)];
    let perm = I8::from_array([0, 4, 1, 5, 2, 6, 3, 7]);
    (0..l.h).into_par_iter().for_each(|row| {
        // SAFETY: each job writes only its own row of the planes.
        let dst: [&mut [f32]; 3] = unsafe {
            [
                out[0].slice(row * stride + PAD, lw),
                out[1].slice(row * stride + PAD, lw),
                out[2].slice(row * stride + PAD, lw),
            ]
        };
        for oct in 0..lw / 8 {
            let mut avg = [F8::zero(); 3];
            for (ch, a) in avg.iter_mut().enumerate() {
                let base = row * 4 * w + oct * 32;
                let sum = |k: usize| {
                    let at = |y: usize| F8::load(&sums[ch][base + y * w + k * 8..]) * inv;
                    at(0) + at(1) + at(2) + at(3)
                };
                let h1 = sum(0).hadd(sum(1));
                let h2 = sum(2).hadd(sum(3));
                *a = h1.hadd(h2).permute(perm) * 0.0625;
            }
            let lum = avg[0].max(avg[1]).max(avg[2]);
            let excess = (lum - threshold).max(F8::zero());
            let scale = excess / lum.max(F8::splat(0.001));
            for ch in 0..3 {
                (avg[ch] * scale).store(&mut dst[ch][oct * 8..]);
            }
        }
    });
}

/// The 2 x 2 average of a level into the next.
fn downsample2(l0: &Level, l1: &mut Level) {
    let (s0, s1, w1, last) = (l0.stride, l1.stride, l1.w, l0.h - 1);
    for (src, dst) in l0.c.iter().zip(l1.c.iter_mut()) {
        dst.par_chunks_exact_mut(s1).with_min_len(16).enumerate().for_each(|(row, dst)| {
            let line = |y: usize| &src[y.min(last) * s0 + PAD..][..2 * w1];
            let (a, b) = (line(2 * row), line(2 * row + 1));
            for ((d, a), b) in dst[PAD..].iter_mut().zip(a.as_chunks::<2>().0).zip(b.as_chunks::<2>().0) {
                *d = (a[0] + a[1] + b[0] + b[1]) * 0.25;
            }
        });
    }
    l1.edges();
}

/// `l` times `weight`, and the coarser level added to it, stretched to twice
/// its size bilinearly.
fn add_up(l: &mut Level, weight: f32, coarser: Option<&Level>) {
    let (stride, w) = (l.stride, l.w);
    for (ch, dst) in l.c.iter_mut().enumerate() {
        dst.par_chunks_exact_mut(stride).with_min_len(16).enumerate().for_each_init(Vec::new, |line: &mut Vec<f32>, (row, dst)| {
            dst.iter_mut().for_each(|v| *v *= weight);
            let Some(c) = coarser else { return };
            // (its rows a quarter and three quarters of the way)
            let near = row / 2;
            let far = if row % 2 == 0 { near.saturating_sub(1) } else { (near + 1).min(c.h - 1) };
            let at = |y: usize| &c.c[ch][y * c.stride..][..c.stride];
            line.clear();
            line.extend(at(near).iter().zip(at(far)).map(|(n, f)| n * 0.75 + f * 0.25));
            for (x, d) in dst[PAD..][..w.next_multiple_of(2)].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let m = line[PAD + x] * 0.75;
                d[0] += m + line[PAD + x - 1] * 0.25;
                d[1] += m + line[PAD + x + 1] * 0.25;
            }
        });
    }
    l.edges();
}

/// Separable 9-tap gaussian of all three planes (rows, then columns with the
/// edge rows repeated).
fn blur(l: &mut Level) {
    l.edges();
    let (stride, w, h) = (l.stride, l.w, l.h);
    {
        let src = &l.c;
        let [t0, t1, t2] = &mut l.tmp;
        let out = [Shared::new(t0), Shared::new(t1), Shared::new(t2)];
        (0..h).into_par_iter().for_each(|row| {
            for ch in 0..3 {
                // SAFETY: each job writes only its own row.
                let dst = unsafe { out[ch].slice(row * stride + PAD, w.next_multiple_of(8)) };
                let at = row * stride + PAD;
                for oct in 0..w.div_ceil(8) {
                    let i = at + oct * 8;
                    let s = &src[ch];
                    let mut acc = F8::load(&s[i..]) * G[0];
                    for k in 1..5 {
                        // PAD >= 4: the loads stay inside the padded row
                        let side = F8::load(&s[i - k..]) + F8::load(&s[i + k..]);
                        acc = side.mul_add(F8::splat(G[k]), acc);
                    }
                    acc.store(&mut dst[oct * 8..]);
                }
            }
        });
    }
    {
        let src = &l.tmp;
        let [c0, c1, c2] = &mut l.c;
        let out = [Shared::new(c0), Shared::new(c1), Shared::new(c2)];
        (0..h).into_par_iter().for_each(|row| {
            for ch in 0..3 {
                // SAFETY: each job writes only its own row.
                let dst = unsafe { out[ch].slice(row * stride + PAD, w.next_multiple_of(8)) };
                let at = |y: isize| y.clamp(0, h as isize - 1) as usize * stride + PAD;
                for oct in 0..w.div_ceil(8) {
                    let s = &src[ch];
                    let o = oct * 8;
                    let mut acc = F8::load(&s[at(row as isize) + o..]) * G[0];
                    for k in 1..5 {
                        let up = F8::load(&s[at(row as isize - k as isize) + o..]);
                        let down = F8::load(&s[at(row as isize + k as isize) + o..]);
                        acc = (up + down).mul_add(F8::splat(G[k]), acc);
                    }
                    acc.store(&mut dst[o..]);
                }
            }
        });
    }
    l.edges();
}

/// `v` rows of a bloom level interpolated vertically for output row `row`
/// (`scale` = 4 or 8), into `buf` (three planes of one padded stride).
fn lerp_rows(l: &Level, scale: usize, row: usize, buf: &mut [f32]) {
    let v = (row as f32 + 0.5) / scale as f32 - 0.5;
    let j = v.floor();
    let fy = F8::splat(v - j);
    let a = (j as isize).clamp(0, l.h as isize - 1) as usize;
    let b = (j as isize + 1).clamp(0, l.h as isize - 1) as usize;
    for ch in 0..3 {
        let (ra, rb) = (a * l.stride, b * l.stride);
        for i in (0..l.stride).step_by(8) {
            let p = F8::load(&l.c[ch][ra + i..]);
            let q = F8::load(&l.c[ch][rb + i..]);
            (q - p).mul_add(fy, p).store(&mut buf[ch * l.stride + i..]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn composite(s: &Settings, sums: &[&[f32]; 3], inv: f32, bloom: &Bloom, w: usize, h: usize, out: &mut [u32], edge_aa: bool, ids: &[i32], tw: Option<&Twinkle>) {
    // (a pixel's colour: its samples' sum times `inv`)
    let hdr_at = |p: &[f32], i: isize| load_at(p, i) * inv;
    let l0 = &bloom.levels[0];
    let lanes = F8::iota();
    let (i4, j4) = (I8::from_array([0, 0, 1, 1, 1, 1, 2, 2]), I8::from_array([1, 1, 2, 2, 2, 2, 3, 3]));
    let f4 = F8::from_array([0.625, 0.875, 0.125, 0.375, 0.625, 0.875, 0.125, 0.375]);
    let inv_w = 1.0 / w as f32;
    let expo = EXPOSURE * s.exposure;
    let vignette = if s.vignette { VIGNETTE } else { 0.0 };
    let strength = s.bloom_strength.max(0.0);
    // the picture's colour (left alone, the arithmetic is left out: the
    // picture is to the bit what it was)
    let warm = s.warmth != 0.0;
    let k = s.warmth.clamp(-1.0, 1.0) * WARMTH;
    let (gain_r, gain_b) = (F8::splat(k.exp2()), F8::splat((-k).exp2()));
    let keep_hue = s.tonemap && s.highlight_hue > 0.0;
    let hue = F8::splat(s.highlight_hue.clamp(0.0, 1.0));
    let graded = s.saturation != 1.0 || s.contrast != 1.0;
    let (saturation, contrast) = (F8::splat(s.saturation.clamp(0.0, 4.0)), F8::splat(s.contrast.clamp(0.0, 4.0)));
    // the bloom rows of an output row, in buffers each job keeps for its rows
    // (eight rows at least: rayon would otherwise split down to single rows)
    let bufs = || vec![0.0f32; 3 * l0.stride];
    out.par_chunks_mut(w).enumerate().with_min_len(8).for_each_init(bufs, |buf0, (row, dst)| {
        if s.bloom {
            lerp_rows(l0, 4, row, buf0);
        }
        let dy = row as f32 / h as f32 - 0.5;
        let dy2 = F8::splat(dy * dy);
        let (up_row, down_row) = (row.saturating_sub(1), (row + 1).min(h - 1));
        for x in (0..w).step_by(8) {
            let ix = row * w + x;
            let (iu, id) = (up_row * w + x, down_row * w + x);
            let mut col = [F8::zero(); 3];
            if edge_aa {
                // ---- edge anti-aliasing on the HDR image
                let luma = |i: isize| {
                    let ld = |p: &[f32]| hdr_at(p, i);
                    ld(sums[0]) * 0.3 + ld(sums[1]) * 0.6 + ld(sums[2]) * 0.1
                };
                let l_c = luma(ix as isize);
                let (l_u, l_d) = (luma(iu as isize), luma(id as isize));
                let (l_l, l_r) = (luma(ix as isize - 1), luma(ix as isize + 1));
                let hi = l_c.max(l_u).max(l_d).max(l_l).max(l_r);
                let lo = l_c.min(l_u).min(l_d).min(l_l).min(l_r);
                let contrast = (hi - lo) / hi.max(F8::splat(0.05));
                let weight = ((contrast - AA_THRESHOLD) * 1.5).max(F8::zero()).min(F8::splat(0.5));
                let curve_v = (l_u + l_d - l_c - l_c).abs();
                let curve_h = (l_l + l_r - l_c - l_c).abs();
                let along_x = curve_h.lt(curve_v);
                for ch in 0..3 {
                    let c = hdr_at(sums[ch], ix as isize);
                    let ns = hdr_at(sums[ch], iu as isize) + hdr_at(sums[ch], id as isize);
                    let ew = hdr_at(sums[ch], ix as isize - 1) + hdr_at(sums[ch], ix as isize + 1);
                    let avg = F8::select(along_x, ns, ew) * 0.5;
                    col[ch] = (avg - c).mul_add(weight, c);
                }
            } else {
                for ch in 0..3 {
                    col[ch] = F8::load(&sums[ch][ix..]) * inv;
                }
            }
            // ---- twinkling stars, where the sky shows
            if let Some(tw) = tw {
                // clear sky only: stars behind a cloud stay as traced
                let sky = I8::from_array(ids[ix..ix + 8].try_into().unwrap()).eq(I8::splat(-1));
                if sky.any() {
                    let d = super::primary_rays(tw.cam, row, x, F8::zero(), F8::zero());
                    let more = super::atmos::twinkle(tw.env, s.clouds, tw.cone, d, tw.time);
                    for (c, m) in col.iter_mut().zip([more.x, more.y, more.z]) {
                        *c = (*c + m.and(sky)).max(F8::zero());
                    }
                }
            }
            if s.bloom {
                // ---- bloom: bilinear upsample
                for ch in 0..3 {
                    let base0 = ch * l0.stride + (x >> 2) + PAD - 1;
                    let v0 = F8::load(&buf0[base0..]);
                    let (lo0, hi0) = (v0.permute(i4), v0.permute(j4));
                    let s0 = (hi0 - lo0).mul_add(f4, lo0);
                    col[ch] = s0.mul_add(F8::splat(strength), col[ch]);
                }
            }
            // ---- exposure * vignette
            let dx = (lanes + x as f32) * inv_w - 0.5;
            let vig = (F8::one() - dx.mul_add(dx, dy2) * vignette) * expo;
            let [r, g, b] = col.map(|c| c * vig);
            // ---- warmth: the red up and the blue down, or the other way
            let (r, b) = if warm { (r * gain_r, b * gain_b) } else { (r, b) };
            // ---- ACES fit (or clamp), gamma 1/2, dither
            let hash = (I8::splat(ix as i32) + I8::iota()).mul_lo(I8::splat(0x9E37_79B1u32 as i32));
            let row_h = I8::splat(row as i32).mul_lo(I8::splat(0x85EB_CA77u32 as i32));
            let hash = (hash ^ row_h).mul_lo(I8::splat(0x9E37_79B1u32 as i32));
            let noise = (hash.shr::<9>() | 0x3f80_0000).cast_f8() - 1.5;
            let tone = |c: F8| if s.tonemap { aces(c) } else { c.max(F8::zero()).min(F8::one()) };
            let lin = V8::new(r, g, b);
            let (mut r, mut g, mut b) = (tone(r), tone(g), tone(b));
            if keep_hue {
                // ---- bright light in its own colour, paling to white the
                // brighter it is. (Each channel through the curve alone, all
                // three come out near one: a red sign is salmon, an orange
                // lamp yellow.)
                let m = lin.max_comp();
                let over = (m - 1.0).max(F8::zero()) * PALE;
                let white = over / (over + 1.0);
                let top = tone(m);
                let share = lin * m.max(F8::splat(1e-6)).recip();
                let w = ((m - 0.4) * 0.8).saturate() * hue;
                let own = |c: F8, old: F8| F8::lerp(old, F8::lerp(c.max(F8::zero()), F8::one(), white) * top, w);
                (r, g, b) = (own(share.x, r), own(share.y, g), own(share.z, b));
            }
            (r, g, b) = (r.sqrt(), g.sqrt(), b.sqrt());
            // ---- saturation and contrast, on the picture as the screen has
            // it: each colour from its grey, then all from the middle grey
            if graded {
                let grey = r * 0.2126 + g * 0.7152 + b * 0.0722;
                let grade = |c: F8| ((c - grey).mul_add(saturation, grey) - 0.5).mul_add(contrast, F8::splat(0.5));
                (r, g, b) = (grade(r), grade(g), grade(b));
            }
            let pack = |c: F8| c.mul_add(F8::splat(255.0), noise).clamp(0.0, 255.0).round_i8();
            let (ri, gi, bi) = (pack(r), pack(g), pack(b));
            let px = ri.shl::<16>() | gi.shl::<8>() | bi | 0xff00_0000u32 as i32;
            for (d, v) in dst[x..x + 8].iter_mut().zip(px.to_array()) {
                *d = v as u32;
            }
        }
    });
}

/// Eight values of a plane at an index that may be one before the start
/// (the first octet's left neighbour): that lane repeats pixel 0.
#[inline(always)]
fn load_at(p: &[f32], i: isize) -> F8 {
    if i >= 0 {
        F8::load(&p[i as usize..])
    } else {
        let mut a = [0.0f32; 8];
        a[0] = p[0];
        a[1..].copy_from_slice(&p[..7]);
        F8::from_array(a)
    }
}

/// The ACES filmic fit, clamped (the gamma, 1/2, comes after it).
#[inline(always)]
fn aces(x: F8) -> F8 {
    let num = (x * 2.51 + 0.03) * x;
    let den = (x * 2.43 + 0.59).mul_add(x, F8::splat(0.14));
    (num / den).max(F8::zero()).min(F8::one())
}

/// The cost heat map: cycles per pixel through the sequential ramp, `max`
/// cycles at the top.
pub(crate) fn heat(frame: &mut Frame, max: f32) {
    let w = frame.pw;
    let Frame { cost, out, .. } = frame;
    let inv = 1.0 / max;
    out.par_chunks_mut(w).enumerate().for_each(|(row, dst)| {
        for x in (0..w).step_by(8) {
            let c = F8::load(&cost[row * w + x..]) * inv;
            let rgb = super::ramp(c);
            let q = |v: F8| (v * 255.0).clamp(0.0, 255.0).round_i8();
            let px = q(rgb.x).shl::<16>() | q(rgb.y).shl::<8>() | q(rgb.z) | 0xff00_0000u32 as i32;
            for (d, v) in dst[x..x + 8].iter_mut().zip(px.to_array()) {
                *d = v as u32;
            }
        }
    });
}

/// Outlines each of `ranges` of the objects (first, one past the last): their
/// pixels that border others or the sky.
pub(crate) fn outline(frame: &mut Frame, ranges: &[(u32, u32)]) {
    let (w, h) = (frame.pw, frame.ph);
    let Frame { ids, out, .. } = frame;
    const COLOR: u32 = 0xffff_a020;
    // which of them each object is of (from 1; 0: none, as the sky)
    let mut of = vec![0u32; ranges.iter().map(|r| r.1).max().unwrap_or(0) as usize];
    for (k, &(a, b)) in ranges.iter().enumerate() {
        if a < b {
            of[a as usize..b as usize].fill(k as u32 + 1);
        }
    }
    out.par_chunks_mut(w).enumerate().for_each(|(row, dst)| {
        let sel = |x: usize, y: usize| of.get(ids[y * w + x] as u32 as usize).copied().unwrap_or(0);
        for x in 0..w {
            let me = sel(x, row);
            if me == 0 {
                continue;
            }
            let edge = x == 0 || x + 1 == w || row == 0 || row + 1 == h || sel(x - 1, row) != me || sel(x + 1, row) != me || sel(x, row - 1) != me || sel(x, row + 1) != me;
            if edge {
                dst[x] = COLOR;
            }
        }
    });
}

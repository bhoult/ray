//! The filter for pictures with few samples (settings `denoise`): the grain
//! of path tracing, of soft shadows, of haze with light shafts and of rough
//! reflections, gone long before enough samples have come to average it out.
//!
//! Every pixel becomes an average of itself and of pixels around it that are
//! the same but for the noise, in five rounds that look 1, 2, 4, 8 and 16
//! pixels away (an edge-avoiding wavelet, "à trous"). What tells the same from
//! the different is the noise itself: the spread of a pixel's samples says
//! how far its mean may be off (`Noisy::squares`), and two pixels are alike
//! when the 5 x 5 pixels around each differ by no more than that. So an edge
//! or a texture that stands out of the noise stays, a picture without noise
//! is left alone, and the less noise there is the less is done. Each round
//! passes on how much noise is left (the variance of the average it made).
//!
//! A pixel far less sure of itself or far brighter counts for less with the
//! ones around: a glint of the sun that two samples of sixteen have caught
//! would be spread over them all as a grid of bright dots.
//!
//! It looks at the picture alone, not at what the pixels show: normals,
//! colours and distances of the first hit, asked as well, made it no better
//! (docs/GPU_PERFORMANCE.md has the numbers), and say nothing of what is seen
//! in mirrors and through glass.
//!
//! The sums stay as they are: this makes a picture beside them, for the post
//! pass. With many samples it fades out (`strength`), and a settled picture
//! is as it was traced.

use crate::pool::Shared;
use crate::simd::F8;
use rayon::prelude::*;

/// How far the rounds look, in pixels. (An odd number of them: the last one
/// writes the planes the picture is read from.)
const STEPS: [usize; 5] = [1, 2, 4, 8, 16];
/// How different two pixels may look and still be averaged, in deviations of
/// their noise: more is calmer and softer. A little less of it with every
/// sample over 16: there is less noise to take away then, and what is left
/// on fine detail (a gold fractal's sparkle) is mostly the detail's own.
fn reach(samples: u32) -> f32 {
    (16.0 / samples.max(16) as f32).powf(1.0 / 6.0)
}
/// The weight of a pixel beside, and one across the corner has it twice over.
const SIDE: f32 = 0.67;
/// How fast a brighter pixel counts for less: one of five times a white
/// wall's light, for half of what the wall does.
const GLARE: f32 = 0.3;
/// The least samples it works from: of a single one no noise can be told.
pub const LEAST: u32 = 2;
/// Up to how many samples it is there whole, and from how many on not at all.
const WHOLE: u32 = 64;
pub const OFF: u32 = 1024;

/// How much of the filtered picture shows with so many samples: 1, going to
/// 0 as they gather.
pub fn strength(samples: u32) -> f32 {
    let x = (samples.max(1) as f32 / WHOLE as f32).log2() / (OFF as f32 / WHOLE as f32).log2();
    if samples < LEAST { 0.0 } else { 1.0 - x.clamp(0.0, 1.0) }
}

/// A picture as traced, `w` x `h` pixels, row after row.
pub struct Noisy<'a> {
    /// the sums of its samples: red, green and blue
    pub sums: [&'a [f32]; 3],
    /// of every pass that added to them, the mean over the channels of its
    /// sum squared, by its samples: how far the passes are apart
    pub squares: &'a [f32],
    pub samples: u32,
    pub passes: u32,
    pub w: usize,
    pub h: usize,
}

/// The brightest value there is (nothing traced comes near it).
const TOP: f32 = 65504.0;

impl Noisy<'_> {
    /// Row `y`: its colours and their variance. A value that is no number is
    /// black, one without end as bright as can be, and either is sure of
    /// itself, so that no pixel around is averaged with it.
    // (max and min and not clamp: they leave out what is no number)
    #[allow(clippy::manual_clamp)]
    fn row(&self, y: usize, to: [&mut [f32]; 4]) {
        let at = y * self.w;
        let n = self.samples.max(1) as f32;
        let (inv, share) = (1.0 / n, 1.0 / (n * (self.passes.max(2) - 1) as f32));
        let [r, g, b, v] = to;
        let sums = self.sums.map(|s| &s[at..at + self.w]);
        let squares = &self.squares[at..at + self.w];
        for x in 0..self.w {
            let c = [sums[0][x] * inv, sums[1][x] * inv, sums[2][x] * inv];
            let q = squares[x];
            // (the rounding of the sums is no noise)
            let apart = q - q * 4.0e-7 - (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]) * (n / 3.0);
            v[x] = (apart * share).max(0.0).min(1.0e8);
            (r[x], g[x], b[x]) = (c[0].max(0.0).min(TOP), c[1].max(0.0).min(TOP), c[2].max(0.0).min(TOP));
        }
    }
}

#[derive(Default)]
struct Planes {
    c: [Vec<f32>; 3],
    v: Vec<f32>,
}

impl Planes {
    fn fit(&mut self, n: usize) {
        // (eight floats of slack: the composite reads one pixel past the end)
        for p in self.c.iter_mut().chain([&mut self.v]) {
            if p.len() != n + 8 {
                *p = vec![0.0; n + 8];
            }
        }
    }
}

/// The filter's planes, kept from picture to picture.
#[derive(Default)]
pub struct Denoiser {
    a: Planes,
    b: Planes,
}

/// What a round reads: the picture traced, or what the round before made.
enum From<'a> {
    Traced(&'a Noisy<'a>),
    Round(&'a Planes),
}

/// Rows a job filters at once: it reads up to 19 more above and below.
const BAND: usize = 32;
/// Pixels to each side of a pixel that are compared with it: 5 x 5.
const PATCH: usize = 2;
const ROWS: usize = 2 * PATCH + 1;
/// Pixels on both sides of a scratch row, which the farthest tap reads (the
/// row's own, mirrored at its ends).
const PAD: usize = 32;
/// The eight pixels around.
const TAPS: [(isize, isize); 8] = [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)];

/// The eight values of a row from `x` on.
#[inline(always)]
fn eight(row: &[f32], x: usize) -> F8 {
    F8::load(&row[x..])
}

/// Position `i` of `n` in a row, one out of it mirrored back in.
fn mirrored(i: isize, n: usize) -> usize {
    let last = n as isize - 1;
    let i = if i < 0 { -i } else if i > last { 2 * last - i } else { i };
    i.clamp(0, last) as usize
}

/// A thread's rows: colours, variance, the variance over 3 x 3 pixels, one
/// over its root and one over a pixel's glare; and what the weights are
/// worked out in.
#[derive(Default)]
struct Scratch {
    rows: [Vec<f32>; 7],
    apart: Vec<f32>,
    down: Vec<f32>,
    own: [Vec<f32>; 2],
    sum: [Vec<f32>; 5],
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

impl Denoiser {
    /// Filters `from`; its picture is in `planes` then. False when `stop`
    /// said so on the way (there is no picture then).
    pub fn run(&mut self, from: &Noisy, stop: &(dyn Fn() -> bool + Sync)) -> bool {
        let n = from.w * from.h;
        assert!(from.sums.iter().all(|s| s.len() >= n) && from.squares.len() >= n);
        self.a.fit(n);
        self.b.fit(n);
        let Denoiser { a, b } = self;
        for (k, &step) in STEPS.iter().enumerate() {
            let last = k + 1 == STEPS.len();
            let ok = match k {
                0 => round(&From::Traced(from), a, from, step, last, stop),
                k if k % 2 == 1 => round(&From::Round(a), b, from, step, last, stop),
                _ => round(&From::Round(b), a, from, step, last, stop),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    /// The filtered picture: its colours (not sums), `w` x `h` and eight more.
    pub fn planes(&self) -> [&[f32]; 3] {
        [&self.a.c[0], &self.a.c[1], &self.a.c[2]]
    }

    /// Lets go of its memory.
    pub fn free(&mut self) {
        if !self.a.v.is_empty() {
            *self = Denoiser::default();
        }
    }
}

impl Drop for Denoiser {
    /// The threads' rows go with it: 8 MB each at 4K, which stayed for good.
    /// (Not waited for: a thread lets go of its own when it is next free.)
    fn drop(&mut self) {
        if !self.a.v.is_empty() {
            rayon::spawn_broadcast(|_| {
                let _ = SCRATCH.try_with(|s| s.try_borrow_mut().map(|mut s| *s = Scratch::default()));
            });
        }
    }
}

/// One round over the picture, a band of rows a job.
fn round(from: &From, to: &mut Planes, traced: &Noisy, step: usize, last: bool, stop: &(dyn Fn() -> bool + Sync)) -> bool {
    let (w, h) = (traced.w, traced.h);
    let [c0, c1, c2] = &mut to.c;
    let out = [Shared::new(c0), Shared::new(c1), Shared::new(c2), Shared::new(&mut to.v)];
    let (strength, reach) = (strength(traced.samples), reach(traced.samples));
    (0..h.div_ceil(BAND)).into_par_iter().try_for_each(|k| {
        if stop() {
            return None;
        }
        let rows = k * BAND..((k + 1) * BAND).min(h);
        // SAFETY: each job writes only its own rows of the planes
        let out: [&mut [f32]; 4] = std::array::from_fn(|c| unsafe { out[c].slice(rows.start * w, rows.len() * w) });
        SCRATCH.with_borrow_mut(|sc| band(from, sc, (w, h), rows, (step, reach), out, last.then_some((traced, strength))));
        Some(())
    }).is_some()
}

/// The rows `rows` of a round. `mix`: the last one, and how much of the
/// picture as traced stays in it.
fn band(from: &From, sc: &mut Scratch, (w, h): (usize, usize), rows: std::ops::Range<usize>, (step, reach): (usize, f32), mut out: [&mut [f32]; 4], mix: Option<(&Noisy, f32)>) {
    let wide = w.next_multiple_of(8) + 2 * PAD;
    let ends = PAD + w.next_multiple_of(8);
    // the rows read: a tap's, more for the pixels around it, and one more
    // for their variance's
    let more = step + PATCH + 1;
    let n = rows.len() + 2 * more;
    let Scratch { rows: held, apart, down, own, sum } = sc;
    held.iter_mut().for_each(|p| p.resize(n * wide, 0.0));
    apart.resize(TAPS.len() * ROWS * wide, 0.0);
    down.resize(wide, 0.0);
    own.iter_mut().for_each(|p| p.resize(wide, 0.0));
    sum.iter_mut().for_each(|p| p.resize(wide, 0.0));

    let [r, g, b, v, even, sure, dim] = held;
    for k in 0..n {
        let y = mirrored(rows.start as isize + k as isize - more as isize, h);
        let mut line = [&mut *r, &mut *g, &mut *b, &mut *v].map(|p| &mut p[k * wide..][..wide]);
        {
            let to = line.each_mut().map(|p| &mut p[PAD..PAD + w]);
            match from {
                From::Traced(t) => t.row(y, to),
                From::Round(p) => {
                    for (to, p) in to.into_iter().zip(p.c.iter().chain([&p.v])) {
                        to.copy_from_slice(&p[y * w..][..w]);
                    }
                }
            }
        }
        for p in line.iter_mut() {
            for x in (0..PAD).chain(PAD + w..wide) {
                p[x] = p[PAD + mirrored(x as isize - PAD as isize, w)];
            }
        }
    }
    // the variance over 3 x 3 pixels (of few samples it is itself a guess)
    for k in 1..n - 1 {
        let (up, mid, down) = (&v[(k - 1) * wide..][..wide], &v[k * wide..][..wide], &v[(k + 1) * wide..][..wide]);
        let row = k * wide..(k + 1) * wide;
        let (to, sure, dim) = (&mut even[row.clone()], &mut sure[row.clone()], &mut dim[row.clone()]);
        let (r, g, b) = (&r[row.clone()], &g[row.clone()], &b[row]);
        for x in (8..wide - 8).step_by(8) {
            let side = |i: usize| F8::load(&up[i..]) + F8::load(&mid[i..]) + F8::load(&down[i..]);
            let v = (side(x - 1) + side(x) + side(x + 1)) * (1.0 / 9.0);
            v.store(&mut to[x..]);
            // (of four times the variance: counts for half)
            (v + 1.0e-9).rsqrt().store(&mut sure[x..]);
            (F8::one() / (F8::load(&r[x..]) + F8::load(&g[x..]) + F8::load(&b[x..])).mul_add(F8::splat(GLARE / 3.0), F8::one())).store(&mut dim[x..]);
        }
    }

    let held: [&[f32]; 7] = [&*r, &*g, &*b, &*v, &*even, &*sure, &*dim];
    // how far the pixels of row `k` are from those a tap away, over what the
    // noise allows, less what it brings by itself (Rousselle 2012)
    let differ = |k: usize, tap: (isize, isize), to: &mut [f32]| {
        let q = (k as isize + tap.1 * step as isize) as usize;
        let [pr, pg, pb, _, pv, ..] = held.map(|p| &p[k * wide..][..wide]);
        let [qr, qg, qb, _, qv, ..] = held.map(|p| &p[q * wide..][..wide]);
        for x in (PAD - 8..ends + 8).step_by(8) {
            let y = (x as isize + tap.0 * step as isize) as usize;
            let (dr, dg, db) = (eight(pr, x) - eight(qr, y), eight(pg, x) - eight(qg, y), eight(pb, x) - eight(qb, y));
            let (a, b) = (eight(pv, x), eight(qv, y));
            let e = dr.mul_add(dr, dg.mul_add(dg, db * db)) * (1.0 / 3.0);
            let room = (a + b).mul_add(F8::splat(reach * reach), F8::splat(1.0e-12));
            ((e - a - a.min(b)) / room).store(&mut to[x..]);
        }
    };
    let at = |tap: usize, k: usize| (tap * ROWS + k % ROWS) * wide;
    for (t, &tap) in TAPS.iter().enumerate() {
        for k in more - PATCH..more + PATCH {
            differ(k, tap, &mut apart[at(t, k)..][..wide]);
        }
    }
    for y in 0..rows.len() {
        let k = y + more;
        for (s, p) in sum.iter_mut().zip(&held) {
            s[PAD..ends].copy_from_slice(&p[k * wide..][PAD..ends]);
        }
        sum[4][PAD..ends].fill(1.0);
        let [unsure, glare] = &mut *own;
        for x in (PAD..ends).step_by(8) {
            (F8::one() / eight(held[5], k * wide + x)).store(&mut unsure[x..]);
            (F8::one() / eight(held[6], k * wide + x)).store(&mut glare[x..]);
        }
        for (t, &tap) in TAPS.iter().enumerate() {
            differ(k + PATCH, tap, &mut apart[at(t, k + PATCH)..][..wide]);
            let lines = &apart[t * ROWS * wide..][..ROWS * wide];
            let line: [&[f32]; ROWS] = std::array::from_fn(|i| &lines[i * wide..][..wide]);
            for x in (PAD - 8..ends + 8).step_by(8) {
                line.iter().fold(F8::zero(), |s, l| s + eight(l, x)).store(&mut down[x..]);
            }
            let q = (k as isize + tap.1 * step as isize) as usize * wide;
            let [qr, qg, qb, qv, _, qs, qd] = held.map(|p| &p[q..][..wide]);
            let side = F8::splat(if tap.0 != 0 && tap.1 != 0 { SIDE * SIDE } else { SIDE });
            let [sr, sg, sb, sv, sw] = &mut *sum;
            for x in (PAD..ends).step_by(8) {
                let z = (x as isize + tap.0 * step as isize) as usize;
                let d = (x - PATCH..=x + PATCH).fold(F8::zero(), |s, i| s + eight(down, i));
                let trust = (eight(unsure, x) * eight(qs, z)).min(F8::one()) * (eight(glare, x) * eight(qd, z)).min(F8::one());
                // (1 - d / 8) to the eighth: near e to the -d, a third of its
                // work, and nothing at all from 8 on. (Where a picture has
                // no noise d is without end, and weights of 1e-38 are
                // numbers the processor is a hundred times slower with)
                let near = (F8::one() - d.max(F8::zero()) * (0.125 / (ROWS * ROWS) as f32)).max(F8::zero());
                let near = near * near;
                let near = near * near;
                let weight = near * near * side * trust;
                let add = |s: &mut [f32], v: F8, w: F8| v.mul_add(w, eight(s, x)).store(&mut s[x..]);
                add(sr, eight(qr, z), weight);
                add(sg, eight(qg, z), weight);
                add(sb, eight(qb, z), weight);
                add(sv, eight(qv, z), weight * weight);
                add(sw, weight, F8::one());
            }
        }
        for x in (PAD..ends).step_by(8) {
            let one = F8::one() / eight(&sum[4], x);
            for c in 0..3 {
                (F8::load(&sum[c][x..]) * one).store(&mut sum[c][x..]);
            }
            (eight(&sum[3], x) * one * one).store(&mut sum[3][x..]);
        }
        for (o, s) in out.iter_mut().zip(&*sum) {
            o[y * w..][..w].copy_from_slice(&s[PAD..PAD + w]);
        }
        if let Some((traced, strength)) = mix.filter(|m| m.1 < 1.0) {
            let at = (rows.start + y) * w;
            let inv = 1.0 / traced.samples.max(1) as f32;
            for (o, s) in out.iter_mut().zip(traced.sums) {
                for (o, s) in o[y * w..][..w].iter_mut().zip(&s[at..at + w]) {
                    let raw = s * inv;
                    *o = raw + (*o - raw) * strength;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Shot {
        sums: [Vec<f32>; 3],
        squares: Vec<f32>,
        w: usize,
        h: usize,
        n: u32,
    }

    impl Shot {
        /// `n` samples, a pass each, of a picture (`truth` of a pixel, every
        /// channel) under noise of a spread of `noise` a sample.
        fn new(w: usize, h: usize, n: u32, noise: f32, truth: impl Fn(usize, usize) -> f32) -> Shot {
            let mut seed = 0x2545_f491_4f6c_dd1du64;
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 40) as f32 / (1u64 << 24) as f32
            };
            let mut s = Shot { sums: std::array::from_fn(|_| vec![0.0; w * h]), squares: vec![0.0; w * h], w, h, n };
            for i in 0..w * h {
                for _ in 0..n {
                    // (spread evenly: 1 / sqrt(12) is its deviation)
                    let c: [f32; 3] = std::array::from_fn(|_| truth(i % w, i / w) + (next() - 0.5) * 3.4641 * noise);
                    for (sum, c) in s.sums.iter_mut().zip(c) {
                        sum[i] += c;
                    }
                    s.squares[i] += (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]) / 3.0;
                }
            }
            s
        }

        fn noisy(&self) -> Noisy<'_> {
            Noisy { sums: [&self.sums[0], &self.sums[1], &self.sums[2]], squares: &self.squares, samples: self.n, passes: self.n, w: self.w, h: self.h }
        }

        /// The filtered green, w x h.
        fn filtered(&self) -> Vec<f32> {
            let mut d = Denoiser::default();
            assert!(d.run(&self.noisy(), &|| false));
            assert!(d.planes().iter().all(|p| p.len() == self.w * self.h + 8));
            d.planes()[1][..self.w * self.h].to_vec()
        }

        fn raw(&self) -> Vec<f32> {
            self.sums[1].iter().map(|s| s / self.n as f32).collect()
        }
    }

    fn off(a: &[f32], truth: impl Fn(usize) -> f32) -> f32 {
        (a.iter().enumerate().map(|(i, a)| (a - truth(i)).powi(2)).sum::<f32>() / a.len() as f32).sqrt()
    }

    /// A flat patch under noise comes out several times calmer, and as
    /// bright as it was.
    #[test]
    fn a_flat_patch_gets_calmer() {
        for n in [2, 4, 16, 64] {
            let s = Shot::new(160, 90, n, 0.2, |_, _| 0.5);
            let (raw, out) = (s.raw(), s.filtered());
            let (before, after) = (off(&raw, |_| 0.5), off(&out, |_| 0.5));
            assert!(after * if n == 2 { 2.0 } else { 4.0 } < before, "{n} samples: {before} before, {after} after");
            let mean = out.iter().sum::<f32>() / out.len() as f32;
            assert!((mean - 0.5).abs() < 0.01, "{n} samples: its brightness went to {mean}");
        }
    }

    /// What stands out of the noise stays: an edge as sharp as it was, a
    /// texture of two pixels a stripe, a single bright pixel (a star).
    #[test]
    fn an_edge_a_texture_and_a_star_stay() {
        let (w, h) = (128, 64);
        let edge = |x: usize, _: usize| if x < 61 { 0.2 } else { 0.8 };
        let out = Shot::new(w, h, 16, 0.2, edge).filtered();
        for (x, want) in [(59, 0.2), (60, 0.2), (61, 0.8), (62, 0.8)] {
            let mean = (0..h).map(|y| out[y * w + x]).sum::<f32>() / h as f32;
            assert!((mean - want).abs() < 0.02, "column {x} beside the edge: {mean} for {want}");
        }
        let stripes = |x: usize, _: usize| if (x / 2).is_multiple_of(2) { 0.3 } else { 0.6 };
        let s = Shot::new(w, h, 16, 0.2, stripes);
        let out = s.filtered();
        let mean = |k: usize| {
            let of: Vec<f32> = (0..w * h).filter(|i| i % w / 2 % 2 == k).map(|i| out[i]).collect();
            of.iter().sum::<f32>() / of.len() as f32
        };
        assert!(mean(1) - mean(0) > 0.27, "the stripes' contrast went from 0.3 to {}", mean(1) - mean(0));
        assert!(off(&out, |i| stripes(i % w, 0)) < off(&s.raw(), |i| stripes(i % w, 0)), "the stripes are further from what they are than unfiltered");
        let star = |x: usize, y: usize| if (x, y) == (50, 30) { 1.0 } else { 0.01 };
        let out = Shot::new(w, h, 16, 0.02, star).filtered();
        assert!(out[30 * w + 50] > 0.9, "the star went from 1 to {}", out[30 * w + 50]);
        assert!(out[30 * w + 51] < 0.03 && out[32 * w + 50] < 0.03, "the star has a halo");
    }

    /// A glint that two samples of sixteen have caught, many times as bright
    /// as what is around, is not spread over it: taken for noise like any
    /// other it left a grid of bright dots, as far as the rounds look.
    #[test]
    fn a_glint_is_not_spread() {
        let (w, h) = (80, 60);
        let mut s = Shot::new(w, h, 16, 0.05, |_, _| 0.3);
        let glints = [(40, 30), (41, 30), (20, 20)];
        for (x, y) in glints {
            for sum in &mut s.sums {
                sum[y * w + x] += 400.0;
            }
            s.squares[y * w + x] += 2.0 * 200.0 * 200.0;
        }
        let out = s.filtered();
        for (i, v) in out.iter().enumerate() {
            let (x, y) = (i % w, i / w);
            if glints.iter().all(|g| x.abs_diff(g.0) > 1 || y.abs_diff(g.1) > 1) {
                assert!((v - 0.3).abs() < 0.03, "pixel {x} {y} is {v} for a glint elsewhere");
            }
        }
    }

    /// A picture without noise comes out as it went in, and with many
    /// samples the filter does less and less, from `OFF` on nothing at all.
    #[test]
    fn what_has_no_noise_is_left_alone() {
        let truth = |x: usize, y: usize| ((x * 7 + y * 13) % 31) as f32 * 0.03;
        let s = Shot::new(97, 41, 8, 0.0, truth);
        for (a, b) in s.filtered().iter().zip(s.raw()) {
            assert!((a - b).abs() <= 1e-5 * b.max(1e-3), "{b} became {a}");
        }
        assert_eq!((strength(1), strength(LEAST), strength(WHOLE), strength(OFF), strength(OFF * 8)), (0.0, 1.0, 1.0, 0.0, 0.0));
        assert!((WHOLE..OFF).all(|n| strength(n + 1) < strength(n)));
        let mut s = Shot::new(97, 41, 4, 0.2, truth);
        s.n = OFF;
        let mut d = Denoiser::default();
        assert!(d.run(&s.noisy(), &|| false));
        assert!((0..97 * 41).all(|i| d.planes()[0][i].to_bits() == (s.sums[0][i] * (1.0 / OFF as f32)).to_bits()), "with {OFF} samples something is filtered");
    }

    /// Samples that are no number, or without end, stay where they are: the
    /// pixels around come out as they do without them.
    #[test]
    fn what_is_no_number_does_not_spread() {
        let (w, h) = (80, 60);
        let at = [30 * w + 40, 0, w * h - 1];
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
            let mut s = Shot::new(w, h, 8, 0.1, |_, _| 0.5);
            for i in at {
                s.sums[1][i] = bad;
                s.squares[i] = bad * bad;
            }
            let out = s.filtered();
            assert!(out.iter().all(|v| v.is_finite()), "{bad}: a pixel is no number");
            for (i, v) in out.iter().enumerate().filter(|(i, _)| !at.contains(i)) {
                assert!((v - 0.5).abs() < 0.2, "{bad}: pixel {} {} is {v}", i % w, i / w);
            }
        }
    }

    /// Its memory is given back, the threads' rows with the planes.
    #[test]
    fn its_memory_is_given_back() {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(3).build().unwrap();
        let held = || pool.broadcast(|_| SCRATCH.with_borrow(|s| s.rows[0].capacity()));
        let shot = Shot::new(90, 100, 4, 0.1, |_, _| 0.5);
        let mut d = Denoiser::default();
        assert!(pool.install(|| d.run(&shot.noisy(), &|| false)));
        assert!(held().iter().any(|&n| n > 0));
        pool.install(|| d.free());
        assert_eq!((held(), d.planes()[0].len()), (vec![0; 3], 0));
    }

    /// How long the filter takes, for a picture that is all noise and one
    /// that has none: cargo test --release denoise_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn denoise_speed() {
        let (w, h) = (1920, 1088);
        for (what, noise) in [("noise", 0.2), ("no noise", 0.0)] {
            let s = Shot::new(w, h, 4, noise, |x, y| ((x / 7 + y / 5) % 3) as f32 * 0.4);
            for threads in [1, 2] {
                let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
                let mut d = Denoiser::default();
                let mut ms: Vec<f32> = (0..9)
                    .map(|_| {
                        let t = std::time::Instant::now();
                        pool.install(|| d.run(&s.noisy(), &|| false));
                        t.elapsed().as_secs_f32() * 1000.0
                    })
                    .collect();
                ms.sort_by(f32::total_cmp);
                println!("{what}, {w} x {h}, {threads} threads: {:.0} ms (from {:.0} to {:.0})", ms[4], ms[0], ms[8]);
            }
        }
    }

    /// Any size of picture, down to a single pixel, and any shape; and the
    /// filter leaves off when it is told to.
    #[test]
    fn any_size_is_filtered() {
        for (w, h) in [(1, 1), (1, 37), (37, 1), (2, 2), (3, 5), (8, 8), (9, 200), (331, 7), (64, 33)] {
            let s = Shot::new(w, h, 4, 0.2, |_, _| 0.5);
            let out = s.filtered();
            assert!(out.iter().all(|v| (0.0..1.2).contains(v)), "{w} x {h}");
            assert!(off(&out, |_| 0.5) <= off(&s.raw(), |_| 0.5) + 1e-6, "{w} x {h}: noisier than it was");
        }
        let s = Shot::new(64, 64, 4, 0.2, |_, _| 0.5);
        assert!(!Denoiser::default().run(&s.noisy(), &|| true));
    }
}

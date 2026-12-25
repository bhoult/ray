//! The CPU renderer: a tile pass over the frame on all cores (16 x 16 tiles,
//! eight pixels of a row at a time, as in fraktal256), progressive
//! accumulation while nothing changes, then the post passes (bloom, edge AA,
//! tone mapping, the cost heat map, the selection outline) into 8-bit pixels.
//!
//! Every frame also measures what it cost: cycles per pixel (the heat map) and
//! cycles and evaluations per object (the cost table).

pub mod atmos;
pub mod nurbs;
pub mod pattern;
pub mod denoise;
mod post;
pub mod shade;
pub mod temporal;
pub mod trace;
pub mod vm;
pub mod volume;
pub mod weather;

use crate::camera::Camera;
use crate::gpu::{self, Gpu};
use crate::math::Vec3;
use crate::pool::Shared;
use crate::scene::{Env, Scene};
use crate::settings::{Device, Mode, Settings};
use crate::simd::{F8, I8, M8, V8};
use rayon::prelude::*;
use shade::{Rng8, lowbias, unit};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
pub use vm::ObjCost;

pub const TILE: usize = 16;
/// The object id of a pixel where the sky was seen through a cloud (-1:
/// clear sky).
pub const CLOUDED_SKY: i32 = -2;

/// A pass that may be given up for a newer view (`Renderer::stop`) can stop
/// part way: a view that starts to move while the still image gathers
/// samples then waits for a chunk, not for a pass (at 4K a pass takes a
/// tenth to a fifth of a second). The CPU's jobs each look whether to go on;
/// the GPU cannot be stopped inside a dispatch, so its bands go in chunks of
/// about this many milliseconds, each a run of the order the bands are dealt
/// in (band_order), which is spread over the whole picture.
///
/// Chunks cost the GPU: each ends when its slowest pixels do, with the rest
/// of the GPU idle by then (in one dispatch other pixels fill that time).
/// Measured at 4K, ten chunks of 8 ms made its part a quarter slower. (And
/// the CPU's part must not be cut up with them: slices of two or three bands
/// took twice as long, a few tiles through glass or deep in a fractal
/// holding each one up.) So only passes someone may be waiting on are
/// chunked (the viewer: while there is input), not a long unattended
/// accumulation.
const SLICE_MS: f32 = 25.0;
/// The fewest bands of a chunk.
const SLICE_BANDS: usize = 8;

/// A view in motion that does not change (the next is late): its frames are
/// gathered (temporal.rs) this many times, and then it is done.
const GATHERED_ALIKE: u32 = 2 * temporal::PHASES as u32;

/// How urgently a newer view waits (`Renderer::stop`): one that starts the
/// image anew ends a pass that only adds samples to the old one; one of a
/// view in motion ends a still view's first pass too.
pub const STOP_SAMPLES: u8 = 1;
pub const STOP_STILL: u8 = 2;

/// Rows of a tile per CPU job: small, so that one costly tile (a fractal
/// seen through glass, say) is shared by several threads instead of holding
/// up the frame on one.
const JOB_ROWS: usize = 2;

/// What every shader of a frame reads.
pub struct Ctx<'a> {
    pub scene: &'a Scene,
    pub env: &'a Env,
    pub s: &'a Settings,
    pub cam: &'a Camera,
    /// the pixel footprint per metre, times `detail`: how wide a ray is
    pub cone: f32,
    /// the same as the camera's rays march and shade by: hit threshold per
    /// metre (a gathered frame's: the gathered picture's pixels, `cone` its
    /// own, which the sky's stars are drawn as wide as)
    pub near: f32,
    /// count cycles per object
    pub profile: bool,
    pub waves: &'a Waves,
    /// per object, the log of the detail its fractals resolve this frame
    /// (fractal_detail; none: their own iteration counts)
    pub detail: &'a [f32],
    /// where the headlight is this frame, from the camera (shade::lamp)
    pub lamp: Vec3,
    /// the frame's anchor, the camera's position: rays carry their offset
    /// from it (Ray.od), surfaces theirs (Surf.dp)
    pub anchor: Vec3,
    /// per object, its anchor table this frame (anchors; empty: none)
    pub tables: &'a [Vec<f32>],
    /// the cost view: per object, its price on the colour ramp (0 cheapest,
    /// 1 dearest; empty outside that view)
    pub prices: &'a [f32],
    /// depth of field: the lens's radius and the distance in focus, metres
    /// (zeros: a pinhole)
    pub lens: [f32; 2],
    /// a frame gathered with others (temporal.rs): which of its round, 1 on
    /// (0: one of its own)
    pub phase: u32,
}

impl Ctx<'_> {
    /// Readies `regs` to evaluate object `i`: its detail and anchor table.
    #[inline(always)]
    pub fn prepare(&self, regs: &mut vm::Regs, i: usize) {
        regs.ln_thr = self.lod(i);
        // SAFETY: the frame's tables outlive this Ctx and so the evaluations
        // made with it; every object's evaluation comes through here first
        unsafe { regs.set_table(self.tables.get(i).map_or(&[], Vec::as_slice)) };
    }

    /// Regs.ln_thr for evaluating object `i`.
    #[inline(always)]
    pub fn lod(&self, i: usize) -> f32 {
        self.detail.get(i).copied().unwrap_or(f32::INFINITY)
    }
}

/// The detail each object's fractals resolve this frame (the log of a
/// threshold in world metres; infinite for the rest): two pixels at the
/// camera's distance from its nearest surface. One value for every ray,
/// normal, shadow and AO sample of the frame: iterations that changed along
/// a ray made walls of the tunnels the camera was in (a finer level's hole
/// is solid at the coarser ones).
fn fractal_detail(scene: &Scene, cam: &Camera, s: &Settings, cone: f32, tables: &[Vec<f32>]) -> Vec<f32> {
    let mut out = vec![f32::INFINITY; scene.objects.len()];
    if !s.fractal_detail {
        return out;
    }
    let mut regs = vm::Regs::new();
    // (at the camera, `fine` from the anchor: exact where it has a table)
    regs.dp = V8::splat(cam.fine);
    for (i, o) in scene.objects.iter().enumerate() {
        let crate::scene::Shape::Sdf(prog) = &o.shape else { continue };
        if !prog.lod {
            continue;
        }
        let (lo, hi, p) = (o.aabb.min, o.aabb.max, cam.pos);
        let fine = trace::grain((p - o.org).length());
        let inside = p.x >= lo.x && p.y >= lo.y && p.z >= lo.z && p.x <= hi.x && p.y <= hi.y && p.z <= hi.z;
        let d = if inside {
            // (its finest: the camera may be in a tunnel only that has)
            regs.ln_thr = -1e30;
            // SAFETY: `tables` outlives this function's evaluations
            unsafe { regs.set_table(tables.get(i).map_or(&[], Vec::as_slice)) };
            vm::eval(prog, V8::splat(p - o.org), &mut regs, false).0.lane(0).abs()
        } else {
            (lo - p).max(p - hi).max(Vec3::ZERO).length()
        };
        let fine = if prog.anchored && tables.get(i).is_some_and(|t| !t.is_empty()) { 1.0e-12 } else { fine };
        out[i] = (d * cone).max(fine).ln();
    }
    out
}

/// What each object's shape costs: nanoseconds per evaluation of its
/// distance at eight points in its box (around the camera for unbounded
/// ones), at the frame's fractal detail and anchoring, the best of three
/// runs (Mode::Cost paints them). NURBS are measured exactly, as rays pay.
pub fn prices(ctx: &Ctx) -> Vec<f32> {
    const RUNS: usize = 3;
    const EVALS: usize = 24;
    let mut regs = vm::Regs::new();
    let cam = ctx.cam.pos;
    ctx.scene
        .objects
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let (lo, hi) = (o.aabb.min, o.aabb.max);
            let finite = lo.is_finite() && hi.is_finite() && (hi - lo).max_comp() < 1e6;
            let (lo, hi) = if finite { (lo, hi) } else { (cam - Vec3::splat(20.0), cam + Vec3::splat(20.0)) };
            // eight points per evaluation, spread through the box
            let at = |k: usize| {
                let u = |c: u32| F8::from_array(std::array::from_fn(|l| ((k * 8 + l) as u32).wrapping_mul(0x9e3779b9).wrapping_add(c).wrapping_mul(0x85ebca6b) as f32 / u32::MAX as f32));
                let (x, y, z) = (u(1), u(2), u(3));
                V8::new(x.mul_add(F8::splat(hi.x - lo.x), F8::splat(lo.x)), y.mul_add(F8::splat(hi.y - lo.y), F8::splat(lo.y)), z.mul_add(F8::splat(hi.z - lo.z), F8::splat(lo.z)))
            };
            let pts: Vec<V8> = (0..EVALS).map(at).collect();
            let mut best = f64::MAX;
            for _ in 0..RUNS {
                let t0 = std::time::Instant::now();
                for p in &pts {
                    let d = trace::object_dist(ctx, &mut regs, i, *p, *p - V8::splat(ctx.anchor), F8::splat(trace::BIG), M8::none_set(), false);
                    std::hint::black_box(d);
                }
                best = best.min(t0.elapsed().as_nanos() as f64 / EVALS as f64);
            }
            best as f32
        })
        .collect()
}

/// Where the cost view's ramp starts: the cheapest objects a dark blue, not
/// the near-black of empty space.
pub const PRICE_RAMP_START: f32 = 0.15;

/// Prices on the colour ramp: logarithmic from the cheapest object to the
/// dearest.
fn price_ramp(prices: &[f32]) -> Vec<f32> {
    let lo = prices.iter().copied().filter(|p| *p > 0.0).fold(f32::INFINITY, f32::min).max(0.1);
    let hi = prices.iter().copied().fold(0.0f32, f32::max).max(lo * 1.0001);
    prices.iter().map(|p| ((p.max(lo) / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0).mul_add(1.0 - PRICE_RAMP_START, PRICE_RAMP_START)).collect()
}

/// Each object's anchor table this frame (sdf::Program::anchors): its
/// anchored ops worked out in f64 at the camera, so that the frame's samples
/// only add their offset from it, which f32 holds finely near the camera.
/// Only for objects the camera is in (or nearly): from outside, the pixels
/// are coarser than f32 anyway.
fn anchors(scene: &Scene, cam: &Camera) -> Vec<Vec<f32>> {
    use crate::scene::sdf::AnchorKind;
    scene
        .objects
        .iter()
        .map(|o| {
            let crate::scene::Shape::Sdf(prog) = &o.shape else { return Vec::new() };
            let (lo, hi, p) = (o.aabb.min, o.aabb.max, cam.pos);
            let m = (hi - lo) * 0.05;
            let (lo, hi) = (lo - m, hi + m);
            let near = p.x >= lo.x && p.y >= lo.y && p.z >= lo.z && p.x <= hi.x && p.y <= hi.y && p.z <= hi.z;
            if prog.anchors.is_empty() || !near {
                return Vec::new();
            }
            let k0 = [p.x as f64 - o.org.x as f64, p.y as f64 - o.org.y as f64, p.z as f64 - o.org.z as f64];
            let mut t = vec![0.0f32; prog.table_len];
            for a in &prog.anchors {
                let k = a.xf.apply(k0);
                let e = &mut t[a.at as usize..];
                match a.kind {
                    AnchorKind::Menger => menger_entry(&a.xf, k, e),
                    // the normal in the object's frame, and the anchor's distance
                    AnchorKind::Slice { n, off } => {
                        for c in 0..3 {
                            e[c] = (0..3).map(|r| a.xf.a[r][c] * n[r] as f64).sum::<f64>() as f32;
                        }
                        e[3] = ((0..3).map(|r| n[r] as f64 * k[r]).sum::<f64>() - off as f64) as f32;
                    }
                }
            }
            t
        })
        .collect()
}

/// A Menger sponge's anchor table entry (vm.rs menger_anchored) for the
/// anchor at `k` in its frame: the map from the object's frame, the box from
/// the anchor, and per level and axis the straight stretch of the fold the
/// anchor is on (the fold minus 1 there, its slope, the offsets it holds
/// between) and the anchor's residue.
fn menger_entry(xf: &crate::scene::sdf::Xf, k: [f64; 3], e: &mut [f32]) {
    for r in 0..3 {
        for c in 0..3 {
            e[r * 3 + c] = xf.a[r][c] as f32;
        }
    }
    for i in 0..3 {
        e[9 + i] = (k[i].abs() - 1.0) as f32;
        e[12 + i] = if k[i] < 0.0 { -1.0 } else { 1.0 };
    }
    for lvl in 0..crate::scene::sdf::MENGER_LEVELS {
        let half_s = 0.5 * 3f64.powi(lvl as i32);
        for i in 0..3 {
            let x = k[i] * half_s;
            let a0 = x - x.floor();
            // |1 - 3 |2a - 1|| - 1 is straight between 0, 1/3, 1/2, 2/3 and 1
            let (lo, hi, g0, slope) = if a0 < 1.0 / 3.0 {
                (0.0, 1.0 / 3.0, 1.0 - 6.0 * a0, -6.0)
            } else if a0 < 0.5 {
                (1.0 / 3.0, 0.5, 6.0 * a0 - 3.0, 6.0)
            } else if a0 < 2.0 / 3.0 {
                (0.5, 2.0 / 3.0, 3.0 - 6.0 * a0, -6.0)
            } else {
                (2.0 / 3.0, 1.0, 6.0 * a0 - 5.0, 6.0)
            };
            let o = 15 + (lvl * 3 + i) * 5;
            e[o..o + 5].copy_from_slice(&[g0 as f32, (slope * half_s) as f32, ((lo - a0) / half_s) as f32, ((hi - a0) / half_s) as f32, a0 as f32]);
        }
    }
}

/// The water's motion at a moment: the clock its ripples are timed by, the
/// clock its waves drift by (0 holds them still), and the ripples spreading
/// from where things moved through the surface; and the rain's clock.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Waves {
    pub time: f32,
    pub wave_time: f32,
    pub ripples: Vec<Ripple>,
    pub rain: weather::Clock,
}

/// Still water.
pub const STILL: &Waves = &Waves { time: 0.0, wave_time: 0.0, ripples: Vec::new(), rain: weather::Clock { t: 0.0, round: 0 } };

/// A ring spreading over the water from (`x`, `z`), started at time `t0`,
/// `amp` metres high at first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ripple {
    pub x: f32,
    pub z: f32,
    pub t0: f32,
    pub amp: f32,
}

/// The most ripples on the water at once.
pub const MAX_RIPPLES: usize = 32;
/// A ripple's ring speed (m/s), fading (per second) and wave number (radians per metre).
pub const RIPPLE_SPEED: f32 = 0.9;
pub const RIPPLE_FADE: f32 = 1.3;
pub const RIPPLE_K: f32 = 15.7;
/// How many ring widths from its ring a ripple is left out (its height there
/// is e^-12.25 of its crest's).
pub const RIPPLE_REACH: f32 = 3.5;

impl Ripple {
    /// Its height `age` seconds after it started.
    pub fn height(&self, age: f32) -> f32 {
        self.amp * (-RIPPLE_FADE * age.max(0.0)).exp()
    }

    /// Whether it still shows at `time`.
    pub fn alive(&self, time: f32) -> bool {
        self.height(time - self.t0) > 5e-4
    }
}

/// How a frame is presented (none of this restarts accumulation).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct View {
    /// outline these objects (first, one past the last)
    pub selected: Option<(u32, u32)>,
    /// or, with several things selected, each of these by itself
    pub each: Option<std::sync::Arc<[(u32, u32)]>>,
    /// show the cost heat map instead of the image
    pub heat: bool,
    /// measure each object's cost
    pub profile: bool,
    /// the stars twinkle as at this time (seconds)
    pub twinkle: Option<f32>,
}

/// The frame: accumulated and averaged HDR planes, object ids, cost,
/// and the 8-bit output. Planes are padded to a width that is a multiple of 64
/// and a height that is a multiple of 16 (tiles and bloom octets); only
/// `w` x `h` is shown.
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub pw: usize,
    pub ph: usize,
    /// the sums of each pixel's samples, red, green and blue; and one over
    /// how many samples they hold: a pixel's colour is its sum times `inv`.
    /// (The colours were planes of their own, written beside the sums by
    /// every pass: three of a frame's eight planes, 77 MB of a 4K view's,
    /// to save the post pass a multiplication a pixel.)
    acc: [Vec<f32>; 3],
    inv: f32,
    /// the object each primary ray hit (-1: sky)
    pub ids: Vec<i32>,
    /// cycles spent on each pixel in the last traced frame: there only
    /// while the cost heat map is shown (`heat_plane`), empty otherwise.
    /// Nothing else reads it, and it is a plane of a frame's few (26 MB of
    /// a 4K view's) that every pass of the CPU's wrote
    pub cost: Vec<f32>,
    /// of every pass, the mean over the channels of its sum squared, by its
    /// samples: how far the passes are apart, which is the noise the filter
    /// goes by (denoise.rs). There only while a still view with few samples
    /// is to be filtered, and of how many passes
    squares: Vec<f32>,
    passes: u32,
    /// one over three times the samples of the pass in hand, while its
    /// squares are added up
    measure: Option<f32>,
    /// the filtered picture, and the samples it was made from (0: none is
    /// there, and the picture shown is the samples' own)
    denoiser: denoise::Denoiser,
    calm: u32,
    /// what the filtered picture in `out` was finished with: while neither
    /// changes, the passes that go on under it need not finish it again
    look: Option<(Settings, View)>,
    /// 0xAARRGGBB, `pw` x `ph`
    pub out: Vec<u32>,
    bloom: post::Bloom,
}

impl Frame {
    pub fn new(w: usize, h: usize) -> Frame {
        let (w, h) = (w.max(8), h.max(8));
        let pw = w.next_multiple_of(64);
        let ph = h.next_multiple_of(TILE);
        // eight floats of slack: the composite reads one pixel past the end
        let n = pw * ph + 8;
        let plane = || vec![0.0f32; n];
        Frame {
            w,
            h,
            pw,
            ph,
            acc: [plane(), plane(), plane()],
            inv: 1.0,
            ids: vec![-1; n],
            cost: Vec::new(),
            squares: Vec::new(),
            passes: 0,
            measure: None,
            denoiser: Default::default(),
            calm: 0,
            look: None,
            out: vec![0u32; pw * ph],
            bloom: post::Bloom::new(pw, ph),
        }
    }

    /// The frame at another size, in the memory it has where that is
    /// enough (the moving view's frame: its size follows the frame rate
    /// asked for, and a new frame each time cost a frame's time in page
    /// faults). What it held is lost: the next pass starts the image anew.
    pub fn resize(&mut self, w: usize, h: usize) {
        let (w, h) = (w.max(8), h.max(8));
        let pw = w.next_multiple_of(64);
        let ph = h.next_multiple_of(TILE);
        let n = pw * ph + 8;
        fn fit<T: Copy>(v: &mut Vec<T>, n: usize, slack: usize, zero: T) {
            if n > v.capacity() {
                // (no copy of what is to be overwritten)
                *v = vec![zero; n];
            } else {
                v.resize(n, zero);
                v[n - slack..].fill(zero);
            }
        }
        for plane in self.acc.iter_mut() {
            fit(plane, n, 8, 0.0);
        }
        if !self.cost.is_empty() {
            fit(&mut self.cost, n, 8, 0.0);
        }
        fit(&mut self.ids, n, 8, -1);
        fit(&mut self.out, pw * ph, 0, 0);
        self.bloom = post::Bloom::new(pw, ph);
        self.unfiltered();
        (self.w, self.h, self.pw, self.ph) = (w, h, pw, ph);
    }

    /// The plane of the passes' squares is there, for a pass to be added
    /// after `samples` samples; and how many passes are in it. Samples
    /// gathered without it (the view moved until now, the filter was off)
    /// count as one pass of so many.
    fn measured(&mut self, samples: u32) -> u32 {
        let n = self.pw * self.ph + 8;
        if self.squares.len() != n {
            (self.squares, self.passes) = (vec![0.0; n], 0);
        }
        if samples > 0 && self.passes == 0 {
            let per = 1.0 / (3 * samples) as f32;
            let [r, g, b] = &self.acc;
            self.squares.par_chunks_mut(4096).enumerate().for_each(|(k, to)| {
                for (i, q) in (k * 4096..).zip(to) {
                    *q = (r[i] * r[i] + g[i] * g[i] + b[i] * b[i]) * per;
                }
            });
            self.passes = 1;
        }
        self.passes
    }

    /// The filter's memory given back: the picture is the samples' own.
    fn unfiltered(&mut self) {
        (self.squares, self.passes, self.measure, self.calm) = (Vec::new(), 0, None, 0);
        self.denoiser.free();
    }

    /// The pixels' cost plane: made (`on`, the cost heat map is shown) or
    /// let go. True when it was not there and now is: nothing has been
    /// written into it yet, so a pass is traced now to fill it.
    fn heat_plane(&mut self, on: bool) -> bool {
        let n = self.pw * self.ph + 8;
        match (on, self.cost.len() == n) {
            (true, false) => {
                self.cost = vec![0.0; n];
                true
            }
            (false, _) if !self.cost.is_empty() => {
                self.cost = Vec::new();
                false
            }
            _ => false,
        }
    }

    /// The visible pixels as RGBA bytes.
    pub fn rgba(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.w * self.h * 4);
        for row in 0..self.h {
            for &p in &self.out[row * self.pw..][..self.w] {
                v.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 255]);
            }
        }
        v
    }

    pub fn write_png(&self, path: &std::path::Path) -> Result<(), String> {
        write_png(path, self.w, self.h, &self.rgba())
    }
}

pub fn write_png(path: &std::path::Path, w: usize, h: usize, rgba: &[u8]) -> Result<(), String> {
    write_png_text(path, w, h, rgba, &[])
}

/// A PNG with text in it: each (keyword, text, compressed) an iTXt chunk,
/// ahead of the pixels (a reader finds them without decoding the image).
pub fn write_png_text(path: &std::path::Path, w: usize, h: usize, rgba: &[u8], text: &[(&str, &str, bool)]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    // fdeflate: some 20 times faster than the default, files a sixth larger
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    for &(key, t, compressed) in text {
        let mut c = png::text_metadata::ITXtChunk::new(key, t);
        c.compressed = compressed;
        wr.write_text_chunk(&c).map_err(|e| e.to_string())?;
    }
    wr.write_image_data(rgba).map_err(|e| e.to_string())
}

/// The iTXt texts of a PNG under `keys`, in their order (None: not in it);
/// only the chunks ahead of the pixels are read.
pub fn png_text<R: std::io::BufRead + std::io::Seek>(r: R, keys: &[&str]) -> Result<Vec<Option<String>>, String> {
    let reader = png::Decoder::new(r).read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    keys.iter()
        .map(|k| info.utf8_text.iter().find(|c| c.keyword == *k).map(|c| c.get_text().map_err(|e| e.to_string())).transpose())
        .collect()
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    /// time of this frame's trace pass and post pass
    pub trace_ms: f32,
    pub post_ms: f32,
    /// samples per pixel accumulated so far, and those of the last pass
    pub samples: u32,
    pub spp: u32,
    /// march iterations per primary ray
    pub steps: f32,
    /// primary rays per second, millions
    pub mrays: f32,
    /// whether this frame traced (false: converged, only post ran)
    pub traced: bool,
    /// cycles per pixel at the top of the heat map's scale
    pub heat_max: f32,
    /// all cycles the last traced frame spent, over all threads
    pub cycles: u64,
    /// share of the rows the GPU traced, and how long each device took (ms)
    pub gpu_share: f32,
    pub gpu_ms: f32,
    pub cpu_ms: f32,
    /// the chunks the GPU's rows went in (one, unless the pass may be given
    /// up or the GPU was done with its share before the CPU with the rest)
    pub gpu_chunks: u32,
    /// with depth of field: the distance in focus, metres (0: a pinhole)
    pub focus: f32,
    /// a still picture with few samples, to be filtered (settings
    /// `denoise`); the samples the filtered picture shown was made from (0:
    /// it is as traced), and how long the filter took
    pub grainy: bool,
    pub denoised: u32,
    pub denoise_ms: f32,
}

impl FrameStats {
    /// The samples behind the picture shown, which is asked for one with so
    /// many (a screenshot): those traced, or where it is to be filtered the
    /// ones the filter has had.
    pub fn settled(&self) -> u32 {
        if self.grainy { self.denoised } else { self.samples }
    }
}

#[derive(Clone, PartialEq)]
struct Key {
    pose: [f32; 18],
    s: Settings,
    env: Env,
    w: usize,
    h: usize,
    scene_id: u64,
    waves: Waves,
    /// the cost heat map or profiling: traced on the CPU alone, timed (an
    /// image the GPU drew has no costs: it is traced again)
    timed: bool,
    /// a frame gathered with others: its samples lie aside of the pixels'
    /// middles, and its objects are packed with their distances
    gathered: bool,
}

pub struct Renderer {
    pub frame: Option<Frame>,
    key: Option<Key>,
    samples: u32,
    /// the frame of the other kind of view, and where its accumulation was:
    /// the still view's while the view moves at fewer pixels, the moving
    /// view's while it stands (going from one to the other allocates
    /// nothing, and a still view come back to unchanged goes on gathering
    /// samples); `apart`: the one in hand is the moving view's own
    /// (`view_kind`), the spare the still view's
    other: (Option<Frame>, Option<Key>, u32),
    apart: bool,
    /// the view in hand is one in motion: its first pass is never given up
    live: bool,
    /// a view in motion: the size the view has, for its frames to be
    /// gathered into a picture of (about) that size (temporal.rs). None:
    /// each frame is shown as it is
    pub gather: Option<(usize, usize)>,
    gathered: temporal::Temporal,
    /// the last pass's picture is the gathered one (`picture`)
    of_many: bool,
    /// how urgently a newer view waits (STOP_SAMPLES, STOP_STILL; 0: none
    /// does), set from another thread while a pass runs: the pass is then
    /// traced in slices and given up between two of them (`stopped`). None:
    /// every pass is traced whole
    pub stop: Option<Arc<AtomicU8>>,
    /// the last pass was given up: the frame is not one to show, and the
    /// next pass starts the image anew
    pub stopped: bool,
    /// the last whole pass's milliseconds a pixel (the slices' size)
    pixel_ms: f32,
    pub stats: FrameStats,
    /// per object (scene order): what the last traced frame spent on it
    pub costs: Vec<ObjCost>,
    /// the cost view: per object, nanoseconds per evaluation of its shape
    /// (prices), measured when the view starts anew
    pub prices: Vec<f32>,
    /// the GPU half, when there is a GPU
    pub gpu: Option<Gpu>,
    /// the share of the bands the GPU gets, balanced so both finish together
    split: f32,
    /// what a pixel took each device the last time both were timed
    /// (milliseconds a sample; the CPU's with all its threads on one band;
    /// 0: not timed), and for how many more passes the CPU sits out when
    /// its one band would outlast the GPU's doing them all (`cpu_sits_out`),
    /// and how long that rest was
    gpu_px: f32,
    cpu_px: f32,
    cpu_out: u32,
    cpu_out_for: u32,
    /// the GPU's pace and the scene's size (objects, volumes) when that
    /// rest began: it ends when either is far from it (`rest_over`)
    rest_gpu_px: f32,
    rest_scene: (usize, usize),
    /// what each band cost the CPU the last time it traced it (cycles a
    /// sample; 0: it has not): the CPU takes the costliest of its bands
    /// first
    band_cost: Vec<f32>,
}

impl Default for Renderer {
    fn default() -> Renderer {
        // a GPU usually traces much faster than the CPU: start there and adapt
        Renderer {
            frame: None,
            key: None,
            samples: 0,
            other: (None, None, 0),
            apart: false,
            live: false,
            gather: None,
            gathered: Default::default(),
            of_many: false,
            stop: None,
            stopped: false,
            pixel_ms: 0.0,
            stats: FrameStats::default(),
            costs: Vec::new(),
            prices: Vec::new(),
            gpu: None,
            split: 0.9,
            gpu_px: 0.0,
            cpu_px: 0.0,
            cpu_out: 0,
            cpu_out_for: 0,
            rest_gpu_px: 0.0,
            rest_scene: (0, 0),
            band_cost: Vec::new(),
        }
    }
}

/// The order a pass's `n` bands are dealt out in (Pool): counting with the
/// bits reversed, so that any run of it, from either end, is spread over
/// the whole picture and costs about what any other run as long does.
fn band_order(n: usize) -> Vec<u32> {
    let bits = usize::BITS - n.saturating_sub(1).leading_zeros();
    if bits == 0 {
        return (0..n as u32).collect();
    }
    (0..1usize << bits).map(|i| i.reverse_bits() >> (usize::BITS - bits)).filter(|&b| b < n).map(|b| b as u32).collect()
}

/// A pass's bands, dealt out as it is traced: the GPU takes runs from the
/// front of the order, the CPU a band at a time from the back, until none
/// is left. Neither waits while there are bands to take, whatever each
/// turns out to cost: with a share fixed before the pass, the one that
/// finished first waited (a third of the pass in showcase, whose rows
/// differ twentyfold in cost: a comb of every fourth band took 18 ms or 80
/// by where it fell, and the share never settled).
struct Pool<'a> {
    order: &'a [u32],
    /// `order[.0 .. .1]` is not taken yet
    left: Mutex<(usize, usize)>,
}

impl<'a> Pool<'a> {
    fn new(order: &'a [u32]) -> Pool<'a> {
        Pool { order, left: Mutex::new((0, order.len())) }
    }

    /// Up to `k` bands for the GPU.
    fn front(&self, k: usize) -> &'a [u32] {
        let mut l = self.left.lock().unwrap();
        let k = k.min(l.1 - l.0);
        let run = &self.order[l.0..l.0 + k];
        l.0 += k;
        run
    }

    /// The `k` bands the GPU took last, back again (it could not trace
    /// them): only the GPU takes from the front, so they are those.
    fn put_back(&self, k: usize) {
        self.left.lock().unwrap().0 -= k;
    }

    /// A band for the CPU.
    fn back(&self) -> Option<u32> {
        let mut l = self.left.lock().unwrap();
        (l.1 > l.0).then(|| {
            l.1 -= 1;
            self.order[l.1]
        })
    }

    /// The bands not taken yet.
    fn left(&self) -> usize {
        let l = self.left.lock().unwrap();
        l.1 - l.0
    }
}

/// The work a CPU thread takes from its band at a time, cycles (about 70
/// microseconds): enough that the lock it takes them under does not count.
const GRAB_CYCLES: f32 = 300_000.0;

/// What one more chunk costs the GPU besides its bands (the submit, the
/// kernel's start, the copy back): milliseconds, measured on small frames.
const CHUNK_MS: f32 = 1.5;

/// The GPU has traced its share and `left` bands are not taken yet: how
/// many more it takes, at `gpu` milliseconds a band so far and the CPU at
/// `cpu` (all its threads; infinite: the CPU takes no part). A chunk of k is
/// done after CHUNK_MS + k x gpu, and the CPU has the other left - k done
/// after (left - k) x cpu: the k with which the last of them is done
/// soonest, none unless that is sooner than the CPU doing them all.
fn more_for_gpu(left: usize, gpu: f32, cpu: f32) -> usize {
    if cpu == f32::INFINITY {
        return left;
    }
    if !(gpu > 0.0 && cpu > 0.0) || left == 0 {
        return 0;
    }
    let ends = |k: usize| (CHUNK_MS + k as f32 * gpu).max((left - k) as f32 * cpu);
    // (both end together at this k: the whole numbers either side of it)
    let even = ((left as f32 * cpu - CHUNK_MS) / (gpu + cpu)).clamp(1.0, left as f32);
    let (a, b) = (even.floor() as usize, (even.ceil() as usize).min(left));
    let k = if ends(b) < ends(a) { b } else { a };
    // (a quarter of a millisecond to spare: not for nothing)
    if ends(k) + 0.25 < left as f32 * cpu { k } else { 0 }
}

/// Whether the CPU had better sit a pass out: its one band (a band is the
/// least it takes, `band` pixel samples, at `cpu` milliseconds each with all
/// its threads) would be done later than the GPU with every band of the
/// pass (`all` pixel samples at `gpu` each, and a chunk's own cost), by a
/// tenth or more. So it is in a scene the CPU traces far slower than the
/// GPU, drawn small: NURBS in booleans, a moving view at 642 x 391, where
/// the CPU's one band of 25 took 50 ms and the GPU's 24 took 20.
fn cpu_sits_out(cpu: f32, gpu: f32, band: usize, all: usize) -> bool {
    cpu > 0.0 && gpu > 0.0 && cpu * band as f32 > (gpu * all as f32 + CHUNK_MS) * 1.1
}

/// How many passes the CPU sits out before it is timed again (its pace
/// may have changed with the view), and the most: twice as long each time
/// it is found as slow again.
const CPU_OUT: u32 = 120;
const CPU_OUT_MOST: u32 = 1920;

/// Whether the CPU's rest is over before its passes are: what it was
/// decided on is no longer there. Another scene (as many objects and
/// volumes as when the rest began is the same one, or near enough), or the
/// GPU's pace at half or double what it was then (the view has turned to
/// something else): the CPU's pace, not timed while it sits out, may be
/// another too.
fn rest_over(gpu: f32, gpu_then: f32, scene: (usize, usize), scene_then: (usize, usize)) -> bool {
    scene != scene_then || !(gpu > gpu_then * 0.5 && gpu < gpu_then * 2.0)
}

/// How many chunks the GPU's `bands` bands of a pass of `pixels` pixels go
/// in, at `pixel_ms` milliseconds a pixel last time (0: not known yet, a
/// few): about SLICE_MS each, of SLICE_BANDS bands at least.
fn slice_count(pixels: usize, pixel_ms: f32, bands: usize) -> usize {
    let n = if pixel_ms > 0.0 { (pixels as f32 * pixel_ms / SLICE_MS).round() as usize } else { 4 };
    n.clamp(1, (bands / SLICE_BANDS).max(1))
}

/// The GPU frame's mode and flags (lib.wgsl's Frame `mode` and `flags`): what
/// its kernel is built for.
pub(crate) fn gpu_spec(scene: &Scene, s: &Settings) -> gpu::Spec {
    let mode = match s.mode {
        Mode::Direct => 0,
        Mode::PathTrace => 1,
        Mode::Normals => 2,
        Mode::Albedo => 3,
        Mode::Depth => 4,
        Mode::Steps => 5,
        Mode::Cost => 6,
    };
    let flags = s.shadows as u32
        | (s.soft_shadows as u32) << 1
        | (s.ao as u32) << 2
        | (s.lights as u32) << 3
        | (s.light_shadows as u32) << 4
        | (s.fog as u32) << 5
        | ((s.clouds && scene.env.clouds > 0.0) as u32) << 6
        | (scene.water.is_some() as u32) << 7
        | ((scene.env.sky == crate::scene::Sky::Stars) as u32) << 8
        | ((scene.env.sky == crate::scene::Sky::Off) as u32) << 9
        | (!s.fractal_detail as u32) << 10
        | (s.headlight_shadows as u32) << 11;
    gpu::Spec { mode, flags }
}

/// The uniform block of the GPU shader (lib.wgsl's Frame) for this frame.
#[allow(clippy::too_many_arguments)]
fn gpu_params(ctx: &Ctx, lay: &gpu::codegen::Layout, tables: &[u32], base: u32, spp: u32, width: usize, rows: usize, patch: bool) -> gpu::FrameParams {
    let c = ctx.cam;
    let e = ctx.env;
    let s = ctx.s;
    let mut w: Vec<u32> = Vec::with_capacity(64);
    let mut v4 = |v: Vec3, x: u32| w.extend([v.x.to_bits(), v.y.to_bits(), v.z.to_bits(), x]);
    v4(c.pos, c.kx.to_bits());
    v4(c.f, c.bx.to_bits());
    v4(c.r, c.ky.to_bits());
    v4(c.u, c.by.to_bits());
    v4(e.sun_dir, (e.fog * s.fog_strength.max(0.0)).to_bits());
    v4(e.sun_col, e.clouds.to_bits());
    v4(e.amb_col, e.ambient.to_bits());
    v4(e.sky_zen, ctx.cone.to_bits());
    v4(e.sky_hor, s.max_dist.to_bits());
    v4(e.fog_col, s.ao_radius.to_bits());
    let (wl, wc) = ctx.scene.water.unwrap_or((0.0, Vec3::ZERO));
    v4(wc, wl.to_bits());
    let spec = gpu_spec(ctx.scene, s);
    w.extend([spec.mode, s.bounces, s.max_steps, spec.flags]);
    // (the pass's samples: Gpu::dispatch writes these two words for each)
    let sample_at = w.len() + 1;
    w.extend([s.shadow_hardness.to_bits(), 0, base, width as u32]);
    w.extend([lay.n_objects, lay.off_objects, lay.n_nodes, lay.off_nodes]);
    w.extend([lay.off_items, lay.n_unbounded, lay.off_unbounded, lay.off_mats]);
    w.extend([lay.n_lights, lay.off_lights, lay.n_emitters, lay.off_emitters]);
    w.extend([lay.n_terrains, lay.off_terrains, rows as u32, e.daylight.to_bits()]);
    let wv = ctx.waves;
    let ripples = &wv.ripples[..wv.ripples.len().min(MAX_RIPPLES)];
    w.extend([wv.time.to_bits(), wv.wave_time.to_bits(), ripples.len() as u32, ctx.scene.wave_height.to_bits()]);
    for i in 0..MAX_RIPPLES {
        let r = ripples.get(i).map_or([0.0; 4], |r| [r.x, r.z, r.t0, r.amp]);
        w.extend(r.map(f32::to_bits));
    }
    for (v, x) in [(e.glow_dir, e.night.to_bits()), (e.glow_col, e.moon.to_bits()), (e.moon_dir, ctx.s.headlight.to_bits())] {
        w.extend([v.x.to_bits(), v.y.to_bits(), v.z.to_bits(), x]);
    }
    // (and the lens: its radius and the distance in focus)
    w.extend([lay.n_volumes, lay.off_volumes, ctx.lens[0].to_bits(), ctx.lens[1].to_bits()]);
    // (from the camera: the surfaces' offsets are, Surf.dp)
    let lamp = ctx.lamp;
    w.extend([lamp.x.to_bits(), lamp.y.to_bits(), lamp.z.to_bits(), ctx.s.headlight_reach.max(1e-4).to_bits()]);
    let fine = c.fine;
    w.extend([fine.x.to_bits(), fine.y.to_bits(), fine.z.to_bits(), if ctx.phase > 0 { ctx.phase | near_share(ctx.near / ctx.cone) << 16 } else { 0 }]);
    // (the haze as the render settings make it)
    w.extend([e.haze_col.x.to_bits(), e.haze_col.y.to_bits(), e.haze_col.z.to_bits(), (e.haze * s.haze_strength.max(0.0)).to_bits()]);
    w.extend([e.haze_top.to_bits(), s.haze_detail.clamp(1, shade::HAZE_DETAIL_MAX), s.haze_contrast.to_bits(), ctx.scene.water_mat.map_or(u32::MAX, u32::from)]);
    w.extend([e.wet.to_bits(), e.rain.to_bits(), wv.rain.t.to_bits(), wv.rain.round as u32]);
    // each fractal object's detail this frame (lib.wgsl obj_lod), and its
    // anchor table: the header (whether it has one now) and the table
    // (`patch`: a pass's later slices find them in the buffer already)
    let mut patches = Vec::new();
    // the cost view: each object's place on the ramp (word 11, the box's
    // spare: lib.wgsl M_COST)
    for (i, t) in ctx.prices.iter().enumerate().filter(|_| patch) {
        patches.push((lay.off_objects + (i * gpu::codegen::OBJ) as u32 + 11, vec![t.to_bits()]));
    }
    for (i, o) in ctx.scene.objects.iter().enumerate().filter(|_| patch) {
        let crate::scene::Shape::Sdf(p) = &o.shape else { continue };
        if p.lod {
            let d = ctx.lod(i);
            patches.push((lay.off_objects + (i * gpu::codegen::OBJ) as u32 + 19, vec![if d.is_finite() { d } else { 3.0e38 }.to_bits()]));
        }
        if let Some(&at) = tables.get(i).filter(|&&at| at != 0) {
            let t = ctx.tables.get(i).map_or(&[][..], Vec::as_slice);
            let mut run = Vec::with_capacity(1 + t.len());
            run.push((!t.is_empty() as u32 as f32).to_bits());
            run.extend(t.iter().map(|v| v.to_bits()));
            patches.push((at, run));
        }
    }
    gpu::FrameParams { words: w, width: width as u32, patches, spec, spp, sample_at }
}

/// Adds the GPU's samples for its bands into the frame's sums (`words`:
/// RGB9E5 and object for every pixel, the bands one after the other in the
/// order of `bands`); `fresh`: the sums begin with them.
///
/// This is memory traffic and little else: 8 bytes read and 16 written a
/// pixel, into planes that are far more than the cache holds once the view
/// is large (one thread is nearly as quick at it as all of them). So the
/// GPU's rows of a large view are written past the cache, which spares
/// reading every line that is written over. Under STREAM_PIXELS the planes
/// are in the cache, where the post pass reads them, and writing past it
/// was slower.
fn merge(frame: &mut Frame, words: &[u32], bands: &[u32], fresh: bool) {
    let stream = bands.len() * TILE * frame.pw >= STREAM_PIXELS;
    merge_rows(frame, words, bands, fresh, stream);
}

/// From how many pixels on the GPU's rows are written past the cache: about
/// where their planes (16 bytes a pixel) outgrow it (36 MB here). Under
/// that the post pass finds in the cache what was just written: with the
/// GPU's rows at 1.9 to 2.1 megapixels (playground and water moving in a
/// 4K view), merge and post together took the same or a tenth of a
/// millisecond less written in the cache than past it; at 2.3 and more
/// they are written past it. (When a pixel was 28 bytes, colours and all,
/// the place was 1.2 megapixels: at 0.6 writing past the cache took a
/// third longer, at 1.7 a seventh less.)
const STREAM_PIXELS: usize = 2_200_000;

/// Whether every plane `merge` writes starts on a 16-byte boundary (the
/// allocator's do): then so does each of their rows, which are whole lines
/// of the cache apart, and they can be written past it four pixels at a time.
fn planes_on16(frame: &Frame) -> bool {
    let squares = Some(&frame.squares).filter(|p| !p.is_empty());
    frame.pw.is_multiple_of(4) && frame.acc.iter().chain(squares).map(|p| p.as_ptr() as usize).chain([frame.ids.as_ptr() as usize]).all(|p| p & 15 == 0)
}

/// `merge`, the rows written past the cache if `stream` (and the planes
/// allow it). The pixels' costs are left as they are: the cost heat map is
/// of a frame the CPU traced whole.
fn merge_rows(frame: &mut Frame, words: &[u32], bands: &[u32], fresh: bool, stream: bool) {
    let pw = frame.pw;
    let stream = stream && planes_on16(frame);
    let [a0, a1, a2] = &mut frame.acc;
    let acc = [Shared::new(a0), Shared::new(a1), Shared::new(a2)];
    let ids = Shared::new(&mut frame.ids);
    let measure = frame.measure;
    let squares = Shared::new(&mut frame.squares);
    bands.par_iter().enumerate().for_each(|(bi, &band)| {
        for r in 0..TILE {
            let row = band as usize * TILE + r;
            let src = &words[(bi * TILE + r) * pw * 2..][..pw * 2];
            let at = row * pw;
            // SAFETY: each band's rows belong to this job only; AVX2 is
            // what the crate is built for (.cargo/config.toml); and with
            // `stream` every plane's row starts on a 16-byte boundary
            unsafe {
                let squares = measure.map(|k| (squares.slice(at, pw), k));
                merge_row(src, [acc[0].slice(at, pw), acc[1].slice(at, pw), acc[2].slice(at, pw)], ids.slice(at, pw), squares, fresh, stream);
            }
        }
        if stream {
            // (what was written past the cache is in memory before another
            // thread reads it)
            // SAFETY: SSE is part of every x86-64
            unsafe { std::arch::x86_64::_mm_sfence() };
        }
    });
}

/// One row of the GPU's pixels (`src`: RGB9E5 and object, pixel after
/// pixel) into the planes: the sample added to the sums (`fresh`: the sums
/// begun with it), and the object. Eight pixels at a time, and the rest of
/// the row one by one; `stream`: what is not read here is written past the
/// cache.
///
/// # Safety
/// The CPU has AVX2 (the crate is built for it: .cargo/config.toml), and
/// with `stream` every plane's row starts on a 16-byte boundary.
#[inline]
unsafe fn merge_row(src: &[u32], acc: [&mut [f32]; 3], ids: &mut [i32], squares: Option<(&mut [f32], f32)>, fresh: bool, stream: bool) {
    use std::arch::x86_64::*;
    let n = ids.len();
    assert!(src.len() >= n * 2 && acc.iter().all(|p| p.len() >= n));
    // (the pass's squares, where they are measured: Frame::squares)
    let (pq, per) = match squares {
        Some((q, k)) => {
            assert!(q.len() >= n);
            (q.as_mut_ptr(), k)
        }
        None => (std::ptr::null_mut(), 0.0),
    };
    let measured = !pq.is_null();
    let [ar, ag, ab] = acc;
    let (pr, pg, pb, pi) = (ar.as_mut_ptr(), ag.as_mut_ptr(), ab.as_mut_ptr(), ids.as_mut_ptr());
    // (one pixel: the row's ends)
    let one = |x: usize| {
        let c = gpu::rgb9e5(src[x * 2]);
        // SAFETY: x < n, and every plane's row is n long (above)
        unsafe {
            (*pr.add(x), *pg.add(x), *pb.add(x)) = if fresh { (c[0], c[1], c[2]) } else { (*pr.add(x) + c[0], *pg.add(x) + c[1], *pb.add(x) + c[2]) };
            *pi.add(x) = src[x * 2 + 1] as i32;
            if measured {
                let q = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]) * per;
                *pq.add(x) = if fresh { q } else { *pq.add(x) + q };
            }
        }
    };
    let whole = n / 8 * 8;
    // SAFETY: AVX2 (above); every load and store is of eight pixels within
    // the row, and the streamed ones (four pixels each) start on a 16-byte
    // boundary, as the row does
    unsafe {
        let past = |to: *mut f32, v: __m256| {
            _mm_stream_ps(to, _mm256_castps256_ps128(v));
            _mm_stream_ps(to.add(4), _mm256_extractf128_ps::<1>(v));
        };
        // (the colours of eight pixels, and their objects: 0 2 4 6 of each half)
        let pick = _mm256_setr_epi32(0, 2, 4, 6, 1, 3, 5, 7);
        let (nine, bias) = (_mm256_set1_epi32(511), _mm256_set1_epi32(103));
        let mut x = 0;
        while x < whole {
            let lo = _mm256_permutevar8x32_epi32(_mm256_loadu_si256(src.as_ptr().add(x * 2) as *const __m256i), pick);
            let hi = _mm256_permutevar8x32_epi32(_mm256_loadu_si256(src.as_ptr().add(x * 2 + 8) as *const __m256i), pick);
            let (c, id) = (_mm256_permute2x128_si256::<0x20>(lo, hi), _mm256_permute2x128_si256::<0x31>(lo, hi));
            // (gpu::rgb9e5: nine bits a channel times two to the exponent
            // less 24; the exponent is 0 to 31, so the float's is in range)
            let scale = _mm256_castsi256_ps(_mm256_slli_epi32::<23>(_mm256_add_epi32(_mm256_srli_epi32::<27>(c), bias)));
            let chan = [
                _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_and_si256(c, nine)), scale),
                _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<9>(c), nine)), scale),
                _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<18>(c), nine)), scale),
            ];
            if measured {
                let q = _mm256_fmadd_ps(chan[0], chan[0], _mm256_fmadd_ps(chan[1], chan[1], _mm256_mul_ps(chan[2], chan[2])));
                let (q, to) = (_mm256_mul_ps(q, _mm256_set1_ps(per)), pq.add(x));
                if !fresh {
                    _mm256_storeu_ps(to, _mm256_add_ps(_mm256_loadu_ps(to), q));
                } else if stream {
                    past(to, q);
                } else {
                    _mm256_storeu_ps(to, q);
                }
            }
            for (v, sum) in chan.into_iter().zip([pr, pg, pb]) {
                // (a sum that is added to is read, and so in the cache:
                // written there)
                if !fresh {
                    _mm256_storeu_ps(sum.add(x), _mm256_add_ps(_mm256_loadu_ps(sum.add(x)), v));
                } else if stream {
                    past(sum.add(x), v);
                } else {
                    _mm256_storeu_ps(sum.add(x), v);
                }
            }
            if stream {
                past(pi.add(x) as *mut f32, _mm256_castsi256_ps(id));
            } else {
                _mm256_storeu_si256(pi.add(x) as *mut __m256i, id);
            }
            x += 8;
        }
    }
    (whole..n).for_each(one);
}

/// TSC ticks per microsecond, measured once.
pub fn ticks_per_us() -> f64 {
    use std::sync::OnceLock;
    static T: OnceLock<f64> = OnceLock::new();
    *T.get_or_init(|| {
        let (t0, c0) = (Instant::now(), vm::ticks());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (t1, c1) = (Instant::now(), vm::ticks());
        (c1 - c0) as f64 / ((t1 - t0).as_secs_f64() * 1e6)
    })
}

/// A share (0 to 1) in the 16 bits the GPU has for it (Frame.phase), and back.
fn near_share(share: f32) -> u32 {
    (share * 65535.0).round().clamp(1.0, 65535.0) as u32
}
fn near_of(share: u32) -> f32 {
    share as f32 / 65535.0
}

impl Renderer {
    pub fn new() -> Renderer {
        Renderer::default()
    }

    /// Before a pass of `w` x `h` pixels: whether it is of a view in motion
    /// (`live`) or of one standing still. Each kind keeps its frame when
    /// their sizes differ (a view moves at fewer pixels: the frame rate
    /// asked for), so going back and forth allocates nothing, and the still
    /// view's samples wait for it.
    pub fn view_kind(&mut self, live: bool, w: usize, h: usize) {
        let (w, h) = (w.max(8), h.max(8));
        self.live = live;
        if self.frame.as_ref().is_some_and(|f| f.w == w && f.h == h) {
            // the frame in hand serves this view (a still view in the
            // moving view's frame: the spare, of another size, is of no use)
            if !live && self.apart {
                self.other = (None, None, 0);
                self.apart = false;
            }
            return;
        }
        if live != self.apart {
            std::mem::swap(&mut self.frame, &mut self.other.0);
            std::mem::swap(&mut self.key, &mut self.other.1);
            std::mem::swap(&mut self.samples, &mut self.other.2);
            self.apart = live;
        }
    }

    /// Whether the last pass's picture was gathered.
    pub fn of_many(&self) -> bool {
        self.of_many
    }

    /// Frames gathered of the last pass's view before it (0: none were).
    pub fn rounds(&self) -> u32 {
        if self.of_many { self.gathered.rounds } else { 0 }
    }

    /// The last pass's picture: its frame, or the one it was gathered into.
    pub fn picture(&self) -> Option<&Frame> {
        if self.of_many { self.gathered.frame.as_ref() } else { self.frame.as_ref() }
    }

    /// Renders `w` x `h` pixels of `scene` from `cam`. `scene_id` changes when
    /// the scene does (a reload, an edit); moving water (`waves`) restarts the
    /// accumulation every frame.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        scene: &Scene,
        cam: &Camera,
        s: &Settings,
        w: usize,
        h: usize,
        scene_id: u64,
        view: &View,
        waves: &Waves,
    ) -> &Frame {
        let (w, h) = (w.max(8), h.max(8));
        if self.frame.as_ref().is_none_or(|f| f.w != w || f.h != h) {
            match &mut self.frame {
                // (the moving view's own frame changes size as the frame
                // rate asks: in place)
                Some(f) if self.apart => f.resize(w, h),
                _ => self.frame = Some(Frame::new(w, h)),
            }
            self.key = None;
        }
        let mut cam = *cam;
        let debug = !matches!(s.mode, Mode::Direct | Mode::PathTrace);
        // a frame of a view in motion, gathered with the ones before
        let gather = self.gather.filter(|_| self.live && !debug && !view.heat && s.spp <= 1 && scene.objects.len() <= temporal::MOST_OBJECTS).and_then(|v| temporal::size(v, (w, h), self.of_many));
        match gather {
            Some(size) => temporal::grid(&mut cam, size, (w, h)),
            None => cam.setup(w as u32, h as u32),
        }
        let key = Key { pose: cam.pose(), s: s.trace_key(), env: scene.env, w, h, scene_id, waves: waves.clone(), timed: view.heat || view.profile, gathered: gather.is_some() };
        if gather.is_none() {
            self.gathered.rest(self.of_many);
        }
        let accumulate = s.accumulate && !debug && gather.is_none();
        // (the cost heat map just turned on: its plane has nothing in it,
        // and a pass is traced to fill it, the CPU's alone, whether or not
        // the view had all its samples: one more of them, added to what was
        // gathered. It used to show what the last pass's CPU rows cost, the
        // GPU's rows empty, and a view that had all its samples stayed so)
        let heat_new = self.frame.as_mut().unwrap().heat_plane(view.heat);
        // (a still view with few samples is filtered: that goes by how far
        // its passes are apart)
        let filtered = s.denoise && accumulate && !self.live;
        let fresh = !accumulate || self.key.as_ref() != Some(&key);
        // not accumulating, a frame of an unchanged view is the same frame
        // again (the same jitter and seeds): done once it is traced (the
        // debug views ran CPU and GPU flat out redrawing it)
        // (gathered: once it has gone round often enough)
        let same = self.key.as_ref() == Some(&key) && self.samples > 0;
        let done = !accumulate && same && !heat_new && (gather.is_none() || (self.of_many && self.gathered.rounds >= GATHERED_ALIKE));
        let phase = if gather.is_some() && !done { self.gathered.begin(same) } else { 0 };
        let full = cam;
        // (hits as near as the gathered picture's pixels want them: at the
        // frame's own, everything is fatter by a part of its large pixels)
        let fine = gather.map_or(1.0, |(_, gh)| near_of(near_share(h as f32 / gh as f32)));
        if phase > 0 {
            let [x, y] = temporal::offset(phase);
            cam.bx += x * cam.kx;
            cam.by += y * cam.ky;
        }
        // (a finished picture that is to be filtered and has not the passes
        // for it, the filter turned on over it: traced anew, in two or more)
        let bare = filtered && same && (s.max_samples.max(denoise::LEAST)..denoise::OFF).contains(&self.samples) && self.frame.as_ref().is_some_and(|f| f.passes < 2);
        let fresh = fresh || bare;
        if fresh && !done {
            self.samples = 0;
        }
        let frame = self.frame.as_mut().unwrap();
        if self.live && s.denoise && accumulate {
            // (a view that moves at the still one's size: the filter's memory
            // stays for when it stands again. Given back here, the first
            // moving picture waited for it, 14 to 21 ms at 4K). A sample it
            // adds is not measured: what was is of no use then
            if self.samples < s.max_samples.max(1) || heat_new {
                frame.passes = 0;
            }
            (frame.measure, frame.calm) = (None, 0);
        } else if !filtered || self.samples >= denoise::OFF {
            frame.unfiltered();
        } else if self.samples == 0 {
            (frame.passes, frame.calm) = (0, 0);
        }
        self.key = Some(key);
        self.stopped = false;
        let frame = self.frame.as_mut().unwrap();
        // (never all of a picture's samples in one pass where it is filtered:
        // that goes by how far the passes are apart)
        let spp = s.spp.clamp(1, if filtered { s.max_samples.div_ceil(2).clamp(1, 64) } else { 64 });
        let converged = (done || (accumulate && self.samples >= s.max_samples.max(1))) && !heat_new;
        let t0 = Instant::now();
        let mut steps = 0u64;
        let mut cycles = self.stats.cycles;
        let (mut gpu_share, mut gpu_ms, mut cpu_ms, mut gpu_chunks) = (self.stats.gpu_share, self.stats.gpu_ms, self.stats.cpu_ms, self.stats.gpu_chunks);
        // (a pass that traces nothing keeps the last one's)
        let mut focus = if s.aperture > 0.0 && !debug { self.stats.focus } else { 0.0 };
        let mut cpu_pixels = (frame.pw * frame.ph) as f32;
        let pixels = cpu_pixels;
        if !converged {
            let cone = cam.pixel_angle * s.detail.max(0.05);
            let near = cone * fine;
            // depth of field (not in the views that show one thing a pixel)
            if s.aperture > 0.0 && !debug {
                focus = focus_of(scene, &cam, s);
            }
            let lens = [s.aperture.max(0.0) * focus, focus];
            let tables = anchors(scene, &cam);
            let detail = fractal_detail(scene, &cam, s, near, &tables);
            let mut ctx = Ctx { scene, env: &scene.env, s, cam: &cam, cone, near, profile: view.profile, waves, detail: &detail, lamp: Vec3::ZERO, anchor: cam.pos, tables: &tables, prices: &[], lens, phase };
            ctx.lamp = shade::lamp(&ctx);
            // the cost view: the prices, measured as the view starts anew
            let ramp_at;
            if s.mode == Mode::Cost {
                if self.samples == 0 || self.prices.len() != scene.objects.len() {
                    self.prices = prices(&ctx);
                }
                ramp_at = price_ramp(&self.prices);
                ctx.prices = &ramp_at;
            }
            let base = self.samples;
            let total = base + spp;
            frame.measure = None;
            if filtered && base < denoise::OFF {
                frame.measure = Some(1.0 / (3 * spp) as f32);
                frame.passes = frame.measured(base) + 1;
            }
            // who traces which bands (the heat map measures CPU cycles: CPU only)
            let n_bands = frame.ph / TILE;
            let gpu_ok = match (&mut self.gpu, s.device) {
                (Some(g), Device::Gpu | Device::Both) => !view.heat && g.prepare(scene, scene_id, gpu_spec(scene, s)),
                _ => false,
            };
            // the bands are dealt out as the pass goes (Pool). The GPU
            // takes its share first, as the last passes say it will come
            // out (a chunk cannot be taken back, and one more costs
            // CHUNK_MS); the CPU takes the others one by one, and the GPU
            // more if it is done first
            // (the CPU sits out the passes in which its one band would
            // keep the GPU's others waiting; now and then it is timed again)
            let band_samples = TILE * frame.pw * spp as usize;
            if self.cpu_out > 0 && rest_over(self.gpu_px, self.rest_gpu_px, (scene.objects.len(), scene.volumes.len()), self.rest_scene) {
                (self.cpu_out, self.cpu_out_for) = (0, 0);
            }
            let sits_out = self.cpu_out > 0 && cpu_sits_out(self.cpu_px, self.gpu_px, band_samples, frame.pw * frame.ph * spp as usize);
            if sits_out {
                self.cpu_out -= 1;
            }
            let planned = match (gpu_ok, s.device) {
                (false, _) | (_, Device::Cpu) => 0,
                (true, Device::Gpu) => n_bands,
                (true, Device::Both) if sits_out => n_bands,
                // each keeps at least one band, so each keeps being measured
                (true, Device::Both) => ((self.split * n_bands as f32).round() as usize).clamp(1, n_bands.saturating_sub(1).max(1)),
            };
            let cpu_too = planned < n_bands;
            // object costs are CPU cycles: a frame the CPU takes no part in
            // keeps the last ones
            if cpu_too {
                self.costs.clear();
            }
            self.costs.resize(scene.objects.len(), ObjCost::default());
            // a pass that a newer view may end stops part way: one that only
            // adds samples, for any view that starts the image anew; a still
            // view's first pass, for a view in motion (never a moving view's
            // own: then no image would come while the view keeps moving)
            let need = if base > 0 {
                STOP_SAMPLES
            } else if self.live {
                u8::MAX
            } else {
                STOP_STILL
            };
            let stop = self.stop.clone().filter(|_| need != u8::MAX);
            let stopping = || stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed) >= need);
            // the GPU's bands in chunks then (it cannot stop inside one)
            let slices = if stop.is_some() { slice_count(frame.pw * frame.ph * spp as usize, self.pixel_ms, planned) } else { 1 };
            let chunk = planned.div_ceil(slices.max(1)).max(1);
            let mut order = band_order(n_bands);
            // the CPU's bands, the costliest it knows of first (the last
            // of the order): a band with a few slow tiles, taken last,
            // kept the whole pass waiting for them (island's horizon: a
            // third longer), while taken first they are traced beside the
            // rest. The bands next to the GPU's are then the cheapest, so
            // a share that moves by a band moves little work
            if self.band_cost.len() != n_bands {
                self.band_cost = vec![0.0; n_bands];
            }
            let cost = &self.band_cost;
            order[planned..].sort_by(|&a, &b| cost[a as usize].total_cmp(&cost[b as usize]));
            let band_cycles: Vec<AtomicU64> = (0..n_bands).map(|_| AtomicU64::new(0)).collect();
            let pool = Pool::new(&order);
            let cpu_done = AtomicUsize::new(0);
            let pw = frame.pw;
            let gpu = self.gpu.as_mut().filter(|_| planned > 0);
            // the GPU's first chunk, taken here: its thread starts a moment
            // after the CPU's, which would have helped themselves to its
            // share meanwhile (all of a small frame's bands)
            let mut first = if gpu.is_some() { pool.front(planned.min(chunk)).to_vec() } else { Vec::new() };
            // (down the picture: the GPU took a fifth longer over the same
            // bands in the order they are dealt)
            first.sort_unstable();
            let (st, cy, c_ms, sent) = std::thread::scope(|sc| {
                let (ctx, pool, cpu_done, band_cycles, stopping) = (&ctx, &pool, &cpu_done, &band_cycles, &stopping);
                let gpu_side = gpu.map(|g| {
                    sc.spawn(move || {
                        let t = Instant::now();
                        let mut sent: Vec<(gpu::Pending, Vec<u32>)> = Vec::new();
                        let (mut done, mut share_ms) = (0usize, 0.0f32);
                        let mut bands = first;
                        while !bands.is_empty() {
                            let params = gpu_params(ctx, &g.layout_info, &g.tables, base, spp, pw, bands.len() * TILE, sent.is_empty());
                            let p = if stopping() { None } else { g.dispatch(&params, &bands, sent.len()) };
                            let Some(p) = p else {
                                // (not traced: the CPU's, then, unless the pass is given up)
                                pool.put_back(bands.len());
                                break;
                            };
                            g.wait(&p);
                            done += bands.len();
                            sent.push((p, std::mem::take(&mut bands)));
                            let ms = t.elapsed().as_secs_f32() * 1000.0;
                            let k = if done < planned {
                                (planned - done).min(chunk)
                            } else {
                                if share_ms == 0.0 {
                                    share_ms = ms;
                                }
                                // its share is done: more of what is left, if the
                                // CPU would be longer over it than another chunk
                                // (the CPU's bands so far: the last it took is in hand)
                                let cpu = if cpu_too { ms / (cpu_done.load(Ordering::Relaxed) as f32 - 0.5).max(0.5) } else { f32::INFINITY };
                                more_for_gpu(pool.left(), ms / done as f32, cpu).min(chunk)
                            };
                            bands = pool.front(k).to_vec();
                            bands.sort_unstable();
                        }
                        let ms = t.elapsed().as_secs_f32() * 1000.0;
                        // (the CPU took some of its share: what all of it would have taken)
                        if share_ms == 0.0 && done > 0 {
                            share_ms = ms * planned as f32 / done as f32;
                        }
                        (sent, share_ms, ms)
                    })
                });
                let tc = Instant::now();
                let (st, cy) = if cpu_too { trace_pass(ctx, frame, base, spp, fresh, &mut self.costs, &|| pool.back(), cpu_done, cost, band_cycles, stopping) } else { (0, 0) };
                let c_ms = tc.elapsed().as_secs_f32() * 1000.0;
                (st, cy, c_ms, gpu_side.map(|h| h.join().unwrap()))
            });
            let (mut st, mut cy) = (st, cy);
            // (bands the GPU gave back after the CPU had left: the CPU's too)
            if pool.left() > 0 && !stopping() {
                let more = trace_pass(&ctx, frame, base, spp, fresh, &mut self.costs, &|| pool.back(), &cpu_done, cost, &band_cycles, &stopping);
                st += more.0;
                cy += more.1;
            }
            let (mut g_ms, mut share_ms, mut g_bands) = (0.0f32, 0.0f32, 0usize);
            let mut whole = pool.left() == 0;
            if let (Some((sent, share, ms)), Some(g)) = (sent, self.gpu.as_ref()) {
                (g_ms, share_ms) = (ms, share);
                gpu_chunks = sent.len() as u32;
                for (p, bands) in &sent {
                    g_bands += bands.len();
                    whole &= g.read(p, |words| merge(frame, words, bands, fresh)).is_some();
                }
            }
            let c_bands = cpu_done.load(Ordering::Relaxed);
            steps = st;
            cycles = cy;
            if stopping() || (stop.is_some() && !whole) {
                // given up: some bands have the pass's samples, the others
                // have not, so the next pass starts the image anew
                self.stopped = true;
                self.key = None;
                self.samples = 0;
                return frame;
            }
            // the share planned for the GPU: both should finish together,
            // the GPU its share and the CPU all the rest (what it would
            // have taken over them, at its pace over the bands it did
            // trace). Steer on finish times rather than rows per
            // millisecond, because the GPU has a fixed cost per frame
            // (submit, copy back) that rates would charge to its rows,
            // starving it on small frames. The share moves in log-odds, a
            // part of the gap each frame: the times swing when other
            // programs are busy
            if s.device == Device::Both && g_bands > 0 && c_bands > 0 && share_ms > 0.0 && c_ms > 0.0 {
                let rest_ms = c_ms * (n_bands - planned) as f32 / c_bands as f32;
                let gap = (rest_ms - share_ms) / (rest_ms + share_ms);
                let odds = self.split / (1.0 - self.split) * (0.6 * gap).exp();
                self.split = (odds / (1.0 + odds)).clamp(0.001, 0.999);
                // what a pixel took each of them: would the CPU's one band
                // outlast the GPU's doing them all? Then it sits out the
                // next passes (longer each time it is found so again)
                self.gpu_px = share_ms / (planned * band_samples).max(1) as f32;
                self.cpu_px = c_ms / (c_bands * band_samples).max(1) as f32;
                if cpu_sits_out(self.cpu_px, self.gpu_px, band_samples, frame.pw * frame.ph * spp as usize) {
                    self.cpu_out_for = (self.cpu_out_for * 2).clamp(CPU_OUT, CPU_OUT_MOST);
                    self.cpu_out = self.cpu_out_for;
                    (self.rest_gpu_px, self.rest_scene) = (self.gpu_px, (scene.objects.len(), scene.volumes.len()));
                } else {
                    (self.cpu_out, self.cpu_out_for) = (0, 0);
                }
            } else if s.device == Device::Both && planned == n_bands && g_bands == n_bands && share_ms > 0.0 {
                // (the GPU alone: its pace kept up to date)
                self.gpu_px = share_ms / (planned * band_samples).max(1) as f32;
            }
            gpu_ms = g_ms;
            gpu_share = g_bands as f32 / n_bands.max(1) as f32;
            cpu_ms = c_ms;
            cpu_pixels = (c_bands * TILE * frame.pw).max(1) as f32;
            // (what the CPU's bands cost it, for the next pass's order)
            for (cost, cycles) in self.band_cost.iter_mut().zip(&band_cycles) {
                let c = cycles.load(Ordering::Relaxed);
                if c > 0 {
                    *cost = c as f32 / spp.max(1) as f32;
                }
            }
            // (the sums now hold this many samples: what the post pass
            // divides them by)
            self.samples = total;
            frame.inv = 1.0 / total as f32;
            // (enough of them: the filtered picture goes, and what is shown
            // from here on is the samples' own)
            if total >= denoise::OFF {
                frame.unfiltered();
            }
            self.pixel_ms = t0.elapsed().as_secs_f32() * 1000.0 / (frame.pw * frame.ph * spp as usize) as f32;
        }
        let trace_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let t1 = Instant::now();
        self.of_many = gather.is_some();
        if let Some(size) = gather.filter(|_| !converged) {
            self.gathered.gather(frame, &full, scene, scene_id, size);
        }
        // (from here on the picture to be shown)
        let frame = match (&mut self.gathered.frame, gather) {
            (Some(f), Some(_)) => f,
            _ => frame,
        };
        // (stars twinkle as wide as they were traced)
        let cone = full.pixel_angle * s.detail.max(0.05);
        cam = full;
        cam.setup(frame.w as u32, frame.h as u32);
        let heat_max = (cycles as f32 / cpu_pixels * 3.0).max(1.0);
        // (a filtered picture that stands is as it was finished; the costs
        // drawn over one change with every pass)
        let look = Some((Settings { spp: 1, max_samples: 0, ..*s }, view.clone()));
        if frame.calm == 0 || view.heat || frame.look != look {
            // (by the samples behind the picture shown: one filtered from two
            // of them lost its smooth edges when the fourth came under it)
            let behind = if frame.calm > 0 { frame.calm } else { self.samples };
            finish(frame, scene, &cam, cone, s, view, s.edge_aa && behind < 4 && gather.is_none(), heat_max);
            frame.look = look;
        }
        let post_ms = t1.elapsed().as_secs_f32() * 1000.0;
        self.stats = FrameStats {
            trace_ms,
            post_ms,
            samples: self.samples,
            spp,
            steps: if converged { self.stats.steps } else { steps as f32 / cpu_pixels },
            mrays: if converged { 0.0 } else { pixels * spp as f32 / (trace_ms * 1000.0).max(1e-3) },
            traced: !converged,
            heat_max,
            cycles,
            gpu_share,
            gpu_ms,
            cpu_ms,
            gpu_chunks,
            focus,
            grainy: filtered && self.samples < denoise::OFF && s.max_samples >= denoise::LEAST,
            denoised: frame.calm,
            denoise_ms: self.stats.denoise_ms,
        };
        frame
    }

    /// Whether the picture in hand is one for the filter (settings
    /// `denoise`): a still view's, with few samples, and more of them than
    /// the filter has had.
    pub fn grainy(&self) -> bool {
        self.stats.grainy && self.samples >= denoise::LEAST && self.frame.as_ref().is_some_and(|f| f.passes >= 2 && f.calm < self.samples)
    }

    /// Filters the picture of the last `render` (of this scene, view and
    /// settings), where it is one to filter (`grainy`), and makes the picture
    /// to be shown from that. It stays what is shown, with whatever changes
    /// after the trace, until a newer one is made or the view changes; the
    /// samples go on as if nothing were. False: there was nothing to filter,
    /// or `stop` said to leave off.
    pub fn denoise(&mut self, scene: &Scene, cam: &Camera, s: &Settings, view: &View, stop: &(dyn Fn() -> bool + Sync)) -> bool {
        if !self.grainy() {
            return false;
        }
        let t = Instant::now();
        let samples = self.samples;
        let frame = self.frame.as_mut().unwrap();
        // (its planes are written over from here on)
        frame.calm = 0;
        let noisy = denoise::Noisy { sums: [&frame.acc[0], &frame.acc[1], &frame.acc[2]], squares: &frame.squares, samples, passes: frame.passes, w: frame.pw, h: frame.ph };
        // (asked once more after the last round: the post pass takes 8 ms at
        // 1080p on two cores, 33 at 4K, and is not to be waited for either)
        let made = frame.denoiser.run(&noisy, stop) && !stop();
        if made {
            frame.calm = samples;
            frame.look = Some((Settings { spp: 1, max_samples: 0, ..*s }, view.clone()));
            let mut cam = *cam;
            cam.setup(frame.w as u32, frame.h as u32);
            finish(frame, scene, &cam, cam.pixel_angle * s.detail.max(0.05), s, view, s.edge_aa && samples < 4, self.stats.heat_max);
        }
        self.stats.denoised = frame.calm;
        // (one given up says nothing of what one takes: it was taken for a
        // very quick one, and the view that stood next was filtered at once)
        if made {
            self.stats.denoise_ms = t.elapsed().as_secs_f32() * 1000.0;
        }
        made
    }
}

/// From a frame's colours to the picture shown: the post pass, and what is
/// drawn over it. `cam` is set up for the frame, `cone` its pixels' width.
#[allow(clippy::too_many_arguments)]
fn finish(frame: &mut Frame, scene: &Scene, cam: &Camera, cone: f32, s: &Settings, view: &View, edge_aa: bool, heat_max: f32) {
    if !matches!(s.mode, Mode::Direct | Mode::PathTrace) {
        post::plain(frame, s.mode == Mode::Albedo);
    } else {
        let tw = view.twinkle.filter(|_| s.twinkle).map(|time| post::Twinkle { cam, env: &scene.env, cone, time });
        post::run(s, frame, edge_aa, tw.as_ref());
    }
    if view.heat {
        post::heat(frame, heat_max);
    }
    if let Some((a, b)) = view.selected {
        post::outline(frame, &[(a, b)]);
    }
    if let Some(each) = &view.each {
        post::outline(frame, each);
    }
}

thread_local! {
    /// Each tracing thread's registers, kept from job to job and frame to
    /// frame (made afresh for every job, they were most of the frame's
    /// allocations). A job drains its costs before it ends.
    static REGS: std::cell::RefCell<Box<vm::Regs>> = std::cell::RefCell::new(vm::Regs::new());
}

/// Planes the jobs write, each only its own pixels.
struct Planes<'a> {
    acc: [Shared<'a, f32>; 3],
    ids: Shared<'a, i32>,
    /// (only where `heat`: the plane is empty otherwise)
    cost: Shared<'a, f32>,
    heat: bool,
    /// the passes' squares (Frame::squares), and what a sum's is times
    squares: Shared<'a, f32>,
    measure: Option<f32>,
    pw: usize,
}

/// Traces `spp` samples per pixel into the accumulation (`fresh`: replace
/// it), for the bands it is given
/// (`take`, until there is none; `done` counts them as they are taken,
/// `band_cycles` what each cost; `band_cost`: what each cost a sample the
/// last time). Returns the march iterations and the cycles spent; adds
/// each object's cost to `costs`.
#[allow(clippy::too_many_arguments)]
fn trace_pass(
    ctx: &Ctx,
    frame: &mut Frame,
    base: u32,
    spp: u32,
    fresh: bool,
    costs: &mut [ObjCost],
    take: &(dyn Fn() -> Option<u32> + Sync),
    done: &AtomicUsize,
    band_cost: &[f32],
    band_cycles: &[AtomicU64],
    stop: &(dyn Fn() -> bool + Sync),
) -> (u64, u64) {
    let tiles_x = frame.pw / TILE;
    let per_tile = TILE / JOB_ROWS;
    let [a0, a1, a2] = &mut frame.acc;
    let planes = Planes {
        acc: [Shared::new(a0), Shared::new(a1), Shared::new(a2)],
        ids: Shared::new(&mut frame.ids),
        heat: !frame.cost.is_empty(),
        cost: Shared::new(&mut frame.cost),
        squares: Shared::new(&mut frame.squares),
        measure: frame.measure,
        pw: frame.pw,
    };
    let steps = AtomicU64::new(0);
    let cycles = AtomicU64::new(0);
    let sink = Mutex::new(costs);
    // one band in hand at a time, given out a few jobs at a time to every
    // thread (its jobs not yet given out, where they end, how many at a
    // time): the CPU has never taken much more than it has traced when the
    // bands run out, and no thread waits for another at a band's end. How
    // many jobs at a time: about GRAB_CYCLES of work by what the band cost
    // last time, a tile's (JOB_ROWS rows each) at most. A costly tile, such
    // as the Mandelbulb seen through the glass ball, takes 10 ms on one
    // thread, so its jobs go to several; cheap rows a job at a time cost a
    // fifth more, in the lock
    let per_band = tiles_x * per_tile;
    let hand = Mutex::new((0usize, 0usize, per_tile));
    let some = || -> Option<std::ops::Range<usize>> {
        let mut h = hand.lock().unwrap();
        if h.0 >= h.1 {
            let band = take()? as usize;
            done.fetch_add(1, Ordering::Relaxed);
            let job = band_cost.get(band).copied().unwrap_or(0.0) * spp as f32 / per_band as f32;
            let at_once = if job > 0.0 { ((GRAB_CYCLES / job) as usize).clamp(1, per_tile) } else { per_tile };
            *h = (band * per_band, (band + 1) * per_band, at_once);
        }
        let jobs = h.0..(h.0 + h.2).min(h.1);
        h.0 = jobs.end;
        Some(jobs)
    };
    (0..rayon::current_num_threads().max(1)).into_par_iter().for_each(|_| {
        // (a pass given up: the jobs not yet given out are left)
        while !stop() {
            let Some(jobs) = some() else { break };
            REGS.with_borrow_mut(|regs| {
                let band = jobs.start / per_band;
                let mut spent = 0;
                for job in jobs {
                    let (n, c) = render_rows(ctx, regs, &planes, job, tiles_x, base, spp, fresh);
                    steps.fetch_add(n, Ordering::Relaxed);
                    spent += c;
                }
                cycles.fetch_add(spent, Ordering::Relaxed);
                band_cycles[band].fetch_add(spent, Ordering::Relaxed);
                if ctx.profile {
                    regs.drain_costs(&mut sink.lock().unwrap());
                }
            })
        }
    });
    (steps.into_inner(), cycles.into_inner())
}

/// Traces job `job`: `JOB_ROWS` rows of one tile (the tiles in order, each
/// top to bottom).
#[allow(clippy::too_many_arguments)]
fn render_rows(
    ctx: &Ctx,
    regs: &mut vm::Regs,
    p: &Planes,
    job: usize,
    tiles_x: usize,
    base: u32,
    spp: u32,
    fresh: bool,
) -> (u64, u64) {
    let per_tile = TILE / JOB_ROWS;
    let tile = job / per_tile;
    let x0 = tile % tiles_x * TILE;
    let y0 = tile / tiles_x * TILE + job % per_tile * JOB_ROWS;
    let o = V8::splat(ctx.cam.pos);
    let mut steps = 0u64;
    let mut cycles = 0u64;
    for row in y0..y0 + JOB_ROWS {
        for col in (x0..x0 + TILE).step_by(8) {
            let c0 = vm::ticks();
            let i = row * p.pw + col;
            let pix = I8::splat(i as i32) + I8::iota();
            let mut sum = V8::zero();
            let mut st = I8::zero();
            let mut ids = I8::splat(-1);
            for k in 0..spp {
                let sample = base + k;
                let (jx, jy) = jitter(sample, pix);
                regs.thr_k = thr_jitter(sample, pix);
                regs.share = shade::share(sample);
                let d = primary_rays(ctx.cam, row, col, jx, jy);
                // depth of field: from a point on the lens, toward where the
                // pinhole's ray meets the plane in focus
                let (o, d) = if ctx.lens[0] > 0.0 && sample > 0 {
                    let (lx, ly) = lens(sample, pix);
                    let off = V8::splat(ctx.cam.r) * (lx * ctx.lens[0]) + V8::splat(ctx.cam.u) * (ly * ctx.lens[0]);
                    let t = F8::splat(ctx.lens[1]) / d.dot3(ctx.cam.f);
                    (o + off, (d * t - off).normalize())
                } else {
                    (o, d)
                };
                let smp = match ctx.s.mode {
                    Mode::Direct => {
                        let mut rng = Rng8::new(pix, sample + ctx.phase);
                        shade::direct(ctx, regs, &mut rng, o, d, ctx.near)
                    }
                    Mode::PathTrace => {
                        let mut rng = Rng8::new(pix, sample + ctx.phase);
                        shade::path(ctx, regs, &mut rng, o, d, ctx.near)
                    }
                    m => shade::debug(ctx, regs, o, d, ctx.cone, m),
                };
                // NaN and firefly guard
                let clean = |c: F8| F8::select(c.is_nan(), F8::zero(), c).clamp(0.0, 256.0);
                sum += V8::new(clean(smp.col.x), clean(smp.col.y), clean(smp.col.z));
                if k == 0 {
                    st = smp.steps;
                    ids = if ctx.phase > 0 { temporal::pack(smp.obj, smp.t) } else { smp.obj };
                }
            }
            let c = [sum.x, sum.y, sum.z];
            for ch in 0..3 {
                // SAFETY: pixels [i, i + 8) belong to this job only
                unsafe {
                    let acc = p.acc[ch].slice(i, 8);
                    let total = if fresh { c[ch] } else { F8::load(acc) + c[ch] };
                    total.store(acc);
                }
            }
            if let Some(k) = p.measure {
                // SAFETY: as above (and the plane is there while they are
                // measured)
                let to = unsafe { p.squares.slice(i, 8) };
                let q = sum.length_sq() * k;
                (if fresh { q } else { F8::load(to) + q }).store(to);
            }
            let spent = vm::ticks() - c0;
            cycles += spent;
            // SAFETY: as above (and the cost plane is there where `heat`)
            unsafe {
                p.ids.slice(i, 8).copy_from_slice(&ids.to_array());
                if p.heat {
                    p.cost.slice(i, 8).fill(spent as f32 / 8.0);
                }
            }
            steps += st.to_array().iter().map(|&v| v.max(0) as u64).sum::<u64>();
        }
    }
    (steps, cycles)
}

/// Sub-pixel offsets in [-0.5, 0.5) for sample `sample` of the pixels `pix`:
/// the R2 sequence, shifted per pixel (Cranley-Patterson). Sample 0 is the
/// pixel centre.
#[inline(always)]
/// A sample's factor on the hit threshold, a quarter to 1.75 (1 for the
/// first sample, so that moving views stay steady): holes and gaps about as
/// wide as a pixel are found by some samples and not others, so they fade in
/// with the distance instead of all vanishing at one (a Menger sponge's holes
/// of one size drew a sharp circle around the camera). A hash of the pixel
/// and the sample, outside the random streams (lib.wgsl thr_jitter).
fn thr_jitter(sample: u32, pix: I8) -> F8 {
    if sample == 0 {
        return F8::one();
    }
    let h = lowbias(pix.mul_lo(I8::splat(0x2c1b_3c6d)) ^ I8::splat((sample.wrapping_mul(0x297a_2d39) ^ 0x68e3_1da4) as i32));
    unit(h).mul_add(F8::splat(1.5), F8::splat(0.25))
}

fn jitter(sample: u32, pix: I8) -> (F8, F8) {
    if sample == 0 {
        return (F8::zero(), F8::zero());
    }
    let k = sample as f32;
    let a = (0.5 + k * 0.754_877_7).fract();
    let b = (0.5 + k * 0.569_840_3).fract();
    let h = lowbias(pix);
    let u = (unit(h) + a).fract() - 0.5;
    let v = (unit(lowbias(h ^ 0x68e3_1da4)) + b).fract() - 0.5;
    (u, v)
}

/// Where on the lens (a disk of radius 1) sample `sample` of the pixels
/// `pix` goes through, for depth of field: its middle for the first sample
/// (a moving view, one sample a pixel, is sharp), then a sequence that fills
/// the disk evenly, shifted per pixel, apart from the jitter's (lib.wgsl
/// lens).
pub fn lens(sample: u32, pix: I8) -> (F8, F8) {
    if sample == 0 {
        return (F8::zero(), F8::zero());
    }
    let k = sample as f32;
    let a = (0.5 + k * 0.618_034).fract();
    let b = (0.5 + k * 0.414_213_57).fract();
    let h = lowbias(pix ^ I8::splat(0x3c6e_f372));
    let r = (unit(h) + a).fract().sqrt();
    let th = (unit(lowbias(h ^ I8::splat(0x1b87_3593))) + b).fract() * std::f32::consts::TAU;
    (r * th.cos(), r * th.sin())
}

/// The distance in focus for a view from `cam` (set up for the view) with
/// the settings `s`: theirs, or with none what is in the middle of the view
/// (the sky: as far as rays go).
pub fn focus_of(scene: &Scene, cam: &Camera, s: &Settings) -> f32 {
    if s.focus > 0.0 {
        return s.focus;
    }
    pick_ray(scene, cam, s, cam.pos, cam.f).map_or(s.max_dist, |p| p.t).max(1e-9)
}

/// Unit camera rays through pixels (col .. col + 7, row), offset by the
/// jitter.
#[inline(always)]
pub fn primary_rays(cam: &Camera, row: usize, col: usize, jx: F8, jy: F8) -> V8 {
    let v = (jy + row as f32).mul_add(F8::splat(cam.ky), F8::splat(cam.by));
    let px = (F8::iota() + col as f32 + jx).mul_add(F8::splat(cam.kx), F8::splat(cam.bx));
    let d = V8::splat(cam.r) * px + V8::splat(cam.u) * v + cam.f;
    d.normalize()
}

/// The sequential (one hue, dark to light) ramp of the cost views, in sRGB:
/// near zero recedes into the dark, the most expensive pixels are near white.
pub const RAMP: [[f32; 3]; 8] = [
    [0.043, 0.059, 0.098],
    [0.051, 0.212, 0.420],
    [0.094, 0.310, 0.584],
    [0.145, 0.416, 0.749],
    [0.224, 0.529, 0.898],
    [0.427, 0.655, 0.925],
    [0.718, 0.827, 0.965],
    [0.949, 0.973, 1.000],
];

/// The ramp at `x` in [0, 1], eight values at once.
pub fn ramp(x: F8) -> V8 {
    let n = (RAMP.len() - 1) as f32;
    let f = x.saturate() * n;
    let i = f.floor().min(F8::splat(n - 1.0));
    let t = f - i;
    let idx = i.to_i8();
    let mut out = V8::zero();
    for k in 0..RAMP.len() - 1 {
        let m: M8 = idx.eq(I8::splat(k as i32));
        if m.none() {
            continue;
        }
        let (a, b) = (Vec3::from_array(RAMP[k]), Vec3::from_array(RAMP[k + 1]));
        out = V8::select(m, V8::lerp(V8::splat(a), V8::splat(b), t), out);
    }
    out
}

/// The ramp at `x` as 8-bit sRGB (for legends).
pub fn ramp_rgb(x: f32) -> [u8; 3] {
    let c = ramp(F8::splat(x)).lane(0);
    [(c.x * 255.0) as u8, (c.y * 255.0) as u8, (c.z * 255.0) as u8]
}

/// What a click hit.
#[derive(Clone, Copy, Debug)]
pub struct Pick {
    pub object: u32,
    pub node: u32,
    pub point: Vec3,
    pub normal: Vec3,
    pub t: f32,
}

/// The nearest object along a ray (lane 0 of an octet).
pub fn pick_ray(scene: &Scene, cam: &Camera, s: &Settings, o: Vec3, d: Vec3) -> Option<Pick> {
    // (the fractals at the detail the frame shows: at their own iterations
    // the camera deep in a sponge's tunnel was inside solid, the pick hit at
    // once, and the wheel and WASD, which step by its distance, stood still)
    let tables = anchors(scene, cam);
    let detail = fractal_detail(scene, cam, s, cam.pixel_angle * s.detail.max(0.05), &tables);
    // (dry: a wet film's unevenness and rain's rings are no slope to stand
    // something on)
    let env = crate::scene::Env { wet: 0.0, rain: 0.0, ..scene.env };
    let ctx = Ctx { scene, env: &env, s, cam, cone: cam.pixel_angle * 0.5, near: cam.pixel_angle * 0.5, profile: false, waves: STILL, detail: &detail, lamp: Vec3::ZERO, anchor: cam.pos, tables: &tables, prices: &[], lens: [0.0; 2], phase: 0 };
    let mut regs = vm::Regs::new();
    // (from the camera: `fine` from the anchor, Camera::fine)
    let od = o - cam.pos + if o == cam.pos { cam.fine } else { Vec3::ZERO };
    let ray = trace::Ray::new(V8::splat(o), V8::splat(od), V8::splat(d), I8::splat(-1));
    let lane0 = M8::from_bits(1);
    let hit = trace::intersect(&ctx, &mut regs, &ray, F8::splat(s.max_dist), lane0, ctx.cone);
    let obj = hit.obj.lane(0);
    if obj < 0 {
        return None;
    }
    let sf = shade::surface(&ctx, &mut regs, &ray, &hit, lane0, ctx.cone);
    Some(Pick { object: obj as u32, node: sf.node.lane(0) as u32, point: sf.p.lane(0), normal: sf.n.lane(0), t: hit.t.lane(0) })
}

/// A Ctx for queries as the view from `cam` (set up for the view) shows the
/// scene: fractals at the frame's detail and anchored at the camera, as
/// pick_ray sees them (game mode's walker collides with what is drawn).
pub fn view_query<R>(scene: &Scene, cam: &Camera, s: &Settings, f: impl FnOnce(&Ctx, &mut vm::Regs) -> R) -> R {
    let tables = anchors(scene, cam);
    let detail = fractal_detail(scene, cam, s, cam.pixel_angle * s.detail.max(0.05), &tables);
    let ctx = Ctx { scene, env: &scene.env, s, cam, cone: cam.pixel_angle * 0.5, near: cam.pixel_angle * 0.5, profile: false, waves: STILL, detail: &detail, lamp: Vec3::ZERO, anchor: cam.pos, tables: &tables, prices: &[], lens: [0.0; 2], phase: 0 };
    let mut regs = vm::Regs::new();
    f(&ctx, &mut regs)
}

/// A Ctx for queries outside rendering (physics).
pub fn query<R>(scene: &Scene, s: &Settings, f: impl FnOnce(&Ctx, &mut vm::Regs) -> R) -> R {
    let cam = Camera::default();
    let ctx = Ctx { scene, env: &scene.env, s, cam: &cam, cone: 0.001, near: 0.001, profile: false, waves: STILL, detail: &[], lamp: Vec3::ZERO, anchor: cam.pos, tables: &[], prices: &[], lens: [0.0; 2], phase: 0 };
    let mut regs = vm::Regs::new();
    f(&ctx, &mut regs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::TerrainCache;

    fn scene(v: serde_json::Value) -> Scene {
        Scene::from_value(&v, &mut TerrainCache::default()).unwrap()
    }

    /// A frame of an unchanged view is traced once and then left (the debug
    /// views, and any view without accumulation, used to redraw it flat out);
    /// the heat map asks for a timed CPU trace, so turning it on traces again;
    /// accumulating, it traces until it has its samples.
    #[test]
    fn idle_when_nothing_changes() {
        let sc = scene(serde_json::json!({ "objects": [{ "type": "plane" }, { "type": "sphere", "position": [0, 1, 0] }] }));
        let cam = Camera::new(Vec3::new(0.0, 1.5, 5.0), 0.0, -0.2, 50.0);
        let mut s = Settings { device: Device::Cpu, mode: Mode::Normals, ..Settings::default() };
        let (plain, heat) = (View::default(), View { heat: true, ..View::default() });
        let still = Waves::default();
        let mut r = Renderer::new();
        let traced = |r: &mut Renderer, s: &Settings, v: &View| {
            r.render(&sc, &cam, s, 64, 36, 0, v, &still);
            r.stats.traced
        };
        assert!(traced(&mut r, &s, &plain), "the first frame is traced");
        assert!(!traced(&mut r, &s, &plain), "the same again is not");
        assert!(traced(&mut r, &s, &heat), "the heat map traces again (timed)");
        assert!(!traced(&mut r, &s, &heat));
        s.mode = Mode::Direct;
        s.accumulate = false;
        assert!(traced(&mut r, &s, &plain));
        assert!(!traced(&mut r, &s, &plain), "without accumulation, once");
        s.accumulate = true;
        s.max_samples = 3;
        let n = (0..6).filter(|_| traced(&mut r, &s, &plain)).count();
        assert_eq!(n, 3, "accumulating, until max_samples");
    }

    /// Several outlined by themselves: a border where two of them meet, none
    /// between the objects of one, and one alone as it always was.
    #[test]
    fn outlines_of_several() {
        let mut f = Frame::new(64, 8);
        let (w, h) = (f.pw, f.ph);
        // columns of eight pixels: sky, object 0, 1, 2, 3, then sky
        let ids: Vec<i32> = (0..w * h).map(|i| [-1, 0, 1, 2, 3].get(i % w / 8).copied().unwrap_or(-1)).collect();
        f.ids[..w * h].copy_from_slice(&ids);
        let mut row = |ranges: &[(u32, u32)]| -> Vec<usize> {
            f.out.fill(0);
            post::outline(&mut f, ranges);
            let y = h / 2;
            (0..w).filter(|x| f.out[y * w + x] != 0).collect()
        };
        assert_eq!(row(&[(1, 3)]), [16, 31]);
        assert_eq!(row(&[(0, 1), (1, 3)]), [8, 15, 16, 31]);
        assert_eq!(row(&[(0, 1), (3, 4)]), [8, 15, 32, 39]);
        assert!(row(&[]).is_empty() && row(&[(9, 12)]).is_empty());
    }

    fn small_scene() -> (Scene, Camera) {
        let sc = scene(serde_json::json!({ "environment": { "preset": "golden" }, "objects": [
            { "type": "plane", "material": { "color": [0.7, 0.7, 0.7], "color2": [0.3, 0.3, 0.3], "texture": "checker", "space": "world" } },
            { "type": "sphere", "radius": 0.6, "position": [-1, 0.6, 0], "material": { "color": [0.8, 0.3, 0.2], "roughness": 0.3 } },
            { "type": "union", "smooth": 0.3, "position": [1, 0.4, 0], "children": [{ "type": "box", "size": [0.8, 0.8, 0.8] }, { "type": "sphere", "radius": 0.35, "position": [0.4, 0.3, 0] }] }
        ] }));
        (sc, Camera::new(Vec3::new(0.0, 1.5, 4.0), 0.0, -0.25, 55.0))
    }

    /// The CPU sits a pass out when its one band (the least it takes)
    /// would be done later than the GPU with every band: so in a small
    /// frame of a scene it traces far slower than the GPU; not in a large
    /// frame of the same scene, nor at the usual few times slower.
    #[test]
    fn the_cpu_sits_out_where_it_would_keep_the_gpu_waiting() {
        // (milliseconds a pixel, as timed in nurbs-booleans: the CPU's 22
        // threads 1.9 us, the GPU 43 ns)
        let (cpu, gpu) = (1.9e-3, 43e-6);
        let frame = |w: usize, h: usize| (TILE * w, w * h);
        let (band, all) = frame(642, 391);
        assert!(cpu_sits_out(cpu, gpu, band, all), "a band of 20 ms against the GPU's 11 ms for all 25");
        let (band, all) = frame(3214, 1958);
        assert!(!cpu_sits_out(cpu, gpu, band, all), "the view whole: its band of 98 ms is a fifth of the GPU's 271");
        // the usual: the CPU a few times slower a pixel
        let (band, all) = frame(642, 391);
        assert!(!cpu_sits_out(120e-6, 43e-6, band, all));
        // (a tenth to spare, and nothing timed yet says nothing)
        assert!(!cpu_sits_out(1.0, 1.0, 100, 95) && cpu_sits_out(1.0, 1.0, 100, 80));
        assert!(!cpu_sits_out(0.0, gpu, band, all) && !cpu_sits_out(cpu, 0.0, band, all));
        // its rest ends early when another scene is open or the GPU's pace
        // has moved to half or double (the view turned to something else)
        assert!(!rest_over(gpu, gpu, (5, 0), (5, 0)) && !rest_over(gpu * 1.6, gpu, (5, 0), (5, 0)) && !rest_over(gpu * 0.6, gpu, (5, 0), (5, 0)));
        assert!(rest_over(gpu, gpu, (12, 0), (5, 0)) && rest_over(gpu, gpu, (5, 1), (5, 0)));
        assert!(rest_over(gpu * 2.5, gpu, (5, 0), (5, 0)) && rest_over(gpu * 0.4, gpu, (5, 0), (5, 0)));
    }

    /// The bands' order: all of them once, any run of it spread over the
    /// picture; the pool deals each band once, the GPU's from the front and
    /// the CPU's from the back; and how many more the GPU takes when it is
    /// done with its share.
    #[test]
    fn bands_are_dealt_once_and_evenly() {
        for n in [0usize, 1, 2, 3, 5, 8, 23, 68, 135, 256] {
            let order = band_order(n);
            let mut seen = order.clone();
            seen.sort_unstable();
            assert_eq!(seen, (0..n as u32).collect::<Vec<_>>(), "{n} bands: each once");
            // a quarter of the bands from either end: no gap wider than
            // about twice the even one
            if n >= 8 {
                for run in [&order[..n / 4], &order[n - n / 4..]] {
                    let mut r = run.to_vec();
                    r.sort_unstable();
                    let gap = r.windows(2).map(|w| w[1] - w[0]).max().unwrap().max(r[0] + 1).max(n as u32 - r[r.len() - 1]);
                    assert!(gap as usize <= 2 * n / r.len() + 1, "{n} bands: a gap of {gap} in a run of {}", r.len());
                }
            }
        }
        let order = band_order(10);
        let pool = Pool::new(&order);
        let (a, b) = (pool.front(3).to_vec(), pool.back());
        assert_eq!((a.as_slice(), b), (&order[..3], Some(order[9])));
        assert_eq!(pool.left(), 6);
        // (what the GPU could not trace goes back, for the CPU)
        let again = pool.front(4).len();
        pool.put_back(again);
        assert_eq!(pool.left(), 6);
        let mut rest: Vec<u32> = std::iter::from_fn(|| pool.back()).collect();
        rest.reverse();
        assert_eq!(rest, order[3..9]);
        assert!(pool.front(2).is_empty() && pool.back().is_none() && pool.left() == 0);
        // more for the GPU: all of them when the CPU takes no part; none
        // when the CPU is as quick as a chunk's start; the last band when
        // the CPU would be long over it; and so that both end together
        assert_eq!(more_for_gpu(7, 1.0, f32::INFINITY), 7);
        assert_eq!(more_for_gpu(1, 0.5, 1.5), 0);
        assert_eq!(more_for_gpu(1, 0.65, 6.5), 1);
        assert_eq!(more_for_gpu(0, 0.65, 6.5), 0);
        let k = more_for_gpu(20, 0.5, 2.0);
        assert!((14..=16).contains(&k), "{k} of 20");
        assert!((CHUNK_MS + k as f32 * 0.5 - (20 - k) as f32 * 2.0).abs() <= 2.5, "both end together");
    }

    /// The lens's samples: the first through its middle, the rest inside
    /// the disk and spread evenly over it, differently for each pixel.
    #[test]
    fn the_lens_is_sampled_evenly() {
        let pix = I8::splat(1000) + I8::iota();
        let (x, y) = lens(0, pix);
        assert!(x.to_array() == [0.0; 8] && y.to_array() == [0.0; 8], "the first sample is the lens's middle");
        let (mut sx, mut sy, mut sr, mut quad) = ([0.0f32; 8], [0.0f32; 8], [0.0f32; 8], [[0u32; 4]; 8]);
        let n = 256;
        for k in 1..=n {
            let (x, y) = lens(k, pix);
            for l in 0..8 {
                let (x, y) = (x.to_array()[l], y.to_array()[l]);
                let r = (x * x + y * y).sqrt();
                assert!(r <= 1.0 + 1e-5, "sample {k} of lane {l} is off the lens: {r}");
                sx[l] += x;
                sy[l] += y;
                sr[l] += r;
                quad[l][(x > 0.0) as usize + 2 * (y > 0.0) as usize] += 1;
            }
        }
        for l in 0..8 {
            // (a disk sampled evenly: centred, its mean radius two thirds, a
            // quarter of the samples in each quadrant)
            assert!((sx[l] / n as f32).abs() < 0.03 && (sy[l] / n as f32).abs() < 0.03, "lane {l}: off centre");
            assert!((sr[l] / n as f32 - 2.0 / 3.0).abs() < 0.02, "lane {l}: mean radius {}", sr[l] / n as f32);
            assert!(quad[l].iter().all(|&q| (q as i32 - n as i32 / 4).abs() <= 6), "lane {l}: quadrants {:?}", quad[l]);
        }
        // (pixels differ: not one pattern over the whole picture)
        let (a, _) = lens(5, pix);
        assert!(a.to_array().windows(2).any(|w| (w[0] - w[1]).abs() > 0.05));
    }

    /// Depth of field: with a lens, what is at the distance in focus stays
    /// as sharp as through a pinhole and what is far from it blurs; with
    /// none set, the focus is on what is in the middle of the view; the
    /// first sample is the pinhole's, so one sample a pixel (a moving view)
    /// is as without a lens; and no lens is no change at all.
    #[test]
    fn a_lens_blurs_what_is_out_of_focus() {
        // a checkered ball 3 m off in the middle, a checkered wall 20 m off
        let ball = serde_json::json!({ "color": [0.9, 0.2, 0.1], "color2": [1, 1, 1], "texture": "checker", "texture_scale": 8 });
        let wall = serde_json::json!({ "color": [0.1, 0.2, 0.9], "color2": [1, 1, 1], "texture": "checker", "texture_scale": 2 });
        let sc = scene(serde_json::json!({ "environment": { "preset": "golden" }, "objects": [
            { "type": "sphere", "radius": 0.6, "position": [0, 0, -3], "material": ball },
            { "type": "box", "size": [40, 40, 1], "position": [0, 0, -20.5], "material": wall }
        ] }));
        let cam = Camera::new(Vec3::ZERO, 0.0, 0.0, 50.0);
        let still = Waves::default();
        let (w, h) = (128, 96);
        let draw = |s: &Settings, frames: usize| {
            let mut r = Renderer::new();
            for _ in 0..frames {
                r.render(&sc, &cam, s, w, h, 1, &View::default(), &still);
            }
            let f = r.frame.as_ref().unwrap();
            let ids: Vec<i32> = (0..h).flat_map(|row| f.ids[row * f.pw..][..w].to_vec()).collect();
            (f.rgba(), ids, r.stats.focus)
        };
        let base = Settings { device: Device::Cpu, shadows: false, ao: false, fog: false, ..Settings::default() };
        let (pinhole, ids, none) = draw(&base, 32);
        assert_eq!(none, 0.0, "no lens, no focus");
        let (auto, _, focus) = draw(&Settings { aperture: 0.05, ..base }, 32);
        assert!((focus - 2.4).abs() < 0.01, "focused on the ball's near side, 2.4 m off: {focus}");
        // how much a picture differs from the pinhole's where object `id` shows
        let differs = |img: &[u8], id: i32| {
            let px: Vec<usize> = (0..w * h).filter(|&i| ids[i] == id).collect();
            assert!(px.len() > 200, "object {id} shows in {} pixels", px.len());
            px.iter().map(|&i| (0..3).map(|c| (img[i * 4 + c] as f32 - pinhole[i * 4 + c] as f32).abs()).sum::<f32>()).sum::<f32>() / (px.len() * 3) as f32
        };
        let (near, far) = (differs(&auto, 0), differs(&auto, 1));
        assert!(far > 12.0 && near < far * 0.25, "focused on the ball: it differs by {near:.1}, the wall by {far:.1} (of 255)");
        // focused on the wall instead: the ball blurs, the wall does not
        let (back, _, focus) = draw(&Settings { aperture: 0.05, focus: 20.0, ..base }, 32);
        assert_eq!(focus, 20.0);
        let (near, far) = (differs(&back, 0), differs(&back, 1));
        assert!(near > 12.0 && far < near * 0.25, "focused on the wall: the ball differs by {near:.1}, the wall by {far:.1}");
        // one sample a pixel: the pinhole's picture
        let one = Settings { accumulate: false, ..base };
        assert!(draw(&Settings { aperture: 0.05, ..one }, 1).0 == draw(&one, 1).0, "the first sample goes through the lens's middle");
        // the views that show one thing a pixel have no lens
        let normals = Settings { mode: Mode::Normals, ..base };
        assert!(draw(&Settings { aperture: 0.05, ..normals }, 2).0 == draw(&normals, 2).0);
    }

    /// The picture's colour settings (saturation, contrast, warmth) act on
    /// the traced image, so changing one goes on gathering samples; each
    /// does what it says, and left alone they leave the picture to the bit.
    #[test]
    fn colour_settings_grade_the_picture() {
        let (sc, cam) = small_scene();
        let still = Waves::default();
        let base = Settings { device: Device::Cpu, ..Settings::default() };
        let mut r = Renderer::new();
        let mut draw = |s: &Settings| {
            r.render(&sc, &cam, s, 96, 64, 1, &View::default(), &still);
            (r.frame.as_ref().unwrap().rgba(), r.stats.samples)
        };
        // (the same sample count for every picture compared: the fourth and
        // on, which the edge smoothing no longer touches)
        for _ in 0..4 {
            draw(&base);
        }
        let px = |img: &[u8]| -> Vec<[f32; 3]> { img.chunks(4).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect() };
        let mean = |img: &[u8], c: usize| px(img).iter().map(|p| p[c]).sum::<f32>() / (img.len() / 4) as f32;
        let spread = |img: &[u8]| {
            let l: Vec<f32> = px(img).iter().map(|p| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]).collect();
            let m = l.iter().sum::<f32>() / l.len() as f32;
            (l.iter().map(|v| (v - m) * (v - m)).sum::<f32>() / l.len() as f32).sqrt()
        };
        // every setting is tried on one more sample of the same image: the
        // samples go on, the picture is the same but for the setting
        let (plain, n) = draw(&base);
        assert_eq!(n, 5);
        let (grey, n) = draw(&Settings { saturation: 0.0, ..base });
        assert_eq!(n, 6, "a colour setting does not start the image anew");
        assert!(grey.chunks(4).all(|p| p[0] == p[1] && p[1] == p[2]), "saturation 0 is a grey picture");
        assert!(plain.chunks(4).any(|p| p[0].abs_diff(p[2]) > 30), "(the scene has colour)");
        let (vivid, _) = draw(&Settings { saturation: 1.8, ..base });
        let colour = |img: &[u8]| px(img).iter().map(|p| (p[0] - p[2]).abs()).sum::<f32>();
        assert!(colour(&vivid) > colour(&plain) * 1.2, "saturation above 1 is more vivid");
        let (hard, _) = draw(&Settings { contrast: 1.6, ..base });
        let (flat, _) = draw(&Settings { contrast: 0.6, ..base });
        assert!(spread(&hard) > spread(&plain) * 1.15 && spread(&flat) < spread(&plain) * 0.85, "contrast: {} / {} / {}", spread(&flat), spread(&plain), spread(&hard));
        let (warm, _) = draw(&Settings { warmth: 0.8, ..base });
        let (cool, _) = draw(&Settings { warmth: -0.8, ..base });
        assert!(mean(&warm, 0) > mean(&plain, 0) + 3.0 && mean(&warm, 2) < mean(&plain, 2) - 3.0, "warmer: more red, less blue");
        assert!(mean(&cool, 0) < mean(&plain, 0) - 3.0 && mean(&cool, 2) > mean(&plain, 2) + 3.0, "cooler: the other way");
        // left alone: the picture as it was (a fresh renderer, the same samples)
        let mut again = Renderer::new();
        let neutral = Settings { saturation: 1.0, contrast: 1.0, warmth: 0.0, ..base };
        let mut last = Vec::new();
        for _ in 0..5 {
            again.render(&sc, &cam, &neutral, 96, 64, 1, &View::default(), &still);
            last = again.frame.as_ref().unwrap().rgba();
        }
        assert!(last == plain);
    }

    /// A pass that may be given up is traced in chunks (the GPU's bands) and
    /// by jobs that look whether to go on (the CPU's): left to finish, it
    /// draws exactly what a whole pass does, on either device.
    #[test]
    fn a_pass_in_chunks_draws_the_same() {
        let (sc, cam) = small_scene();
        let still = Waves::default();
        // (tall: 40 bands, so that the GPU's go in several chunks)
        let (w, h) = (96, 640);
        assert!(slice_count(w * h, 0.0, h / TILE) > 1, "the first pass is in chunks");
        for device in [Device::Cpu, Device::Gpu] {
            let mut images = Vec::new();
            for chunks in [false, true] {
                let mut r = Renderer::new();
                if device == Device::Gpu {
                    match Gpu::headless() {
                        Ok(g) => r.gpu = Some(g),
                        Err(_) => {
                            eprintln!("no GPU: its chunks are not tested");
                            return;
                        }
                    }
                }
                r.stop = chunks.then(Default::default);
                let s = Settings { device, max_samples: 8, ..Settings::default() };
                for _ in 0..3 {
                    r.render(&sc, &cam, &s, w, h, 1, &View::default(), &still);
                    assert!(!r.stopped && r.stats.traced);
                }
                assert_eq!(r.stats.samples, 3);
                images.push(r.frame.as_ref().unwrap().rgba());
            }
            assert!(images[0] == images[1], "{device:?}: a pass in chunks differs from a whole one");
        }
    }

    /// A pass of several samples: the GPU draws them a dispatch each and
    /// adds them up itself (Gpu::dispatch, lib.wgsl's A), handing over one
    /// sum. Whole or in chunks it is the same sum to the bit; it is what
    /// as many passes of one sample add up to, but for the rounding of
    /// each hand-over; and it is the picture the CPU's pass of as many
    /// draws. Without a GPU it says so and passes.
    #[test]
    fn a_pass_of_several_samples_adds_up() {
        let (sc, cam) = small_scene();
        let still = Waves::default();
        // (tall: 40 bands, so that the GPU's go in several chunks)
        let (w, h) = (96, 640);
        let run = |device: Device, spp: u32, passes: usize, chunks: bool| -> Option<Renderer> {
            let mut r = Renderer::new();
            if device == Device::Gpu {
                r.gpu = Some(Gpu::headless().ok()?);
            }
            r.stop = chunks.then(Default::default);
            // (room for two passes of six: a picture to be filtered never gets
            // all of its samples in one)
            let s = Settings { device, spp, max_samples: 12, ..Settings::default() };
            for _ in 0..passes {
                r.render(&sc, &cam, &s, w, h, 1, &View::default(), &still);
                assert!(!r.stopped && r.stats.traced);
            }
            assert_eq!(r.stats.samples, 6);
            if device == Device::Gpu {
                assert!(r.stats.gpu_share > 0.99, "the GPU drew {:.0}% of the rows", r.stats.gpu_share * 100.0);
            }
            Some(r)
        };
        let Some(whole) = run(Device::Gpu, 6, 1, false) else {
            eprintln!("no GPU: its passes of several samples are not tested");
            return;
        };
        let sums = |r: &Renderer| -> Vec<f32> { r.frame.as_ref().unwrap().acc.iter().flat_map(|p| p[..w * h].iter().copied()).collect() };
        let ids = |r: &Renderer| r.frame.as_ref().unwrap().ids[..w * h].to_vec();
        let a = sums(&whole);
        assert!(a.iter().any(|&v| v > 0.5), "something was drawn");
        // in chunks: the same sums and objects, to the bit
        let chunked = run(Device::Gpu, 6, 1, true).unwrap();
        assert!(a == sums(&chunked) && ids(&whole) == ids(&chunked), "a pass of several samples in chunks differs from a whole one");
        // six passes of one, and two of three: the same six samples, each
        // pass's sum rounded to nine bits as it is handed over
        for (spp, passes) in [(1, 6), (3, 2)] {
            let other = run(Device::Gpu, spp, passes, false).unwrap();
            let b = sums(&other);
            let worst = a.iter().zip(&b).map(|(x, y)| (x - y).abs() / x.abs().max(y.abs()).max(0.05)).fold(0.0f32, f32::max);
            assert!(worst < 0.02, "{passes} passes of {spp}: a sum differs by {:.1}% from one pass of six", worst * 100.0);
        }
        // the first sample's objects: what a pass of one sample sees
        let first = run(Device::Gpu, 1, 6, false).unwrap();
        let (ia, ib) = (ids(&whole), ids(&first));
        let moved = ia.iter().zip(&ib).filter(|(x, y)| x != y).count();
        assert!(ia.iter().any(|&i| i >= 0) && moved * 50 <= ia.len(), "{moved} of {} pixels saw another object", ia.len());
        // and the CPU's pass of six: the same picture (as tools/parity.sh compares)
        let cpu = run(Device::Cpu, 6, 1, false).unwrap();
        let (x, y) = (whole.frame.as_ref().unwrap().rgba(), cpu.frame.as_ref().unwrap().rgba());
        let px = x.len() / 4;
        let visible = (0..px).filter(|&i| (0..3).any(|c| (x[i * 4 + c] as i32 - y[i * 4 + c] as i32).abs() > 25)).count();
        assert!(visible * 100 <= px, "{visible} of {px} pixels differ visibly between the CPU's pass of six samples and the GPU's");
    }

    /// Both devices on one pass: its bands are dealt out as it is traced,
    /// the GPU's from one end and the CPU's from the other. Each takes
    /// part; every band is traced, once (the samples add up to what the
    /// CPU alone gathers, band by band, none missing and none twice); and
    /// the picture is the CPU's. Without a GPU it says so and passes.
    #[test]
    fn both_devices_share_a_pass() {
        let (sc, cam) = small_scene();
        let still = Waves::default();
        // (tall: 40 bands)
        let (w, h) = (96, 640);
        let run = |device: Device, chunks: bool| -> Option<Renderer> {
            let mut r = Renderer::new();
            if device != Device::Cpu {
                r.gpu = Some(Gpu::headless().ok()?);
            }
            // (a pass that may be given up: the GPU's bands in chunks)
            r.stop = chunks.then(Default::default);
            let s = Settings { device, max_samples: 8, ..Settings::default() };
            let mut shared = 0;
            for pass in 1..=5 {
                r.render(&sc, &cam, &s, w, h, 1, &View::default(), &still);
                assert!(!r.stopped && r.stats.traced && r.stats.samples == pass);
                if device == Device::Both {
                    // (the GPU has its first chunk before the CPU's threads start)
                    assert!(r.stats.gpu_share > 0.0 && r.stats.gpu_chunks >= 1, "pass {pass}: the GPU traced nothing");
                    shared += (r.stats.gpu_share < 1.0) as u32;
                }
            }
            // (the CPU's threads are the other tests' too: while those keep
            // them, the GPU is done with a frame this small before they
            // have taken a band, and takes the rest, which is the idea)
            if device == Device::Both && shared == 0 {
                eprintln!("both devices: the CPU's threads were busy elsewhere in all five passes; the GPU traced them alone");
            }
            Some(r)
        };
        let Some(whole) = run(Device::Both, false) else {
            eprintln!("no GPU: the devices' sharing of a pass is not tested");
            return;
        };
        let cpu = run(Device::Cpu, false).unwrap();
        let fc = cpu.frame.as_ref().unwrap();
        for (how, both) in [("whole", whole), ("in chunks", run(Device::Both, true).unwrap())] {
            let fb = both.frame.as_ref().unwrap();
            // every band has the five samples' sum: within a few percent of
            // the CPU's own (the GPU's hand-over rounds; a band left out
            // would have none of it, one traced twice double)
            for band in 0..h / TILE {
                let rows = band * TILE * fb.pw..(band + 1) * TILE * fb.pw;
                let sum = |f: &Frame| f.acc.iter().map(|p| p[rows.clone()].iter().map(|&v| v as f64).sum::<f64>()).sum::<f64>();
                let (b, c) = (sum(fb), sum(fc));
                assert!(c > 1.0 && (b / c - 1.0).abs() < 0.05, "{how}, band {band}: {b:.1} with both devices, {c:.1} on the CPU");
            }
            let (x, y) = (fb.rgba(), fc.rgba());
            let px = x.len() / 4;
            let visible = (0..px).filter(|&i| (0..3).any(|c| (x[i * 4 + c] as i32 - y[i * 4 + c] as i32).abs() > 25)).count();
            assert!(visible * 100 <= px, "{how}: {visible} of {px} pixels differ visibly between both devices and the CPU");
        }
    }

    /// A newer view waiting ends a pass early: nothing is shown of it, and
    /// the next pass starts the image anew. Which passes give way: one that
    /// adds samples, to any view that starts the image anew; a still view's
    /// first, only to a view in motion; a moving view's first, never.
    #[test]
    fn a_pass_gives_way_to_a_newer_view() {
        let (sc, cam) = small_scene();
        let still = Waves::default();
        let s = Settings { device: Device::Cpu, ..Settings::default() };
        let mut r = Renderer::new();
        let flag: Arc<AtomicU8> = Default::default();
        r.stop = Some(flag.clone());
        let pass = |r: &mut Renderer, live: bool, level: u8| {
            flag.store(level, Ordering::Relaxed);
            r.view_kind(live, 96, 64);
            r.render(&sc, &cam, &s, 96, 64, 1, &View::default(), &still);
            flag.store(0, Ordering::Relaxed);
            (r.stopped, r.stats.samples)
        };
        // a still view's first pass: on for a still view waiting, off for a moving one
        assert_eq!(pass(&mut r, false, STOP_SAMPLES), (false, 1));
        // its second: given up for either, and the image starts anew
        let (stopped, _) = pass(&mut r, false, STOP_SAMPLES);
        assert!(stopped, "a pass that adds samples gives way");
        assert_eq!(pass(&mut r, false, 0), (false, 1), "then the image starts anew");
        r.key = None;
        let (stopped, _) = pass(&mut r, false, STOP_STILL);
        assert!(stopped, "a still view's first pass gives way to a moving view");
        // a moving view's first pass: never
        assert_eq!(pass(&mut r, true, STOP_STILL), (false, 1), "a moving view's first pass is drawn whatever waits");
    }

    /// A view moves at fewer pixels than it stands at: each kind keeps its
    /// frame, so the still view's samples are there when it comes back
    /// unchanged, and the moving view's frame changes size in place.
    #[test]
    fn a_still_view_keeps_its_samples_while_the_view_moves() {
        let (sc, cam) = small_scene();
        let still = Waves::default();
        let s = Settings { device: Device::Cpu, ..Settings::default() };
        let mut r = Renderer::new();
        let pass = |r: &mut Renderer, live: bool, w: usize, h: usize| {
            r.view_kind(live, w, h);
            r.render(&sc, &cam, &s, w, h, 1, &View::default(), &still);
            let f = r.frame.as_ref().unwrap();
            ((f.w, f.h), r.stats.samples)
        };
        assert_eq!(pass(&mut r, false, 192, 128), ((192, 128), 1));
        assert_eq!(pass(&mut r, false, 192, 128), ((192, 128), 2));
        // moving, at two sizes (the second in the first's memory)
        assert_eq!(pass(&mut r, true, 96, 64), ((96, 64), 1));
        assert_eq!(pass(&mut r, true, 72, 48), ((72, 48), 1));
        assert_eq!(pass(&mut r, true, 96, 64), ((96, 64), 1));
        // standing again, the view as it was: its third sample
        assert_eq!(pass(&mut r, false, 192, 128), ((192, 128), 3));
        // a moving view the size of the still one uses its frame
        assert_eq!(pass(&mut r, true, 192, 128), ((192, 128), 4));
        assert!(r.other.0.is_some(), "the moving view's frame is kept");
        // what a resized frame draws is what a new one of that size does
        let resized = {
            pass(&mut r, true, 96, 64);
            pass(&mut r, true, 80, 56);
            r.frame.as_ref().unwrap().rgba()
        };
        let mut fresh = Renderer::new();
        fresh.render(&sc, &cam, &s, 80, 56, 1, &View::default(), &still);
        assert!(resized == fresh.frame.as_ref().unwrap().rgba(), "a frame resized in place draws differently");
    }

    /// An edit goes to the GPU as the scene buffer's first part alone, the
    /// surfaces and the terrain it has staying where they are: what it then
    /// draws is what a GPU that was handed the edited scene whole draws.
    #[test]
    fn an_edit_in_place_draws_what_a_fresh_upload_does() {
        let Ok(kept) = Gpu::headless() else {
            eprintln!("no GPU: uploads are not compared");
            return;
        };
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let ball = |x: f32, y: f32| serde_json::json!({ "type": "revolve", "position": [x, y, 0], "profile": [[0, -0.6], [0.6, -0.6, h], [0.6, 0], [0.6, 0.6, h], [0, 0.6]], "degree": 2, "knots": [0, 0, 0, 0.5, 0.5, 1, 1, 1] });
        let objects = |x: f32, extra: usize| {
            let mut v = vec![
                serde_json::json!({ "type": "terrain", "size": 60, "resolution": 64, "height": 2, "base": 0 }),
                ball(-1.2, 2.6),
                ball(x, 2.6),
                serde_json::json!({ "type": "difference", "position": [1.4, 2.6, 0], "children": [{ "type": "box", "size": [1, 1, 1] }, ball(0.3, 0.3)] }),
            ];
            v.extend((0..extra).map(|k| serde_json::json!({ "type": "sphere", "radius": 0.15, "position": [k as f32 * 0.4 - 2.0, 3.6, 0] })));
            serde_json::json!({ "environment": { "preset": "golden" }, "objects": v })
        };
        // (one compile cache, as the viewer has: an edited scene's surfaces
        // and terrain are the same ones)
        let mut cache = TerrainCache::default();
        let cam = Camera::new(Vec3::new(0.0, 3.2, 5.0), 0.0, -0.15, 55.0);
        let still = Waves::default();
        let s = Settings { device: Device::Gpu, ..Settings::default() };
        let mut kept = Renderer { gpu: Some(kept), ..Renderer::new() };
        let image = |r: &mut Renderer, sc: &Scene, id: u64| {
            for _ in 0..2 {
                r.render(sc, &cam, &s, 96, 54, id, &View::default(), &still);
            }
            assert!(r.stats.gpu_share > 0.99, "the GPU should draw it all");
            r.frame.as_ref().unwrap().rgba()
        };
        // the scene, an object moved, then ten more objects (the first part
        // longer), then back: each through the buffer as the last left it
        let mut last = Vec::new();
        for (id, (x, extra)) in [(0.2, 0), (0.6, 0), (0.6, 10), (0.2, 0)].into_iter().enumerate() {
            let sc = Scene::from_value(&objects(x, extra), &mut cache).unwrap();
            assert!(sc.problems.is_empty(), "{:?}", sc.problems);
            let a = image(&mut kept, &sc, id as u64 + 1);
            // (a renderer whose GPU has seen nothing of the scene's)
            let mut fresh = Renderer { gpu: Some(another_gpu()), ..Renderer::new() };
            let b = image(&mut fresh, &sc, 100);
            assert!(a == b, "edit {id}: drawn through the kept buffer it differs from a fresh upload");
            assert!(id == 0 || a != last, "edit {id} changed nothing in the picture");
            last = a;
        }
    }

    /// A NURBS surface that changes goes to the GPU alone, written over
    /// itself in the scene buffer that stays (the other surfaces where they
    /// are): what the GPU then draws is what one handed the scene whole
    /// draws. The belly of one vase moved twice, then the vase inside a
    /// boolean (its distance grid goes with it); then a vase given so many
    /// more points that it outgrows its room, which makes the part anew.
    #[test]
    fn a_changed_surface_draws_what_a_fresh_upload_does() {
        let Ok(kept) = Gpu::headless() else {
            eprintln!("no GPU: uploads are not compared");
            return;
        };
        let vase = |x: f32, belly: f32, more: usize| {
            let mut profile = vec![serde_json::json!([0.0, -0.6]), serde_json::json!([belly, -0.6]), serde_json::json!([belly, 0.0]), serde_json::json!([0.3, 0.6])];
            for k in 0..more {
                profile.push(serde_json::json!([0.2 + 0.1 * (k % 2) as f32, 0.7 + 0.1 * k as f32]));
            }
            serde_json::json!({ "type": "revolve", "position": [x, 0.6, 0], "profile": profile, "degree": 2 })
        };
        let objects = |a: f32, b: f32, cut: f32, more: usize| {
            serde_json::json!({ "environment": { "preset": "golden" }, "objects": [
                { "type": "plane" },
                vase(-1.6, a, more),
                vase(0.0, b, 0),
                { "type": "difference", "position": [1.6, 0.6, 0], "children": [{ "type": "box", "size": [1, 1, 1] }, vase(0.0, cut, 0)] }
            ]})
        };
        let mut cache = TerrainCache::default();
        let cam = Camera::new(Vec3::new(0.0, 1.6, 5.0), 0.0, -0.2, 50.0);
        let still = Waves::default();
        let s = Settings { device: Device::Gpu, ..Settings::default() };
        let mut kept = Renderer { gpu: Some(kept), ..Renderer::new() };
        let image = |r: &mut Renderer, sc: &Scene, id: u64| {
            for _ in 0..2 {
                r.render(sc, &cam, &s, 96, 54, id, &View::default(), &still);
            }
            assert!(r.stats.gpu_share > 0.99, "the GPU should draw it all");
            r.frame.as_ref().unwrap().rgba()
        };
        let mut last = Vec::new();
        // (the three bellies and the first vase's extra points; and how many
        // times the part has gone up whole and surfaces alone after each)
        for (id, (a, b, cut, more, uploads)) in [(0.5, 0.7, 0.9, 0, (1, 0)), (0.5, 0.8, 0.9, 0, (1, 1)), (0.5, 0.6, 0.9, 0, (1, 2)), (0.5, 0.6, 0.8, 0, (1, 3)), (0.5, 0.6, 0.8, 12, (2, 3))].into_iter().enumerate() {
            let sc = Scene::from_value(&objects(a, b, cut, more), &mut cache).unwrap();
            assert!(sc.problems.is_empty(), "{:?}", sc.problems);
            let pic = image(&mut kept, &sc, id as u64 + 1);
            assert_eq!(kept.gpu.as_ref().unwrap().surface_uploads, uploads, "edit {id}: the part sent whole and surfaces sent alone");
            // (a renderer whose GPU has seen nothing of the scene's)
            let mut fresh = Renderer { gpu: Some(another_gpu()), ..Renderer::new() };
            let whole = image(&mut fresh, &sc, 100);
            assert!(pic == whole, "edit {id}: drawn through the kept buffer it differs from a fresh upload");
            assert!(id == 0 || pic != last, "edit {id} changed nothing in the picture");
            last = pic;
        }
    }

    /// A flame that changes goes to the GPU alone, into the terrain buffer
    /// it has (the ground and the other flame staying where they are): what
    /// it then draws is what a GPU handed the scene whole draws. Changed to
    /// another flame, to a draft and back to the flame in full, each
    /// written into the buffer that stays; then to one too large for the
    /// room it has, which makes the buffer anew.
    #[test]
    fn a_changed_flame_draws_what_a_fresh_upload_does() {
        let Ok(kept) = Gpu::headless() else {
            eprintln!("no GPU: uploads are not compared");
            return;
        };
        let flame = |x: f32, gamma: f32, resolution: u32| serde_json::json!({ "type": "flame", "preset": "seahorse", "points": 0.5, "resolution": resolution, "gamma": gamma, "position": [x, 2.4, 0], "size": 2.5 });
        let objects = |gamma: f32, resolution: u32| {
            serde_json::json!({ "environment": { "preset": "golden" }, "objects": [
                { "type": "terrain", "size": 60, "resolution": 64, "height": 2, "base": 0 },
                flame(-1.6, gamma, resolution),
                // (another flame than the first ever is: two alike would
                // share one grid)
                flame(1.6, 2.3, 40)
            ]})
        };
        let mut cache = TerrainCache::default();
        let cam = Camera::new(Vec3::new(0.0, 3.0, 6.0), 0.0, -0.1, 55.0);
        let still = Waves::default();
        let s = Settings { device: Device::Gpu, ..Settings::default() };
        let mut kept = Renderer { gpu: Some(kept), ..Renderer::new() };
        let image = |r: &mut Renderer, sc: &Scene, id: u64| {
            for _ in 0..2 {
                r.render(sc, &cam, &s, 96, 54, id, &View::default(), &still);
            }
            assert!(r.stats.gpu_share > 0.99, "the GPU should draw it all");
            r.frame.as_ref().unwrap().rgba()
        };
        let mut last = Vec::new();
        // (gamma, resolution, as a draft; and how many times the buffer has
        // been made and grids written into it after each)
        for (id, (gamma, resolution, draft, uploads)) in [(2.0, 40, false, (1, 0)), (2.6, 40, false, (1, 1)), (3.0, 40, true, (1, 2)), (3.0, 40, false, (1, 3)), (2.0, 96, false, (2, 3)), (2.0, 40, false, (2, 4))].into_iter().enumerate() {
            let v = objects(gamma, resolution);
            let sc = if draft { Scene::from_value_draft(&v, &mut cache) } else { Scene::from_value(&v, &mut cache) }.unwrap();
            assert!(sc.problems.is_empty() && sc.drafts == draft as u32, "{:?}", sc.problems);
            let a = image(&mut kept, &sc, id as u64 + 1);
            assert_eq!(kept.gpu.as_ref().unwrap().terrain_uploads, uploads, "edit {id}: the buffer made and the grids written");
            // (a renderer whose GPU has seen nothing of the scene's)
            let mut fresh = Renderer { gpu: Some(another_gpu()), ..Renderer::new() };
            let b = image(&mut fresh, &sc, 100);
            assert!(a == b, "edit {id}: drawn through the kept buffer it differs from a fresh upload");
            assert!(id == 0 || a != last, "edit {id} changed nothing in the picture");
            last = a;
        }
    }

    /// One more GPU device, in a test that has had one. The driver refuses it
    /// when too many programs are on the GPU: that is no wrong picture.
    fn another_gpu() -> Gpu {
        Gpu::headless().unwrap_or_else(|e| panic!("the GPU was lost or refused, and nothing was compared (not a wrong picture): {e}"))
    }

    /// A scene of `balls` balls in one union on a floor: every count is
    /// another shape structure, so another shader text.
    fn balls_scene(balls: usize) -> Scene {
        let children: Vec<serde_json::Value> = (0..balls).map(|i| serde_json::json!({ "type": "sphere", "radius": 0.3, "position": [i as f32 * 0.45 - 2.0, 0.3 + 0.1 * (i % 3) as f32, 0] })).collect();
        let v = serde_json::json!({ "environment": { "preset": "golden" }, "objects": [{ "type": "plane" }, { "type": "union", "children": children, "material": { "color": [0.8, 0.3, 0.2] } }] });
        let sc = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
        assert!(sc.problems.is_empty(), "{:?}", sc.problems);
        sc
    }

    /// One pass of `sc` by `r`, set to the GPU alone (which draws it all,
    /// or, without a kernel yet, none of it).
    fn balls_pass(r: &mut Renderer, sc: &Scene, id: u64) {
        let cam = Camera::new(Vec3::new(0.0, 1.2, 5.0), 0.0, -0.15, 55.0);
        r.render(sc, &cam, &Settings { device: Device::Gpu, ..Settings::default() }, 96, 54, id, &View::default(), &Waves::default());
    }

    /// The picture of `balls_scene(balls)` by `r`, which is to be the GPU's.
    fn balls_picture(r: &mut Renderer, balls: usize, id: u64) -> Vec<u8> {
        let sc = balls_scene(balls);
        for _ in 0..2 {
            balls_pass(r, &sc, id);
        }
        assert!(r.stats.gpu_share > 0.99, "{balls} balls: the GPU should draw it all");
        r.frame.as_ref().unwrap().rgba()
    }

    /// A scene that comes back to shape structures it had finds the kernels
    /// built for them (none is built again), and they are the right ones:
    /// what it draws is what a GPU that has seen nothing else draws. With
    /// more texts than are kept, the one longest unused is built again.
    #[test]
    fn kernels_are_kept_for_structures_come_back_to() {
        let Ok(g) = Gpu::headless() else {
            eprintln!("no GPU: kept kernels are not compared");
            return;
        };
        let mut kept = Renderer { gpu: Some(g), ..Renderer::new() };
        let fresh = |balls: usize| balls_picture(&mut Renderer { gpu: Some(another_gpu()), ..Renderer::new() }, balls, 100);
        let builds = |r: &Renderer| r.gpu.as_ref().unwrap().kernel_builds;
        let (one, two) = (fresh(1), fresh(2));
        assert!(one != two, "another ball changed nothing in the picture");
        // there and back, twice: two kernels built, each picture its own
        let mut id = 0;
        for (round, (balls, want, built)) in [(1, &one, 1), (2, &two, 2), (1, &one, 2), (2, &two, 2), (1, &one, 2)].into_iter().enumerate() {
            id += 1;
            assert!(balls_picture(&mut kept, balls, id) == *want, "round {round}: {balls} balls drawn by a kept kernel differ from a fresh GPU's");
            assert_eq!(builds(&kept), built, "round {round}: kernels built");
        }
        // as many other texts as are kept, and one: the first two are let
        // go, the longest unused first (each of the others is built once)
        for balls in 3..3 + crate::gpu::KEPT {
            id += 1;
            balls_picture(&mut kept, balls, id);
        }
        let n = 2 + crate::gpu::KEPT as u32;
        assert_eq!(builds(&kept), n);
        // (the last of them still kept; the two balls let go, built again
        // and still right; one ball, in use before them, kept until then)
        for (balls, want, built) in [(3 + crate::gpu::KEPT - 2, None, n), (2, Some(&two), n + 1), (1, Some(&one), n + 2), (2, Some(&two), n + 2)] {
            id += 1;
            let a = balls_picture(&mut kept, balls, id);
            assert!(want.is_none_or(|w| a == *w), "{balls} balls after the kept were let go: not a fresh GPU's picture");
            assert_eq!(builds(&kept), built, "{balls} balls: kernels built");
        }
    }

    /// The viewer's way, kernels built on threads: a scene that leaves its
    /// structures before their kernels are built finds them built when it
    /// comes back (the builds ran on, and what they made was kept), and
    /// draws with them what a GPU that has seen nothing else draws.
    #[test]
    fn a_kernel_built_for_structures_left_is_kept() {
        let Ok(mut g) = Gpu::headless() else {
            eprintln!("no GPU: kept kernels are not compared");
            return;
        };
        g.background = true;
        let mut kept = Renderer { gpu: Some(g), ..Renderer::new() };
        let gpu = |r: &Renderer| (r.gpu.as_ref().unwrap().kernel_builds, r.gpu.as_ref().unwrap().building());
        // four balls, and at once five: the first's two kernels (the general
        // one and the one for the mode) are being built still, and are no
        // longer wanted; the second's two are begun
        let (four, five) = (balls_scene(4), balls_scene(5));
        balls_pass(&mut kept, &four, 1);
        assert_eq!((kept.stats.gpu_share, gpu(&kept)), (0.0, (2, 2)), "the CPU draws while the kernels are built");
        balls_pass(&mut kept, &five, 2);
        assert_eq!(gpu(&kept).0, 4);
        // (until all four are built: a cold build takes the driver seconds)
        let started = std::time::Instant::now();
        while gpu(&kept).1 > 0 {
            assert!(started.elapsed().as_secs() < 300, "the kernels were not built in five minutes");
            std::thread::sleep(std::time::Duration::from_millis(20));
            balls_pass(&mut kept, &five, 2);
        }
        // back to four balls: drawn by the GPU at once, by the kernels built
        // while they were not wanted, and none begun
        balls_pass(&mut kept, &four, 3);
        assert!(kept.stats.gpu_share > 0.99, "the GPU should draw the scene come back to at once");
        assert_eq!(gpu(&kept), (4, 0));
        let fresh = |balls: usize| balls_picture(&mut Renderer { gpu: Some(another_gpu()), ..Renderer::new() }, balls, 100);
        assert!(balls_picture(&mut kept, 4, 4) == fresh(4), "four balls drawn by the kept kernel differ from a fresh GPU's");
        assert!(balls_picture(&mut kept, 5, 5) == fresh(5), "five balls drawn after them differ from a fresh GPU's");
        assert_eq!(gpu(&kept), (4, 0));
    }

    /// The pixels' cost plane is there only while the cost heat map is
    /// shown. Turned on, the map is of a pass traced for it, every pixel's
    /// cost in it, also where the view had all its samples (it stayed as
    /// it was then, with whatever the plane last held); the pass is one
    /// more sample, and what was gathered is kept. Turned off, the plane is
    /// let go and nothing starts over.
    #[test]
    fn the_cost_plane_is_there_while_the_heat_map_is() {
        let sc = balls_scene(3);
        let cam = Camera::new(Vec3::new(0.0, 1.2, 5.0), 0.0, -0.15, 55.0);
        let s = Settings { device: Device::Cpu, max_samples: 2, ..Settings::default() };
        // (each object's cost timed, as the viewer has it: the heat map
        // then changes nothing in what is traced but who traces it)
        let (plain, heat) = (View { profile: true, ..View::default() }, View { heat: true, profile: true, ..View::default() });
        let mut r = Renderer::new();
        let pass = |r: &mut Renderer, view: &View| {
            r.render(&sc, &cam, &s, 96, 54, 1, view, &Waves::default());
            let f = r.frame.as_ref().unwrap();
            (r.stats.samples, r.stats.traced, f.cost.len(), f.cost.iter().filter(|&&c| c > 0.0).count())
        };
        // two samples, and the view has them all: nothing is traced, and
        // there is no cost plane
        assert_eq!([pass(&mut r, &plain), pass(&mut r, &plain), pass(&mut r, &plain)], [(1, true, 0, 0), (2, true, 0, 0), (2, false, 0, 0)]);
        // the heat map on: a pass traced for it, one more sample on top of
        // the two gathered, with a cost for every pixel of the picture
        let (samples, traced, len, with_cost) = pass(&mut r, &heat);
        let f = r.frame.as_ref().unwrap();
        assert_eq!((samples, traced, len), (3, true, f.pw * f.ph + 8));
        assert!(with_cost >= 96 * 54, "{with_cost} pixels with a cost");
        // and no more after it (the view has its samples; the plane is kept)
        assert_eq!([pass(&mut r, &heat).0, pass(&mut r, &heat).0], [3, 3]);
        assert!(!r.stats.traced && r.frame.as_ref().unwrap().cost.len() == len);
        // off: the plane is let go, and nothing is started over
        assert_eq!(pass(&mut r, &plain), (3, false, 0, 0));
        // and where nothing is gathered (a view of the normals), the map
        // turned on is traced for all the same
        let normals = Settings { mode: Mode::Normals, ..s };
        r.render(&sc, &cam, &normals, 96, 54, 1, &plain, &Waves::default());
        r.render(&sc, &cam, &normals, 96, 54, 1, &plain, &Waves::default());
        assert!(!r.stats.traced, "the same view of the normals again is not traced again");
        r.render(&sc, &cam, &normals, 96, 54, 1, &heat, &Waves::default());
        assert!(r.stats.traced && r.frame.as_ref().unwrap().cost.iter().any(|&c| c > 0.0));
    }

    /// A scene too large for a GPU buffer stays refused when a kernel that
    /// was being built for the scene before it is done (put to use, it
    /// would have the GPU draw the large scene from the buffers of the one
    /// before); the kernel is kept for a scene of those structures.
    #[test]
    fn a_scene_refused_stays_refused_when_a_kernel_is_done() {
        let Ok(mut g) = Gpu::headless() else {
            eprintln!("no GPU: a refused scene is not tried");
            return;
        };
        g.background = true;
        let mut r = Renderer { gpu: Some(g), ..Renderer::new() };
        let gpu = |r: &Renderer| (r.gpu.as_ref().unwrap().kernel_builds, r.gpu.as_ref().unwrap().building());
        let (three, six) = (balls_scene(3), balls_scene(6));
        balls_pass(&mut r, &three, 1);
        assert_eq!(gpu(&r), (2, 2));
        // (the next scene is larger than a buffer may be: here, 64 bytes)
        r.gpu.as_mut().unwrap().limit_buffers(Some(64));
        let started = std::time::Instant::now();
        loop {
            balls_pass(&mut r, &six, 2);
            let g = r.gpu.as_ref().unwrap();
            assert!(g.error.as_ref().is_some_and(|e| e.contains("too large")), "{:?}", g.error);
            assert_eq!((r.stats.gpu_share, g.kernel_builds), (0.0, 2), "the CPU draws the scene the GPU refused, and no kernel is begun for it");
            if g.building() == 0 {
                break;
            }
            assert!(started.elapsed().as_secs() < 300, "the kernels were not built in five minutes");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // (and once more, the kernels done)
        balls_pass(&mut r, &six, 2);
        assert!(r.stats.gpu_share == 0.0 && r.gpu.as_ref().unwrap().error.is_some());
        // a scene that fits, of the first's structures: drawn by the GPU at
        // once, with the kernels that were built meanwhile
        r.gpu.as_mut().unwrap().limit_buffers(None);
        balls_pass(&mut r, &three, 3);
        assert!(r.stats.gpu_share > 0.99 && r.gpu.as_ref().unwrap().error.is_none());
        assert_eq!(gpu(&r), (2, 0));
        let fresh = balls_picture(&mut Renderer { gpu: Some(another_gpu()), ..Renderer::new() }, 3, 100);
        assert!(balls_picture(&mut r, 3, 4) == fresh, "three balls after the scene refused differ from a fresh GPU's");
    }

    /// The GPU's rows merged into the frame eight pixels at a time, written
    /// in the cache or past it, are what merging them one by one gives, bit
    /// for bit: the sums begun or added to, and the objects (the sky's -1
    /// too). Bands in any order; the rows of the other bands and every
    /// pixel's cost are left as they were.
    #[test]
    fn the_gpus_rows_merge_as_one_by_one() {
        let mut frame = Frame::new(200, 64);
        let (pw, ph) = (frame.pw, frame.ph);
        assert_eq!((pw, ph, ph / TILE), (256, 64, 4));
        assert!(planes_on16(&frame), "the planes are not on 16-byte boundaries: writing past the cache is not tried");
        // (the last band, then the first: the two between are not the GPU's)
        let bands = [3u32, 0];
        let mut seed = 0x9e37_79b9u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        // (every exponent and mantissa there is, and objects of every kind)
        let mut words: Vec<u32> = (0..bands.len() * TILE * pw).flat_map(|_| [next(), next() % 9]).collect();
        for (k, w) in [0u32, u32::MAX, 31 << 27, 511, 0x7fff_ffff].into_iter().enumerate() {
            words[k * 2] = w;
            words[k * 2 + 1] = [u32::MAX, 0, 123_456, u32::MAX, 7][k];
        }
        // (what the planes hold before: the three sums, and the costs)
        let n = pw * ph + 8;
        assert!(frame.cost.is_empty() && frame.heat_plane(true) && frame.cost.len() == n, "the cost plane is made when asked for");
        let before: Vec<Vec<f32>> = (0..4).map(|plane| (0..n).map(|i| ((i * 7 + plane * 13) % 97) as f32 * 0.25 + 0.125).collect()).collect();
        for (fresh, stream) in [(true, false), (true, true), (false, false), (false, true)] {
            for (k, plane) in frame.acc.iter_mut().enumerate() {
                plane.copy_from_slice(&before[k]);
            }
            frame.cost.copy_from_slice(&before[3]);
            frame.ids.fill(77);
            merge_rows(&mut frame, &words, &bands, fresh, stream);
            let what = format!("fresh {fresh}, past the cache {stream}");
            assert!(frame.cost.iter().zip(&before[3]).all(|(a, b)| a.to_bits() == b.to_bits()), "{what}: a cost was written");
            for row in 0..ph {
                let given = bands.iter().position(|&b| b as usize == row / TILE);
                for x in 0..pw {
                    let at = row * pw + x;
                    let Some(bi) = given else {
                        for k in 0..3 {
                            assert_eq!((frame.acc[k][at], frame.ids[at]), (before[k][at], 77), "{what}: row {row} is not the GPU's");
                        }
                        continue;
                    };
                    let src = (bi * TILE + row % TILE) * pw + x;
                    let c = gpu::rgb9e5(words[src * 2]);
                    for k in 0..3 {
                        let sum = if fresh { c[k] } else { before[k][at] + c[k] };
                        assert_eq!(frame.acc[k][at].to_bits(), sum.to_bits(), "{what}: row {row}, pixel {x}, channel {k}");
                    }
                    assert_eq!(frame.ids[at], words[src * 2 + 1] as i32, "{what}: row {row}, pixel {x}: the object");
                }
            }
        }
        // a row that is not a whole number of eights: its end one by one
        let n = 13;
        let src: Vec<u32> = (0..n * 2).map(|_| next()).collect();
        let mut planes: Vec<Vec<f32>> = (0..3).map(|k| before[k][..n + 3].to_vec()).collect();
        let mut ids = vec![77i32; n + 3];
        let mut squares = vec![0.5f32; n + 3];
        {
            let [a0, a1, a2] = &mut planes[..] else { unreachable!() };
            // SAFETY: AVX2 is what the crate is built for; nothing is written past the cache
            unsafe { merge_row(&src, [&mut a0[..n], &mut a1[..n], &mut a2[..n]], &mut ids[..n], Some((&mut squares[..n], 0.25)), false, false) };
        }
        for x in 0..n + 3 {
            let c = gpu::rgb9e5(src[(x * 2).min(n * 2 - 1)]);
            for k in 0..3 {
                let sum = if x < n { before[k][x] + c[k] } else { before[k][x] };
                assert_eq!(planes[k][x].to_bits(), sum.to_bits(), "a row of 13: pixel {x}, channel {k}");
            }
            assert_eq!(ids[x], if x < n { src[x * 2 + 1] as i32 } else { 77 }, "a row of 13: pixel {x}: the object");
            // (the pass's squares, for the filter: by eights and one by one)
            let q = if x < n { 0.5 + 0.25 * (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]) } else { 0.5 };
            assert!((squares[x] - q).abs() <= q * 1e-6, "a row of 13: pixel {x}: its squares {} for {q}", squares[x]);
        }
    }

    /// A pass that adds to a moving view's (the view standing still where
    /// it stopped, in the same frame; or the moving view's own job drawn
    /// again) goes on from its samples: after as many passes the sums and
    /// the picture are those of a view that never moved. And a still view's
    /// samples wait in its own frame while the view moves at another size.
    /// On both devices, too, a pixel's colour is its sum over the samples.
    #[test]
    fn a_moving_pass_is_added_to_like_any_other() {
        if Gpu::headless().is_err() {
            eprintln!("no GPU: a moving view's sums are not tried");
            return;
        }
        let sc = balls_scene(3);
        let cam = Camera::new(Vec3::new(0.0, 1.2, 5.0), 0.0, -0.15, 55.0);
        let s = Settings { device: Device::Gpu, ..Settings::default() };
        assert!(s.accumulate && s.spp == 1);
        let renderer = || Renderer { gpu: Some(another_gpu()), ..Renderer::new() };
        // (one pass, of a moving view or a still one, at a size; the samples after it)
        let pass = |r: &mut Renderer, live: bool, (w, h): (usize, usize)| {
            r.view_kind(live, w, h);
            r.render(&sc, &cam, &s, w, h, 1, &View::default(), &Waves::default());
            assert!(r.stats.gpu_share > 0.99, "the GPU should draw it all");
            r.stats.samples
        };
        let planes = |r: &Renderer| -> (Vec<u32>, u32, Vec<u8>) {
            let f = r.frame.as_ref().unwrap();
            (f.acc.iter().flat_map(|p| p[..f.pw * f.ph].iter().map(|v| v.to_bits())).collect(), f.inv.to_bits(), f.rgba())
        };
        let size = (96, 54);
        // a view that never moved: four passes
        let mut still = renderer();
        assert_eq!((0..4).map(|_| pass(&mut still, false, size)).collect::<Vec<_>>(), [1, 2, 3, 4]);
        let want = planes(&still);
        assert_eq!(want.1, 0.25f32.to_bits(), "four samples: the sums over four");
        // the view moving (a pass), then still where it stopped: the still
        // passes add to the moving one
        let mut r = renderer();
        assert_eq!(pass(&mut r, true, size), 1);
        assert_eq!(r.frame.as_ref().unwrap().inv, 1.0);
        assert_eq!((0..3).map(|_| pass(&mut r, false, size)).collect::<Vec<_>>(), [2, 3, 4]);
        assert!(planes(&r) == want, "still passes added to a moving one: not the sums of a view that never moved");
        // the moving view's own job drawn again and again (nothing new came)
        let mut r = renderer();
        assert_eq!((0..4).map(|_| pass(&mut r, true, size)).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert!(planes(&r) == want, "a moving view's job drawn four times: not the sums of four still passes");
        // two still passes, the view moving at another size (a frame of
        // its own), still again: the still view's samples waited for it
        let mut r = renderer();
        assert_eq!([pass(&mut r, false, size), pass(&mut r, false, size), pass(&mut r, true, (64, 40)), pass(&mut r, true, (64, 40))], [1, 2, 1, 2]);
        assert_eq!([pass(&mut r, false, size), pass(&mut r, false, size)], [3, 4]);
        assert!(planes(&r) == want, "a still view gone on with after the view moved at another size: not the sums of four still passes");
        // both devices at once (the viewer's way): each has rows of the
        // first pass, and after three the picture is as bright as after
        // one, whichever of them had a row in which pass
        let both = Settings { device: Device::Both, ..Settings::default() };
        let mut r = renderer();
        let mean = |r: &mut Renderer| {
            r.view_kind(false, 256, 160);
            r.render(&sc, &cam, &both, 256, 160, 1, &View::default(), &Waves::default());
            let px = r.frame.as_ref().unwrap().rgba();
            px.chunks(4).map(|p| p[0] as f64 + p[1] as f64 + p[2] as f64).sum::<f64>() / (px.len() / 4) as f64
        };
        let mut one = mean(&mut r);
        // (with the CPU's threads busy elsewhere, in other tests, the GPU
        // draws a small frame all by itself, by design: tried again then,
        // a few times, with nothing gathered)
        for _ in 0..20 {
            if r.stats.gpu_share > 0.0 && r.stats.gpu_share < 1.0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            r = renderer();
            one = mean(&mut r);
        }
        assert!(r.stats.gpu_share > 0.0 && r.stats.gpu_share < 1.0, "both devices should have rows of the first pass");
        let three = [mean(&mut r), mean(&mut r)][1];
        assert_eq!((r.stats.samples, r.frame.as_ref().unwrap().inv), (3, 1.0 / 3.0));
        assert!((three - one).abs() < one * 0.03, "both devices: the picture's mean is {three:.1} after three samples, {one:.1} after one");
    }

    /// A pixel's colour is its samples' sum over how many there are,
    /// wherever the post pass reads it: the picture after two or eight
    /// passes is as bright as after one (to a few parts in a hundred: the
    /// samples differ), with bloom and the edge smoothing (which reads the
    /// neighbours too, while there are under four samples) and without.
    #[test]
    fn the_picture_is_the_sums_over_the_samples() {
        let sc = balls_scene(3);
        let cam = Camera::new(Vec3::new(0.0, 1.2, 5.0), 0.0, -0.15, 55.0);
        for (bloom, edge_aa) in [(true, true), (false, false), (true, false), (false, true)] {
            // (a low threshold: much of the picture blooms)
            let s = Settings { device: Device::Cpu, bloom, bloom_threshold: 0.2, edge_aa, ..Settings::default() };
            let mut r = Renderer::new();
            let mean = |r: &mut Renderer| {
                r.render(&sc, &cam, &s, 96, 54, 1, &View::default(), &Waves::default());
                let px = r.frame.as_ref().unwrap().rgba();
                (r.stats.samples, px.chunks(4).map(|p| p[0] as f64 + p[1] as f64 + p[2] as f64).sum::<f64>() / (px.len() / 4) as f64)
            };
            let (_, one) = mean(&mut r);
            let (n2, two) = mean(&mut r);
            let mut last = (n2, two);
            for _ in 0..6 {
                last = mean(&mut r);
            }
            assert_eq!((n2, last.0), (2, 8));
            for (n, m) in [(2, two), (8, last.1)] {
                assert!((m - one).abs() < one * 0.03, "bloom {bloom}, edge smoothing {edge_aa}: the picture's mean is {m:.1} after {n} samples, {one:.1} after one");
            }
        }
    }

    /// (a helper, not a check) How long the GPU's rows take to merge into a
    /// large frame, written in the cache and past it:
    /// `cargo test --release merge_speed -- --ignored --nocapture`. (The
    /// rows it reads stay in the cache from one time to the next, which a
    /// pass's do not: in the viewer the gain is smaller.)
    #[test]
    #[ignore]
    fn merge_speed() {
        let mut frame = Frame::new(2752, 1408);
        let bands: Vec<u32> = (0..(frame.ph / TILE) as u32).collect();
        let words: Vec<u32> = (0..frame.pw * frame.ph * 2).map(|i| (i as u32).wrapping_mul(2654435761)).collect();
        for threads in [0usize, 1, 4] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            pool.install(|| {
                for (fresh, stream) in [(true, false), (true, true), (false, false), (false, true)] {
                    let mut times: Vec<f32> = (0..40)
                        .map(|_| {
                            let t = Instant::now();
                            merge_rows(&mut frame, &words, &bands, fresh, stream);
                            t.elapsed().as_secs_f32() * 1000.0
                        })
                        .collect();
                    times.sort_by(f32::total_cmp);
                    println!("{:2} threads, {}, {}: {:.2} ms ({:.2} megapixels)", rayon::current_num_threads(), if fresh { "sums begun   " } else { "sums added to" }, if stream { "past the cache" } else { "in the cache  " }, times[times.len() / 2], (frame.pw * frame.ph) as f32 / 1e6);
                }
            });
        }
    }

    /// A view in motion gathered over its frames (temporal.rs): nearer the
    /// still view than a frame alone, on either device; at rest once it has
    /// gone round often enough; and a ball that moved leaves nothing behind
    /// where it was, nor does a turn of the camera.
    #[test]
    fn a_moving_view_is_gathered() {
        let ball = |x: f32| {
            scene(serde_json::json!({ "environment": { "preset": "golden" }, "objects": [
                { "type": "plane", "material": { "color": [0.7, 0.7, 0.7], "color2": [0.3, 0.3, 0.3], "texture": "checker", "space": "world" } },
                { "type": "sphere", "radius": 0.5, "position": [x, 0.6, 0], "material": { "color": [0.9, 0.1, 0.1] } },
                { "type": "box", "size": [0.5, 1.5, 0.5], "position": [0.4, 0.75, -2] }
            ] }))
        };
        let (w, h, cw, ch) = (240, 136, 96, 54);
        let start = Camera::new(Vec3::new(0.0, 1.2, 4.0), 0.0, -0.15, 55.0);
        for device in [Device::Cpu, Device::Gpu] {
            let mut live = Renderer::new();
            let mut whole = Renderer::new();
            if device == Device::Gpu {
                match (Gpu::headless(), Gpu::headless()) {
                    (Ok(a), Ok(b)) => (live.gpu, whole.gpu) = (Some(a), Some(b)),
                    _ => return eprintln!("no GPU: only the CPU is checked"),
                }
            }
            let s = Settings { device, ..Settings::default() };
            let step = |r: &mut Renderer, sc: &Scene, cam: &Camera, id: u64| {
                r.view_kind(true, cw, ch);
                r.gather = Some((w, h));
                r.render(sc, cam, &s, cw, ch, id, &View::default(), STILL);
                assert_eq!((r.picture().unwrap().w, r.picture().unwrap().h), (w, h));
            };
            let far = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum::<f64>().sqrt() / (a.len() as f64).sqrt();
            let mut truth = |sc: &Scene, cam: &Camera, id: u64| whole.render(sc, cam, &Settings { spp: 32, ..s }, w, h, id, &View::default(), STILL).rgba();
            // standing still, from a frame alone to a gathered one
            let one = ball(-0.8);
            let still = truth(&one, &start, 1);
            step(&mut live, &one, &start, 1);
            let first = far(&live.picture().unwrap().rgba(), &still);
            let mut n = 0;
            while live.stats.traced {
                step(&mut live, &one, &start, 1);
                n += 1;
                assert!(n < 100, "it goes on for ever");
            }
            let last = far(&live.picture().unwrap().rgba(), &still);
            assert!(last < first * 0.6, "{device:?}: {last:.2} from the still view gathered, {first:.2} at first");
            // the ball goes to the other side, and what it hid is there
            let two = ball(0.9);
            for _ in 0..12 {
                step(&mut live, &two, &start, 2);
            }
            let moved = far(&live.picture().unwrap().rgba(), &truth(&two, &start, 2));
            assert!(moved < first * 0.8, "{device:?}: {moved:.2} from the still view after the ball moved, {first:.2} a frame alone");
            // and turning
            let mut cam = start;
            for _ in 0..12 {
                cam.yaw += 0.01;
                step(&mut live, &two, &cam, 2);
            }
            let turned = far(&live.picture().unwrap().rgba(), &truth(&two, &cam, 2));
            assert!(turned < first * 0.8, "{device:?}: {turned:.2} from the still view turning, {first:.2} a frame alone");
        }
    }

    /// What comes after a gathered frame owes it nothing: a still view of the
    /// same size, or one frame shown alone, is the picture it is without
    /// (its samples in the pixels' middles, its objects plain numbers).
    #[test]
    fn a_gathered_frame_is_not_reused() {
        let sc = scene(serde_json::json!({ "environment": { "preset": "golden" }, "objects": [{ "type": "plane" }, { "type": "sphere", "radius": 0.5, "position": [0, 0.6, 0] }] }));
        let cam = Camera::new(Vec3::new(0.0, 1.2, 4.0), 0.0, -0.15, 55.0);
        let (w, h) = (96, 54);
        for accumulate in [false, true] {
            let s = Settings { device: Device::Cpu, accumulate, max_samples: 1, ..Settings::default() };
            let draw = |r: &mut Renderer, live: bool, gather: Option<(usize, usize)>| {
                r.view_kind(live, w, h);
                r.gather = gather;
                r.render(&sc, &cam, &s, w, h, 1, &View { selected: Some((1, 2)), ..View::default() }, STILL);
                (r.picture().unwrap().rgba(), r.picture().unwrap().ids.clone())
            };
            let alone = draw(&mut Renderer::new(), false, None);
            for live in [false, true] {
                let mut r = Renderer::new();
                for _ in 0..3 {
                    draw(&mut r, true, Some((240, 135)));
                    assert!(r.of_many);
                }
                let after = draw(&mut r, live, None);
                assert!(!r.of_many);
                assert!(after == alone, "accumulate {accumulate}, live {live}: another picture after gathered frames");
            }
        }
    }

    /// How a gathered view flickers: the last frames of a move, each against
    /// the still view from there; what the error changes by from one to the
    /// next, and how many blocks of 4 x 4 pixels jump, and beside it that of the
    /// frames alone. RAY_GATHER_OUT: the pictures.
    #[test]
    #[ignore = "a measurement"]
    fn gathered_flicker() {
        let env = |n: &str, d: f32| std::env::var(n).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let out = std::env::var("RAY_GATHER_OUT").ok();
        let (w, h) = (1024usize, 576usize);
        let (share, alone) = (env("RAY_GATHER_SHARE", 0.4), env("RAY_GATHER_LONE", 0.6));
        for name in ["showcase", "island"] {
            for case in ["turning", "sliding", "both", "drops", "drops turning"] {
                let mut doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("saves/{name}.json")).unwrap()).unwrap();
                let s = doc.get("render").map(|r| Settings::from_json(r).unwrap()).unwrap_or_default();
                let s = Settings { device: Device::Gpu, mode: Mode::Direct, spp: 1, bounces: s.moving_bounces(), ..s };
                let mover = doc["objects"].as_array().unwrap().iter().position(|o| o["type"] == "sphere" && o.get("position").is_some());
                let mut cache = TerrainCache::default();
                let mut now = Scene::from_value(&doc, &mut cache).unwrap();
                let mut start = Camera::new(now.camera.pos, now.camera.yaw + env("RAY_GATHER_YAW", 0.0), now.camera.pitch, now.camera.fov);
                start.setup(w as u32, h as u32);
                let mut rs: [Renderer; 3] = std::array::from_fn(|_| Renderer::new());
                rs.iter_mut().for_each(|r| r.gpu = Some(another_gpu()));
                let mut errors: [Vec<Vec<f32>>; 2] = Default::default();
                for f in 0..24 {
                    let mut cam = start;
                    if case == "sliding" {
                        cam.fly(Vec3::new(0.03 * f as f32, 0.0, 0.0));
                    } else if case != "drops" {
                        cam.yaw = start.yaw + 0.01 * f as f32;
                    }
                    if case.starts_with("drops") {
                        // (a fountain's: small, many and fast)
                        let mut with = doc.clone();
                        for i in 0..24 {
                            let ahead = start.f * 4.0 + start.r * (0.4 * (i as f32 * 2.4).sin());
                            let y = 0.8 - (f as f32 * 0.05 + i as f32 * 0.37) % 1.6;
                            let p = start.pos + ahead + Vec3::new(0.0, y, 0.0);
                            with["objects"].as_array_mut().unwrap().push(serde_json::json!({ "type": "sphere", "radius": 0.035, "position": [p.x, p.y, p.z] }));
                        }
                        now = Scene::from_value(&with, &mut cache).unwrap();
                    }
                    if let (Some(m), "both") = (mover, case) {
                        let p = &mut doc["objects"][m]["position"][0];
                        *p = serde_json::json!(p.as_f64().unwrap() + 0.03);
                        now = Scene::from_value(&doc, &mut cache).unwrap();
                    }
                    let id = 1 + if case == "both" || case.starts_with("drops") { f } else { 0 };
                    let [many, lone, still] = &mut rs;
                    let size = |k: f32| ((w as f32 * k) as usize, (h as f32 * k) as usize);
                    let (cw, ch) = size(share);
                    many.view_kind(true, cw, ch);
                    many.gather = Some((w, h));
                    many.render(&now, &cam, &s, cw, ch, id, &View::default(), STILL);
                    assert!(many.of_many);
                    if f < 19 {
                        continue;
                    }
                    let (lw, lh) = size(alone);
                    lone.view_kind(true, lw, lh);
                    lone.render(&now, &cam, &s, lw, lh, id, &View::default(), STILL);
                    still.render(&now, &cam, &Settings { spp: 48, ..s }, w, h, id, &View::default(), STILL);
                    let truth = still.frame.as_ref().unwrap().rgba();
                    let small = lone.frame.as_ref().unwrap().rgba();
                    let mut wide = vec![255u8; w * h * 4];
                    for (i, p) in wide.chunks_exact_mut(4).enumerate() {
                        let at = |v: usize, n: usize, m: usize| {
                            let u = ((v as f32 + 0.5) * m as f32 / n as f32 - 0.5).clamp(0.0, m as f32 - 1.0);
                            (u as usize, (u as usize + 1).min(m - 1), u.fract())
                        };
                        let ((x0, x1, fx), (y0, y1, fy)) = (at(i % w, w, lw), at(i / w, h, lh));
                        for c in 0..3 {
                            let g = |x: usize, y: usize| small[(y * lw + x) * 4 + c] as f32;
                            p[c] = ((g(x0, y0) * (1.0 - fx) + g(x1, y0) * fx) * (1.0 - fy) + (g(x0, y1) * (1.0 - fx) + g(x1, y1) * fx) * fy).round() as u8;
                        }
                    }
                    let shown = [many.picture().unwrap().rgba(), wide];
                    for (e, a) in errors.iter_mut().zip(&shown) {
                        e.push(a.chunks_exact(4).zip(truth.chunks_exact(4)).map(|(a, t)| (0..3).map(|c| a[c] as f32 - t[c] as f32).sum::<f32>() / 3.0).collect());
                    }
                    if let Some(dir) = &out {
                        for (n, p) in [("many", &shown[0]), ("lone", &shown[1]), ("still", &truth)] {
                            write_png(&std::path::Path::new(dir).join(format!("{name}-{case}-{n}-{f}.png")), w, h, p).unwrap();
                        }
                    }
                }
                let rms = |v: &mut dyn Iterator<Item = f32>| {
                    let (n, sum) = v.fold((0, 0.0f64), |(n, s), e| (n + 1, s + (e as f64).powi(2)));
                    (sum / n as f64).sqrt()
                };
                let told: Vec<String> = errors
                    .iter()
                    .map(|e| {
                        let error = rms(&mut e.iter().flatten().copied());
                        let steps: Vec<Vec<f32>> = e.windows(2).map(|p| p[0].iter().zip(&p[1]).map(|(a, b)| b - a).collect()).collect();
                        // (blocks: a 4 x 4 whose mean jumps by more than 12 of 255)
                        let jumps = steps.iter().map(|d| (0..h / 4 * (w / 4)).filter(|b| { let (bx, by) = (b % (w / 4) * 4, b / (w / 4) * 4); ((0..16).map(|k| d[(by + k / 4) * w + bx + k % 4]).sum::<f32>() / 16.0).abs() > 12.0 }).count()).sum::<usize>() / steps.len();
                        format!("error {error:5.2} flicker {:5.2} jumping blocks {jumps:5}", rms(&mut steps.iter().flatten().copied()))
                    })
                    .collect();
                println!("{name:9} {case:13} gathered: {} | alone: {}", told[0], told[1]);
            }
        }
    }

    /// How near the gathered moving view (temporal.rs) is to the still view,
    /// against its frames shown alone, on saved scenes: standing still,
    /// turning, sliding sideways and with an object moving. A helper, run by
    /// hand: RAY_GATHER_SCENES=name,name, RAY_GATHER_OUT=folder for the
    /// pictures (still view | a frame alone | gathered).
    #[test]
    #[ignore = "a measurement, run by hand"]
    fn gathered_quality() {
        let names = std::env::var("RAY_GATHER_SCENES").unwrap_or_else(|_| "showcase,island".into());
        let out = std::env::var("RAY_GATHER_OUT").ok();
        let (w, h) = (640usize, 360usize);
        let share: f32 = std::env::var("RAY_GATHER_SHARE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.4);
        let (cw, ch) = ((w as f32 * share) as usize, (h as f32 * share) as usize);
        // the frame alone at another size than those gathered (what the same
        // time is good for), and a view larger than the gathered picture
        let env = |n: &str, d: f32| std::env::var(n).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (lone_share, view) = (env("RAY_GATHER_LONE", share), env("RAY_GATHER_VIEW", 1.0));
        let (lw, lh) = ((w as f32 * lone_share) as usize, (h as f32 * lone_share) as usize);
        let (tw, th) = ((w as f32 * view) as usize, (h as f32 * view) as usize);
        let mut id = 0;
        for name in names.split(',') {
            let mut doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("saves/{name}.json")).unwrap()).unwrap();
            let s = doc.get("render").map(|r| Settings::from_json(r).unwrap()).unwrap_or_default();
            let s = Settings { device: Device::Gpu, mode: Mode::Direct, spp: 1, bounces: s.moving_bounces(), ..s };
            let mut cache = TerrainCache::default();
            // (what moves: the first sphere)
            let mover = doc["objects"].as_array().unwrap().iter().position(|o| o["type"] == "sphere" && o.get("position").is_some());
            for case in ["still", "turning", "sliding", "object"] {
                let mut live = Renderer::new();
                live.gpu = Some(another_gpu());
                let sc = Scene::from_value(&doc, &mut cache).unwrap();
                let start = Camera::new(sc.camera.pos, sc.camera.yaw, sc.camera.pitch, sc.camera.fov);
                let (mut cam, mut now, mut ms) = (start, sc, Vec::new());
                const FRAMES: usize = 40;
                let mut traced = Vec::new();
                let gather = |live: &mut Renderer, now: &Scene, cam: &Camera, id: u64| {
                    live.view_kind(true, cw, ch);
                    live.gather = Some((w, h));
                    live.render(now, cam, &s, cw, ch, id, &View::default(), STILL);
                    live.stats.post_ms
                };
                id += 1;
                for f in 0..FRAMES {
                    match case {
                        "turning" => cam.yaw = start.yaw + 0.008 * f as f32,
                        "sliding" => {
                            cam = start;
                            cam.fly(Vec3::new(0.05 * f as f32, 0.0, 0.0));
                        }
                        "object" if mover.is_some() => {
                            let p = &mut doc["objects"][mover.unwrap()]["position"][0];
                            *p = serde_json::json!(p.as_f64().unwrap() + 0.03);
                            now = Scene::from_value(&doc, &mut cache).unwrap();
                            id += 1;
                        }
                        _ => {}
                    }
                    ms.push(gather(&mut live, &now, &cam, id));
                    traced.push(live.stats.trace_ms);
                }
                assert!(live.of_many);
                let many = live.picture().unwrap().rgba();
                // the frame alone, as it was shown
                live.gather = None;
                live.frame = None;
                live.render(&now, &cam, &s, lw, lh, id, &View::default(), STILL);
                let mut lone: Vec<f32> = (0..15)
                    .map(|k| {
                        live.render(&now, &cam, &Settings { accumulate: false, exposure: 1.0 + k as f32 * 1e-6, max_steps: s.max_steps + k % 2, ..s }, lw, lh, id, &View::default(), STILL);
                        live.stats.trace_ms
                    })
                    .collect();
                live.render(&now, &cam, &s, lw, lh, id, &View::default(), STILL);
                lone.sort_by(f32::total_cmp);
                traced.sort_by(f32::total_cmp);
                let alone = live.frame.as_ref().unwrap().rgba();
                let mut still = Renderer::new();
                still.gpu = live.gpu.take();
                still.render(&now, &cam, &Settings { spp: 64, ..s }, tw, th, id, &View::default(), STILL);
                let truth = still.frame.as_ref().unwrap().rgba();
                // stretched bilinearly, as the window does
                let stretch = |from: &[u8], (cw, ch): (usize, usize)| {
                    let mut to = vec![255u8; tw * th * 4];
                    for y in 0..th {
                        for x in 0..tw {
                            let at = |v: usize, n: usize, m: usize| {
                                let u = ((v as f32 + 0.5) * m as f32 / n as f32 - 0.5).clamp(0.0, m as f32 - 1.0);
                                (u as usize, (u as usize + 1).min(m - 1), u.fract())
                            };
                            let ((x0, x1, fx), (y0, y1, fy)) = (at(x, tw, cw), at(y, th, ch));
                            for c in 0..3 {
                                let g = |x: usize, y: usize| from[(y * cw + x) * 4 + c] as f32;
                                let v = (g(x0, y0) * (1.0 - fx) + g(x1, y0) * fx) * (1.0 - fy) + (g(x0, y1) * (1.0 - fx) + g(x1, y1) * fx) * fy;
                                to[(y * tw + x) * 4 + c] = v.round() as u8;
                            }
                        }
                    }
                    to
                };
                let (stretched, many) = (stretch(&alone, (lw, lh)), stretch(&many, (w, h)));
                let rms = |a: &[u8]| (a.iter().zip(&truth).map(|(&a, &b)| (a as f64 - b as f64).powi(2)).sum::<f64>() / (tw * th * 3) as f64).sqrt();
                // (the differences between neighbours: how sharp)
                let sharp = |a: &[u8]| a.chunks_exact(tw * 4).flat_map(|r| r.windows(5).map(|p| p[0].abs_diff(p[4]) as f64)).sum::<f64>() / sharpness(&truth, tw);
                ms.sort_by(f32::total_cmp);
                println!("{name:12} {case:8} from the still view: alone {:5.2}, gathered {:5.2}; sharpness of its {:.2}, {:.2}; trace {:.1} ms alone, {:.1} gathered; gathering and post {:.2} ms at best on {} threads", rms(&stretched), rms(&many), sharp(&stretched), sharp(&many), lone[7], traced[traced.len() / 2], ms[0], rayon::current_num_threads());
                if let Some(dir) = &out {
                    let mut all = vec![255u8; tw * th * 12];
                    for y in 0..th {
                        for (k, p) in [&truth, &stretched, &many].into_iter().enumerate() {
                            all[(y * tw * 3 + k * tw) * 4..][..tw * 4].copy_from_slice(&p[y * tw * 4..][..tw * 4]);
                        }
                    }
                    write_png(&std::path::Path::new(dir).join(format!("{name}-{case}.png")), tw * 3, th, &all).unwrap();
                }
            }
        }
    }

    fn sharpness(a: &[u8], w: usize) -> f64 {
        a.chunks_exact(w * 4).flat_map(|r| r.windows(5).map(|p| p[0].abs_diff(p[4]) as f64)).sum()
    }

    /// The GPU draws what the CPU does: small scenes of every kind of thing
    /// the renderers handle differently, on both, compared as
    /// tools/parity.sh does (more than 1% of the pixels visibly different
    /// fails). Without a GPU it says so and passes.
    #[test]
    fn the_gpu_draws_what_the_cpu_does() {
        let g = match Gpu::headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU ({e}): the GPU is not compared");
                return;
            }
        };
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let ball = serde_json::json!({ "type": "revolve", "profile": [[0, -0.7], [0.7, -0.7, h], [0.7, 0], [0.7, 0.7, h], [0, 0.7]], "degree": 2, "knots": [0, 0, 0, 0.5, 0.5, 1, 1, 1] });
        let floor = serde_json::json!({ "type": "plane", "material": { "color": [0.7, 0.7, 0.7], "color2": [0.3, 0.3, 0.3], "texture": "checker", "space": "world" } });
        let glass = serde_json::json!({ "color": [0.9, 0.97, 1.0], "transmission": 1, "ior": 1.5, "roughness": 0 });
        let cases: Vec<(&str, serde_json::Value, Vec3, f32)> = vec![
            ("shapes", serde_json::json!([floor.clone(),
                { "type": "sphere", "radius": 0.6, "position": [-1.5, 0.6, 0], "material": { "color": [0.8, 0.3, 0.2], "roughness": 0.3 } },
                { "type": "box", "size": [1, 1, 1], "position": [0, 0.5, 0], "material": { "color": [0.6, 0.6, 0.6], "metallic": 1, "roughness": 0.1 } },
                { "type": "torus", "radius": 0.5, "thickness": 0.18, "position": [1.5, 0.5, 0], "rotation": [90, 0, 0] },
                { "type": "union", "smooth": 0.3, "position": [0, 0.4, 1.5], "children": [{ "type": "cylinder", "radius": 0.3, "height": 0.8 }, { "type": "sphere", "radius": 0.35, "position": [0.4, 0.2, 0] }] }
            ]), Vec3::new(0.0, 2.0, 5.0), -0.3),
            ("nurbs alone and in glass", serde_json::json!([floor.clone(),
                { "type": "revolve", "position": [-0.9, 0, 0], "scale": 2 },
                { "type": "revolve", "position": [0.9, 0.7, 0], "profile": ball["profile"], "degree": 2, "knots": ball["knots"], "material": glass }
            ]), Vec3::new(0.0, 1.6, 4.0), -0.25),
            ("nurbs in booleans", serde_json::json!([floor.clone(),
                { "type": "difference", "position": [-1, 0.6, 0], "children": [{ "type": "box", "size": [1.2, 1.2, 1.2] }, { "type": "revolve", "position": [0.4, 0.4, 0.4], "profile": ball["profile"], "degree": 2, "knots": ball["knots"] }] },
                { "type": "twist", "amount": 1.5, "position": [1, 0, 0], "child": { "type": "revolve", "scale": 2 } }
            ]), Vec3::new(0.0, 1.8, 4.5), -0.25),
            ("terrain", serde_json::json!([{ "type": "terrain", "size": 120, "resolution": 128, "height": 12, "base": 2 }, { "type": "water", "level": 3, "waves": 0.3 }]),
                Vec3::new(0.0, 14.0, 40.0), -0.3),
            // (a shore wide enough that much of the view is foam, at a level
            // f32 does not hold)
            ("foam", serde_json::json!([{ "type": "terrain", "size": 60, "resolution": 64, "height": 1.5, "base": 2.6 }, { "type": "water", "level": 3.1, "waves": 2.4 }]),
                Vec3::new(0.0, 6.0, 12.0), -0.5),
            // (no water: things that wear its texture, one of them opaque. Not
            // a closed one that is clear: the waves' slope is not its own, and
            // its rays start on the wrong side of it, on either device)
            ("water texture", serde_json::json!([{ "type": "terrain", "size": 60, "resolution": 64, "height": 1, "base": 0.5 },
                { "type": "box", "size": [3, 1, 3], "position": [-1.8, 1.6, 0], "material": { "color": [0.6, 0.2, 0.2], "texture": "water" } },
                { "type": "plane", "offset": 0.9, "material": { "color": [0.9, 0.9, 0.9], "transmission": 1, "ior": 1.33, "texture": "water" } }
            ]), Vec3::new(0.0, 3.4, 5.0), -0.35),
            ("night", serde_json::json!([floor.clone(), { "type": "sphere", "radius": 0.6, "position": [0, 0.6, 0] }]), Vec3::new(0.0, 1.2, 4.0), 0.5),
            ("under water", serde_json::json!([{ "type": "water", "waves": 0.3 }, { "type": "box", "size": [2, 2, 2], "position": [0, -3, -6] }]),
                Vec3::new(0.0, -1.0, 0.0), -0.2),
            ("fractal", serde_json::json!([floor.clone(), { "type": "menger", "iterations": 4, "scale": 1.2, "position": [0, 1.2, 0] }]),
                Vec3::new(1.5, 2.2, 4.0), -0.3),
            // (one that glows and scatters, one that only glows)
            ("flames", serde_json::json!([floor.clone(),
                { "type": "flame", "preset": "seahorse", "palette": "nebula", "points": 2, "resolution": 64, "position": [-0.6, 1.1, 0] },
                { "type": "flame", "preset": "nautilus", "palette": "gold", "points": 1, "resolution": 48, "density": 0, "glow": 6, "size": 1.2, "position": [1.1, 0.8, 0], "rotation": [0, 40, 0] }
            ]), Vec3::new(0.0, 1.2, 3.6), -0.1),
            // (through a lens: the near sphere in focus, the far ones not)
            ("depth of field", serde_json::json!([floor.clone(),
                { "type": "sphere", "radius": 0.5, "position": [0, 0.5, 0], "material": { "color": [0.8, 0.3, 0.2], "color2": [0.9, 0.9, 0.8], "texture": "checker", "texture_scale": 6 } },
                { "type": "box", "size": [0.8, 1.6, 0.8], "position": [-1.6, 0.8, -6], "material": { "color": [0.2, 0.4, 0.8], "color2": [0.9, 0.9, 0.9], "texture": "checker", "texture_scale": 4 } },
                { "type": "torus", "radius": 0.5, "thickness": 0.15, "position": [1.4, 0.6, -9], "rotation": [90, 0, 0] }
            ]), Vec3::new(0.0, 0.9, 3.0), -0.12),
            // (pillars before a low sun, in haze up to 4 m: shafts between
            // them; a lamp's glow in it)
            ("haze", serde_json::json!([floor,
                { "type": "box", "size": [0.4, 4, 0.4], "position": [-1.5, 2, -3] },
                { "type": "box", "size": [0.4, 4, 0.4], "position": [-0.5, 2, -3.2] },
                { "type": "box", "size": [0.4, 4, 0.4], "position": [0.5, 2, -3] },
                { "type": "box", "size": [6, 0.3, 3], "position": [0, 4.2, -3] }
            ]), Vec3::new(0.3, 1.2, 3.0), 0.1),
        ];
        let mut gpu = Renderer::new();
        gpu.gpu = Some(g);
        let mut cpu = Renderer::new();
        let still = Waves::default();
        // (RAY_GPU_CASES=name,name compares only those)
        let only: Option<Vec<String>> = std::env::var("RAY_GPU_CASES").ok().map(|v| v.split(',').map(|n| n.trim().to_string()).collect());
        // (each scene its own id: the GPU keeps what it uploaded by it)
        for (id, (name, objects, eye, pitch)) in cases.into_iter().enumerate() {
            if only.as_ref().is_some_and(|o| !o.iter().any(|x| x == name)) {
                continue;
            }
            let env = if name == "haze" {
                serde_json::json!({ "preset": "golden", "sun_azimuth": -20, "sun_elevation": 20, "haze_density": 0.6, "haze_top": 5, "haze_color": [1, 0.9, 0.8] })
            } else if name == "night" {
                serde_json::json!({ "preset": "golden", "time_of_day": 23, "clouds": 0.3 })
            } else {
                serde_json::json!({ "preset": "golden" })
            };
            let lights = if name == "haze" { serde_json::json!([{ "position": [1.5, 1.5, -1], "color": [1, 0.6, 0.3], "intensity": 3, "range": 4 }]) } else { serde_json::json!([]) };
            let sc = scene(serde_json::json!({ "environment": env, "lights": lights, "objects": objects }));
            assert!(sc.problems.is_empty(), "{name}: {:?}", sc.problems);
            let cam = Camera::new(eye, 0.0, pitch, 55.0);
            let image = |r: &mut Renderer, device: Device| {
                let s = Settings { device, aperture: if name == "depth of field" { 0.04 } else { 0.0 }, ..Settings::default() };
                for _ in 0..4 {
                    r.render(&sc, &cam, &s, 96, 54, id as u64 + 1, &View::default(), &still);
                }
                r.frame.as_ref().unwrap().rgba()
            };
            let (a, b) = (image(&mut cpu, Device::Cpu), image(&mut gpu, Device::Gpu));
            assert!(gpu.stats.gpu_share > 0.99, "{name}: the GPU drew {:.0}% of the rows (its shader did not build?)", gpu.stats.gpu_share * 100.0);
            let px = a.len() / 4;
            let visible = (0..px).filter(|&i| (0..3).any(|c| (a[i * 4 + c] as i32 - b[i * 4 + c] as i32).abs() > 25)).count();
            assert!(visible * 100 <= px, "{name}: {visible} of {px} pixels differ visibly between CPU and GPU");
        }
    }

    /// With no sky and the sun's and the ambient level at 0, only glowing
    /// things light anything: without one the picture is exactly black, by
    /// day and by night, over foam, haze and metal, on both devices.
    #[test]
    fn no_light_is_black() {
        let mut gpu = Renderer::new();
        match Gpu::headless() {
            Ok(g) => gpu.gpu = Some(g),
            Err(e) => eprintln!("no GPU ({e}): only the CPU is looked at"),
        }
        let mut cpu = Renderer::new();
        let mut id = 0;
        for hour in [12, 18, 23] {
            let sc = scene(serde_json::json!({
                "environment": { "preset": "golden", "sky": "off", "sun_level": 0, "ambient_level": 0, "time_of_day": hour, "clouds": 0.5, "haze_density": 0.05 },
                "objects": [{ "type": "terrain", "size": 60, "resolution": 64, "height": 1.5, "base": 2.6 }, { "type": "water", "level": 3.1, "waves": 2.4 },
                    { "type": "sphere", "position": [0, 4, 0], "material": { "metallic": 1, "roughness": 0.4 } }]
            }));
            assert!(sc.problems.is_empty(), "{:?}", sc.problems);
            let cam = Camera::new(Vec3::new(0.0, 6.0, 12.0), 0.0, -0.3, 55.0);
            for mode in [Mode::Direct, Mode::PathTrace] {
                for (r, device) in [(&mut cpu, Device::Cpu), (&mut gpu, Device::Gpu)] {
                    if device == Device::Gpu && r.gpu.is_none() {
                        continue;
                    }
                    id += 1;
                    let s = Settings { device, mode, ..Settings::default() };
                    // (with the stars' twinkle, which the post pass adds)
                    for _ in 0..4 {
                        r.render(&sc, &cam, &s, 96, 54, id, &View { twinkle: Some(3.0), ..View::default() }, &Waves::default());
                    }
                    if device == Device::Gpu {
                        assert!(r.stats.gpu_share > 0.99, "the GPU drew {:.0}% of the rows (its shader did not build?)", r.stats.gpu_share * 100.0);
                    }
                    let lit = r.frame.as_ref().unwrap().rgba().chunks(4).filter(|p| p[..3] != [0, 0, 0]).count();
                    assert_eq!(lit, 0, "{hour} h, {mode:?} on {device:?}: {lit} pixels are not black");
                }
            }
        }
    }

    /// The sun shows once in a rough floor, as its worked out highlight: a
    /// scattered ray that happened on the sun's disk counted it again, a
    /// speck many times as bright as its neighbours. A polished floor
    /// mirrors the disk. The same on both devices.
    #[test]
    fn a_rough_floor_shows_the_sun_once() {
        let mut gpu = Renderer::new();
        match Gpu::headless() {
            Ok(g) => gpu.gpu = Some(g),
            Err(e) => eprintln!("no GPU ({e}): only the CPU is looked at"),
        }
        let mut cpu = Renderer::new();
        for (id, rough) in [(1, 0.4), (2, 0.0)] {
            let sc = scene(serde_json::json!({
                "environment": { "preset": "golden", "sun_azimuth": 0, "sun_elevation": 30, "clouds": 0, "fog_density": 0 },
                "objects": [{ "type": "plane", "material": { "color": [0.02, 0.02, 0.02], "roughness": rough } }]
            }));
            // (down at where the sun is mirrored: north, 30 degrees below)
            let cam = Camera::new(Vec3::new(0.0, 2.0, 0.0), 0.0, -0.52, 40.0);
            for (r, device) in [(&mut cpu, Device::Cpu), (&mut gpu, Device::Gpu)] {
                if device == Device::Gpu && r.gpu.is_none() {
                    continue;
                }
                let s = Settings { device, ..Settings::default() };
                for _ in 0..8 {
                    r.render(&sc, &cam, &s, 128, 80, id, &View::default(), &Waves::default());
                }
                let f = r.frame.as_ref().unwrap();
                let at = |x: usize, y: usize| f.acc[0][y * f.pw + x] * f.inv;
                let (mut speck, mut top) = (0.0f32, 0.0f32);
                for y in 1..f.h - 1 {
                    for x in 1..f.w - 1 {
                        let around = [(0, 0), (1, 0), (2, 0), (0, 1), (2, 1), (0, 2), (1, 2), (2, 2)].map(|(i, j)| at(x + i - 1, y + j - 1));
                        speck = speck.max(at(x, y) - around.into_iter().fold(0.0, f32::max));
                        top = top.max(at(x, y));
                    }
                }
                if rough > 0.0 {
                    // (the glow round the sun, seen by some of its rays: a tenth; the
                    // disk on one of the eight samples: nine tenths)
                    assert!(speck < 0.3, "{device:?}: a speck {speck} brighter than all around it");
                    assert!(top > 0.3, "{device:?}: no highlight ({top})");
                } else {
                    assert!(top > 6.0, "{device:?}: the disk is not mirrored ({top})");
                }
            }
        }
    }

    /// The mirrored sun goes from a floor little by little as it gets rougher:
    /// where a wet patch ends, or a texture crosses that roughness, there is
    /// no seam through it. The same on both devices.
    #[test]
    fn the_suns_disk_fades_from_a_rougher_floor() {
        let mut gpu = Renderer::new();
        match Gpu::headless() {
            Ok(g) => gpu.gpu = Some(g),
            Err(e) => eprintln!("no GPU ({e}): only the CPU is looked at"),
        }
        let mut cpu = Renderer::new();
        // (the light about the middle of the sun in a floor so rough)
        let mut light = |device: Device, id: u64, rough: f32| {
            let r = if device == Device::Gpu { &mut gpu } else { &mut cpu };
            if device == Device::Gpu && r.gpu.is_none() {
                return None;
            }
            let sc = scene(serde_json::json!({
                "environment": { "preset": "golden", "sun_azimuth": 0, "sun_elevation": 30, "clouds": 0, "fog_density": 0 },
                "objects": [{ "type": "plane", "material": { "color": [0.02, 0.02, 0.02], "roughness": rough } }]
            }));
            let cam = Camera::new(Vec3::new(0.0, 2.0, 0.0), 0.0, -0.52, 24.0);
            let s = Settings { device, denoise: false, ..Settings::default() };
            for _ in 0..256 {
                r.render(&sc, &cam, &s, 96, 64, id, &View::default(), &Waves::default());
            }
            let f = r.frame.as_ref().unwrap();
            Some((26..38).flat_map(|y| (42..54).map(move |x| (x, y))).map(|(x, y)| f.acc[0][y * f.pw + x] * f.inv).sum::<f32>() / 144.0)
        };
        let mut both = Vec::new();
        for (k, device) in [Device::Cpu, Device::Gpu].into_iter().enumerate() {
            let of: Vec<f32> = [0.09, 0.105, 0.15, 0.195, 0.205].into_iter().enumerate().filter_map(|(i, rough)| light(device, (10 * k + i) as u64 + 1, rough)).collect();
            if of.is_empty() {
                continue;
            }
            for (a, b) in [(0, 1), (3, 4)] {
                assert!(of[a] / of[b] < 1.15, "{device:?}: a seam where the disk goes: {of:?}");
            }
            assert!(of.windows(2).all(|w| w[0] > w[1]), "{device:?}: {of:?}");
            both.push(of);
        }
        if let [a, b] = &both[..] {
            assert!(a.iter().zip(b).all(|(a, b)| (a / b - 1.0).abs() < 0.05), "the devices differ: {a:?} {b:?}");
        }
    }

    /// A ball on a floor, for the tests of the filter: rough enough for grain,
    /// with an edge.
    fn ball() -> Scene {
        scene(serde_json::json!({
            "environment": { "clouds": 0, "fog_density": 0 },
            "objects": [{ "type": "plane", "material": { "color": [0.5, 0.5, 0.5], "roughness": 0.9 } }, { "type": "sphere", "radius": 0.5, "position": [0, 0.5, 0] }]
        }))
    }

    /// The picture filtered from two samples is shown while more come under
    /// it: finished as a picture of two (its edges smoothed; with the fourth
    /// sample they went to steps until the filter ran again), and not
    /// finished anew while nothing about that changes.
    #[test]
    fn a_filtered_picture_stands_as_it_was_finished() {
        let sc = ball();
        let cam = Camera::new(Vec3::new(0.0, 1.0, 3.0), 0.0, -0.2, 50.0);
        let s = Settings { device: Device::Cpu, max_samples: 64, ..Settings::default() };
        assert!(s.edge_aa);
        let mut r = Renderer::new();
        let pass = |r: &mut Renderer, s: &Settings| {
            r.render(&sc, &cam, s, 96, 64, 1, &View::default(), &Waves::default());
            r.frame.as_ref().unwrap().out.clone()
        };
        pass(&mut r, &s);
        pass(&mut r, &s);
        assert!(r.denoise(&sc, &cam, &s, &View::default(), &|| false));
        let two = r.frame.as_ref().unwrap().out.clone();
        // (finished again: the exposure goes up and comes back)
        for _ in 0..3 {
            assert!(pass(&mut r, &Settings { exposure: 1.3, ..s }) != two);
        }
        let six = pass(&mut r, &s);
        assert_eq!((r.stats.samples, r.stats.denoised), (6, 2));
        let off = two.iter().zip(&six).filter(|(a, b)| a != b).count();
        assert_eq!(off, 0, "{off} pixels of the picture filtered from 2 samples changed with the 6th under it");
        r.frame.as_mut().unwrap().out[0] ^= 1;
        assert!(pass(&mut r, &s)[0] == two[0] ^ 1, "finished again for nothing");
    }

    /// A filter told to leave off does so up to the last moment, before the
    /// post pass too, and is not taken for one that was done very quickly.
    #[test]
    fn a_filter_given_up_is_not_finished_or_timed() {
        let sc = ball();
        let cam = Camera::new(Vec3::new(0.0, 1.0, 3.0), 0.0, -0.2, 50.0);
        let s = Settings { device: Device::Cpu, ..Settings::default() };
        let view = View::default();
        let mut r = Renderer::new();
        for _ in 0..3 {
            r.render(&sc, &cam, &s, 96, 64, 1, &view, &Waves::default());
        }
        // (asked by every band of the five rounds, and once after them)
        let asked = AtomicUsize::new(0);
        assert!(r.denoise(&sc, &cam, &s, &view, &|| asked.fetch_add(1, Ordering::Relaxed) > 1000));
        let rounds = 5 * r.frame.as_ref().unwrap().ph.div_ceil(32);
        assert_eq!(asked.swap(0, Ordering::Relaxed), rounds + 1);
        let took = r.stats.denoise_ms;
        r.render(&sc, &cam, &s, 96, 64, 1, &view, &Waves::default());
        assert!(!r.denoise(&sc, &cam, &s, &view, &|| asked.fetch_add(1, Ordering::Relaxed) >= rounds), "told to stop after its last round, it went on to the post pass");
        assert_eq!((r.stats.denoised, r.stats.settled()), (0, 0));
        assert_eq!(r.stats.denoise_ms, took, "the time of a filter given up was taken for the filter's");
    }

    /// A view that moves at the still one's own size leaves the filter's
    /// memory where it is (the first moving picture waited while it was given
    /// back); turning the setting off gives it back.
    #[test]
    fn a_view_moving_at_the_still_ones_size_keeps_the_filters_memory() {
        let sc = ball();
        let s = Settings { device: Device::Cpu, ..Settings::default() };
        let mut r = Renderer::new();
        let pass = |r: &mut Renderer, s: &Settings, live: bool, x: f32| {
            let cam = Camera::new(Vec3::new(x, 1.0, 3.0), 0.0, -0.2, 50.0);
            r.view_kind(live, 96, 64);
            r.render(&sc, &cam, s, 96, 64, 1, &View::default(), &Waves::default());
            r.denoise(&sc, &cam, s, &View::default(), &|| false)
        };
        let held = |r: &Renderer| {
            let f = r.frame.as_ref().unwrap();
            (f.squares.as_ptr(), f.squares.len(), f.denoiser.planes()[0].len())
        };
        pass(&mut r, &s, false, 0.0);
        assert!(pass(&mut r, &s, false, 0.0));
        let had = held(&r);
        assert!(had.1 > 0 && had.2 > 0);
        for k in 1..4 {
            assert!(!pass(&mut r, &s, true, k as f32 * 0.1), "a moving view was filtered");
            assert_eq!((held(&r), r.stats.denoised), (had, 0));
        }
        // (it stands again: the moving view's sample is one pass of it)
        assert!(pass(&mut r, &s, false, 0.3));
        assert_eq!((r.stats.samples, r.frame.as_ref().unwrap().passes), (2, 2));
        pass(&mut r, &Settings { denoise: false, ..s }, false, 0.3);
        assert_eq!((held(&r).1, held(&r).2), (0, 0));
    }

    /// A picture that has all its samples is filtered when that is asked for,
    /// and so is one that would get them all in a single pass; once, and then
    /// it rests.
    #[test]
    fn a_finished_picture_is_filtered_when_it_is_asked_for() {
        let sc = ball();
        let cam = Camera::new(Vec3::new(0.0, 1.0, 3.0), 0.0, -0.2, 50.0);
        let on = Settings { device: Device::Cpu, max_samples: 16, ..Settings::default() };
        let pass = |r: &mut Renderer, s: &Settings, live: bool| {
            r.view_kind(live, 96, 64);
            r.render(&sc, &cam, s, 96, 64, 1, &View::default(), &Waves::default());
            r.stats.traced
        };
        // (passes traced until it rests, at most so many)
        let rest = |r: &mut Renderer, s: &Settings| (0..60).find(|_| !pass(r, s, false));
        let mut r = Renderer::new();
        assert_eq!(rest(&mut r, &Settings { denoise: false, ..on }), Some(16));
        assert_eq!(rest(&mut r, &on), Some(16), "the filter turned on over a finished picture");
        assert!(r.denoise(&sc, &cam, &on, &View::default(), &|| false));
        assert_eq!(r.stats.settled(), 16);
        assert_eq!(rest(&mut r, &on), Some(0), "filtered, it was traced once more");
        // (a moving pass of the same view traces nothing, and costs it nothing)
        assert!(!pass(&mut r, &on, true) && !pass(&mut r, &on, false));
        assert!(r.denoise(&sc, &cam, &on, &View::default(), &|| false));
        for (spp, most, passes) in [(16, 16, 2), (64, 3, 2), (2, 2, 2), (1, 1, 1), (4, 1, 1)] {
            let s = Settings { spp, max_samples: most, ..on };
            let mut r = Renderer::new();
            assert_eq!(rest(&mut r, &s), Some(passes), "{spp} samples a frame of {most}");
            assert_eq!(r.denoise(&sc, &cam, &s, &View::default(), &|| false), most > 1, "{spp} samples a frame of {most}");
        }
    }

    /// A still view's grain is filtered (settings `denoise`): the picture
    /// shown is calmer and stays so while more samples come, the samples
    /// themselves are to the bit what they are without the filter, and with
    /// `denoise::OFF` of them so is the picture. A single pass, a moving view
    /// and one with the setting off are not filtered at all.
    #[test]
    fn a_still_view_is_filtered_and_its_samples_are_not() {
        let sc = scene(serde_json::json!({
            "environment": { "clouds": 0, "fog_density": 0 },
            "objects": [{ "type": "plane", "material": { "color": [0.5, 0.5, 0.5], "roughness": 0.9 } }, { "type": "sphere", "radius": 0.5, "position": [0, 0.5, 0] }]
        }));
        let cam = Camera::new(Vec3::new(0.0, 1.0, 3.0), 0.0, -0.2, 50.0);
        let (view, waves) = (View::default(), Waves::default());
        let with = |denoise: bool, spp: u32| Settings { mode: Mode::PathTrace, bounces: 2, device: Device::Cpu, max_samples: 2048, spp, denoise, ..Settings::default() };
        let mut plain = Renderer::new();
        let mut calm = Renderer::new();
        let pass = |r: &mut Renderer, s: &Settings| {
            r.render(&sc, &cam, s, 64, 40, 1, &view, &waves);
        };
        let sums = |r: &Renderer| r.frame.as_ref().unwrap().acc.iter().flatten().map(|v| v.to_bits()).collect::<Vec<u32>>();
        let out = |r: &Renderer| r.frame.as_ref().unwrap().out.clone();
        // (how far its pixels are from those beside them)
        let rough = |r: &Renderer| {
            let f = r.frame.as_ref().unwrap();
            (0..f.h).flat_map(|y| (1..f.w).map(move |x| (y, x))).map(|(y, x)| ((f.out[y * f.pw + x] >> 8 & 255) as i32 - (f.out[y * f.pw + x - 1] >> 8 & 255) as i32).unsigned_abs()).sum::<u32>()
        };
        let (on, off) = (with(true, 1), with(false, 1));
        pass(&mut calm, &on);
        assert!(!calm.denoise(&sc, &cam, &on, &view, &|| false), "one pass, which says nothing of its noise, was filtered");
        assert_eq!((calm.stats.samples, calm.stats.settled()), (1, 0));
        for _ in 1..4 {
            pass(&mut calm, &on);
        }
        assert!(!calm.denoise(&sc, &cam, &on, &view, &|| true), "told to leave off, it did not");
        assert!(calm.denoise(&sc, &cam, &on, &view, &|| false));
        assert!(!calm.denoise(&sc, &cam, &on, &view, &|| false), "the same samples filtered again");
        assert_eq!((calm.stats.samples, calm.stats.settled()), (4, 4));
        for _ in 0..4 {
            pass(&mut plain, &off);
            assert!(!plain.denoise(&sc, &cam, &off, &view, &|| false), "filtered with the setting off");
        }
        assert_eq!(plain.stats.settled(), 4);
        assert_eq!(sums(&plain), sums(&calm), "the filter changed the samples");
        assert!(rough(&calm) * 2 < rough(&plain), "not calmer: {} for {}", rough(&calm), rough(&plain));
        let shown = out(&calm);
        pass(&mut calm, &on);
        assert_eq!((calm.stats.samples, calm.stats.settled()), (5, 4));
        assert!(out(&calm) == shown, "the filtered picture went as another sample came");
        // to the last sample: nothing of the filter is left
        for (r, denoise) in [(&mut calm, true), (&mut plain, false)] {
            let s = with(denoise, 64);
            r.key = None;
            for _ in 0..denoise::OFF / 64 {
                pass(r, &s);
                r.denoise(&sc, &cam, &s, &view, &|| false);
            }
            assert_eq!(r.stats.settled(), denoise::OFF);
        }
        assert!(sums(&calm) == sums(&plain) && out(&calm) == out(&plain), "with {} samples the picture is not as traced", denoise::OFF);
        // turned on over samples gathered without: it goes on from them (as
        // one pass of three), and filters what comes of it as well
        plain.key = None;
        for _ in 0..3 {
            pass(&mut plain, &off);
        }
        for _ in 0..3 {
            pass(&mut plain, &on);
        }
        assert_eq!((plain.stats.samples, plain.frame.as_ref().unwrap().passes), (6, 4));
        assert_eq!(plain.stats.settled(), 0, "the picture is said to be filtered before it is");
        let grain = rough(&plain);
        assert!(plain.denoise(&sc, &cam, &on, &view, &|| false));
        assert!(rough(&plain) * 2 < grain, "not calmer: {} for {grain}", rough(&plain));
        // (and off again: at once as traced)
        let filtered = out(&plain);
        pass(&mut plain, &off);
        assert!(plain.stats.samples == 7 && plain.stats.settled() == 7 && out(&plain) != filtered && rough(&plain) * 3 > grain * 2);
        // a moving view, at the still one's size
        calm.view_kind(true, 32, 24);
        for _ in 0..3 {
            calm.render(&sc, &cam, &on, 32, 24, 1, &view, &waves);
            assert!(!calm.denoise(&sc, &cam, &on, &view, &|| false), "a moving view was filtered");
        }
    }

    /// Stars behind the day sky's clouds do not twinkle: an overcast night's
    /// picture does not change with the twinkle's clock where nothing shows
    /// through, and a clear one's does.
    #[test]
    fn clouds_hide_the_twinkle() {
        let sum = |clouds: f32, on: bool| {
            let sc = scene(serde_json::json!({ "environment": { "preset": "golden", "time_of_day": 0, "clouds": clouds }, "objects": [] }));
            let mut most = 0.0f32;
            for i in 0..4000 {
                let (a, b) = (i as f32 * 2.399963, 0.3 + 0.69 * (i as f32 / 4000.0));
                let r = (1.0 - b * b).sqrt();
                let d = V8::splat(Vec3::new(r * a.cos(), b, r * a.sin()));
                most += atmos::twinkle(&sc.env, on, 0.002, d, 1.0).abs().max_comp().lane(0);
            }
            most
        };
        let clear = sum(1.0, false);
        assert!(clear > 0.0, "no star twinkles");
        assert_eq!(clear, sum(0.0, true), "without clouds the setting changes nothing");
        assert!(sum(1.0, true) < clear * 0.5, "stars twinkle through an overcast sky: {} of {clear}", sum(1.0, true));
    }

    /// The viewer's kernels: the general one draws at once, whatever the
    /// mode, and the one built for the frame's mode and lighting takes over
    /// when it is ready, drawing the same picture. Without a GPU it says so
    /// and passes.
    #[test]
    fn the_kernel_for_the_mode_takes_over() {
        let (Ok(mut bg), Ok(mut plain)) = (Gpu::headless(), Gpu::headless()) else {
            eprintln!("no GPU: the kernels are not tested");
            return;
        };
        bg.background = true;
        plain.specialize = false;
        let sc = scene(serde_json::json!({ "environment": { "preset": "golden" }, "objects": [
            { "type": "plane", "material": { "color": [0.7, 0.7, 0.7], "color2": [0.3, 0.3, 0.3], "texture": "checker", "space": "world" } },
            { "type": "sphere", "radius": 0.6, "position": [-1, 0.6, 0], "material": { "color": [0.8, 0.3, 0.2], "roughness": 0.3 } },
            { "type": "union", "smooth": 0.3, "position": [1, 0.4, 0], "children": [{ "type": "box", "size": [0.8, 0.8, 0.8] }, { "type": "sphere", "radius": 0.35, "position": [0.4, 0.3, 0] }] }
        ] }));
        let cam = Camera::new(Vec3::new(0.0, 1.5, 4.0), 0.0, -0.25, 55.0);
        let still = Waves::default();
        let (mut r, mut general) = (Renderer::new(), Renderer::new());
        r.gpu = Some(bg);
        general.gpu = Some(plain);
        for (k, mode) in [Mode::Direct, Mode::PathTrace].into_iter().enumerate() {
            let s = Settings { device: Device::Gpu, mode, ..Settings::default() };
            let t0 = Instant::now();
            for frame in 0.. {
                r.render(&sc, &cam, &s, 96, 54, 1, &View::default(), &still);
                // (and the general one, built beside it, which may be the later
                // of the two: the next mode is drawn by it)
                if r.gpu.as_ref().unwrap().special_ready() && r.gpu.as_ref().unwrap().building() == 0 {
                    break;
                }
                // (the first mode waits for a kernel; then a new one is drawn
                // by the general kernel while its own builds)
                assert!(k == 0 || r.stats.gpu_share > 0.99, "{mode:?}, frame {frame}: the general kernel should draw it");
                assert!(t0.elapsed().as_secs() < 120, "{mode:?}: its kernel was not built");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            // (a new scene id: both start the picture afresh)
            let image = |r: &mut Renderer| {
                for _ in 0..4 {
                    r.render(&sc, &cam, &s, 96, 54, 10 + k as u64, &View::default(), &still);
                }
                assert!(r.stats.gpu_share > 0.99, "{mode:?}: the GPU should draw it all");
                r.frame.as_ref().unwrap().rgba()
            };
            let (a, b) = (image(&mut r), image(&mut general));
            assert!(r.gpu.as_ref().unwrap().special_ready(), "{mode:?}: the kernel for the mode should still draw");
            let px = a.len() / 4;
            let visible = (0..px).filter(|&i| (0..3).any(|c| (a[i * 4 + c] as i32 - b[i * 4 + c] as i32).abs() > 25)).count();
            assert!(visible * 100 <= px, "{mode:?}: {visible} of {px} pixels differ visibly between the two kernels");
        }
    }

    /// Every fractal of the formula catalog draws on the GPU as on the CPU
    /// (its kernels are written twice): four at a time, each as Add makes
    /// it, in a row, coloured by its orbit trap; compared as above.
    /// RAY_FORMULAS=name,name tests only those.
    #[test]
    fn every_formula_on_the_gpu() {
        let g = match Gpu::headless() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU ({e}): the GPU is not compared");
                return;
            }
        };
        let only: Option<Vec<String>> = std::env::var("RAY_FORMULAS").ok().map(|v| v.split(',').map(|n| n.trim().to_string()).collect());
        let names: Vec<&str> =
            crate::formulas::all().iter().map(|f| f.name).filter(|n| only.as_ref().is_none_or(|o| o.iter().any(|x| x == n))).collect();
        let mut gpu = Renderer::new();
        gpu.gpu = Some(g);
        let mut cpu = Renderer::new();
        let still = Waves::default();
        let orbit = serde_json::json!({ "color": [0.85, 0.5, 0.25], "color2": [0.2, 0.45, 0.85], "texture": "orbit" });
        for (id, row) in names.chunks(4).enumerate() {
            let objects: Vec<serde_json::Value> = row
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let f = crate::formulas::get(crate::formulas::find(name).unwrap());
                    let mut v: serde_json::Value = serde_json::from_str(f.example).unwrap();
                    v["position"] = serde_json::json!([(i as f32 - 1.5) * 2.4, 1.2, 0.0]);
                    v["material"] = orbit.clone();
                    v
                })
                .collect();
            let sc = scene(serde_json::json!({ "environment": { "preset": "golden" }, "objects": objects }));
            assert!(sc.problems.is_empty(), "{row:?}: {:?}", sc.problems);
            let cam = Camera::new(Vec3::new(0.0, 1.6, 7.5), 0.0, -0.05, 55.0);
            let image = |r: &mut Renderer, device: Device| {
                let s = Settings { device, ..Settings::default() };
                for _ in 0..4 {
                    r.render(&sc, &cam, &s, 192, 72, 1000 + id as u64, &View::default(), &still);
                }
                r.frame.as_ref().unwrap().rgba()
            };
            let (a, b) = (image(&mut cpu, Device::Cpu), image(&mut gpu, Device::Gpu));
            // (a kernel whose WGSL does not compile leaves the GPU out: the
            // CPU draws its rows, and the images would agree)
            assert!(gpu.stats.gpu_share > 0.99, "{row:?}: the GPU drew {:.0}% of the rows (its shader did not build?)", gpu.stats.gpu_share * 100.0);
            let px = a.len() / 4;
            let visible = (0..px).filter(|&i| (0..3).any(|c| (a[i * 4 + c] as i32 - b[i * 4 + c] as i32).abs() > 25)).count();
            assert!(visible * 100 <= px, "{row:?}: {visible} of {px} pixels differ visibly between CPU and GPU");
        }
    }

    /// The Menger sponge in f64 (vm.rs menger, no trap).
    fn menger64(p: [f64; 3], iters: u32) -> f64 {
        let q = p.map(|c| c.abs() - 1.0);
        let inside = q[0].max(q[1]).max(q[2]).min(0.0);
        let mut d = q.map(|c| c.max(0.0)).iter().map(|c| c * c).sum::<f64>().sqrt() + inside;
        let mut s = 1.0;
        for _ in 0..iters {
            let half_s = 0.5 * s;
            s *= 3.0;
            let f = p.map(|c| {
                let a = c * half_s - (c * half_s).floor();
                (1.0 - (a + a - 1.0).abs() * 3.0).abs()
            });
            let cross = f[0].max(f[1]).min(f[1].max(f[2])).min(f[2].max(f[0]));
            d = d.max((cross - 1.0) / s);
        }
        d
    }

    /// Near the anchor, a sponge a metre and more from its centre comes out
    /// as the f64 sponge does, close to its surface: to a small part of its
    /// finest cell, where plain f32 is off by a good part of one.
    #[test]
    fn anchored_menger_matches_f64() {
        let v = serde_json::json!({ "objects": [
            { "type": "menger", "iterations": 5, "position": [6.6, 1.5, -2.2], "rotation": [10, 73, 5], "scale": 0.75 }
        ]});
        let scene = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
        let o = &scene.objects[0];
        let crate::scene::Shape::Sdf(prog) = &o.shape else { panic!("not a distance program") };
        assert!(prog.anchored && prog.anchors.len() == 1);
        let xf = prog.anchors[0].xf;
        let scale = 0.75;
        let truth = |k: [f64; 3], n: u32| menger64(xf.apply(k), n) * scale;
        let mut rng = 0x9e3779b97f4a7c15u64;
        let mut unit = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        };
        let mut regs = vm::Regs::new();
        let (mut worst_a, mut worst_p, mut worst_a16) = (0.0f64, 0.0f64, 0.0f64);
        let mut tried = 0;
        for _ in 0..400 {
            // an anchor in the open, about a metre out from the centre, and a
            // surface point in front of it (sphere-traced in f64)
            let a = [unit() * 0.6, unit() * 0.6, unit() * 0.6];
            let cam = Camera { pos: o.org + Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32), ..Camera::default() };
            let a = (cam.pos - o.org).to_array().map(f64::from);
            if truth(a, 16) <= 1e-6 {
                continue;
            }
            let dir = [unit(), unit(), unit()];
            let len = dir.iter().map(|c| c * c).sum::<f64>().sqrt();
            let dir = dir.map(|c| c / len);
            let mut t = 0.0;
            for _ in 0..400 {
                let d = truth(std::array::from_fn(|c| a[c] + dir[c] * t), 16);
                if d < 1e-12 || t > 1e-4 {
                    break;
                }
                t += d;
            }
            if t > 1e-4 {
                continue;
            }
            tried += 1;
            let tables = anchors(&scene, &cam);
            // eight points within 2 µm of the surface point, as offsets from the anchor
            let off: [[f64; 3]; 8] = std::array::from_fn(|_| std::array::from_fn(|c| dir[c] * t + unit() * 2e-6));
            let lane = |c: usize| F8::from_array(std::array::from_fn(|l| off[l][c] as f32));
            let dp = V8::new(lane(0), lane(1), lane(2));
            let p = V8::splat(cam.pos - o.org) + dp;
            for (n, anchored) in [(12, true), (12, false), (16, true)] {
                // the detail that makes n iterations (sdf.rs Lod)
                regs.ln_thr = (n as f32 - 0.5 - (scale as f32).ln() / 3f32.ln()) * -3f32.ln();
                // SAFETY: `tables` outlives the evaluation below
                unsafe { regs.set_table(if anchored { &tables[0] } else { &[] }) };
                regs.dp = dp;
                let (d, _) = vm::eval(prog, p, &mut regs, false);
                for (l, off) in off.iter().enumerate() {
                    let k = std::array::from_fn(|c| a[c] + off[c] as f32 as f64);
                    let err = (d.lane(l) as f64 - truth(k, n)).abs();
                    let w = match (n, anchored) {
                        (12, true) => &mut worst_a,
                        (12, false) => &mut worst_p,
                        _ => &mut worst_a16,
                    };
                    *w = w.max(err);
                }
            }
            if tried == 24 {
                break;
            }
        }
        assert!(tried >= 8, "found only {tried} surfaces");
        // the finest cells: 12 levels 2.8 µm, 16 levels 35 nm
        let (cell12, cell16) = (1.5 / 3f64.powi(12), 1.5 / 3f64.powi(16));
        eprintln!("near the surface: anchored {worst_a:e} m, plain f32 {worst_p:e} m, anchored at 16 levels {worst_a16:e} m");
        assert!(worst_a < cell12 * 1e-3, "anchored off by {worst_a:e} m");
        assert!(worst_a16 < cell16 * 1e-2, "anchored, 16 levels, off by {worst_a16:e} m");
        assert!(worst_p > worst_a * 10.0, "plain f32 was as good: {worst_p:e} m");
    }
}

//! The moving view gathered over frames (settings `motion_gather`). A view
//! in motion is drawn once a frame, a sample a pixel, at the fraction of its
//! resolution that holds the frame rate; drawn alone and stretched, that is
//! jagged and soft. Here each such frame is drawn a different fraction of a
//! pixel aside (`offset`), and its samples go where they fell into a picture
//! of the view at (nearly) its own size, the history, which follows the
//! camera and the objects that moved. What stands still turns sharp within a
//! few frames; what the history cannot know is held to what the frame shows.
//!
//! What keeps old light out of the picture:
//! - The offsets come round (`PHASES` of them), and with them the seeds of
//!   the pass's random numbers. While the camera stands still a frame then
//!   draws exactly what the frame a round earlier did wherever nothing
//!   changed: a pixel that differs has changed (an object, its shadow or
//!   reflection, a wave), whatever changed it. Only pixels alike for a whole
//!   round are left to gather freely.
//! - Everywhere else (and everywhere while the camera moves) the history is
//!   held to the range of the frame's nine pixels around, and follows them
//!   within a few frames.
//! - What was out of the view or behind something a frame ago starts anew.
//!
//! The trace hands over each camera ray's distance beside its object, packed
//! into the one word a pixel has for it (`pack`).

use super::Frame;
use crate::camera::Camera;
use crate::math::{Mat3, Vec3};
use crate::pool::Shared;
use crate::scene::Scene;
use crate::simd::{F8, I8, M8, V8};
use rayon::prelude::*;
use std::arch::x86_64::*;

/// The offsets a round has (Halton's, bases 2 and 3).
pub const PHASES: usize = 16;
/// The most pixels the history has: a larger view's is this large, and
/// stretched over the view as any moving frame is. Every one of them costs
/// each frame a little (gathering, post, the way to the window).
const MOST_PIXELS: f32 = 2_100_000.0;
/// The history's samples at most, where it gathers freely and where it is
/// held to the frame: the weight a new sample meets.
const STILL_WEIGHT: f32 = 12.0;
const MOVING_WEIGHT: f32 = 1.6;
/// The weight of a pixel begun anew from the frame's own, stretched.
const NEW_WEIGHT: f32 = 0.06;
/// How far a sample reaches in the history: exp2(-d² REACH), d in its pixels.
const REACH: f32 = 2.9;
/// How different from a round earlier (of 1, on the scale of `tone`'s square
/// root) a pixel has changed.
const CHANGED: f32 = 0.012;
/// The deviations from the mean of the nine pixels the history may keep.
const SPREAD: f32 = 1.25;
/// Zeros on both sides of a scratch row.
const PAD: usize = 8;
/// How many samples away the wider range is taken from (Maker::ready).
const WIDE: usize = 3;

/// The most objects a scene may have for their numbers to fit in `pack`.
pub const MOST_OBJECTS: usize = 32_000;

/// The object a camera ray saw (16 bits) and how far (16 bits: the
/// logarithm, in thousandths) in a word. lib.wgsl's pack_seen.
#[inline(always)]
pub fn pack(obj: I8, t: F8) -> I8 {
    let code = ((t.max(F8::splat(1.0e-10)).log2() + 34.0) * 1000.0).clamp(0.0, 65535.0).to_i8();
    (obj & 0xffff) | code.shl::<16>()
}

#[inline(always)]
fn object(word: I8) -> I8 {
    word.shl::<16>().sar::<16>()
}

#[inline(always)]
fn distance(word: I8) -> F8 {
    (word.shr::<16>().to_f8() * 0.001 - 34.0).exp2()
}

/// How far aside of its pixel's middle the frame of phase `k` (1 on) samples,
/// in its pixels: -0.5 to 0.5 each way.
pub fn offset(k: u32) -> [f32; 2] {
    let halton = |mut i: u32, base: u32| {
        let (mut f, mut r) = (1.0f32, 0.0f32);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    };
    [halton(k, 2) - 0.5, halton(k, 3) - 0.5]
}

/// Brightness as it is gathered: 0 to 1, so that one glint among dark
/// samples does not stay for frames; and back.
#[inline(always)]
fn tone(c: V8) -> V8 {
    c * (F8::one() + c.max_comp()).recip()
}
#[inline(always)]
fn untone(c: V8) -> V8 {
    c * (F8::one() - c.max_comp()).max(F8::splat(0.0035)).recip()
}

/// A toned colour's brightness as the eye tells it apart, 16 bits.
#[inline(always)]
fn grey(c: V8) -> I8 {
    (c.dot3(Vec3::new(0.3, 0.5, 0.2)).max(F8::zero()).sqrt() * 65535.0).to_i8()
}

/// Where an object stood: what the last frame's objects are found by, and
/// their place (Object.local_m, local_t).
type Place = ((usize, usize), Mat3, Vec3);

#[derive(Default)]
pub struct Temporal {
    /// the picture gathered, as the post pass takes it
    pub frame: Option<Frame>,
    /// the history, two halves to a word: red and green, blue and weight;
    /// the last frame's and the one being made
    past: [Vec<u32>; 2],
    next: [Vec<u32>; 2],
    /// the last frame's objects and distances (`pack`), its camera, size
    seen: Vec<i32>,
    last: Option<(Camera, usize, usize)>,
    /// and how far aside of its pixels' middles it sampled
    last_off: [f32; 2],
    /// each phase's last picture (a grey, 16 bits) while the camera and the
    /// frame's size stay; which of them there are; and for how many frames
    /// each pixel has been as it was a round before
    greys: Vec<u16>,
    known: u32,
    calm: Vec<u8>,
    /// the last frame's objects' places, and the scene they are of
    places: Vec<Place>,
    scene_id: u64,
    /// the phase of the frame being drawn, 1 to PHASES
    pub phase: u32,
    /// frames gathered of a view that did not change since
    pub rounds: u32,
    /// how near the sample each pixel's object is from (0 to 255)
    best: Vec<u8>,
    /// when a frame was last gathered
    used: Option<std::time::Instant>,
}

/// What was gathered is let go once nothing was for this long: a hundred
/// megabytes for a large view (sooner, a view about to move again would wait
/// for the pages).
const KEEP: std::time::Duration = std::time::Duration::from_secs(30);

/// The history's size for a view of `view` pixels drawn at `w` x `h`: the
/// view's own up to MOST_PIXELS. None: that is not enough more than the
/// frame's own (`on`, frames are being gathered: they go on being until it is
/// no more, so that a frame near the limit does not go from one to the other;
/// Room judges whether that is worth it).
pub fn size(view: (usize, usize), (w, h): (usize, usize), on: bool) -> Option<(usize, usize)> {
    let area = (view.0 * view.1) as f32;
    let k = (MOST_PIXELS / area.max(1.0)).sqrt().min(1.0);
    let (vw, vh) = ((view.0 as f32 * k) as usize, (view.1 as f32 * k) as usize);
    let least = (w * h) as f32 * if on { 1.05 } else { BEGIN };
    ((vw * vh) as f32 >= least && vw >= w && vh >= h && w >= 16 && h >= 16).then_some((vw, vh))
}

/// Sets `cam` up for a frame of `w` x `h` pixels that is gathered into a
/// picture of `size`: its pixels cover just what the picture's do. (By its own
/// sides, which are cut to whole pixels, the view was a little narrower or
/// wider at every size the frame rate asked for, and shifted as it changed.)
pub fn grid(cam: &mut Camera, size: (usize, usize), (w, h): (usize, usize)) {
    cam.setup(size.0 as u32, size.1 as u32);
    let (kx, ky) = (size.0 as f32 / w as f32, size.1 as f32 / h as f32);
    let (left, top) = (cam.bx - cam.kx * 0.5, cam.by - cam.ky * 0.5);
    (cam.kx, cam.ky) = (cam.kx * kx, cam.ky * ky);
    (cam.bx, cam.by) = (left + cam.kx * 0.5, top + cam.ky * 0.5);
    cam.pixel_angle *= ky;
}

/// How many pixels there is time to gather: 5 ms' worth of what gathering
/// and the post pass take, first by the threads (50 ns of one a pixel), then
/// as measured.
pub struct Room {
    /// the pixels the threads are good for, and as many as are asked for now
    /// (0: gathering would take time the frame rate needs)
    whole: f32,
    pixels: f32,
    /// milliseconds a million pixels, smoothed, of how many frames; and
    /// frames since `pixels` changed
    cost: f32,
    timed: u32,
    since: u32,
    /// frames until more are tried again, twice as many each time it failed
    wait: u32,
    /// milliseconds a pixel to trace, and a whole pass, both smoothed; how
    /// many frames running one alone would have done as well; and how many
    /// more are drawn alone
    trace: f32,
    pass: f32,
    worse: u32,
    alone: u32,
    /// milliseconds a pixel of the post pass, for a frame alone
    post: f32,
    /// gathered frames of the count under way, and those of them over their beat
    seen: u32,
    late: u32,
    /// frames until they are counted (SETTLE)
    settle: u32,
}

/// Milliseconds a frame for gathering and post; and how far over is too far.
const SPEND: f32 = 5.0;
const OVER: f32 = 1.4;
/// A gathered picture is worth its time with so many times the pixels of the
/// frame that could be drawn alone in it, and gathering begins with so many
/// (measured: docs/GPU_PERFORMANCE.md, 7).
const WORTH: f32 = 1.7;
const BEGIN: f32 = 2.2;
/// So many frames alone once it was not: the frame rate finds their size.
const ALONE: u32 = 120;
/// Of so many gathered frames, so many that take longer than the time from
/// one picture to the next are too many: each is a picture missed. (Frames
/// alone: 1 to 3 in a hundred. The average says nothing of them: gathering a
/// megapixel on six busy threads it was in time, and one in ten was not.)
const COUNT: u32 = 60;
const MISSED: u32 = 3;
/// Not counted: so many frames after gathering began, or at other pixels. A
/// scene's first frames, and the first into new buffers, are late anyway.
const SETTLE: u32 = 30;
/// Fewer pixels than this are not worth gathering.
const LEAST_PIXELS: f32 = 250_000.0;

impl Room {
    pub fn new(threads: usize) -> Room {
        let whole = if threads >= 4 { (threads as f32 * 100_000.0).min(MOST_PIXELS) } else { 0.0 };
        Room { whole, pixels: whole, cost: 0.0, timed: 0, since: 0, wait: 600, trace: 0.0, pass: 0.0, worse: 0, alone: 0, post: 1.05e-5 / threads.max(1) as f32, seen: 0, late: 0, settle: SETTLE }
    }

    /// The size to gather a view of `view` pixels at. None: not at all.
    pub fn of(&self, view: (usize, usize)) -> Option<(usize, usize)> {
        let k = (self.pixels / (view.0 * view.1).max(1) as f32).sqrt().min(1.0);
        (self.pixels > 0.0 && self.alone == 0).then_some(((view.0 as f32 * k) as usize, (view.1 as f32 * k) as usize))
    }

    /// A moving frame of `traced` pixels took `ms` to trace and `post` more,
    /// gathered into `pixels` (0: it was not). Gathering takes time a frame
    /// alone would have for more pixels of its own, and the frames get
    /// smaller for it: where one alone would show as much, it is. `beat`: the
    /// milliseconds from one picture to the next (None: no rate is held);
    /// where too many frames take longer, half the pixels are gathered, or
    /// none, until `frame` tries more again.
    pub fn drawn(&mut self, traced: usize, ms: f32, pixels: usize, post: f32, beat: Option<f32>) {
        self.frame(pixels, post);
        if pixels > 0 && let Some(beat) = beat {
            if self.settle > 0 {
                self.settle -= 1;
            } else {
                self.seen += 1;
                self.late += (ms + post > beat) as u32;
            }
            if self.late >= MISSED {
                let fit = pixels as f32 * 0.5;
                self.less(if fit >= LEAST_PIXELS { fit } else { 0.0 });
            } else if self.seen >= COUNT {
                (self.seen, self.late) = (0, 0);
            }
        }
        self.alone = self.alone.saturating_sub(1);
        if pixels == 0 || traced == 0 {
            (self.worse, self.trace) = (0, 0.0);
            return;
        }
        let (trace, pass) = (ms / traced as f32, ms + post);
        if self.trace == 0.0 {
            (self.trace, self.pass) = (trace, pass);
        }
        self.trace += (trace.min(self.trace * 3.0) - self.trace) * 0.2;
        self.pass += (pass.min(self.pass * 3.0) - self.pass) * 0.2;
        let lone = self.pass / (self.trace + self.post);
        self.worse = if (pixels as f32) < lone * WORTH { self.worse + 1 } else { 0 };
        if self.worse >= 8 {
            (self.worse, self.alone, self.trace) = (0, ALONE, 0.0);
        }
    }

    /// Fewer pixels are gathered; longer until more are tried, if they were
    /// fewer already.
    fn less(&mut self, pixels: f32) {
        if self.pixels < self.whole {
            self.wait = (self.wait * 2).min(20_000);
        }
        (self.pixels, self.timed, self.since) = (pixels, 0, 0);
        (self.seen, self.late, self.settle) = (0, 0, SETTLE);
    }

    /// A moving frame was drawn: `ms` it took to gather `pixels` and make the
    /// picture (`pixels` 0: it was not gathered). In time, nothing changes;
    /// over it for a while, as many fewer pixels as it is over, or none; and
    /// after a longer while the whole is tried again (the machine may have
    /// been busy). Every change begins the picture anew, so they are few.
    fn frame(&mut self, pixels: usize, ms: f32) {
        self.since = self.since.saturating_add(1);
        if pixels > 0 {
            let cost = ms * 1.0e6 / pixels as f32;
            self.timed += 1;
            // (one slow frame is none)
            self.cost = if self.timed == 1 { cost } else { self.cost + (cost.min(self.cost * 3.0) - self.cost) * 0.1 };
            if self.timed >= 20 && self.cost * pixels as f32 > SPEND * OVER * 1.0e6 {
                let fit = (SPEND * 1.0e6 / self.cost).min(pixels as f32 * 0.7);
                self.less(if fit >= LEAST_PIXELS { fit } else { 0.0 });
                return;
            }
        }
        if self.pixels < self.whole && self.since >= self.wait {
            // (it fits there with time to spare, or is not known to)
            let fit = if self.timed >= 20 { (SPEND * 1.0e6 / self.cost).min(self.whole) } else { self.whole };
            if fit > self.pixels * 1.3 {
                self.pixels = fit;
                self.timed = 0;
                (self.seen, self.late, self.settle) = (0, 0, SETTLE);
                self.wait = (self.wait * 2).min(20_000);
            }
            self.since = 0;
        }
    }
}

/// A row of the frame made ready for the history's rows that fall on it.
struct Row {
    at: usize,
    /// colours toned, of the row above, this one and the one below
    c: [[Vec<f32>; 3]; 3],
    /// and of the rows WIDE above and below (a view that moves)
    beyond: [[Vec<f32>; 3]; 2],
    lo: [Vec<f32>; 3],
    hi: [Vec<f32>; 3],
    /// the wider range: its least and its most
    wide: [[Vec<f32>; 3]; 2],
    /// where a pixel was, from where it is, in the history's pixels
    dx: Vec<f32>,
    dy: Vec<f32>,
    /// 0: held to the frame; 0.5: to the wider range; 1: gathers freely; -1: begins anew;
    /// -2: does, and shows the frame stretched
    kind: Vec<f32>,
    /// anything in the row moved
    moved: bool,
}

/// An affine map from where a moved object's points are to where they were.
type Back = (Mat3, Vec3);

impl Temporal {
    /// The next frame's phase; `same`: the view did not change.
    pub fn begin(&mut self, same: bool) -> u32 {
        self.phase = self.phase % PHASES as u32 + 1;
        self.rounds = if same { self.rounds + 1 } else { 0 };
        self.phase
    }

    /// Forgets the picture (the view was not gathered for a while).
    pub fn forget(&mut self) {
        self.last = None;
        self.known = 0;
    }

    /// A pass that gathers nothing (`was`: the one before did).
    pub fn rest(&mut self, was: bool) {
        if was {
            self.forget();
        }
        if self.used.is_some_and(|t| t.elapsed() > KEEP) {
            *self = Temporal::default();
        }
    }

    /// Where the objects that moved since the last frame were. Empty: none did.
    fn backs(&mut self, scene: &Scene, scene_id: u64) -> Vec<Option<Back>> {
        if self.scene_id == scene_id && self.places.len() == scene.objects.len() {
            return Vec::new();
        }
        let mut nth = std::collections::HashMap::new();
        let places: Vec<Place> = scene
            .objects
            .iter()
            .map(|o| {
                let n = nth.entry(o.doc_index).or_insert(0usize);
                *n += 1;
                ((o.doc_index, *n), o.local_m, o.local_t)
            })
            .collect();
        let old: std::collections::HashMap<_, _> = self.places.iter().map(|p| (p.0, (p.1, p.2))).collect();
        let mut any = false;
        let backs = places
            .iter()
            .map(|(key, m, t)| {
                let Some(&(m0, t0)) = old.get(key) else {
                    // (new here: a drop that has just left the fountain)
                    any |= !old.is_empty();
                    return (!old.is_empty()).then_some((Mat3::IDENTITY, Vec3::ZERO));
                };
                if m0.to_array() == m.to_array() && t0 == *t {
                    return None;
                }
                any = true;
                // q = m (p - t) = m0 (p0 - t0); m0's rows are a rotation's
                // over the size, so its inverse is its transpose times that
                // size squared
                let k = 1.0 / m0.m[0].dot(m0.m[0]).max(1e-20);
                let a = m0.transpose().mul(*m).scale(k);
                Some((a, t0 - a.apply(*t)))
            })
            .collect();
        self.places = places;
        self.scene_id = scene_id;
        if any { backs } else { Vec::new() }
    }

    /// Gathers `src`, just traced from `cam` (set up for its size, without
    /// the phase's offset), into the history of `w` x `h` pixels, and leaves
    /// the picture in `frame`.
    pub fn gather(&mut self, src: &mut Frame, cam: &Camera, scene: &Scene, scene_id: u64, (w, h): (usize, usize)) {
        self.used = Some(std::time::Instant::now());
        let backs = self.backs(scene, scene_id);
        if self.frame.as_ref().is_none_or(|f| f.w != w || f.h != h) {
            self.frame = Some(Frame::new(w, h));
            self.forget();
        }
        let out = self.frame.as_mut().unwrap();
        let (pw, ph) = (out.pw, out.ph);
        let n = pw * ph;
        // (n: also what `gather_words` relies on)
        if self.past[0].len() != n {
            self.past = [vec![0; n], vec![0; n]];
            self.next = [vec![0; n], vec![0; n]];
            self.best = vec![0; n];
            self.last = None;
        }
        let (sw, sh) = (src.pw, src.ph);
        let sn = sw * sh;
        let same_size = self.last.is_some_and(|(_, lw, lh)| (lw, lh) == (src.w, src.h));
        let still = self.last.is_some_and(|(c, _, _)| c.pose() == cam.pose());
        if !still || !same_size {
            self.known = 0;
            let mut calm = vec![0; sn];
            if let Some((_, lw, lh)) = self.last.filter(|_| still) {
                // (the frame rate asked for another size: what was calm is)
                let lpw = lw.next_multiple_of(64);
                let (kx, ky) = (lw as f32 / src.w as f32, lh as f32 / src.h as f32);
                let most = (lw.next_multiple_of(64) - 1, lh.next_multiple_of(super::TILE) - 1);
                calm.par_chunks_mut(sw).enumerate().for_each(|(y, row)| {
                    let ly = (((y as f32 + 0.5) * ky) as usize).min(most.1);
                    for (x, c) in row.iter_mut().enumerate() {
                        let lx = (((x as f32 + 0.5) * kx) as usize).min(most.0);
                        *c = self.calm[ly * lpw + lx].min(PHASES as u8);
                    }
                });
            }
            self.calm = calm;
            self.greys.resize(sn * PHASES, 0);
        }
        // ---- what changed since this phase's last picture
        let k = self.phase as usize - 1;
        let known = self.known & (1 << k) != 0;
        self.known |= 1 << k;
        {
            let (acc, inv) = (&src.acc, F8::splat(src.inv));
            let greys = &mut self.greys[k * sn..][..sn];
            // (no picture of this phase at this size yet, but a history to
            // go by: changed is what is not in its nine pixels there)
            let past = (!known && still).then_some([&self.past[0][..], &self.past[1][..]]);
            let off = offset(self.phase);
            let (rx, ry) = (w as f32 / src.w as f32, h as f32 / src.h as f32);
            greys.par_chunks_mut(sw).zip(self.calm.par_chunks_mut(sw)).enumerate().with_min_len(8).for_each(|(y, (g, calm))| {
                for x in (0..sw).step_by(8) {
                    let i = y * sw + x;
                    let c = tone(V8::new(F8::load(&acc[0][i..]) * inv, F8::load(&acc[1][i..]) * inv, F8::load(&acc[2][i..]) * inv));
                    let v = grey(c);
                    let mut out_of = 0;
                    if let Some(past) = past {
                        let px = ((F8::iota() + x as f32 + 0.5 + off[0]) * rx - 0.5).round().clamp(1.0, pw as f32 - 2.0).to_i8();
                        let py = (((y as f32 + 0.5 + off[1]) * ry - 0.5).round() as usize).clamp(1, ph - 2);
                        let (mut lo, mut hi) = (I8::splat(65535), I8::zero());
                        for row in py - 1..=py + 1 {
                            for d in -1..=1 {
                                let at = px + (row * pw) as i32 + d;
                                let ((r, g), (b, _)) = (halves(gather_words(past[0], at)), halves(gather_words(past[1], at)));
                                let v = grey(V8::new(r, g, b));
                                (lo, hi) = (lo.min(v), hi.max(v));
                            }
                        }
                        let room = (2.0 * CHANGED * 65535.0) as i32;
                        out_of = (v.lt(lo - room) | v.gt(hi + room)).bits();
                    }
                    let v = v.to_array();
                    for j in 0..8 {
                        let was = std::mem::replace(&mut g[x + j], v[j] as u16);
                        // (not known: as it was)
                        if out_of & (1 << j) != 0 || known && (v[j] - was as i32).unsigned_abs() > (CHANGED * 65535.0) as u32 {
                            calm[x + j] = 0;
                        } else if known {
                            calm[x + j] = calm[x + j].saturating_add(1);
                        }
                    }
                }
            });
        }
        // ---- the history
        let ratio = [w as f32 / src.w as f32, h as f32 / src.h as f32];
        let off = offset(self.phase);
        let prev = self.last.map(|(mut c, lw, lh)| {
            grid(&mut c, (w, h), (src.w, src.h));
            (c, lw, lh, lw.next_multiple_of(64), lh.next_multiple_of(super::TILE))
        });
        let maker = Maker { src, calm: &self.calm, seen: &self.seen, prev, cam, still, backs: &backs, ratio, off, was_off: self.last_off };
        let [o0, o1, o2] = &mut out.acc;
        let acc = [Shared::new(o0), Shared::new(o1), Shared::new(o2)];
        let ids = Shared::new(&mut out.ids);
        let best = Shared::new(&mut self.best);
        let [n0, n1] = &mut self.next;
        let next = [Shared::new(n0), Shared::new(n1)];
        let past = [&self.past[0][..], &self.past[1][..]];
        // (each job a run of rows, so that the frame's rows are made ready
        // once for all of the history's rows that fall on them)
        let run = 16;
        (0..ph / run).into_par_iter().for_each_init(
            || maker.row(),
            |row, job| {
                for y in job * run..(job + 1) * run {
                    let fy = (y as f32 + 0.5) / ratio[1] - 0.5 - off[1];
                    let iy = (fy.round().max(0.0) as usize).min(sh - 1);
                    if row.at != iy {
                        maker.ready(row, iy);
                    }
                    // SAFETY: each job writes only its own rows
                    let (dst, ids, next) = unsafe {
                        (
                            [acc[0].slice(y * pw, pw), acc[1].slice(y * pw, pw), acc[2].slice(y * pw, pw)],
                            (ids.slice(y * pw, pw), best.slice(y * pw, pw)),
                            [next[0].slice(y * pw, pw), next[1].slice(y * pw, pw)],
                        )
                    };
                    gather_row(&maker, row, y, fy - iy as f32, past, (pw, w, h), dst, ids, next);
                }
            },
        );
        out.inv = 1.0;
        std::mem::swap(&mut self.past, &mut self.next);
        std::mem::swap(&mut self.seen, &mut src.ids);
        // (as long as the planes beside it: the next pass writes it whole)
        let long = src.acc[0].len();
        src.ids.resize(long, -1);
        self.last = Some((*cam, src.w, src.h));
        self.last_off = off;
    }
}

/// What the history's rows are made from.
struct Maker<'a> {
    src: &'a Frame,
    calm: &'a [u8],
    seen: &'a [i32],
    /// the last frame's camera (set up for this frame's size), and that
    /// frame's size, shown and padded
    prev: Option<(Camera, usize, usize, usize, usize)>,
    cam: &'a Camera,
    still: bool,
    backs: &'a [Option<Back>],
    ratio: [f32; 2],
    off: [f32; 2],
    /// the last frame's
    was_off: [f32; 2],
}

impl Maker<'_> {
    fn row(&self) -> Row {
        let n = self.src.pw + 2 * PAD;
        let v = || vec![0.0f32; n];
        let v3 = || [v(), v(), v()];
        Row { at: usize::MAX, c: [v3(), v3(), v3()], beyond: [v3(), v3()], lo: v3(), hi: v3(), wide: [v3(), v3()], dx: v(), dy: v(), kind: v(), moved: false }
    }

    /// The row's colours, their ranges, and what each pixel's history is.
    fn ready(&self, row: &mut Row, iy: usize) {
        let (sw, sh) = (self.src.pw, self.src.ph);
        row.at = iy;
        let rows = [iy.saturating_sub(1), iy, (iy + 1).min(sh - 1)];
        let inv = F8::splat(self.src.inv);
        let beyond = [iy.saturating_sub(WIDE), (iy + WIDE).min(sh - 1)];
        let more = if self.still { 0 } else { 2 };
        for (c, &y) in row.c.iter_mut().zip(&rows).chain(row.beyond.iter_mut().zip(&beyond).take(more)) {
            for x in (0..sw).step_by(8) {
                let i = y * sw + x;
                let [a, b, d] = &self.src.acc;
                let v = tone(V8::new(F8::load(&a[i..]) * inv, F8::load(&b[i..]) * inv, F8::load(&d[i..]) * inv));
                v.x.store(&mut c[0][PAD + x..]);
                v.y.store(&mut c[1][PAD + x..]);
                v.z.store(&mut c[2][PAD + x..]);
            }
            for p in c.iter_mut() {
                let (first, last) = (p[PAD], p[PAD + sw - 1]);
                p[PAD - WIDE..PAD].fill(first);
                p[PAD + sw..PAD + sw + WIDE].fill(last);
            }
        }
        // the range of the nine: their least and most, and no further from
        // their mean than SPREAD deviations
        let ninth = F8::splat(1.0 / 9.0);
        for ch in 0..3 {
            for x in (0..sw).step_by(8) {
                let (mut lo, mut hi) = (F8::splat(f32::INFINITY), F8::splat(f32::NEG_INFINITY));
                let (mut m, mut mm) = (F8::zero(), F8::zero());
                for c in &row.c {
                    for d in 0..3 {
                        let v = F8::load(&c[ch][PAD + x + d - 1..]);
                        (lo, hi) = (lo.min(v), hi.max(v));
                        m += v;
                        mm = v.mul_add(v, mm);
                    }
                }
                let mean = m * ninth;
                let dev = (mm * ninth - mean * mean).max(F8::zero()).sqrt() * SPREAD;
                (lo, hi) = (lo.max(mean - dev), hi.min(mean + dev));
                lo.store(&mut row.lo[ch][PAD + x..]);
                hi.store(&mut row.hi[ch][PAD + x..]);
                if !self.still {
                    // (and as far as the mean of the eight around at WIDE)
                    let mut sum = F8::zero();
                    for (c, own) in [(&row.beyond[0], false), (&row.c[1], true), (&row.beyond[1], false)] {
                        for d in [PAD - WIDE, PAD, PAD + WIDE] {
                            if !own || d != PAD {
                                sum += F8::load(&c[ch][x + d..]);
                            }
                        }
                    }
                    let around = sum * 0.125;
                    lo.min(around).store(&mut row.wide[0][ch][PAD + x..]);
                    hi.max(around).store(&mut row.wide[1][ch][PAD + x..]);
                }
            }
        }
        row.moved = false;
        let Some((prev, lw, lh, lpw, lph)) = &self.prev else {
            row.kind.fill(-1.0);
            row.dx.fill(0.0);
            row.dy.fill(0.0);
            return;
        };
        let ids = &self.src.ids;
        let calm = &self.calm[iy * sw..][..sw];
        if self.still && self.backs.is_empty() {
            for (k, &c) in row.kind[PAD..].iter_mut().zip(calm) {
                *k = if c as usize >= PHASES { 1.0 } else { 0.0 };
            }
            row.dx.fill(0.0);
            row.dy.fill(0.0);
            return;
        }
        let cam = self.cam;
        // (the camera's step, as finely as it is known)
        let (e, e0) = (cam.exact(), prev.exact());
        let step = Vec3::new((e[0] - e0[0]) as f32, (e[1] - e0[1]) as f32, (e[2] - e0[2]) as f32);
        // (a camera that only turns uncovers nothing: what is in view was)
        let still_there = if step == Vec3::ZERO { M8::all_true() } else { M8::none_set() };
        let load = |y: usize, x: isize| I8::from_array(std::array::from_fn(|j| ids[y * sw + (x + j as isize).clamp(0, sw as isize - 1) as usize]));
        for x in (0..sw).step_by(8) {
            let own = load(iy, x as isize);
            // the nearest of the nine: an edge moves with what is in front
            let mut word = own;
            // (and whether the nine are of one object)
            let mut one = M8::all_true();
            for &y in &rows {
                for d in -1..=1 {
                    let v = load(y, x as isize + d);
                    let near = word.shr::<16>().gt(v.shr::<16>());
                    word = I8::select(near, v, word);
                    one &= object(v).eq(object(own));
                }
            }
            let (obj, t) = (object(word), distance(word));
            let sky = obj.lt(I8::zero());
            let col = F8::iota() + x as f32 + self.off[0];
            let r = iy as f32 + self.off[1];
            let (px, py) = (col * cam.kx + cam.bx, r * cam.ky + cam.by);
            let d = V8::splat(cam.r) * px + V8::splat(cam.u * py + cam.f);
            let ray = d.normalize();
            // from the last frame's camera (the sky: by the turn alone)
            let mut p = ray * t + step;
            let mut moved = M8::none_set();
            if !self.backs.is_empty() {
                let o = obj.to_array();
                let mut m = 0;
                let mut a = [p.x.to_array(), p.y.to_array(), p.z.to_array()];
                for (j, &o) in o.iter().enumerate() {
                    if let Some(Some((mat, add))) = usize::try_from(o).ok().and_then(|o| self.backs.get(o)) {
                        let at = Vec3::new(a[0][j], a[1][j], a[2][j]) - step + cam.pos;
                        let was = mat.apply(at) + *add - prev.pos;
                        (a[0][j], a[1][j], a[2][j]) = (was.x, was.y, was.z);
                        m |= 1 << j;
                    }
                }
                if m != 0 {
                    p = V8::new(F8::from_array(a[0]), F8::from_array(a[1]), F8::from_array(a[2]));
                    moved = M8::from_bits(m);
                }
            }
            // (the rim of what moved: anew. The pixels beside it went with it,
            // samples seldom fell on them on the way, and each of a
            // fountain's drops took a patch of what it had passed along)
            let mut rim = 0;
            if !self.backs.is_empty() && !one.all() {
                let one = one.bits();
                for j in (0..8).filter(|j| one & (1 << j) == 0) {
                    let at = (x + j).saturating_sub(1)..=(x + j + 1).min(sw - 1);
                    let moves = |i: usize| usize::try_from(object(I8::splat(ids[i])).lane(0)).ok().and_then(|o| self.backs.get(o)).is_some_and(|b| b.is_some());
                    rim |= (rows.iter().any(|&y| at.clone().any(|x| moves(y * sw + x))) as u32) << j;
                }
            }
            let rim = M8::from_bits(rim as _);
            let p = V8::select(sky, ray, p);
            let z = p.dot3(prev.f);
            let front = z.gt(F8::zero());
            let iz = z.max(F8::splat(1e-20)).recip();
            let qx = (p.dot3(prev.r) * iz - prev.bx) * (1.0 / prev.kx);
            let qy = (p.dot3(prev.u) * iz - prev.by) * (1.0 / prev.ky);
            let stays = if self.still { !moved } else { M8::none_set() };
            let dx = ((qx - col) * self.ratio[0]).and(!stays);
            let dy = ((qy - r) * self.ratio[1]).and(!stays);
            // was it in sight? The same object there then, or something as
            // far away
            let (kx, ky) = (*lw as f32 / self.src.w as f32, *lh as f32 / self.src.h as f32);
            let far = p.length();
            let mut ok = still_there & !moved;
            // Nothing but one object about the place, now and in the last
            // frame: the history is held to a wider range than the frame's
            // nine pixels'. Where a pattern's period meets the pixels' all
            // nine fall on one colour, another the next frame, and a far
            // checkered floor was full of solid blocks that came and went;
            // the mean of samples a little way off is what the floor averages
            // to. (Held to nothing, or to those samples' least and most, a
            // moving shadow left a smear. While the camera stands `calm`
            // tells what changed, and what did is held to the nine.)
            one &= if self.still { M8::none_set() } else { !moved };
            if !ok.all() || one.any() {
                // (its samples lay `was_off` aside of its pixels' middles;
                // any of the nine about the place will do: one looked up
                // alone took what lies just inside an outline for new, and
                // showed one large sample of it, a dark speck now and then)
                let lx = ((qx + 0.5) * kx - self.was_off[0]).floor();
                let ly = ((qy + 0.5) * ky - self.was_off[1]).floor();
                for oy in -1..=1 {
                    let y = (ly + oy as f32).clamp(0.0, *lph as f32 - 1.0).to_i8().mul_lo(I8::splat(*lpw as i32));
                    for ox in -1..=1 {
                        let was = I8::gather(self.seen, y + (lx + ox as f32).clamp(0.0, *lpw as f32 - 1.0).to_i8());
                        let (wo, wt) = (object(was), distance(was));
                        one &= wo.eq(obj);
                        let near = (wt - far).abs().lt(far * 0.05);
                        ok |= wo.eq(obj) | wo.eq(object(own)) | near | (sky & wo.lt(I8::zero()));
                    }
                }
            }
            let ok = ((ok & front) | stays) & !rim;
            let kind = F8::select(ok, F8::select(one, F8::splat(0.5), F8::zero()), F8::splat(-1.0));
            let calm = I8::from_array(std::array::from_fn(|j| calm[x + j] as i32)).gt(I8::splat(PHASES as i32 - 1));
            let kind = F8::select(stays & calm & !rim, F8::one(), kind);
            let kind = F8::select(rim, F8::splat(-2.0), kind);
            row.moved |= !stays.all();
            dx.store(&mut row.dx[PAD + x..]);
            dy.store(&mut row.dy[PAD + x..]);
            kind.store(&mut row.kind[PAD + x..]);
        }
    }
}

/// Two halves of each word.
#[inline(always)]
fn halves(v: I8) -> (F8, F8) {
    // SAFETY: AVX2 and F16C are what the crate is built for
    unsafe {
        let packed = _mm256_shuffle_epi8(v.0, _mm256_setr_epi8(0, 1, 4, 5, 8, 9, 12, 13, 2, 3, 6, 7, 10, 11, 14, 15, 0, 1, 4, 5, 8, 9, 12, 13, 2, 3, 6, 7, 10, 11, 14, 15));
        let q = _mm256_permute4x64_epi64::<0b11_01_10_00>(packed);
        (F8(_mm256_cvtph_ps(_mm256_castsi256_si128(q))), F8(_mm256_cvtph_ps(_mm256_extracti128_si256::<1>(q))))
    }
}

#[inline(always)]
fn to_halves(a: F8, b: F8) -> I8 {
    // SAFETY: as above
    unsafe {
        let wide = |v: F8| _mm256_cvtepu16_epi32(_mm256_cvtps_ph::<0>(v.0));
        I8(_mm256_or_si256(wide(a), _mm256_slli_epi32::<16>(wide(b))))
    }
}

#[inline(always)]
fn load_words(s: &[u32]) -> I8 {
    assert!(s.len() >= 8);
    // SAFETY: eight words are there
    unsafe { I8(_mm256_loadu_si256(s.as_ptr() as *const __m256i)) }
}

#[inline(always)]
fn gather_words(s: &[u32], i: I8) -> I8 {
    // SAFETY: the indices are clamped into the history
    unsafe { I8(_mm256_i32gather_epi32::<4>(s.as_ptr() as *const i32, i.0)) }
}

/// One row of the history: `y`, `dv` below the middle of the frame's sample
/// it falls on (in the frame's pixels).
#[allow(clippy::too_many_arguments)]
fn gather_row(m: &Maker, row: &Row, y: usize, dv: f32, past: [&[u32]; 2], (pw, w, h): (usize, usize, usize), dst: [&mut [f32]; 3], (ids, best): (&mut [i32], &mut [u8]), next: [&mut [u32]; 2]) {
    let sw = m.src.pw;
    let [rx, ry] = m.ratio;
    let [d0, d1, d2] = dst;
    let [n0, n1] = next;
    let at = y * pw;
    let ph = past[0].len() / pw;
    let dy2 = dv * ry * dv * ry;
    // (the frame's row on the other side, for a pixel begun anew)
    let (other, fv) = if dv < 0.0 { (&row.c[0], -dv) } else { (&row.c[2], dv) };
    let fv = F8::splat(fv.min(1.0));
    let seen = &m.src.ids[row.at * sw..][..sw];
    for x in (0..pw).step_by(8) {
        let xs = F8::iota() + x as f32;
        let u = (xs + 0.5) * (1.0 / rx) - 0.5 - m.off[0];
        let near = u.round().clamp(0.0, sw as f32 - 1.0);
        let i = near.to_i8() + PAD as i32;
        let g = |v: &[f32]| F8::gather_in_bounds(v, i);
        let du = (u - near) * rx;
        let weight = ((du * du + dy2) * -REACH).exp2();
        let cur = V8::new(g(&row.c[1][0]), g(&row.c[1][1]), g(&row.c[1][2]));
        let kind = g(&row.kind);
        let mut anew = kind.lt(F8::zero());
        // ---- what the history had there
        let (mut old, mut held) = (V8::zero(), F8::zero());
        if !anew.all() {
            let (dx, dy) = if row.moved { (g(&row.dx), g(&row.dy)) } else { (F8::zero(), F8::zero()) };
            if !row.moved || (dx.eq(F8::zero()) & dy.eq(F8::zero())).all() {
                let (r, gr) = halves(load_words(&past[0][at + x..]));
                let (b, a) = halves(load_words(&past[1][at + x..]));
                (old, held) = (V8::new(r, gr, b), a);
            } else {
                let (px, py) = (xs + dx, dy + y as f32);
                let inside = px.gt(F8::splat(-0.5)) & py.gt(F8::splat(-0.5)) & px.lt(F8::splat(w as f32 - 0.5)) & py.lt(F8::splat(h as f32 - 0.5));
                anew |= !inside;
                let (px, py) = (px.clamp(0.0, w as f32 - 1.0), py.clamp(0.0, h as f32 - 1.0));
                (old, held) = cubic(past, px, py, pw, ph);
            }
        }
        // ---- held to the frame where it may have changed
        let free = kind.gt(F8::splat(0.75));
        // (one object, now and before: Maker::ready)
        let same = kind.gt(F8::splat(0.25)) & !free;
        let lo = V8::new(g(&row.lo[0]), g(&row.lo[1]), g(&row.lo[2]));
        let hi = V8::new(g(&row.hi[0]), g(&row.hi[1]), g(&row.hi[2]));
        let (mut lo, mut hi) = (lo, hi);
        if same.any() {
            let wide = |v: &[Vec<f32>; 3]| V8::new(g(&v[0]), g(&v[1]), g(&v[2]));
            (lo, hi) = (V8::select(same, wide(&row.wide[0]), lo), V8::select(same, wide(&row.wide[1]), hi));
        }
        let clip = V8::new(old.x.max(lo.x).min(hi.x), old.y.max(lo.y).min(hi.y), old.z.max(lo.z).min(hi.z));
        let mut old = V8::select(free, old, clip);
        let mut held = held.min(F8::select(free, F8::splat(STILL_WEIGHT), F8::splat(MOVING_WEIGHT)));
        if anew.any() {
            // (the frame stretched, as a moving view is without all this)
            let side = I8::select(du.lt(F8::zero()), I8::splat(-1), I8::splat(1));
            let fu = (u - near).abs().min(F8::one());
            let j = i + side;
            let mix = |ch: usize| {
                let a = F8::lerp(g(&row.c[1][ch]), F8::gather_in_bounds(&row.c[1][ch], j), fu);
                let b = F8::lerp(g(&other[ch]), F8::gather_in_bounds(&other[ch], j), fu);
                F8::lerp(a, b, fv)
            };
            old = V8::select(anew, V8::new(mix(0), mix(1), mix(2)), old);
            held = F8::select(anew, F8::splat(NEW_WEIGHT), held);
        }
        let total = held + weight;
        // (the rim of what moves: as a frame alone shows it, without the
        // nearest sample's square)
        let k = F8::select(kind.lt(F8::splat(-1.5)), F8::zero(), weight * total.recip());
        let new = V8::lerp(old, cur, k);
        for (d, v) in [(&mut *n0, to_halves(new.x, new.y)), (&mut *n1, to_halves(new.z, total))] {
            let d = &mut d[x..x + 8];
            // SAFETY: eight words of this row
            unsafe { _mm256_storeu_si256(d.as_mut_ptr() as *mut __m256i, v.0) };
        }
        let c = untone(new);
        c.x.store(&mut d0[x..]);
        c.y.store(&mut d1[x..]);
        c.z.store(&mut d2[x..]);
        // (its object: where nothing changes, the nearest sample's of the
        // round, or the outline of what is selected went from side to side
        // with the frames' offsets)
        let id = object(I8::gather(seen, i - PAD as i32)).to_array();
        let w = (weight * 255.0).to_i8().to_array();
        let free = free.bits();
        for j in 0..8 {
            if free & (1 << j) == 0 || w[j] as u8 > best[x + j] {
                (ids[x + j], best[x + j]) = (id[j], w[j] as u8);
            }
        }
    }
}

/// The history between its pixels, by Catmull and Rom's cubic (bilinear, a
/// view that moves blurs a little more every frame).
#[inline(always)]
fn cubic(past: [&[u32]; 2], px: F8, py: F8, pw: usize, ph: usize) -> (V8, F8) {
    let (fx, fy) = (px.floor(), py.floor());
    let weights = |t: F8| {
        let (t2, t3) = (t * t, t * t * t);
        [(t2 * 2.0 - t3 - t) * 0.5, (t3 * 3.0 - t2 * 5.0 + 2.0) * 0.5, (t2 * 4.0 - t3 * 3.0 + t) * 0.5, (t3 - t2) * 0.5]
    };
    let (wx, wy) = (weights(px - fx), weights(py - fy));
    let (ix, iy) = (fx.to_i8(), fy.to_i8());
    let (mx, my) = (I8::splat(pw as i32 - 1), I8::splat(ph as i32 - 1));
    // (a view that turns or slides moves its pixels alike: eight in a row
    // were eight in a row, which loads read far quicker than gathers do)
    let (x0, y0) = (ix.lane(0), iy.lane(0));
    let run = (ix - I8::iota()).eq(I8::splat(x0)) & iy.eq(I8::splat(y0));
    let run = run.all() && x0 >= 1 && x0 as usize + 10 <= pw;
    let xs: [I8; 4] = std::array::from_fn(|k| (ix + (k as i32 - 1)).max(I8::zero()).min(mx));
    let mut sum = V8::zero();
    let mut held = F8::zero();
    for (k, &wy) in wy.iter().enumerate() {
        let r = (iy + (k as i32 - 1)).max(I8::zero()).min(my).mul_lo(I8::splat(pw as i32));
        let line = (y0 + k as i32 - 1).clamp(0, ph as i32 - 1) as usize * pw;
        for (j, (x, &wx)) in xs.iter().zip(&wx).enumerate() {
            // (the corners weigh next to nothing)
            if (k == 0 || k == 3) && (j == 0 || j == 3) {
                continue;
            }
            let [rg, ba] = if run {
                let at = line + x0 as usize + j - 1;
                [load_words(&past[0][at..]), load_words(&past[1][at..])]
            } else {
                let at = r + *x;
                [gather_words(past[0], at), gather_words(past[1], at)]
            };
            let ((r, g), (b, a)) = (halves(rg), halves(ba));
            let w = wx * wy;
            sum = V8::new(r.mul_add(w, sum.x), g.mul_add(w, sum.y), b.mul_add(w, sum.z));
            held = a.mul_add(w, held);
        }
    }
    let c = (wx[0] + wx[3]) * (wy[0] + wy[3]);
    let k = (F8::one() - c).recip();
    let (sum, held) = (sum * k, held * k);
    let one = F8::splat(0.9999);
    (V8::new(sum.x.max(F8::zero()).min(one), sum.y.max(F8::zero()).min(one), sum.z.max(F8::zero()).min(one)), held.max(F8::zero()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An object and its distance come back out of their word: the object
    /// exactly (the sky's two numbers too), the distance to a thousandth.
    #[test]
    fn what_a_ray_saw_packs() {
        for (o, t) in [(0, 1.0f32), (-1, 1.0e9), (-2, 1000.0), (31_999, 3.7e-6), (77, 0.02), (5, 812.5)] {
            let w = pack(I8::splat(o), F8::splat(t));
            assert_eq!(object(w).lane(0), o);
            let back = distance(w).lane(0);
            assert!((back / t - 1.0).abs() < 1.0e-3, "{t} came back {back}");
        }
    }

    /// Many threads gather a view whole, few a part of it, two nothing; and
    /// where it takes too long it is done at fewer pixels, or not at all,
    /// and tried again after a while.
    #[test]
    fn gathering_makes_room() {
        assert_eq!(Room::new(22).of((1280, 720)), Some((1280, 720)));
        assert_eq!(Room::new(2).of((1280, 720)), None);
        let mut room = Room::new(8);
        let (w, h) = room.of((1920, 1080)).unwrap();
        assert!((700_000..=800_000).contains(&(w * h)) && (w as f32 / h as f32 - 16.0 / 9.0).abs() < 0.01, "{w} x {h}");
        let run = |room: &mut Room, ns: f32, frames: usize| {
            let mut changes = 0;
            for _ in 0..frames {
                let was = room.of((1920, 1080));
                let n = was.map_or(0, |(w, h)| w * h);
                room.frame(n, n as f32 * ns * 1.0e-6);
                changes += (room.of((1920, 1080)) != was) as u32;
            }
            changes
        };
        // in time (and a slow frame now and then): as it was
        assert_eq!(run(&mut room, 6.0, 500), 0);
        room.frame(w * h, 60.0);
        assert_eq!(run(&mut room, 6.0, 500), 0);
        // twice as slow: fewer pixels, that fit
        run(&mut room, 13.0, 300);
        let n = room.of((1920, 1080)).map(|(w, h)| w * h).unwrap();
        assert!((250_000..450_000).contains(&n), "{n}");
        // far too slow: none; and few tries
        run(&mut room, 60.0, 300);
        assert_eq!(room.of((1920, 1080)), None);
        assert!(run(&mut room, 60.0, 30_000) < 20);
        // no longer: all of it again
        run(&mut room, 5.0, 45_000);
        assert_eq!(room.of((1920, 1080)), Some((w, h)));
    }

    /// Frames are gathered while that shows more than one alone would in the
    /// time, and not in a large view the devices draw quickly.
    #[test]
    fn gathering_gives_way() {
        let gathered = |traced: usize, ms: f32| {
            let mut room = Room::new(22);
            let view = (3134, 1918);
            (0..ALONE).filter(|_| {
                let n = room.of(view).map_or(0, |(w, h)| w * h);
                room.drawn(traced, ms, n, n as f32 * 3.0e-6, None);
                n > 0
            }).count() as u32
        };
        // (a frame of 313 x 191 in 8 ms: one alone would have 100,000)
        assert_eq!(gathered(60_000, 8.0), ALONE);
        // (one of 931 x 570 in 3 ms: it would have 1.5 megapixels)
        assert_eq!(gathered(530_000, 3.0), 8);
    }

    /// Frames in time on average, with one in ten over its beat: fewer pixels
    /// are gathered, and none where that does not help. One in sixty: as it was.
    #[test]
    fn gathering_misses_no_pictures() {
        let view = (1214, 838);
        let run = |every: usize, helps: bool| {
            let mut room = Room::new(22);
            for i in 1..=300 {
                let n = room.of(view).map_or(0, |(w, h)| w * h);
                // (and the scene's first frames, all of them)
                let slow = i <= 20 || (i % every == 0 && (n > 600_000 || !helps));
                room.drawn(127_000, if slow { 18.0 } else { 8.0 }, n, n as f32 * 3.5e-6, Some(16.7));
            }
            room.of(view).map_or(0, |(w, h)| w * h)
        };
        assert_eq!(run(60, false), view.0 * view.1);
        assert!((450_000..=550_000).contains(&run(10, true)), "{}", run(10, true));
        assert_eq!(run(6, false), 0);
    }

    /// A view that turns over a pattern as fine as its pixels: blocks of a
    /// few samples, of one colour and the other, that change places every
    /// frame. The picture keeps to the middle. But a shadow that has gone, or
    /// another object, leaves nothing.
    #[test]
    fn a_pattern_makes_no_blocks() {
        let doc = serde_json::json!({ "objects": [{ "type": "plane" }] });
        let scene = Scene::from_value(&doc, &mut Default::default()).unwrap();
        let (small, size) = ((64, 48), (160, 120));
        let mut all = Temporal::default();
        let mut k = 0;
        let mut frame = |colour: &dyn Fn(usize, usize) -> f32, obj: i32| {
            let mut src = Frame::new(small.0, small.1);
            let pw = src.pw;
            for p in src.acc.iter_mut() {
                p.iter_mut().enumerate().for_each(|(i, v)| *v = colour(i % pw, i / pw));
            }
            src.inv = 1.0;
            src.ids.fill(pack(I8::splat(obj), F8::splat(5.0)).lane(0));
            k += 1;
            let mut cam = Camera::new(Vec3::new(0.0, 1.0, 0.0), 0.0002 * k as f32, -0.2, 60.0);
            grid(&mut cam, size, small);
            all.begin(false);
            all.gather(&mut src, &cam, &scene, 1, size);
            let out = all.frame.as_ref().unwrap();
            // (away from the edge that comes into view, and inside a block:
            // at its rim the frames' offsets find either colour)
            let at = |x: usize, y: usize| out.acc[0][y * out.pw + x];
            let inside = |&(x, y): &(usize, usize)| {
                let (x, y) = ((x as f32 + 0.5) * 0.4 % 4.0, (y as f32 + 0.5) * 0.4 % 3.0);
                (1.0..3.0).contains(&x) && (1.0..2.0).contains(&y)
            };
            (20..100).flat_map(|y| (20..140).map(move |x| (x, y))).filter(inside).fold((f32::MAX, f32::MIN), |(lo, hi), (x, y)| (lo.min(at(x, y)), hi.max(at(x, y))))
        };
        for k in 0..24 {
            let (lo, hi) = frame(&|x, y| [0.2, 0.8][(x / 4 + y / 3 + k) % 2], 0);
            assert!(k < 8 || lo > 0.23 && hi < 0.72, "frame {k}: {lo} to {hi}");
        }
        for (colour, obj) in [(0.2, 0), (0.8, 0), (0.2, 3), (0.8, 0)] {
            let (lo, hi) = frame(&|_, _| colour, obj);
            assert!(lo > colour - 0.01 && hi < colour + 0.01, "all {colour}, object {obj}: {lo} to {hi}");
        }
    }

    /// What moves takes nothing along: a small ball crosses a pattern, and
    /// about its rim the gathered picture is the frame alone, stretched.
    #[test]
    fn what_moves_has_no_halo() {
        let (small, size) = ((64, 48), (240, 180));
        let mut all = Temporal::default();
        for k in 0..30usize {
            let at = Vec3::new(0.05 * k as f32, 1.0, -5.0);
            let doc = serde_json::json!({ "objects": [{ "type": "plane" }, { "type": "sphere", "radius": 0.1, "position": [at.x, at.y, at.z] }] });
            let scene = Scene::from_value(&doc, &mut Default::default()).unwrap();
            let ball = scene.objects.iter().position(|o| o.doc_index == 1).unwrap() as i32;
            let mut cam = Camera::new(Vec3::new(0.0, 1.0, 0.0), 0.0, 0.0, 60.0);
            grid(&mut cam, size, small);
            // where it is, in the frame's pixels
            let p = at - cam.pos;
            let z = p.dot(cam.f);
            let (bx, by) = ((p.dot(cam.r) / z - cam.bx) / cam.kx, (p.dot(cam.u) / z - cam.by) / cam.ky);
            let mut src = Frame::new(small.0, small.1);
            let pw = src.pw;
            let off = offset(all.begin(false));
            let hit = |x: i32, y: i32| (x as f32 + off[0] - bx).abs() <= 1.0 && (y as f32 + off[1] - by).abs() <= 1.0;
            let colour = |x: i32, y: i32| if hit(x, y) { 0.8 } else { [0.1, 0.5][(x / 2 + y / 2) as usize % 2] };
            for i in 0..pw * src.ph {
                let (x, y) = ((i % pw) as i32, (i / pw) as i32);
                src.acc.iter_mut().for_each(|p| p[i] = colour(x, y));
                src.ids[i] = pack(I8::splat(if hit(x, y) { ball } else { 1 - ball }), F8::splat(if hit(x, y) { 5.0 } else { 9.0 })).lane(0);
            }
            src.inv = 1.0;
            all.gather(&mut src, &cam, &scene, k as u64 + 1, size);
            let out = all.frame.as_ref().unwrap();
            let toned = |x: i32, y: i32| tone(V8::splat(Vec3::new(1.0, 1.0, 1.0) * colour(x, y))).x.to_array()[0];
            let mut rim = 0;
            for (x, y) in (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y))) {
                let (u, v) = ((x as f32 + 0.5) / 3.75 - 0.5 - off[0], (y as f32 + 0.5) / 3.75 - 0.5 - off[1]);
                let (nx, ny) = (u.round() as i32, v.round() as i32);
                let hits = (-1..=1).flat_map(|b| (-1..=1).map(move |a| (a, b))).filter(|(a, b)| hit(nx + a, ny + b)).count();
                // (the first frame: nothing is known to move)
                if k == 0 || hits == 0 || hits == 9 || !(2..60).contains(&nx) {
                    continue;
                }
                rim += 1;
                let (x0, y0) = (u.floor(), v.floor());
                let row = |y: i32| toned(x0 as i32, y) * (1.0 - u + x0) + toned(x0 as i32 + 1, y) * (u - x0);
                let want = row(y0 as i32) * (1.0 - v + y0) + row(y0 as i32 + 1) * (v - y0);
                let c = out.acc[0][y * out.pw + x];
                let got = tone(V8::splat(Vec3::new(1.0, 1.0, 1.0) * c)).x.to_array()[0];
                assert!((got - want).abs() < 0.01, "frame {k}: {got}, not {want}, at {x}, {y}");
            }
            assert!(k == 0 || rim > 50, "frame {k}: {rim} pixels of the rim");
        }
    }

    /// A frame's pixels cover what the gathered picture's do, whatever its
    /// size: a point of the view stays where it is as the size changes.
    #[test]
    fn sizes_share_a_view() {
        let size = (1217, 683);
        let mut whole = Camera::new(Vec3::ZERO, 0.3, -0.2, 60.0);
        whole.setup(size.0 as u32, size.1 as u32);
        for frame in [(243, 136), (301, 170), (487, 273), (1216, 683)] {
            let mut cam = whole;
            grid(&mut cam, size, frame);
            for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.37, 1.0), (1.0, 1.0)] {
                let at = |c: &Camera, w: usize, h: usize| c.ray(x * w as f32 - 0.5, y * h as f32 - 0.5);
                let off = (at(&cam, frame.0, frame.1) - at(&whole, size.0, size.1)).length();
                assert!(off < whole.pixel_angle * 0.02, "{frame:?} at {x}, {y}: {} pixels aside", off / whole.pixel_angle);
            }
        }
    }

    /// The offsets cover the pixel evenly: each quarter as often, about its
    /// middle on the whole.
    #[test]
    fn offsets_cover_the_pixel() {
        let all: Vec<[f32; 2]> = (1..=PHASES as u32).map(offset).collect();
        for k in 0..2 {
            assert!(all.iter().all(|o| o[k].abs() <= 0.5));
            assert!((all.iter().map(|o| o[k]).sum::<f32>() / PHASES as f32).abs() < 0.05);
        }
        for q in 0..4 {
            let n = all.iter().filter(|o| (o[0] < 0.0) as usize * 2 + (o[1] < 0.0) as usize == q).count();
            assert!((3..=5).contains(&n), "{n} of {PHASES} in quarter {q}");
        }
    }
}

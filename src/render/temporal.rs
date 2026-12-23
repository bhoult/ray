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
}

/// The history's size for a view of `view` pixels drawn at `w` x `h`: the
/// view's own up to MOST_PIXELS. None: the frame has as many already.
pub fn size(view: (usize, usize), (w, h): (usize, usize)) -> Option<(usize, usize)> {
    let area = (view.0 * view.1) as f32;
    let k = (MOST_PIXELS / area.max(1.0)).sqrt().min(1.0);
    let (vw, vh) = ((view.0 as f32 * k) as usize, (view.1 as f32 * k) as usize);
    (vw >= w && vh >= h && w >= 16 && h >= 16).then_some((vw, vh))
}

/// The size a view of `view` pixels asks to be gathered at on `threads`: as
/// many pixels as they gather and post in about 5 ms (50 ns of a thread
/// each). None: too few threads for it to be worth what it takes from the
/// frame rate.
pub fn room(view: (usize, usize), threads: usize) -> Option<(usize, usize)> {
    let k = (threads as f32 * 100_000.0 / (view.0 * view.1).max(1) as f32).sqrt().min(1.0);
    (threads >= 4).then_some(((view.0 as f32 * k) as usize, (view.1 as f32 * k) as usize))
}

/// A row of the frame made ready for the history's rows that fall on it.
struct Row {
    at: usize,
    /// colours toned, of the row above, this one and the one below
    c: [[Vec<f32>; 3]; 3],
    lo: [Vec<f32>; 3],
    hi: [Vec<f32>; 3],
    /// where a pixel was, from where it is, in the history's pixels
    dx: Vec<f32>,
    dy: Vec<f32>,
    /// 0: held to the frame; 1: gathers freely; -1: begins anew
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
                let &(m0, t0) = old.get(key)?;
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
            c.setup(src.w as u32, src.h as u32);
            (c, lw, lh, lw.next_multiple_of(64), lh.next_multiple_of(super::TILE))
        });
        let maker = Maker { src, calm: &self.calm, seen: &self.seen, prev, cam, still, backs: &backs, ratio, off };
        let [o0, o1, o2] = &mut out.acc;
        let acc = [Shared::new(o0), Shared::new(o1), Shared::new(o2)];
        let ids = Shared::new(&mut out.ids);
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
                            ids.slice(y * pw, pw),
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
}

impl Maker<'_> {
    fn row(&self) -> Row {
        let n = self.src.pw + 2 * PAD;
        let v = || vec![0.0f32; n];
        let v3 = || [v(), v(), v()];
        Row { at: usize::MAX, c: [v3(), v3(), v3()], lo: v3(), hi: v3(), dx: v(), dy: v(), kind: v(), moved: false }
    }

    fn ready(&self, row: &mut Row, iy: usize) {
        let (sw, sh) = (self.src.pw, self.src.ph);
        row.at = iy;
        let rows = [iy.saturating_sub(1), iy, (iy + 1).min(sh - 1)];
        let inv = F8::splat(self.src.inv);
        for (c, &y) in row.c.iter_mut().zip(&rows) {
            for x in (0..sw).step_by(8) {
                let i = y * sw + x;
                let [a, b, d] = &self.src.acc;
                let v = tone(V8::new(F8::load(&a[i..]) * inv, F8::load(&b[i..]) * inv, F8::load(&d[i..]) * inv));
                v.x.store(&mut c[0][PAD + x..]);
                v.y.store(&mut c[1][PAD + x..]);
                v.z.store(&mut c[2][PAD + x..]);
            }
            for p in c.iter_mut() {
                p[PAD - 1] = p[PAD];
                p[PAD + sw] = p[PAD + sw - 1];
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
                lo.max(mean - dev).store(&mut row.lo[ch][PAD + x..]);
                hi.min(mean + dev).store(&mut row.hi[ch][PAD + x..]);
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
        let load = |y: usize, x: isize| I8::from_array(std::array::from_fn(|j| ids[y * sw + (x + j as isize).clamp(0, sw as isize - 1) as usize]));
        for x in (0..sw).step_by(8) {
            let own = load(iy, x as isize);
            // the nearest of the nine: an edge moves with what is in front
            let mut word = own;
            for &y in &rows {
                for d in -1..=1 {
                    let v = load(y, x as isize + d);
                    let near = word.shr::<16>().gt(v.shr::<16>());
                    word = I8::select(near, v, word);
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
            let lx = ((qx + 0.5) * kx).clamp(0.0, *lpw as f32 - 1.0).to_i8();
            let ly = ((qy + 0.5) * ky).clamp(0.0, *lph as f32 - 1.0).to_i8();
            let was = I8::gather(self.seen, ly.mul_lo(I8::splat(*lpw as i32)) + lx);
            let (wo, wt) = (object(was), distance(was));
            let far = p.length();
            let near = (wt - far).abs().lt(far * 0.05);
            let sky_was = wo.lt(I8::zero());
            let ok = wo.eq(obj) | wo.eq(object(own)) | near | (sky & sky_was);
            let ok = (ok & front) | stays;
            let kind = F8::select(ok, F8::zero(), F8::splat(-1.0));
            let calm = I8::from_array(std::array::from_fn(|j| calm[x + j] as i32)).gt(I8::splat(PHASES as i32 - 1));
            let kind = F8::select(stays & calm, F8::one(), kind);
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
fn gather_row(m: &Maker, row: &Row, y: usize, dv: f32, past: [&[u32]; 2], (pw, w, h): (usize, usize, usize), dst: [&mut [f32]; 3], ids: &mut [i32], next: [&mut [u32]; 2]) {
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
        let free = kind.gt(F8::zero());
        let lo = V8::new(g(&row.lo[0]), g(&row.lo[1]), g(&row.lo[2]));
        let hi = V8::new(g(&row.hi[0]), g(&row.hi[1]), g(&row.hi[2]));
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
        let k = weight * total.recip();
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
        let id = object(I8::gather(seen, i - PAD as i32));
        ids[x..x + 8].copy_from_slice(&id.to_array());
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

    /// Many threads gather a view whole, few a part of it, two nothing.
    #[test]
    fn few_threads_gather_less() {
        assert_eq!(room((1280, 720), 22), Some((1280, 720)));
        let (w, h) = room((1920, 1080), 8).unwrap();
        assert!((700_000..=800_000).contains(&(w * h)) && (w as f32 / h as f32 - 16.0 / 9.0).abs() < 0.01, "{w} x {h}");
        assert_eq!(room((1280, 720), 2), None);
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

//! Rendering off the UI thread: the UI posts the latest job (scene, camera,
//! settings, size); the thread renders it, accumulating while it does not
//! change and sleeping once converged, and hands back the newest frame. A slow
//! scene then slows only the image, not the panels.
//!
//! A view in motion (`Job::live`) is drawn once and the thread waits for the
//! next one, rather than gathering samples for a view already left; a still
//! view's passes give way to a newer view between their slices (render/mod.rs
//! SLICE_MS), so motion starts within a slice of asking, not a pass.

use crate::camera::Camera;
use crate::render::{FrameStats, ObjCost, Renderer, View, Waves};
use crate::scene::Scene;
use crate::settings::Settings;
use eframe::egui;
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Job {
    pub scene: Arc<Scene>,
    pub scene_id: u64,
    pub cam: Camera,
    pub s: Settings,
    pub w: usize,
    pub h: usize,
    pub view: View,
    pub waves: Waves,
    /// counts the jobs posted (outputs carry it back)
    pub serial: u64,
    /// the share of the time it may keep the GPU and the CPU busy (1: all
    /// of it): after each pass the thread rests for the rest
    pub load: f32,
    /// the view or the scene is changing (another job follows shortly): drawn
    /// once, in the moving view's frame, and never given up for a newer one
    pub live: bool,
    /// a view in motion: the size its frames are gathered into a picture of
    /// (render/temporal.rs; None: each is shown as it is)
    pub gather: Option<(usize, usize)>,
    /// milliseconds from one picture to the next, where a frame rate is held
    /// (it does not make another job: `same`)
    pub beat: Option<f32>,
    /// only the finished image is of use (a steady recording's frame, a
    /// screenshot rendered whole): the passes before it go to the window
    /// SHOW_EVERY apart at most
    pub whole: bool,
}

impl Job {
    /// Whether two jobs render the same image.
    pub fn same(&self, b: &Job) -> bool {
        self.live == b.live && self.gather == b.gather && self.whole == b.whole && self.s == b.s && self.view == b.view && self.same_trace(b)
    }

    /// Whether two jobs trace the same image: one goes on gathering samples
    /// where the other was (they may differ in what comes after the trace:
    /// exposure, bloom, the outline of the selection).
    pub fn same_trace(&self, b: &Job) -> bool {
        self.scene_id == b.scene_id
            && self.cam == b.cam
            && self.s.trace_key() == b.s.trace_key()
            && self.w == b.w
            && self.h == b.h
            && self.waves == b.waves
            && self.view.heat == b.view.heat
            && self.view.profile == b.view.profile
    }
}

pub struct Output {
    /// shared with the texture and screenshots (no copies)
    pub image: Arc<egui::ColorImage>,
    /// the pixels traced (the image has more where frames are gathered)
    pub drawn: [usize; 2],
    pub stats: FrameStats,
    /// per scene object
    pub costs: Vec<ObjCost>,
    /// the cost view: per object, nanoseconds per evaluation (Renderer::prices)
    pub prices: Vec<f32>,
    pub scene_id: u64,
    /// the job's serial
    pub serial: u64,
    /// the GPU's state: its name, an error when it cannot render, how long
    /// its last kernel took to build (ms), whether it waits for one, and
    /// how many it has begun
    pub gpu: Option<(String, Option<String>, f32, bool, u32)>,
    /// the job's `live`, and how long its pass took on this thread, all of
    /// it (trace, post, the pixels handed over), milliseconds
    pub live: bool,
    pub pass_ms: f32,
    /// the picture of a pass that went out before, filtered since: the pass
    /// is not to be counted again
    pub again: bool,
}

struct Shared {
    job: Mutex<Option<Job>>,
    wake: Condvar,
    out: Mutex<Option<Output>>,
    quit: AtomicBool,
    /// no more samples of an unchanged image for now (a new job still renders)
    paused: AtomicBool,
    /// how urgently the pending job wants the pass in hand ended
    /// (render::STOP_SAMPLES, STOP_STILL; 0: it can wait), and the passes
    /// given up so far
    stop: Arc<AtomicU8>,
    dropped: AtomicU64,
    /// someone is at the controls: a still view's passes are traced in
    /// slices, to give way to a view that starts to move within a slice
    /// (off, they are traced whole, which takes about a tenth less time)
    alert: AtomicBool,
}

impl Shared {
    /// Puts a picture out for the window.
    fn hand(&self, mut out: Output) {
        let mut slot = self.out.lock().unwrap();
        // (the first of this pass, not taken yet: this one is in its place,
        // and is the one that counts)
        out.again &= slot.is_none();
        *slot = Some(out);
    }
}

pub struct RenderThread {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
}

impl RenderThread {
    pub fn start(ctx: egui::Context) -> RenderThread {
        let shared = Arc::new(Shared {
            job: Mutex::new(None),
            wake: Condvar::new(),
            out: Mutex::new(None),
            quit: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            stop: Arc::new(AtomicU8::new(0)),
            dropped: AtomicU64::new(0),
            alert: AtomicBool::new(false),
        });
        let sh = shared.clone();
        let handle = std::thread::Builder::new()
            .name("render".into())
            .spawn(move || run(sh, ctx))
            .expect("render thread");
        RenderThread { shared, handle: Some(handle) }
    }

    /// Replaces the pending job. `anew`: its image starts anew (it does not
    /// go on from the last job's samples), so a pass still adding samples to
    /// the old image is given up for it; and if it is of a view in motion, a
    /// still view's first pass too.
    pub fn post(&self, job: Job, anew: bool) {
        let mut pending = self.shared.job.lock().unwrap();
        if anew {
            let level = if job.live { crate::render::STOP_STILL } else { crate::render::STOP_SAMPLES };
            self.shared.stop.fetch_max(level, Ordering::Relaxed);
        }
        *pending = Some(job);
        drop(pending);
        self.shared.wake.notify_one();
    }

    /// Whether someone is at the controls (there was input a moment ago): a
    /// still view's passes then give way to a new view between their slices.
    pub fn alert(&self, on: bool) {
        self.shared.alert.store(on, Ordering::Relaxed);
    }

    /// The passes given up for a newer view so far.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Stops (or lets go on) accumulating samples of an unchanged image: the
    /// window waiting for a screenshot of itself gets the GPU (a GPU kept busy
    /// by another program as well left the window a frame a second, and the
    /// screenshot was given up on).
    pub fn pause(&self, on: bool) {
        if self.shared.paused.swap(on, Ordering::Relaxed) != on && !on {
            self.shared.wake.notify_one();
        }
    }

    /// The newest finished frame, if there is one the UI has not taken.
    pub fn take(&self) -> Option<Output> {
        self.shared.out.lock().unwrap().take()
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Relaxed);
        self.shared.wake.notify_one();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// A pass of a job kept to a share of the time (`Job::load`) takes about
/// this long, so that its rests come several times a second: a monitor then
/// sees the share, not seconds flat out and a pause.
const BURST_MS: f32 = 150.0;

/// The passes of an image wanted whole (`Job::whole`) go to the window this
/// far apart at most, the finished one at once. Every image shown is a frame
/// the window draws, on the GPU the render is using: with one for every pass
/// (and the window redrawing at its frame rate besides) a video's frames
/// took 13-21% longer.
const SHOW_EVERY: Duration = Duration::from_millis(500);

/// After a moving view's image, the thread waits this long for the next view
/// before it gathers more samples for this one (the window posts a still
/// view's job as the motion ends, sooner than this).
const LINGER: Duration = Duration::from_millis(250);

/// The render device, being made since the viewer started (`warm`); and
/// the scene the viewer opens with, its number and its render settings, for
/// the device to be given as soon as it is made (`first_scene`).
static EARLY: Mutex<Option<std::thread::JoinHandle<Result<crate::gpu::Gpu, String>>>> = Mutex::new(None);
static FIRST: Mutex<Option<(Arc<Scene>, u64, Settings)>> = Mutex::new(None);

/// The scene the viewer opens with (it is read and compiled before the
/// window is made): the render device, once made, takes it up at once, its
/// buffers and its shader begun, so that when the window is up and the
/// first view comes the GPU has its part in it. (Else the first passes
/// were the CPU's alone while the shader was built.)
pub fn first_scene(scene: Arc<Scene>, scene_id: u64, settings: Settings) {
    *FIRST.lock().unwrap() = Some((scene, scene_id, settings));
}

/// Starts making the render device, on a thread of its own: called as the
/// viewer starts, before the window is made. The device takes a tenth of a
/// second and the window several, so the device made beside the window is
/// there when the first view is (made after it, the first picture waited
/// for it).
pub fn warm() {
    let mut early = EARLY.lock().unwrap();
    if early.is_none() {
        *early = std::thread::Builder::new().name("render device".into()).spawn(device).ok();
    }
}

fn device() -> Result<crate::gpu::Gpu, String> {
    let mut gpu = crate::gpu::Gpu::headless()?;
    eprintln!("ray: render device ready {} ms after start", super::since_start());
    // (the CPU renders while the shader builds)
    gpu.background = true;
    if let Some((scene, id, settings)) = FIRST.lock().unwrap().take() {
        gpu.prepare(&scene, id, crate::render::gpu_spec(&scene, &settings));
    }
    Ok(gpu)
}

/// When a still view that gathers samples is filtered (settings `denoise`):
/// how long its passes have traced since it last was.
#[derive(Default)]
struct Calm {
    since_ms: f32,
}

impl Calm {
    /// A pass went by (one that traced nothing took no time).
    fn traced(&mut self, st: &FrameStats) {
        // (a view begun anew: from the start)
        if st.samples <= st.spp {
            self.since_ms = 0.0;
        }
        self.since_ms += if st.traced { st.trace_ms } else { 0.0 };
    }

    /// Whether the picture is to be filtered now: with its last sample
    /// (`done`); with twice the samples it had the last time, the passes
    /// since having taken twice what the filter does; or with whatever has
    /// come where the filter is a twentieth of that or less (a slow scene's
    /// picture gets better with every pass).
    fn wanted(&self, st: &FrameStats, done: bool) -> bool {
        done || (st.samples >= st.denoised * 2 && self.since_ms >= st.denoise_ms * 2.0) || self.since_ms >= st.denoise_ms * 20.0
    }
}

/// Hands the window the picture the renderer has. `again`: a second one of the
/// same pass, filtered.
fn show(sh: &Shared, ctx: &egui::Context, renderer: &Renderer, job: &Job, pass_ms: f32, again: bool) {
    let frame = renderer.picture().unwrap();
    // to RGBA on every core (a single thread would leave the others idle
    // between frames), straight into memory not yet written
    let n = frame.w * frame.h;
    let mut pixels: Vec<egui::Color32> = Vec::with_capacity(n);
    pixels.spare_capacity_mut()[..n].par_chunks_mut(frame.w).enumerate().for_each(|(row, dst)| {
        for (d, &p) in dst.iter_mut().zip(&frame.out[row * frame.pw..][..frame.w]) {
            d.write(egui::Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, p as u8));
        }
    });
    // SAFETY: the rows above wrote all `n` pixels
    unsafe { pixels.set_len(n) };
    let out = Output {
        image: Arc::new(egui::ColorImage::new([frame.w, frame.h], pixels)),
        drawn: [job.w.max(8), job.h.max(8)],
        stats: renderer.stats,
        costs: renderer.costs.clone(),
        prices: renderer.prices.clone(),
        scene_id: job.scene_id,
        serial: job.serial,
        gpu: renderer.gpu.as_ref().map(|g| (g.name.clone(), g.error.clone(), g.compile_ms, g.compiling(), g.kernel_builds)),
        live: job.live,
        pass_ms,
        again,
    };
    sh.hand(out);
    ctx.request_repaint();
}

fn run(sh: Arc<Shared>, ctx: egui::Context) {
    let mut renderer = Renderer::new();
    // a device of its own, not the window's: work on one queue runs in order,
    // so sharing would hold every traced frame behind the window's wait for
    // the display (and frames come back to the CPU for post anyway). The
    // one begun as the viewer started, else made now
    let early = EARLY.lock().unwrap().take();
    let made = match early {
        Some(thread) => thread.join().unwrap_or_else(|_| Err("the render device could not be made".into())),
        None => device(),
    };
    // (a scene that came after the device was made is not kept waiting:
    // the first job brings it)
    FIRST.lock().unwrap().take();
    renderer.gpu = match made {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("ray: {e}; rendering on the CPU only");
            None
        }
    };
    let mut cur: Option<Job> = None;
    let mut idle = true;
    // a moving view's image went out: until when the next view is waited for
    let mut linger: Option<Instant> = None;
    // the last traced pass's milliseconds a sample a pixel
    let mut sample_ms = 0.0f32;
    // when an image last went to the window
    let mut shown = Instant::now();
    // RAY_PASS_LOG=1: every pass on stderr (its size, samples, what each
    // device took and its share), to see where a frame's time goes
    let log = std::env::var_os("RAY_PASS_LOG").is_some();
    // RAY_GATHER_THREADS=n: moving frames are gathered as with n threads
    // (a check pinned to two cores would gather none)
    let threads = std::env::var("RAY_GATHER_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or_else(rayon::current_num_threads);
    let mut room = crate::render::temporal::Room::new(threads);
    let mut last_end: Option<Instant> = None;
    let mut calm = Calm::default();
    loop {
        {
            let mut pending = sh.job.lock().unwrap();
            // sleep while there is nothing new and the current image is
            // finished, or was a moving view's (the next view is on its way)
            while pending.is_none() && !sh.quit.load(Ordering::Relaxed) {
                let now = Instant::now();
                if cur.is_none() || idle || sh.paused.load(Ordering::Relaxed) {
                    pending = sh.wake.wait(pending).unwrap();
                } else if let Some(until) = linger.filter(|&t| now < t) {
                    pending = sh.wake.wait_timeout(pending, until - now).unwrap().0;
                } else {
                    break;
                }
            }
            if sh.quit.load(Ordering::Relaxed) {
                return;
            }
            if let Some(j) = pending.take() {
                cur = Some(j);
                // (under the lock: a job posted from here on asks again)
                sh.stop.store(0, Ordering::Relaxed);
            }
            linger = None;
        }
        let job = cur.as_ref().unwrap();
        let load = job.load.clamp(0.1, 1.0);
        let mut s = job.s;
        if load < 1.0 && sample_ms > 0.0 {
            s.spp = ((BURST_MS / sample_ms) as u32).clamp(1, s.spp.max(1));
        }
        let started = Instant::now();
        renderer.stop = sh.alert.load(Ordering::Relaxed).then(|| sh.stop.clone());
        renderer.view_kind(job.live, job.w, job.h);
        renderer.gather = job.gather.filter(|_| job.live).and_then(|v| room.of(v));
        renderer.render(&job.scene, &job.cam, &s, job.w, job.h, job.scene_id, &job.view, &job.waves);
        if renderer.stopped {
            // given up for the job that waits: nothing to show
            sh.dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let frame = renderer.picture().unwrap();
        let traced = renderer.stats.traced;
        if job.live && traced && job.gather.is_some() {
            room.drawn(job.w * job.h, renderer.stats.trace_ms, if renderer.of_many() { frame.w * frame.h } else { 0 }, renderer.stats.post_ms, job.beat);
        }
        if log {
            let st = renderer.stats;
            let since = last_end.map_or(0.0, |t| (started - t).as_secs_f32() * 1000.0);
            eprintln!(
                "pass: job {} {}x{} {}{} {} bounces, samples {} (+{}) trace {:.1} ms (GPU {:.0}% of rows in {:.1}, {} chunks, CPU {:.1}) post {:.1}, the pass {:.1} ms, {since:.1} ms after the last{}",
                job.serial,
                job.w,
                job.h,
                s.mode.label(),
                if job.live { ", moving," } else { "" },
                s.bounces,
                st.samples,
                s.spp,
                st.trace_ms,
                st.gpu_share * 100.0,
                st.gpu_ms,
                st.gpu_chunks,
                st.cpu_ms,
                st.post_ms,
                started.elapsed().as_secs_f32() * 1000.0,
                if renderer.of_many() { format!(", gathered into {}x{}", frame.w, frame.h) } else { String::new() }
            );
        }
        // an image wanted whole: the passes before the last are shown only
        // so often (the last: all its samples, or nothing more to trace)
        let done = !traced || !s.accumulate || renderer.stats.samples >= s.max_samples.max(1);
        // a still view's grain is filtered out (settings `denoise`): of an
        // image wanted whole once it has its samples, before it goes out; of
        // a view being looked at after its pass has gone out as it is, so
        // that nothing waits for the filter, and only now and then (`calm`)
        let filter = |renderer: &mut Renderer| {
            let made = renderer.denoise(&job.scene, &job.cam, &s, &job.view, &|| sh.stop.load(Ordering::Relaxed) > 0 || sh.quit.load(Ordering::Relaxed));
            if log {
                eprintln!("filter: job {}, {} samples, {:.1} ms{}", job.serial, renderer.stats.samples, renderer.stats.denoise_ms, if made { "" } else { ", given up" });
            }
            made
        };
        calm.traced(&renderer.stats);
        let pass_ms = started.elapsed().as_secs_f32() * 1000.0;
        if job.whole && done && renderer.grainy() {
            filter(&mut renderer);
        }
        if !job.whole || done || shown.elapsed() >= SHOW_EVERY {
            shown = Instant::now();
            show(&sh, &ctx, &renderer, job, pass_ms, false);
        }
        if !job.whole && renderer.grainy() && calm.wanted(&renderer.stats, done) && filter(&mut renderer) {
            calm.since_ms = 0.0;
            show(&sh, &ctx, &renderer, job, pass_ms, true);
        }
        idle = !traced;
        last_end = Some(Instant::now());
        if traced {
            sample_ms = pass_ms / renderer.stats.spp.max(1) as f32;
            // (its first pass: left alone that long, it gathers samples)
            // (a gathered view's: the first of its frames)
            if job.live && renderer.stats.samples <= s.spp.clamp(1, 64) && renderer.rounds() == 0 {
                linger = Some(Instant::now() + LINGER);
            }
        }
        // a share of the time: the GPU and the CPU idle for the rest (a long
        // recording, or a still view gathering samples, leaves the computer
        // usable meanwhile); a moving view's job ends the rest
        if load < 1.0 && traced {
            let until = Instant::now() + started.elapsed().mul_f32((1.0 - load) / load);
            let mut g = sh.job.lock().unwrap();
            // (a moving view's job ends the rest. Not the next frame of a
            // scene moving by itself that was waiting already as this pass
            // ended: then whole frames are drawn one after the other, the
            // renderer behind them all the time, and the rest is what
            // leaves the desktop its share. One that comes during the rest
            // is on its beat, and is not kept waiting.)
            let behind = g.as_ref().is_some_and(|j| j.live && j.load < 1.0);
            while !sh.quit.load(Ordering::Relaxed) && Instant::now() < until && !g.as_ref().is_some_and(|j| j.live && (j.load >= 1.0 || !behind)) {
                g = sh.wake.wait_timeout(g, until - Instant::now()).unwrap().0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pass counts once: its filtered picture is `again` where the window
    /// has had the first, and not where it takes the first one's place.
    #[test]
    fn a_filtered_picture_is_not_a_second_pass() {
        let sh = Shared {
            job: Mutex::new(None),
            wake: Condvar::new(),
            out: Mutex::new(None),
            quit: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            stop: Arc::new(AtomicU8::new(0)),
            dropped: AtomicU64::new(0),
            alert: AtomicBool::new(false),
        };
        let hand = |again: bool| {
            sh.hand(Output {
                image: Arc::new(egui::ColorImage::new([1, 1], vec![egui::Color32::BLACK])),
                drawn: [8, 8],
                stats: FrameStats { traced: true, ..FrameStats::default() },
                costs: Vec::new(),
                prices: Vec::new(),
                scene_id: 1,
                serial: 1,
                gpu: None,
                live: false,
                pass_ms: 1.0,
                again,
            })
        };
        let take = || sh.out.lock().unwrap().take().map(|o| !o.again);
        hand(false);
        assert_eq!(take(), Some(true));
        hand(true);
        assert_eq!(take(), Some(false), "a filtered pass was counted twice");
        hand(false);
        hand(true);
        assert_eq!((take(), take()), (Some(true), None), "a pass was not counted");
    }

    /// A still view is filtered as its samples double, and never so often
    /// that it gets them much later: over a view's 1024 the filter takes a
    /// small part of the time, whether a pass takes far less than it does or
    /// far more. A slow scene's picture is filtered with nearly every pass,
    /// and the last sample always.
    #[test]
    fn a_still_view_is_filtered_now_and_then() {
        for (pass, filter) in [(1.0f32, 40.0f32), (5.0, 40.0), (40.0, 40.0), (900.0, 40.0)] {
            let mut calm = Calm::default();
            let mut st = FrameStats { spp: 1, trace_ms: pass, traced: true, ..FrameStats::default() };
            let mut times = 0;
            for n in 1..=1024 {
                st.samples = n;
                calm.traced(&st);
                if n >= 2 && calm.wanted(&st, n == 1024) {
                    (st.denoised, st.denoise_ms, calm.since_ms) = (n, filter, 0.0);
                    times += 1;
                }
                if n == 2 {
                    assert_eq!(st.denoised, 2, "passes of {pass} ms: the second sample is not filtered");
                }
            }
            assert_eq!(st.denoised, 1024, "passes of {pass} ms: the last sample is not filtered");
            assert!(times >= 5, "passes of {pass} ms: filtered {times} times");
            let share = times as f32 * filter / (1024.0 * pass);
            assert!(share < if pass < 2.0 { 0.3 } else { 0.12 }, "passes of {pass} ms: the filter takes {share:.2} of the time they do");
            assert!(pass < 800.0 || times > 1000, "a slow scene's picture was filtered only {times} times");
        }
    }
}

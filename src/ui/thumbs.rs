//! Pictures of scene files for the scene browser. A thread of its own draws
//! them with ray's CPU renderer, one at a time on one core at the lowest
//! priority, and rests while the view is in use; each is kept as a small PNG
//! in ~/.cache/ray/thumbs under a hash of what is in the file, so a scene is
//! drawn once until it changes, wherever it lies. Nothing is written beside
//! the scenes.

use crate::render::{Renderer, STILL, View};
use crate::scene::{Scene, TerrainCache};
use crate::settings::{Device, Mode, Settings};
use eframe::egui;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Pixels: twice a card's points and a little less, sharp on any display.
pub const SIZE: [usize; 2] = [320, 180];
/// Samples a pixel, and of a path-traced scene; and the longest a scene may
/// take once it has its first (a fractal catalog is dear).
const SAMPLES: u32 = 8;
const PATH_SAMPLES: u32 = 48;
const LONGEST: Duration = Duration::from_secs(12);
/// Pictures kept in the cache folder: the oldest go beyond this many.
const KEEP: usize = 400;
/// Changes when thumbnails are drawn otherwise: the old ones are not used.
/// Goes up with every change to what the renderer draws (2: the sky, water,
/// night and bloom of December 2026).
const VERSION: u64 = 2;

/// A file as it was when asked about: its path and when it was written.
type Key = (PathBuf, Option<SystemTime>);

#[derive(Default)]
struct Shared {
    queue: Mutex<VecDeque<Key>>,
    /// what the browser shows now: drawn first
    shows: Mutex<HashSet<Key>>,
    wake: Condvar,
    /// nothing is to be drawn now: the view is in use, or no one is looking
    rest: Mutex<bool>,
    go_on: Condvar,
    stop: AtomicBool,
}

pub struct Thumbs {
    shared: Arc<Shared>,
    done: Receiver<(Key, Option<egui::ColorImage>)>,
    /// None: it cannot be drawn
    have: HashMap<Key, Option<egui::TextureHandle>>,
    asked: HashSet<Key>,
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        // (each under its lock: the thread is waiting, or has yet to look)
        drop(self.shared.queue.lock().unwrap());
        self.shared.wake.notify_all();
        drop(self.shared.rest.lock().unwrap());
        self.shared.go_on.notify_all();
    }
}

/// What there is of a file's picture.
pub enum Thumb<'a> {
    Here(&'a egui::TextureHandle),
    Coming,
    None,
}

impl Thumbs {
    pub fn new(ctx: egui::Context) -> Thumbs {
        let shared = Arc::new(Shared::default());
        let (tx, done) = channel();
        let sh = shared.clone();
        let _ = std::thread::Builder::new().name("thumbnails".into()).spawn(move || run(&sh, &tx, &ctx));
        Thumbs { shared, done, have: HashMap::new(), asked: HashSet::new() }
    }

    /// Whether to draw nothing for now: the browser is closed, or the view
    /// in use behind it.
    pub fn rest(&self, on: bool) {
        let mut rest = self.shared.rest.lock().unwrap();
        if std::mem::replace(&mut *rest, on) && !on {
            self.shared.go_on.notify_all();
        }
    }

    /// A frame begins: `get` says what shows in it.
    pub fn nothing_shows(&self) {
        self.shared.shows.lock().unwrap().clear();
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((key, img)) = self.done.try_recv() {
            let t = img.map(|i| ctx.load_texture(format!("thumb {}", key.0.display()), i, egui::TextureOptions::LINEAR));
            self.have.insert(key, t);
        }
    }

    /// The picture of `path` (as written at `at`), asked for the first time.
    pub fn get(&mut self, path: &Path, at: Option<SystemTime>) -> Thumb<'_> {
        let key = (path.to_path_buf(), at);
        self.shared.shows.lock().unwrap().insert(key.clone());
        if !self.have.contains_key(&key) && self.asked.insert(key.clone()) {
            self.shared.queue.lock().unwrap().push_back(key.clone());
            self.shared.wake.notify_one();
        }
        match self.have.get(&key) {
            Some(Some(t)) => Thumb::Here(t),
            Some(None) => Thumb::None,
            None => Thumb::Coming,
        }
    }
}

unsafe extern "C" {
    /// (Linux: of the calling thread alone)
    fn nice(inc: i32) -> i32;
}

fn run(sh: &Shared, done: &Sender<(Key, Option<egui::ColorImage>)>, ctx: &egui::Context) {
    // SAFETY: nice takes and returns an integer.
    let gentle = || unsafe {
        nice(19);
    };
    gentle();
    let Ok(pool) = rayon::ThreadPoolBuilder::new().num_threads(1).start_handler(move |_| {
        gentle();
        crate::scene::flame::draw_here();
    }).thread_name(|_| "thumbnail".into()).build() else { return };
    let dir = folder();
    // files with no picture in the cache: drawn once all the others show
    let mut to_draw: VecDeque<Key> = VecDeque::new();
    loop {
        let next = {
            let mut q = sh.queue.lock().unwrap();
            loop {
                if sh.stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(k) = q.pop_front() {
                    break Ok(k);
                }
                // (what shows now, before what was scrolled past)
                let first = {
                    let shows = sh.shows.lock().unwrap();
                    to_draw.iter().position(|k| shows.contains(k)).unwrap_or(0)
                };
                if let Some(k) = to_draw.remove(first) {
                    break Err(k);
                }
                q = sh.wake.wait(q).unwrap();
            }
        };
        let (key, img) = match next {
            Ok(key) => match std::fs::read(&key.0) {
                Err(_) => (key, None),
                Ok(bytes) => match cached(&dir, &bytes) {
                    Some(img) => (key, Some(img)),
                    None => {
                        to_draw.push_back(key);
                        continue;
                    }
                },
            },
            Err(key) => {
                let bytes = std::fs::read(&key.0).unwrap_or_default();
                let img = if key.0.extension().is_some_and(|x| x == "png") { decode(&bytes).map(|i| fit(&i)) } else {
                    // (its first sample at once, then the picture it is kept as)
                    let first = |img| {
                        let _ = done.send((key.clone(), Some(img)));
                        ctx.request_repaint();
                    };
                    // (a scene that panics the renderer has no picture; the
                    // others still get theirs)
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pool.install(|| draw(&bytes, sh, &first)))).unwrap_or(None)
                };
                if sh.stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(img) = &img {
                    keep(&dir, &bytes, img);
                }
                (key, img)
            }
        };
        if done.send((key, img)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

/// Waits while the view is in use; false when the viewer is closing.
fn may_go_on(sh: &Shared) -> bool {
    let mut rest = sh.rest.lock().unwrap();
    while *rest && !sh.stop.load(Ordering::Relaxed) {
        rest = sh.go_on.wait(rest).unwrap();
    }
    !sh.stop.load(Ordering::Relaxed)
}

/// The scene in `bytes` from its own camera, in its own look; `first` gets
/// its first sample.
fn draw(bytes: &[u8], sh: &Shared, first: &(dyn Fn(egui::ColorImage) + Sync)) -> Option<egui::ColorImage> {
    if !may_go_on(sh) {
        return None;
    }
    let mut v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    crate::scene::json::migrate(&mut v);
    v.get("objects")?;
    // (its flames as drafts: a fifth of the time, and small they look alike)
    let scene = Scene::from_value_draft(&v, &mut TerrainCache::default()).ok()?;
    let cam = crate::start_camera(&scene);
    let s = crate::initial_settings(&scene, None).ok()?;
    let samples = if s.mode == Mode::PathTrace { PATH_SAMPLES } else { SAMPLES };
    let s = Settings { device: Device::Cpu, spp: 1, max_samples: samples, accumulate: true, fast_motion: false, scale: 1.0, denoise: false, ..s };
    let mut r = Renderer::new();
    let t = Instant::now();
    let mut img = None;
    for i in 0..samples {
        if !may_go_on(sh) {
            return None;
        }
        let f = r.render(&scene, &cam, &s, SIZE[0], SIZE[1], 1, &View::default(), STILL);
        let last = i + 1 == samples || t.elapsed() > LONGEST;
        if i == 0 || last {
            let px = (0..f.h).flat_map(|row| f.out[row * f.pw..][..f.w].iter().map(|&p| egui::Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, p as u8))).collect();
            img = Some(egui::ColorImage::new([f.w, f.h], px));
        }
        if last {
            break;
        }
        if i == 0
            && let Some(img) = img.take()
        {
            first(img);
        }
    }
    img
}

/// ~/.cache/ray/thumbs (RAY_THUMBS: another folder, for tests).
fn folder() -> PathBuf {
    if let Some(d) = std::env::var_os("RAY_THUMBS") {
        return PathBuf::from(d);
    }
    std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")).join("ray/thumbs")
}

/// The cache's name for a file of these bytes (FNV-1a, 64 bits: the same in
/// every build, which the standard library's hasher does not promise).
fn name_of(bytes: &[u8]) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ VERSION;
    for &b in bytes {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}.png")
}

fn cached(dir: &Path, bytes: &[u8]) -> Option<egui::ColorImage> {
    decode(&std::fs::read(dir.join(name_of(bytes))).ok()?).filter(|i| i.size == SIZE)
}

fn keep(dir: &Path, bytes: &[u8], img: &egui::ColorImage) {
    // (written aside and renamed: another viewer never reads half of one)
    let to = dir.join(name_of(bytes));
    let part = to.with_extension(format!("{}.part", std::process::id()));
    let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
    if std::fs::create_dir_all(dir).is_ok() && crate::render::write_png(&part, img.size[0], img.size[1], &rgba).is_ok() && std::fs::rename(&part, &to).is_err() {
        let _ = std::fs::remove_file(&part);
    }
    prune(dir, KEEP);
}

/// The oldest pictures beyond `most` go (only files named as ours are).
fn prune(dir: &Path, most: usize) {
    let ours = |p: &Path| p.extension().is_some_and(|x| x == "png") && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut all: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| ours(p)).filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p))).collect();
    if all.len() > most {
        all.sort();
        for (_, p) in &all[..all.len() - most] {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn decode(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut d = png::Decoder::new(std::io::Cursor::new(bytes));
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let n = info.color_type.samples();
    let px: Vec<egui::Color32> = buf[..info.buffer_size()].chunks_exact(n).map(|c| if n >= 3 { egui::Color32::from_rgb(c[0], c[1], c[2]) } else { egui::Color32::from_gray(c[0]) }).collect();
    let size = [info.width as usize, info.height as usize];
    (px.len() == size[0] * size[1] && !px.is_empty()).then(|| egui::ColorImage::new(size, px))
}

/// A picture of any size made a thumbnail: its middle, in the thumbnail's
/// shape, each pixel the mean of those it covers.
fn fit(img: &egui::ColorImage) -> egui::ColorImage {
    let ([w, h], [tw, th]) = (img.size, SIZE);
    let k = (w as f32 / tw as f32).min(h as f32 / th as f32);
    let (x0, y0) = ((w as f32 - tw as f32 * k) * 0.5, (h as f32 - th as f32 * k) * 0.5);
    let span = |o: f32, i: usize, most: usize| {
        let a = ((o + i as f32 * k) as usize).min(most - 1);
        (a, ((o + (i + 1) as f32 * k) as usize).clamp(a + 1, most))
    };
    let mut out = Vec::with_capacity(tw * th);
    for y in 0..th {
        let (ya, yb) = span(y0, y, h);
        for x in 0..tw {
            let (xa, xb) = span(x0, x, w);
            let mut sum = [0u32; 3];
            for row in ya..yb {
                for c in &img.pixels[row * w + xa..row * w + xb] {
                    sum = [sum[0] + c.r() as u32, sum[1] + c.g() as u32, sum[2] + c.b() as u32];
                }
            }
            let n = ((yb - ya) * (xb - xa)) as u32;
            out.push(egui::Color32::from_rgb((sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8));
        }
    }
    egui::ColorImage::new(SIZE, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Scratch {
            let d = std::env::temp_dir().join(format!("ray-thumbs-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Scratch(d)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Kept by what is in the file: found again under it, not under another.
    #[test]
    fn a_thumbnail_is_kept_by_content() {
        let d = Scratch::new("keep");
        let img = fit(&egui::ColorImage::new([700, 500], vec![egui::Color32::from_rgb(9, 90, 200); 700 * 500]));
        assert!(cached(&d.0, b"scene").is_none());
        keep(&d.0, b"scene", &img);
        assert_eq!(cached(&d.0, b"scene").unwrap(), img);
        assert!(cached(&d.0, b"scene, changed").is_none());
        // (the same name in every build)
        assert_eq!(name_of(b""), format!("{:016x}.png", 0xcbf2_9ce4_8422_2325u64 ^ VERSION));
    }

    /// The cache does not grow for ever, and only its own files go.
    #[test]
    fn the_oldest_go() {
        let d = Scratch::new("prune");
        for i in 0..6 {
            std::fs::write(d.0.join(name_of(&[i])), b"x").unwrap();
        }
        std::fs::write(d.0.join("holiday.png"), b"x").unwrap();
        prune(&d.0, 2);
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 3);
        assert!(d.0.join("holiday.png").exists());
    }

    #[test]
    fn a_scene_is_drawn_and_a_broken_one_is_not() {
        let sh = Shared::default();
        let img = draw(br#"{ "objects": [{ "type": "sphere", "position": [0, 1, 0] }] }"#, &sh, &|_| ()).unwrap();
        assert_eq!(img.size, SIZE);
        assert!(img.pixels.iter().any(|p| *p != img.pixels[0]));
        assert!(draw(b"{ not json", &sh, &|_| ()).is_none());
        assert!(draw(b"[1, 2]", &sh, &|_| ()).is_none());
    }
}
